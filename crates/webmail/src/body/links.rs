use std::time::Instant;

use percent_encoding::percent_decode_str;
use url::Url;

use super::visible::{Place, Visible};
use crate::source::is_hidden;

pub(super) const REAL: &str = "real";
const HOST_MAX: usize = 1000;
const SHOWN_MAX: usize = 100;
const RECIPIENTS_MAX: usize = 10;
const INTERNATIONAL: &str = "xn--";
const DOTS: [char; 4] = ['\u{2024}', '\u{3002}', '\u{ff0e}', '\u{ff61}'];
const AROUND: [char; 16] = [
    '(', ')', '<', '>', '[', ']', '{', '}', '"', '\'', ',', ';', '.', ':', '!', '?',
];

pub(super) fn target(address: &str) -> Option<Url> {
    let url = Url::parse(address.trim()).ok()?;
    let is_open = match url.scheme() {
        "http" | "https" => url.host_str().is_some_and(|host| !host.is_empty()),
        "mailto" => true,
        _ => false,
    };
    is_open.then_some(url)
}

struct Link {
    url: Option<Url>,
    from: Place,
}

pub(super) fn with_real_addresses(html: &str, until: Instant) -> Option<String> {
    let mut out = String::with_capacity(html.len() + html.len() / 16);
    let mut visible = Visible::default();
    let mut links: Vec<Link> = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        if Instant::now() >= until {
            return None;
        }
        let (text, from_tag) = rest.split_at(at);
        let (tag, after) = from_tag.split_at(tag_end(from_tag));
        out.push_str(text);
        out.push_str(tag);
        if !links.is_empty() {
            visible.add(plain(text));
        }
        match name(tag) {
            "/a" => {
                visible.leave();
                if let Some(Link { url, from }) = links.pop() {
                    let real = url.and_then(|url| concealed(visible.since(from).as_deref(), &url));
                    out.extend(real.map(|real| noted(&real)));
                }
                if links.is_empty() {
                    visible.forget();
                }
            }
            name if name.starts_with('/') => visible.leave(),
            name => {
                visible.enter(name, tag);
                if name == "a" {
                    links.push(Link {
                        url: attribute(tag, "href").and_then(|address| target(&address)),
                        from: visible.here(),
                    });
                } else if name == "img" && !links.is_empty() {
                    visible.add(attribute(tag, "alt").unwrap_or_default());
                }
            }
        }
        rest = after;
    }
    out.push_str(rest);
    Some(out)
}

pub(super) fn note(shown: &str, url: &Url) -> Option<String> {
    concealed(Some(&[shown.to_owned()]), url).map(|real| noted(&real))
}

fn noted(real: &str) -> String {
    format!("<span class=\"{REAL}\">{}</span>", escaped(real))
}

fn name(tag: &str) -> &str {
    let inside = tag.strip_prefix('<').unwrap_or(tag);
    let end = inside.find(|mark: char| mark.is_ascii_whitespace() || mark == '>');
    &inside[..end.unwrap_or(inside.len())]
}

fn tag_end(text: &str) -> usize {
    let mut is_quoted = false;
    for (at, byte) in text.bytes().enumerate() {
        match byte {
            b'"' => is_quoted = !is_quoted,
            b'>' if !is_quoted => return at + 1,
            _ => {}
        }
    }
    text.len()
}

pub(super) fn attribute(tag: &str, name: &str) -> Option<String> {
    let (_, from) = tag.split_once(&format!(" {name}=\""))?;
    let (value, _) = from.split_once('"')?;
    Some(plain(value))
}

fn plain(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

pub(super) fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    for mark in text.chars() {
        match mark {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\0' => {}
            _ => out.push(mark),
        }
    }
    out
}

struct Real {
    text: String,
    is_international: bool,
}

impl Real {
    fn of(url: &Url) -> Option<Self> {
        let text = match url.scheme() {
            "mailto" => recipients(url),
            _ => url.host_str()?.to_owned(),
        };
        let mut labels = text.split(['.', '@', ' ', ',']);
        let is_international = labels.any(|label| label.starts_with(INTERNATIONAL));
        (!text.is_empty()).then_some(Self {
            text,
            is_international,
        })
    }

    fn is_concealed_by(&self, word: &str) -> bool {
        let word = word.trim_matches(AROUND);
        let named = match word.split_once("://") {
            Some((_, address)) if authority(address).contains('@') => return true,
            Some((_, address)) => host(address),
            None if word.contains('@') => mailbox(word.strip_prefix("mailto:").unwrap_or(word)),
            None => host(word),
        };
        named.is_some_and(|named| {
            let is_same = match named.contains('@') {
                true => named.eq_ignore_ascii_case(&self.text),
                false => is_same(&named, &self.text),
            };
            self.is_international || !is_same
        })
    }
}

fn concealed(shown: Option<&[String]>, url: &Url) -> Option<String> {
    let real = Real::of(url)?;
    let is_concealed = |text: &String| {
        let seen: String = text.chars().filter(|mark| !is_unseen(*mark)).collect();
        let joined: String = seen.chars().filter(|mark| !is_narrow(*mark)).collect();
        let mut words = seen.split_whitespace().chain(joined.split_whitespace());
        words.any(|word| real.is_concealed_by(word))
    };
    let is_other = shown.is_none_or(|texts| texts.iter().any(is_concealed));
    is_other.then(|| ending(&real.text))
}

fn ending(text: &str) -> String {
    match text.char_indices().rev().nth(SHOWN_MAX) {
        Some((at, mark)) => format!("…{}", &text[at + mark.len_utf8()..]),
        None => text.to_owned(),
    }
}

fn is_unseen(mark: char) -> bool {
    is_hidden(mark)
        || mark.is_control() && !mark.is_whitespace()
        || matches!(
            mark,
            '\u{ad}'
                | '\u{34f}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{2061}'..='\u{206f}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

fn is_narrow(mark: char) -> bool {
    matches!(mark, '\u{2004}'..='\u{200a}' | '\u{202f}' | '\u{205f}')
}

fn recipients(url: &Url) -> String {
    let mut all = percent_decode_str(url.path())
        .decode_utf8_lossy()
        .into_owned();
    for (name, value) in url.query_pairs() {
        if ["to", "cc", "bcc"]
            .iter()
            .any(|own| name.eq_ignore_ascii_case(own))
        {
            all.push(',');
            all.push_str(&value);
        }
    }
    all.retain(|mark| !mark.is_control() && !is_unseen(mark));
    let each = all.rsplit(',').map(str::trim).filter(|one| !one.is_empty());
    let last = each.map(|one| mailbox(one).unwrap_or_else(|| one.to_owned()));
    let mut last: Vec<String> = last.take(RECIPIENTS_MAX).collect();
    last.reverse();
    last.join(", ")
}

fn mailbox(address: &str) -> Option<String> {
    let (name, domain) = address.rsplit_once('@')?;
    Some(format!("{name}@{}", host(domain)?))
}

fn authority(address: &str) -> &str {
    let end = address.find(['/', '?', '#', '\\']);
    &address[..end.unwrap_or(address.len())]
}

fn host(address: &str) -> Option<String> {
    let host = authority(address).split(':').next()?.replace(DOTS, ".");
    let (before, last) = host.rsplit_once('.')?;
    let is_name = !before.is_empty()
        && last.chars().count() > 1
        && last
            .chars()
            .all(|mark| mark.is_alphabetic() || mark == '-' || mark.is_ascii_digit())
        && last.chars().any(char::is_alphabetic);
    if !is_name {
        return None;
    }
    let known = (host.len() <= HOST_MAX).then(|| Url::parse(&format!("https://{host}/")));
    let known = known.and_then(Result::ok);
    let known = known.and_then(|url| url.host_str().map(str::to_owned));
    Some(known.unwrap_or(host))
}

fn is_same(shown: &str, real: &str) -> bool {
    let shown = shown.strip_prefix("www.").unwrap_or(shown);
    let real = real.strip_prefix("www.").unwrap_or(real);
    let is_under = |one: &str, other: &str| {
        one.strip_suffix(other)
            .is_some_and(|before| before.ends_with('.'))
    };
    shown == real || is_under(real, shown)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn told(text: &str, address: &str) -> Option<String> {
        concealed(Some(&[text.to_owned()]), &target(address).unwrap())
    }

    fn read(html: &str) -> String {
        with_real_addresses(html, Instant::now() + Duration::from_secs(60)).unwrap()
    }

    fn all_told(html: &str) -> Vec<String> {
        let noted = read(html);
        let notes = noted.split("<span class=\"real\">").skip(1);
        notes
            .map(|note| note[..note.find('<').unwrap()].to_owned())
            .collect()
    }

    #[test]
    fn a_link_leads_only_to_a_page_or_a_mailbox() {
        for (sent, taken) in [
            (
                "https://example.org/a?b=c",
                Some("https://example.org/a?b=c"),
            ),
            (" HTTP:\\\\example.org", Some("http://example.org/")),
            ("mailto:anna@example.org", Some("mailto:anna@example.org")),
            ("java\nscript:alert(1)", None),
            ("data:text/html,<script>alert(1)</script>", None),
            ("//example.org/a", None),
            ("/webmail/api/me", None),
            ("#a", None),
            ("ftp://example.org", None),
            ("file:///etc/passwd", None),
            ("blob:https://example.org/a", None),
            ("", None),
        ] {
            assert_eq!(target(sent).as_ref().map(Url::as_str), taken, "{sent}");
        }
    }

    #[test]
    fn a_text_that_looks_like_another_address_is_told_apart() {
        for (text, address, real) in [
            (
                "https://bank.example",
                "https://evil.example/a",
                Some("evil.example"),
            ),
            (
                "Go to bank.example/login now",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "bank.example",
                "https://bank.example.evil.example",
                Some("bank.example.evil.example"),
            ),
            (
                "ba\u{200b}nk.example",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "www.bank.example",
                "https://evil.example@bank.test",
                Some("bank.test"),
            ),
            (
                "bank.example",
                "https://b\u{430}nk.example",
                Some("xn--bnk-6cd.example"),
            ),
            (
                "boss@bank.example",
                "mailto:thief@evil.example",
                Some("thief@evil.example"),
            ),
            (
                "boss@bank.example",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "https://bank.example",
                "mailto:thief@evil.example",
                Some("thief@evil.example"),
            ),
            (
                "b\u{430}nk.example",
                "https://b\u{430}nk.example",
                Some("xn--bnk-6cd.example"),
            ),
            (
                "boss@b\u{430}nk.example",
                "mailto:boss@b\u{430}nk.example",
                Some("boss@xn--bnk-6cd.example"),
            ),
            (
                "bank.exam\u{ad}ple",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "bank\u{2062}.exam\u{34f}ple",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "bank\u{200a}.example",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "bank\u{3002}example",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "https://bank.example@evil.example/a",
                "https://evil.example/a",
                Some("evil.example"),
            ),
            (
                "boss@bank.example",
                "mailto:?to=thief@evil.example",
                Some("thief@evil.example"),
            ),
            (
                "boss@bank.example",
                "mailto:boss@bank.example?bcc=thief@evil.example",
                Some("boss@bank.example, thief@evil.example"),
            ),
            (
                "moc.knab.evil.io",
                "mailto:a%E2%80%AE%E2%80%8B%00b@evil.io",
                Some("ab@evil.io"),
            ),
            ("Read more", "https://b\u{430}nk.example", None),
            ("mailto:a@bank.example", "mailto:a@bank.example", None),
            ("bank.example", "https://www.bank.example/a", None),
            ("www.bank.example", "http://bank.example", None),
            ("bank.example", "https://news.bank.example", None),
            (
                "boss@bank.example",
                "mailto:Boss@bank.example?subject=a",
                None,
            ),
            ("Read more...", "https://evil.example", None),
            ("1.5 and 3.14", "https://evil.example", None),
            ("", "https://evil.example", None),
        ] {
            assert_eq!(told(text, address).as_deref(), real, "{text} {address}");
        }
    }

    #[test]
    fn the_real_address_stands_after_the_link() {
        let html = "<p>a &lt;<a href=\"https://evil.example/?a&amp;b\" title=\"</a>\"><b>bank</b>.example</a>.</p>";
        let noted = read(html);
        let wanted = html.replace(
            "</b>.example</a>",
            "</b>.example</a><span class=\"real\">evil.example</span>",
        );
        assert_eq!(noted, wanted);
        let plain = "<a href=\"https://evil.example/\">more</a> <a>bank.example</a> <b";
        assert_eq!(read(plain), plain);
        assert!(with_real_addresses(html, Instant::now()).is_none());
    }

    #[test]
    fn what_a_person_sees_is_what_is_compared() {
        for shown in [
            "<table><tr><td><a></a>https://bank.example</td></tr></table>",
            "<table><tr><td><a>https://bank</a>.example</td></tr></table>",
            "<img alt=\"https://bank.example\">",
            "bank<img alt=\".example\">",
            "bank<span style=\"font-size:0\"> </span>.example",
            "<b style=\"font-size:40px\">bank<i style=\"font-size:.01em\"> a </i>.example</b>",
            "<b>bank<small><small><small> </small></small></small>.example</b>",
            "<font size=\"7\">bank<font size=\"1\"> </font>.example</font>",
            "<i style=\"font-size:90px\">!</i> bank<b style=\"font-size:1px\"> </b>.example",
        ] {
            let html = format!("<a href=\"https://evil.example/\">{shown}</a>");
            assert_eq!(all_told(&html), ["evil.example"], "{shown}");
        }
        for shown in [
            "<b>Read</b> <img alt=\"Our shop\">",
            "<table><tr><td><a>more</a></td></tr></table>",
            "<b style=\"font-size:40px\">evil<small> </small>news</b>",
        ] {
            let html = format!("<a href=\"https://evil.example/\">{shown}</a>");
            assert!(all_told(&html).is_empty(), "{shown}");
        }
        let long = format!(
            "<a href=\"https://evil.example/\">{}</a>",
            "a ".repeat(3000)
        );
        assert_eq!(all_told(&long), ["evil.example"]);
    }

    #[test]
    fn the_end_of_a_long_address_is_shown() {
        let (first, second) = ("a".repeat(63), "b".repeat(40));
        let address = format!("https://bank.example.signin.{first}.{second}.evil.com");
        let told = told("https://bank.example", &address).unwrap();
        assert!(
            told.starts_with('…') && told.ends_with(".evil.com"),
            "{told}"
        );
        assert_eq!(told.chars().count(), SHOWN_MAX + 1);
    }
}
