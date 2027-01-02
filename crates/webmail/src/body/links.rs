use std::net::Ipv4Addr;
use std::ops::Range;

use percent_encoding::percent_decode_str;
use url::Url;

use super::visible::{BREAK, DOTS, Visible, is_narrow, is_of_address, is_unseen};

pub(super) const REAL: &str = "real";
const HOST_MAX: usize = 1000;
const SHOWN_MAX: usize = 100;
const LIST_MAX: usize = 200;
const INTERNATIONAL: &str = "xn--";
const PATH: [char; 4] = ['/', '?', '#', '\\'];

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
    url: Url,
    runs: Range<usize>,
    end: usize,
}

pub(super) fn with_real_addresses(html: &str) -> String {
    let (visible, links) = read(html);
    let mut out = String::with_capacity(html.len() + html.len() / 16);
    let mut done = 0;
    for Link { url, runs, end } in links {
        if let Some(real) = concealed(visible.of(runs).as_deref(), &url) {
            out.push_str(&html[done..end]);
            out.push_str(&noted(&real));
            done = end;
        }
    }
    out.push_str(&html[done..]);
    out
}

fn read(html: &str) -> (Visible, Vec<Link>) {
    let mut visible = Visible::default();
    let mut links = Vec::new();
    let mut open: Vec<(Option<Url>, usize)> = Vec::new();
    let mut at = 0;
    while let Some(from) = html[at..].find('<').map(|from| at + from) {
        visible.add(&plain(&html[at..from]));
        at = from + tag_end(&html[from..]);
        let tag = &html[from..at];
        match name(tag) {
            "/a" => {
                visible.leave("a");
                if let Some((Some(url), from)) = open.pop() {
                    links.push(Link {
                        url,
                        runs: from..visible.here(),
                        end: at,
                    });
                }
            }
            "a" => {
                visible.enter("a", tag);
                let url = attribute(tag, "href").and_then(|address| target(&address));
                open.push((url, visible.here()));
            }
            "img" => visible.add(&attribute(tag, "alt").unwrap_or_default()),
            name => match name.strip_prefix('/') {
                Some(name) => visible.leave(name),
                None => visible.enter(name, tag),
            },
        }
    }
    visible.add(&plain(&html[at..]));
    (visible, links)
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
    addresses: Vec<String>,
    is_mail: bool,
    is_international: bool,
}

impl Real {
    fn of(url: &Url) -> Option<Self> {
        let is_mail = url.scheme() == "mailto";
        let addresses = match is_mail {
            true => recipients(url),
            false => vec![url.host_str()?.to_owned()],
        };
        let mut labels = addresses.iter().flat_map(|one| one.split(['.', '@']));
        let is_international = labels.any(|label| label.starts_with(INTERNATIONAL));
        (!addresses.is_empty()).then_some(Self {
            addresses,
            is_mail,
            is_international,
        })
    }

    fn is_concealed_by(&self, word: &str) -> bool {
        let mut rest = word;
        let mut is_led = false;
        while let Some(from) = rest.find(is_of_address) {
            let (before, own) = rest.split_at(from);
            let end = own.find(|mark: char| !is_of_address(mark));
            let (own, after) = own.split_at(end.unwrap_or(own.len()));
            let names = self.names(own);
            let is_other = |name: &String| self.is_international || !self.is(name);
            if names.iter().any(is_other) {
                return true;
            }
            is_led |= before.ends_with("://") || !names.is_empty();
            if is_led && after.starts_with(PATH) {
                return false;
            }
            rest = after;
        }
        false
    }

    fn names(&self, text: &str) -> Vec<String> {
        match mailbox(text).filter(|_| self.is_mail) {
            Some(own) => vec![own],
            None => {
                let parts = text.split(['@', '+']).flat_map(|part| part.split(".."));
                parts.filter_map(host).collect()
            }
        }
    }

    fn is(&self, name: &str) -> bool {
        self.addresses.iter().all(|address| {
            let domain = address.rsplit('@').next().unwrap_or(address);
            match name.contains('@') {
                true => name.eq_ignore_ascii_case(address),
                false => is_same(name, domain),
            }
        })
    }

    fn shown(&self) -> String {
        let mut shown = String::new();
        for (at, address) in self.addresses.iter().enumerate() {
            let own = ending(address);
            if at > 0 {
                if shown.chars().count() + own.chars().count() > LIST_MAX {
                    return format!("{shown}, +{}", self.addresses.len() - at);
                }
                shown.push_str(", ");
            }
            shown.push_str(&own);
        }
        shown
    }
}

fn concealed(shown: Option<&[String]>, url: &Url) -> Option<String> {
    let real = Real::of(url)?;
    let is_concealed = |text: &String| {
        let seen = text.chars().filter(|mark| !is_unseen(*mark));
        let seen = seen.map(|mark| if DOTS.contains(&mark) { '.' } else { mark });
        let seen: String = seen.collect();
        let joined = seen.chars();
        let joined = joined.filter(|mark| !is_narrow(*mark) && *mark != BREAK);
        let joined: String = joined.collect();
        let mut words = seen.split_whitespace().chain(joined.split_whitespace());
        words.any(|word| real.is_concealed_by(word))
    };
    let is_other = shown.is_none_or(|texts| texts.iter().any(is_concealed));
    is_other.then(|| real.shown())
}

fn ending(text: &str) -> String {
    match text.char_indices().rev().nth(SHOWN_MAX) {
        Some((at, mark)) => format!("…{}", &text[at + mark.len_utf8()..]),
        None => text.to_owned(),
    }
}

fn recipients(url: &Url) -> Vec<String> {
    let path = percent_decode_str(url.path()).decode_utf8_lossy();
    let mut lists = vec![path.into_owned()];
    for field in ["to", "cc", "bcc"] {
        let own = url.query_pairs();
        let own = own.filter(|(name, _)| name.eq_ignore_ascii_case(field));
        lists.extend(own.map(|(_, list)| list.into_owned()));
    }
    let each = lists.iter().flat_map(|list| list.split(','));
    let each = each.map(|one| {
        let seen = one.chars().filter(|mark| !mark.is_control());
        seen.filter(|mark| !is_unseen(*mark)).collect::<String>()
    });
    let each = each.map(|one| match one.trim().rsplit_once('@') {
        Some((name, domain)) => format!("{name}@{}", normal(domain)),
        None => one.trim().to_owned(),
    });
    each.filter(|one| !one.is_empty()).collect()
}

fn mailbox(text: &str) -> Option<String> {
    let (name, domain) = text.rsplit_once('@')?;
    Some(format!("{name}@{}", host(domain)?))
}

fn host(text: &str) -> Option<String> {
    let mut host = text.trim_matches(['.', '-', '_']);
    if host.parse::<Ipv4Addr>().is_ok() {
        return Some(host.to_owned());
    }
    loop {
        let (before, last) = host.rsplit_once('.')?;
        if last.chars().count() > 1 && last.chars().any(char::is_alphabetic) {
            return Some(normal(host));
        }
        host = before;
    }
}

fn normal(host: &str) -> String {
    let is_host = host.len() <= HOST_MAX && !host.contains(['/', '?', '#', '\\', ':', '@']);
    let known = is_host.then(|| Url::parse(&format!("https://{host}/")));
    let known = known.and_then(Result::ok);
    let known = known.and_then(|url| url.host_str().map(str::to_owned));
    known.unwrap_or_else(|| host.to_owned())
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
    use super::*;

    fn told(text: &str, address: &str) -> Option<String> {
        concealed(Some(&[text.to_owned()]), &target(address).unwrap())
    }

    fn read(html: &str) -> String {
        with_real_addresses(html)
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
            (
                "\u{ab}https://bank.example\u{bb}",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "https://bank.example\u{2026}",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "\u{2192}bank.example%",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "bank.example..a",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "bank.example.1",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "news/bank.example",
                "https://evil.example",
                Some("evil.example"),
            ),
            (
                "https://evil.example:a@bank.example/",
                "https://evil.example",
                Some("evil.example"),
            ),
            ("192.0.2.1", "https://evil.example", Some("evil.example")),
            (
                "boss@bank.example",
                "mailto:thief@bank.example",
                Some("thief@bank.example"),
            ),
            (
                "bank.example",
                "mailto:thief@evil.example?cc=a@news.bank.example",
                Some("thief@evil.example, a@news.bank.example"),
            ),
            (
                "boss@bank.example",
                "mailto:?bcc=c@bank.example&cc=b@bank.example&to=a@evil.example",
                Some("a@evil.example, b@bank.example, c@bank.example"),
            ),
            ("bank.example", "mailto:boss@bank.example", None),
            (
                "anna+news@bank.example",
                "mailto:anna+news@bank.example",
                None,
            ),
            ("boss@bank.example", "https://bank.example", None),
            (
                "http://192.0.2.1/login.html",
                "http://192.0.2.1/login.html",
                None,
            ),
            (
                "http://intranet/report.pdf",
                "http://intranet/report.pdf",
                None,
            ),
            (
                "\u{201c}https://bank.example:8080/login.html?a=b.cc\u{201d}",
                "https://bank.example:8080/login.html",
                None,
            ),
            ("Read more...", "https://evil.example", None),
            ("Read more...here", "https://evil.example", None),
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
            "https://bank.example<br>\u{2192} Open",
            "<div>bank.example</div><div>Open</div>",
            "<table><tr><td>bank</td><td>.example</td></tr></table>",
            "bank.example<span style=\"color:transparent\">%</span>",
            "bank.example<small>.1</small>",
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
    fn an_address_made_of_a_link_and_what_touches_it_is_one_address() {
        let link = |text: &str| format!("<a href=\"https://evil.example/\">{text}</a>");
        let tiny = "<i style=\"font-size:1px\"> x </i>";
        for (html, count) in [
            (format!("{}{}", link("https://bank"), link(".example")), 2),
            (format!("{}<b>{}</b>", link("bank."), link("example")), 2),
            (format!("{}{tiny}{}", link("bank"), link(".example")), 2),
            (format!("{}\u{200a}.example", link("bank")), 1),
            (format!("bank<span>.</span>{}", link("example")), 1),
            (format!("See {}.</p><p>More", link("here")), 0),
            (format!("See {}.<br>More", link("here")), 0),
            (format!("{}, {}", link("bank"), link(".example")), 0),
            (format!("{}.", link("evil.example")), 0),
            (format!("www.{}/a.html", link("evil.example")), 0),
        ] {
            assert_eq!(all_told(&html), vec!["evil.example"; count], "{html}");
        }
    }

    #[test]
    fn the_first_recipient_is_always_shown() {
        let (first, last) = ("c".repeat(110), "b@bank.example,".repeat(30));
        let address = format!("mailto:{first}@evil.example?cc={last}");
        let told = told("b@bank.example", &address).unwrap();
        assert!(
            told.starts_with("…c") && told.contains("c@evil.example, b@bank.example"),
            "{told}"
        );
        assert!(told.ends_with(", +24"), "{told}");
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
