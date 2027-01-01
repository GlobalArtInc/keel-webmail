use std::borrow::Cow;

use encodify::utf7;

use crate::source::FolderName;

pub(crate) fn quoted(name: &FolderName) -> String {
    let encoded = utf7::IMAP.encode(name.as_str());
    let mut argument = String::with_capacity(encoded.len() + 2);
    argument.push('"');
    for mark in encoded.chars() {
        if matches!(mark, '"' | '\\') {
            argument.push('\\');
        }
        argument.push(mark);
    }
    argument.push('"');
    argument
}

pub(super) fn named(wire: &str) -> Option<FolderName> {
    let text = utf7::IMAP.decode(wire).ok()?;
    let name = FolderName::parse(&text)?;
    (utf7::IMAP.encode(&text) == wire).then_some(name)
}

pub(super) fn plain<'a>(line: &[u8], value: &'a [u8]) -> Cow<'a, [u8]> {
    let before = (value.as_ptr() as usize)
        .checked_sub(line.as_ptr() as usize)
        .and_then(|at| at.checked_sub(1))
        .and_then(|at| line.get(at));
    if before != Some(&b'"') || !value.contains(&b'\\') {
        return Cow::Borrowed(value);
    }
    let mut marks = value.iter().copied();
    let mut text = Vec::with_capacity(value.len());
    while let Some(mark) = marks.next() {
        text.push(match mark {
            b'\\' => marks.next().unwrap_or(mark),
            _ => mark,
        });
    }
    Cow::Owned(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_name_is_written_as_one_quoted_argument() {
        for (name, argument) in [
            ("INBOX", "\"INBOX\""),
            ("Счета/2026", "\"&BCEERwQ1BEIEMA-/2026\""),
            ("a \"b\" \\c", "\"a \\\"b\\\" \\\\c\""),
            ("R&D", "\"R&-D\""),
            ("% * {3}", "\"% * {3}\""),
            ("a\tb", "\"a&AAk-b\""),
        ] {
            let name = FolderName::parse(name).unwrap();
            assert_eq!(quoted(&name), argument);
        }
        let long = "a".repeat(1001);
        for refused in ["", "a\0", "a\r", "a\nb LOGOUT", long.as_str()] {
            assert_eq!(FolderName::parse(refused), None);
        }
    }

    #[test]
    fn a_name_that_would_be_written_differently_is_not_taken() {
        assert_eq!(named("&BCEERwQ1BEIEMA-").unwrap().as_str(), "Счета");
        for broken in ["&BCEERw", "&AGE-", "a&b", "&AAo-", "\u{e9}"] {
            assert_eq!(named(broken), None, "{broken}");
        }
    }

    #[test]
    fn only_a_quoted_value_is_freed_from_its_escapes() {
        let line = b"\"a \\\"b\\\" \\\\\" {4}\r\na\\\\b";
        assert_eq!(&*plain(line, &line[1..11]), b"a \"b\" \\");
        assert_eq!(&*plain(line, &line[18..]), b"a\\\\b");
        assert_eq!(&*plain(line, b""), b"");
    }
}
