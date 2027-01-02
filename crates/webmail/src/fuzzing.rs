use encodify::utf7;
use mail_parser::Encoding;

use crate::body;
use crate::source::{self, FolderName, is_hidden, quoted};
use crate::unpack::Unpacker;

pub fn folder_name(text: &str) {
    let is_refused = text.is_empty() || text.len() > 1000 || text.contains(['\0', '\r', '\n']);
    let name = FolderName::parse(text);
    assert_eq!(name.is_none(), is_refused);
    let Some(name) = name else {
        return;
    };
    let argument = quoted(&name);
    assert!(argument.bytes().all(|byte| (b' '..=b'~').contains(&byte)));
    let inner = argument
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .expect("the argument is quoted");
    let mut read = String::new();
    let mut marks = inner.chars();
    while let Some(mark) = marks.next() {
        assert_ne!(mark, '"', "the argument ends early");
        read.push(match mark {
            '\\' => marks
                .next()
                .filter(|mark| matches!(mark, '"' | '\\'))
                .expect("an escape is followed by what it escapes"),
            _ => mark,
        });
    }
    assert_eq!(utf7::IMAP.decode(&read).as_deref(), Ok(text));
}

pub fn letter_html(html: &str) {
    body::assert_cleans(html);
}

pub fn letter_parts(bytes: &[u8]) {
    let Some((first, sent)) = bytes.split_first() else {
        return;
    };
    let encodings = [Encoding::None, Encoding::Base64, Encoding::QuotedPrintable];
    let encoding = encodings[usize::from(first & 3) % encodings.len()];
    source::read_any_part(encoding, first & 4 != 0, sent);
    source::read_any_field(sent);
    let mut whole = Unpacker::new(encoding);
    let mut at_once = whole.take(sent.to_vec());
    whole.finish(&mut at_once);
    let mut cut = Unpacker::new(encoding);
    let mut by_pieces = Vec::new();
    for piece in sent.chunks(usize::from(first >> 3) + 1) {
        by_pieces.extend(cut.take(piece.to_vec()));
    }
    cut.finish(&mut by_pieces);
    assert_eq!(at_once, by_pieces);
    for name in source::names_of_any_part(sent) {
        assert!(!name.is_empty() && name.chars().count() <= 161);
        let is_bad = |mark: char| mark.is_control() || is_hidden(mark) || "/\\".contains(mark);
        assert!(!name.contains(is_bad));
    }
}
