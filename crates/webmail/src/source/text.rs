use encodify::rfc2047;
use mail_parser::decoders::charsets;
use mail_parser::{Charset, Encoding, html_to_text};

pub(crate) const START_BYTES: usize = 1024;
const START_MAX: usize = 200;
const HEADER_MAX: usize = 1000;
const ADDRESS_MAX: usize = 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TextPart {
    pub(crate) path: String,
    pub(crate) encoding: Encoding,
    pub(crate) charset: String,
    pub(crate) is_html: bool,
}

pub(crate) fn header(bytes: &[u8]) -> String {
    tidy(
        &rfc2047::decode_text(bytes, charsets::decode_append),
        HEADER_MAX,
    )
}

pub(crate) fn address(text: &str) -> String {
    let shown: String = text.chars().filter(|mark| !is_invisible(*mark)).collect();
    tidy(&shown, ADDRESS_MAX)
}

pub(crate) fn start(bytes: &[u8], part: &TextPart) -> String {
    let whole = match part.encoding {
        Encoding::QuotedPrintable => without_cut_escape(bytes),
        _ => bytes,
    };
    let decoded = part.encoding.decode(whole);
    let charset = Charset::from_label(part.charset.as_bytes()).unwrap_or_default();
    let text = charset.decode(&decoded);
    let text = text.trim_end_matches(char::REPLACEMENT_CHARACTER);
    if part.is_html {
        tidy(&html_to_text(without_cut_tag(text)), START_MAX)
    } else {
        tidy(text, START_MAX)
    }
}

fn without_cut_escape(bytes: &[u8]) -> &[u8] {
    let tail = bytes.len().saturating_sub(2);
    match bytes[tail..].iter().position(|byte| *byte == b'=') {
        Some(at) => &bytes[..tail + at],
        None => bytes,
    }
}

fn without_cut_tag(html: &str) -> &str {
    match html.rfind('<') {
        Some(at) if !html[at..].contains('>') => &html[..at],
        _ => html,
    }
}

fn turns(mark: char) -> bool {
    matches!(
        mark,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

fn is_invisible(mark: char) -> bool {
    matches!(mark, '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}')
}

pub(crate) fn is_hidden(mark: char) -> bool {
    turns(mark) || is_invisible(mark)
}

fn tidy(text: &str, most: usize) -> String {
    let text: String = text.chars().filter(|mark| !turns(*mark)).collect();
    let words = text.split(|mark: char| mark.is_whitespace() || mark.is_control());
    let mut tidied = String::new();
    let mut count = 0;
    for word in words.filter(|word| !word.is_empty()) {
        let gap = if tidied.is_empty() { "" } else { " " };
        for mark in gap.chars().chain(word.chars()) {
            if count == most {
                return tidied;
            }
            tidied.push(mark);
            count += 1;
        }
    }
    tidied
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(encoding: Encoding, charset: &str, is_html: bool) -> TextPart {
        TextPart {
            path: "1".to_owned(),
            encoding,
            charset: charset.to_owned(),
            is_html,
        }
    }

    #[test]
    fn a_header_is_decoded_and_a_broken_one_is_shown_with_a_replacement() {
        for (sent, shown) in [
            (&b"Plain  words"[..], "Plain words"),
            (b"=?utf-8?B?0J/RgNC40LLQtdGC?=", "Привет"),
            (b"=?koi8-r?Q?=F0=D2=C9=D7=C5=D4?=", "Привет"),
            (
                b"=?windows-1251?B?z/Do4uXy?= =?windows-1251?Q?,_=EC=E8=F0?=",
                "Привет, мир",
            ),
            (b"=?shift_jis?B?k/qWe4zq?=", "日本語"),
            (b"=?utf-8?B?0J/R?= end", "П\u{fffd} end"),
            (b"caf\xe9", "caf\u{fffd}"),
            (b"=?utf-8?B?", "=?utf-8?B?"),
            (b"=?utf-8?Q?a=0D=0AX-Evil:_1=00?=", "a X-Evil: 1"),
            (b"", ""),
        ] {
            assert_eq!(header(sent), shown);
        }
    }

    #[test]
    fn a_header_has_at_most_a_thousand_characters() {
        let long = "я".repeat(5000);
        assert_eq!(header(long.as_bytes()).chars().count(), HEADER_MAX);
    }

    #[test]
    fn marks_that_turn_or_hide_text_are_not_shown() {
        let turned = "a\u{61c}\u{200e}\u{200f}\u{202a}\u{202e}\u{2066}\u{2069}b";
        assert_eq!(header(turned.as_bytes()), "ab");
        assert_eq!(header(b"=?utf-8?Q?a=E2=80=AEb?="), "ab");
        assert_eq!(address(turned), "ab");
        let plain = part(Encoding::None, "utf-8", false);
        assert_eq!(start(turned.as_bytes(), &plain), "ab");
        let joined = "\u{1f469}\u{200d}\u{1f4bb}";
        assert_eq!(header(joined.as_bytes()), joined);
        let hidden = "b\u{200b}o\u{200c}s\u{200d}s\u{2060}@\u{feff}example.org";
        assert_eq!(address(hidden), "boss@example.org");
    }

    #[test]
    fn the_start_of_a_text_is_decoded_even_when_it_is_cut() {
        let plain = part(Encoding::None, "utf-8", false);
        assert_eq!(start(b"Hi,\r\n\r\n  there\t!", &plain), "Hi, there !");
        let cut = &"Привет".as_bytes()[..11];
        assert_eq!(start(cut, &plain), "Приве");
        let quoted = part(Encoding::QuotedPrintable, "utf-8", false);
        for cut in [&b"caf=C3=A9 a=C3"[..], b"caf=C3=A9 a=C", b"caf=C3=A9 a="] {
            assert_eq!(start(cut, &quoted), "café a");
        }
        let base = part(Encoding::Base64, "windows-1251", false);
        assert_eq!(start(b"z/Do4uXy", &base), "Привет");
        assert_eq!(start(b"z/Do\r\n4uX", &base), "Приве");
        assert_eq!(start(b"", &base), "");
        let unknown = part(Encoding::None, "no-such-charset", false);
        assert_eq!(start(b"a\xffb", &unknown), "a\u{fffd}b");
    }

    #[test]
    fn the_start_of_html_is_text_without_tags() {
        let html = part(Encoding::None, "utf-8", true);
        for (sent, shown) in [
            (
                "<html><head><style>p{}</style></head><p>Hi &amp; <b>bye</b></p>",
                "Hi & bye",
            ),
            ("<p>One</p><p>Two</p><a href=\"https://exa", "One Two"),
            ("<p>One</p><script>alert(1)", "One"),
            ("<style>p { color: red", ""),
        ] {
            assert_eq!(start(sent.as_bytes(), &html), shown);
        }
    }

    #[test]
    fn the_start_has_at_most_two_hundred_characters() {
        let plain = part(Encoding::None, "utf-8", false);
        let long = "я".repeat(500);
        assert_eq!(start(long.as_bytes(), &plain).chars().count(), START_MAX);
    }
}
