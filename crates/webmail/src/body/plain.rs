use super::links::{escaped, note, target};

const LINKS_MAX: usize = 5000;
const ADDRESS_MAX: usize = 2048;
const AFTER: [char; 12] = ['.', ',', ';', ':', '!', '?', '\'', '"', ')', ']', '}', '*'];

pub(super) fn marked_up(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    out.push_str("<div class=\"text\" dir=\"auto\">");
    let mut links = 0;
    let mut rest = text;
    let mut from = 0;
    while let Some(at) = rest[from..].find("http").map(|at| from + at) {
        let (word, address) = address(&rest[at..]);
        let is_link = links < LINKS_MAX && word.len() <= ADDRESS_MAX;
        match target(address).filter(|_| is_link) {
            Some(url) => {
                out.push_str(&escaped(&rest[..at]));
                out.push_str("<a target=\"_blank\" rel=\"noopener noreferrer nofollow\" href=\"");
                out.push_str(&escaped(url.as_str()));
                out.push_str("\">");
                out.push_str(&escaped(address));
                out.push_str("</a>");
                out.extend(note(address, &url));
                rest = &rest[at + address.len()..];
                from = 0;
                links += 1;
            }
            None => from = at + word.len(),
        }
    }
    out.push_str(&escaped(rest));
    out.push_str("</div>");
    out
}

fn address(text: &str) -> (&str, &str) {
    let is_end = |mark: char| mark.is_whitespace() || mark.is_control() || "<>\"".contains(mark);
    let word = &text[..text.find(is_end).unwrap_or(text.len())];
    let left = word.matches('(').count();
    let mut right = word.matches(')').count();
    let is_outside = |mark: char| {
        let is_own = mark == ')' && left >= right;
        right -= usize::from(mark == ')' && !is_own);
        !is_own && AFTER.contains(&mark)
    };
    (word, word.trim_end_matches(is_outside))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inside(text: &str) -> String {
        let marked = marked_up(text);
        let inner = marked.strip_prefix("<div class=\"text\" dir=\"auto\">");
        let inner = inner.and_then(|rest| rest.strip_suffix("</div>"));
        inner.unwrap().to_owned()
    }

    fn link(address: &str, text: &str) -> String {
        format!(
            "<a target=\"_blank\" rel=\"noopener noreferrer nofollow\" href=\"{address}\">{text}</a>"
        )
    }

    #[test]
    fn a_text_is_never_markup() {
        let sent = "<script>alert(\"1\")</script> & a\0b\r\n<b>";
        let shown = "&lt;script&gt;alert(&quot;1&quot;)&lt;/script&gt; &amp; ab\r\n&lt;b&gt;";
        assert_eq!(inside(sent), shown);
    }

    #[test]
    fn an_address_in_a_text_becomes_a_link() {
        let example = "https://example.org/a?b=c&d=(e)";
        let marked = link(
            "https://example.org/a?b=c&amp;d=(e)",
            "https://example.org/a?b=c&amp;d=(e)",
        );
        assert_eq!(
            inside(&format!("See ({example}).")),
            format!("See ({marked}).")
        );
        let bare = link("http://example.org/", "http://example.org");
        assert_eq!(inside("http http://example.org"), format!("http {bare}"));
        let long = format!("http://a.example/{}", "a".repeat(ADDRESS_MAX));
        for sent in ["https://", "httpx://a", "javascript:http", "http", &long] {
            assert_eq!(inside(sent), sent);
        }
        let other = inside("https://b\u{430}nk.example/a");
        assert!(other.ends_with("</a><span class=\"real\">xn--bnk-6cd.example</span>"));
        let broken = "https://a\"onclick=alert(1)";
        assert!(inside(broken).ends_with("</a>&quot;onclick=alert(1)"));
    }

    #[test]
    fn a_text_full_of_addresses_stops_becoming_links() {
        let marked = inside(&"http://a.example ".repeat(LINKS_MAX + 10));
        assert_eq!(marked.matches("<a ").count(), LINKS_MAX);
    }
}
