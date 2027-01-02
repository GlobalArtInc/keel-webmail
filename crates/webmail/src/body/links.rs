use url::Url;

const HOST_MAX: usize = 1000;
const SHOWN_MAX: usize = 100;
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

pub(super) fn with_real_addresses(html: &str, class: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut link: Option<(Url, String)> = None;
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        let (text, from_tag) = rest.split_at(at);
        let (tag, after) = from_tag.split_at(tag_end(from_tag));
        if let Some((_, shown)) = &mut link {
            shown.push_str(text);
        }
        out.push_str(text);
        out.push_str(tag);
        if tag == "</a>" {
            let real = link
                .take()
                .and_then(|(url, shown)| hidden(&plain(&shown), &url));
            if let Some(real) = real {
                out.push_str(&format!(
                    "<span class=\"{class}\">{}</span>",
                    escaped(&real)
                ));
            }
        } else if tag.starts_with("<a ") {
            link = href(tag).and_then(|url| Some((target(&url)?, String::new())));
        }
        rest = after;
    }
    out.push_str(rest);
    out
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

fn href(tag: &str) -> Option<String> {
    let (_, from) = tag.split_once(" href=\"")?;
    let (address, _) = from.split_once('"')?;
    Some(plain(address))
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

fn hidden(shown: &str, url: &Url) -> Option<String> {
    let shown: String = shown
        .chars()
        .filter(|mark| !crate::source::is_hidden(*mark))
        .collect();
    let real = real(url)?;
    let is_other = shown.split_whitespace().any(|word| {
        let word = word.trim_matches(AROUND);
        match word.contains("://") {
            false if word.contains('@') => !is_mailbox(word, url),
            _ => host(word).is_some_and(|host| !is_same(&host, &real)),
        }
    });
    is_other.then(|| real.chars().take(SHOWN_MAX).collect())
}

fn real(url: &Url) -> Option<String> {
    match url.scheme() {
        "mailto" => {
            let address = percent_encoding::percent_decode_str(url.path()).decode_utf8_lossy();
            Some(address.chars().filter(|mark| !mark.is_control()).collect())
        }
        _ => url.host_str().map(str::to_owned),
    }
}

fn is_mailbox(word: &str, url: &Url) -> bool {
    let Some((_, domain)) = word.rsplit_once('@') else {
        return true;
    };
    host(domain).is_none()
        || (url.scheme() == "mailto"
            && real(url).is_some_and(|real| real.eq_ignore_ascii_case(word)))
}

fn host(word: &str) -> Option<String> {
    let address = word.split_once("://").map_or(word, |(_, rest)| rest);
    let host = address.split(['/', '?', '#', ':', '\\']).next()?;
    let host = host.rsplit('@').next()?;
    let (before, last) = host.rsplit_once('.')?;
    let is_name = !before.is_empty()
        && last.chars().count() > 1
        && last
            .chars()
            .all(|mark| mark.is_alphabetic() || mark == '-' || mark.is_ascii_digit())
        && last.chars().any(char::is_alphabetic);
    if !is_name || host.len() > HOST_MAX {
        return None;
    }
    let url = Url::parse(&format!("https://{host}/")).ok()?;
    url.host_str().map(str::to_owned)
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

    fn note(text: &str, address: &str) -> Option<String> {
        let url = target(address).unwrap();
        hidden(text, &url)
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
            assert_eq!(note(text, address).as_deref(), real, "{text} {address}");
        }
    }

    #[test]
    fn the_real_address_stands_after_the_link() {
        let html = "<p>a &lt;<a href=\"https://evil.example/?a&amp;b\" title=\"</a>\"><b>bank</b>.example</a>.</p>";
        let noted = with_real_addresses(html, "real");
        let wanted = html.replace(
            "</b>.example</a>",
            "</b>.example</a><span class=\"real\">evil.example</span>",
        );
        assert_eq!(noted, wanted);
        let plain = "<a href=\"https://evil.example/\">more</a> <a>bank.example</a> <b";
        assert_eq!(with_real_addresses(plain, "real"), plain);
    }
}
