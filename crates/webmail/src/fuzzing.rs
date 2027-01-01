use encodify::utf7;

use crate::source::{FolderName, quoted};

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
