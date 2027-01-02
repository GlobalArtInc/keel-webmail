use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ammonia::{Builder, UrlRelative};
use percent_encoding::percent_decode_str;

use super::links::{REAL, target, with_real_addresses};
use super::{limits, style};

const TAGS: [&str; 66] = [
    "a",
    "abbr",
    "address",
    "article",
    "aside",
    "b",
    "bdi",
    "bdo",
    "big",
    "blockquote",
    "br",
    "caption",
    "center",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "figcaption",
    "figure",
    "font",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "main",
    "mark",
    "nav",
    "ol",
    "p",
    "pre",
    "q",
    "s",
    "samp",
    "section",
    "small",
    "span",
    "strike",
    "strong",
    "sub",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "tt",
    "u",
];
const MORE_TAGS: [&str; 3] = ["ul", "var", "wbr"];
const GONE: [&str; 19] = [
    "applet", "audio", "canvas", "embed", "frameset", "head", "iframe", "math", "noembed",
    "noframes", "noscript", "object", "script", "select", "style", "svg", "template", "textarea",
    "title",
];
const MORE_GONE: [&str; 1] = ["video"];
const EVERYWHERE: [&str; 8] = [
    "align", "dir", "height", "lang", "style", "title", "valign", "width",
];
const CELL: [&str; 4] = ["bgcolor", "colspan", "nowrap", "rowspan"];
const NUMBERS: [&str; 11] = [
    "border",
    "cellpadding",
    "cellspacing",
    "colspan",
    "height",
    "rowspan",
    "size",
    "span",
    "start",
    "value",
    "width",
];

pub(super) struct Cleaned {
    pub(super) html: String,
    pub(super) has_remote_pictures: bool,
    pub(super) pictures: BTreeSet<String>,
}

pub(crate) struct Picture {
    pub(crate) path: String,
    pub(crate) address: String,
}

pub(crate) type Pictures = HashMap<String, Picture>;

#[derive(Default)]
struct Seen {
    pictures: Pictures,
    is_remote: AtomicBool,
    used: Mutex<BTreeSet<String>>,
}

impl Seen {
    fn own(&self, address: &str) -> Option<&Picture> {
        let (scheme, name) = address.trim().split_once(':')?;
        if !scheme.eq_ignore_ascii_case("cid") {
            return None;
        }
        let name = percent_decode_str(name).decode_utf8().ok()?;
        self.pictures.get(&*name)
    }

    fn named(&self, address: &str) -> Option<String> {
        if is_from_the_internet(address) {
            self.is_remote.store(true, Ordering::Relaxed);
        }
        self.own(address).map(|_| address.to_owned())
    }

    fn placed(&self, address: &str) -> Option<String> {
        let picture = self.own(address)?;
        self.used.lock().ok()?.insert(picture.path.clone());
        Some(picture.address.clone())
    }
}

pub(super) fn cleaned(html: &str, pictures: Pictures, until: Instant) -> Option<Cleaned> {
    let seen = Arc::new(Seen {
        pictures,
        ..Seen::default()
    });
    let own = seen.clone();
    let first = passed(&rules(move |address| own.named(address)), html, until)?;
    let noted = with_real_addresses(&first, until)?;
    let own = seen.clone();
    let mut last = rules(move |address| own.placed(address));
    last.allowed_classes(HashMap::from([("span", HashSet::from([REAL]))]));
    let html = passed(&last, &noted, until)?;
    let pictures = seen.used.lock().ok()?.clone();
    Some(Cleaned {
        html,
        has_remote_pictures: seen.is_remote.load(Ordering::Relaxed),
        pictures,
    })
}

fn passed(rules: &Builder<'_>, html: &str, until: Instant) -> Option<String> {
    if !limits::fits(html, until) {
        return None;
    }
    let rest = html.as_bytes();
    let cleaned = rules.clean_from_reader(limits::Timed { rest, until });
    cleaned.ok().map(|cleaned| cleaned.to_string())
}

fn rules(picture: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Builder<'static> {
    let mut rules = Builder::empty();
    rules
        .tags(TAGS.into_iter().chain(MORE_TAGS).collect())
        .clean_content_tags(GONE.into_iter().chain(MORE_GONE).collect())
        .generic_attributes(HashSet::from(EVERYWHERE))
        .tag_attributes(HashMap::from([
            ("a", HashSet::from(["href"])),
            ("col", HashSet::from(["span"])),
            ("colgroup", HashSet::from(["span"])),
            ("font", HashSet::from(["color", "face", "size"])),
            ("hr", HashSet::from(["size"])),
            ("img", HashSet::from(["alt", "border", "src"])),
            ("li", HashSet::from(["value"])),
            ("ol", HashSet::from(["start", "type"])),
            (
                "table",
                HashSet::from(["bgcolor", "border", "cellpadding", "cellspacing"]),
            ),
            ("tbody", HashSet::from(["bgcolor"])),
            ("td", HashSet::from(CELL)),
            ("tfoot", HashSet::from(["bgcolor"])),
            ("th", HashSet::from(CELL)),
            ("thead", HashSet::from(["bgcolor"])),
            ("tr", HashSet::from(["bgcolor"])),
            ("ul", HashSet::from(["type"])),
        ]))
        .set_tag_attribute_value("a", "target", "_blank")
        .link_rel(Some("noopener noreferrer nofollow"))
        .url_schemes(HashSet::from(["cid", "http", "https", "mailto"]))
        .url_relative(UrlRelative::PassThrough)
        .filter_style_properties(style::properties().collect())
        .attribute_filter(move |tag, name, value| match (tag, name) {
            ("a", "href") => target(value).map(|url| Cow::Owned(url.to_string())),
            ("img", "src") => picture(value).map(Cow::Owned),
            (_, "src" | "href") => None,
            ("img", "height") | (_, "width") => is_measure(value).then_some(Cow::Borrowed(value)),
            (_, "height") => None,
            (_, "style") => style::kept(value).map(Cow::Owned),
            (_, "bgcolor") => {
                let value = value.trim();
                style::is_color_of_an_attribute(value).then_some(Cow::Borrowed(value))
            }
            (_, name) if NUMBERS.contains(&name) => {
                is_measure(value).then_some(Cow::Borrowed(value))
            }
            _ => Some(Cow::Borrowed(value)),
        });
    rules
}

fn is_from_the_internet(address: &str) -> bool {
    let address = address.trim_start().to_ascii_lowercase();
    ["http:", "https:", "//"]
        .iter()
        .any(|start| address.starts_with(start))
}

fn is_measure(value: &str) -> bool {
    let number = value.trim();
    let number = number.strip_suffix("px").unwrap_or(number);
    let number = number.strip_suffix('%').unwrap_or(number);
    (1..=5).contains(&number.len()) && number.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(any(test, fuzzing))]
pub(crate) mod checking {
    use std::cell::RefCell;

    use html5ever::buffer_queue::BufferQueue;
    use html5ever::tendril::StrTendril;
    use html5ever::tokenizer::{Tag, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};

    use super::*;

    #[derive(Default)]
    struct Tags(RefCell<Vec<Tag>>);

    impl TokenSink for Tags {
        type Handle = ();

        fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
            match token {
                Token::TagToken(tag) => self.0.borrow_mut().push(tag),
                Token::CommentToken(_) | Token::DoctypeToken(_) => panic!("more than tags"),
                _ => {}
            }
            TokenSinkResult::Continue
        }
    }

    pub(crate) fn assert_is_harmless(html: &str, prefix: &str) {
        let queue = BufferQueue::default();
        queue.push_back(StrTendril::from_slice(html));
        let tokenizer = Tokenizer::new(Tags::default(), TokenizerOpts::default());
        let _ = tokenizer.feed(&queue);
        tokenizer.end();
        for tag in tokenizer.sink.0.into_inner() {
            let name = &*tag.name;
            assert!(
                TAGS.contains(&name) || MORE_TAGS.contains(&name),
                "a tag {name}"
            );
            for attribute in &tag.attrs {
                let value = &*attribute.value;
                match (name, &*attribute.name.local) {
                    ("a", "href") => assert!(
                        ["http://", "https://", "mailto:"]
                            .iter()
                            .any(|start| value.starts_with(start)),
                        "a link"
                    ),
                    ("a", "target") => assert_eq!(value, "_blank"),
                    ("a", "rel") => assert_eq!(value, "noopener noreferrer nofollow"),
                    ("img", "src") => assert!(value.starts_with(prefix), "a picture"),
                    (_, "bgcolor") => {
                        assert!(style::is_color_of_an_attribute(value), "a color");
                    }
                    ("span", "class") => assert!(["", REAL].contains(&value)),
                    (_, "style") => {
                        assert!(!value.contains(['\\', '@', '{', '}', '<', '*']), "a style");
                        let value = value.to_ascii_lowercase();
                        for word in [
                            "url",
                            "position",
                            "background",
                            "font",
                            "expression",
                            "var(",
                        ] {
                            let is_call = value.contains(&format!("{word}("));
                            assert!(!is_call && !value.contains(&format!("{word}:")), "{word}");
                        }
                    }
                    (_, "color" | "face" | "type" | "alt" | "nowrap") => {}
                    (_, own) => assert!(
                        EVERYWHERE.contains(&own) || NUMBERS.contains(&own),
                        "an attribute {own}"
                    ),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const PICTURE: &str = "part?part=2";

    fn whole(html: &str) -> Cleaned {
        let picture = Picture {
            path: "2".to_owned(),
            address: PICTURE.to_owned(),
        };
        let pictures = HashMap::from([("logo@example.org".to_owned(), picture)]);
        let until = Instant::now() + Duration::from_secs(60);
        let cleaned = cleaned(html, pictures, until).unwrap();
        checking::assert_is_harmless(&cleaned.html, PICTURE);
        cleaned
    }

    #[test]
    fn what_a_letter_looks_like_is_kept() {
        let html = "<table width=\"600\" cellpadding=\"0\"><tbody><tr><td align=\"center\" \
                    style=\"background-color:#102030;color:white\" bgcolor=\"#102030\"><b>Hi</b><br>there</td></tr></tbody></table>";
        assert_eq!(whole(html).html, html);
    }

    #[test]
    fn what_runs_loads_or_sends_is_gone() {
        for (sent, left) in [
            ("a<script>alert(1)</script>b", "ab"),
            ("<img src=x onerror=alert(1)>", "<img>"),
            ("<p onclick=alert(1) id=a class=real>a</p>", "<p>a</p>"),
            ("<svg onload=alert(1)><a>b</a></svg>a", "a"),
            ("<math><mi>a</mi></math>b", "b"),
            ("<style>@import 'https://evil.example'</style>a", "a"),
            ("<link rel=stylesheet href=https://evil.example>a", "a"),
            (
                "<meta http-equiv=refresh content='0;url=https://evil.example'>a",
                "a",
            ),
            ("<base href=https://evil.example>a", "a"),
            ("<iframe src=https://evil.example>a</iframe>b", "b"),
            ("<object data=https://evil.example>a</object>b", "b"),
            ("<embed src=https://evil.example>a", "a"),
            (
                "<form action=https://evil.example><input name=a><button>b</button></form>",
                "b",
            ),
            ("<video poster=https://evil.example></video>a", "a"),
            ("<audio src=https://evil.example></audio>a", "a"),
            (
                "<table background=https://evil.example bgcolor=red></table>",
                "<table bgcolor=\"red\"></table>",
            ),
            (
                "<table bgcolor='url(https://evil.example)'></table>",
                "<table></table>",
            ),
            ("<img srcset='https://evil.example 2x'>", "<img>"),
            ("<body style='height:100%' onload=alert(1)>a</body>", "a"),
            (
                "<html style='min-height:9999px'><head><title>t</title></head><body>a",
                "a",
            ),
            (
                "<p style='position:fixed;background:url(https://evil.example)'>a</p>",
                "<p>a</p>",
            ),
            ("<td height=900>a</td>", "a"),
            ("<table height=900></table>", "<table></table>"),
            (
                "<noscript><p title=\"</noscript><img src=x onerror=alert(1)>\"></noscript>a",
                "<img>\"&gt;a",
            ),
        ] {
            assert_eq!(whole(sent).html, left, "{sent}");
        }
    }

    #[test]
    fn markup_that_changes_when_it_is_read_again_stays_harmless() {
        for sent in [
            "<svg></p><style><a id=\"</style><img src=1 onerror=alert(1)>\">",
            "<math><mtext><table><mglyph><style><!--</style><img title=\"--&gt;&lt;img src=1 onerror=alert(1)&gt;\">",
            "<math><annotation-xml encoding=\"text/html\"><style><img src=x onerror=alert(1)></style>",
            "<noscript><style></noscript><img src=x onerror=alert(1)>",
            "<form><math><mtext></form><form><mglyph><style></math><img src onerror=alert(1)>",
            "<svg><desc><table><image href=x></table></desc><a title=\"</desc><script>\">",
            "<p title=\"&lt;/p&gt;&lt;script&gt;alert(1)&lt;/script&gt;\">a",
            "<xmp><p title=\"</xmp><img src=x onerror=alert(1)>\">",
            "<plaintext><script>alert(1)</script>",
            "<!--><img src=x onerror=alert(1)>-->",
            "<![CDATA[><img src=x onerror=alert(1)>]]>",
            "<a href=\"javascript&colon;alert(1)\">a</a><a href=\" java&#10;script:alert(1)\">b</a>",
            "<a href='https://evil.example/\"><script>alert(1)</script>'>bank.example</a>",
        ] {
            let once = whole(sent).html;
            assert!(!once.contains("<script"), "{once}");
            let twice = whole(&once).html;
            assert!(once.contains(REAL) || twice == once, "{sent}");
        }
    }

    #[test]
    fn a_picture_comes_only_from_the_letter() {
        let own =
            whole("<img src='CID:logo%40example.org' alt=\"Logo\" height=20><img src=cid:no>");
        assert_eq!(own.html.matches("src=").count(), 1);
        assert!(own.html.contains("src=\"part?part=2\"") && own.html.contains("alt=\"Logo\""));
        assert_eq!(own.pictures, BTreeSet::from(["2".to_owned()]));
        assert!(!own.has_remote_pictures);
        for remote in [
            "https://evil.example/a.png",
            "//evil.example/a.png",
            " HTTP:/a",
        ] {
            let cleaned = whole(&format!("<img src=\"{remote}\" alt=a>"));
            assert_eq!(cleaned.html, "<img alt=\"a\">");
            assert!(cleaned.has_remote_pictures, "{remote}");
        }
        for other in [
            "data:image/png;base64,AAAA",
            "part?part=3",
            "/webmail/api/me",
            "a.png",
        ] {
            let cleaned = whole(&format!("<img src=\"{other}\">"));
            assert_eq!(cleaned.html, "<img>");
            assert!(!cleaned.has_remote_pictures, "{other}");
        }
        assert_eq!(
            whole("<a href=cid:logo@example.org>a</a>")
                .html
                .matches("href")
                .count(),
            0
        );
    }

    #[test]
    fn a_link_opens_apart_and_names_where_it_leads() {
        let cleaned = whole("<a href=https://evil.example/a target=_top>https://bank.example</a>");
        let mut wanted = vec![
            "href=\"https://evil.example/a\"",
            "target=\"_blank\"",
            "rel=\"noopener noreferrer nofollow\"",
            "</a><span class=\"real\">evil.example</span>",
        ];
        wanted.retain(|part| !cleaned.html.contains(part));
        assert!(wanted.is_empty(), "{wanted:?} in {}", cleaned.html);
        let forged = whole("<span class=\"real\">bank.example</span>");
        assert!(!forged.html.contains("real"));
    }

    #[test]
    fn a_letter_over_the_limits_is_not_cleaned() {
        let fonts: String = (0..150).map(|at| format!("<font size={at}>")).collect();
        let paragraphs = "<p>x</p>".repeat(9000);
        for sent in [
            "<div>".repeat(300),
            format!("<p><marquee>{fonts}{paragraphs}"),
        ] {
            let until = Instant::now() + Duration::from_secs(60);
            assert!(cleaned(&sent, Pictures::new(), until).is_none());
        }
        let late = cleaned("<p>a</p>", Pictures::new(), Instant::now());
        assert!(late.is_none());
    }

    #[test]
    fn a_link_with_a_long_address_and_a_long_text_does_not_take_long() {
        let (address, text) = ("%00".repeat(170_000), "a@b.cc ".repeat(70_000));
        let start = Instant::now();
        let cleaned = whole(&format!("<a href=\"mailto:a@b.cc{address}\">{text}</a>"));
        assert!(cleaned.html.ends_with("<span class=\"real\">a@b.cc</span>"));
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
