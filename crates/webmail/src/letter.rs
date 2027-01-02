use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::Arc;

use mail_builder::headers::Header;
use mail_builder::headers::address::Address as Written;
use mail_builder::headers::date::Date;
use mail_builder::headers::message_id::MessageId;
use mail_builder::headers::raw::Raw;
use mail_builder::headers::text::Text;
use mail_builder::mime::MimePart;
use mail_builder::{IoWriter, Writer};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio::task::spawn_blocking;

use crate::address::{Address, Recipient};
use crate::secret::{Digest, Token};
use crate::source::Which;

pub(crate) const PIECE: usize = 64 * 1024;
const ID_MAX: usize = 250;
const REFERENCES_MAX: usize = 50;
const ID_LENGTH: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AnswerKind {
    Reply,
    Forward,
}

pub(crate) struct Draft {
    pub(crate) number: Token<16>,
    pub(crate) to: Vec<Recipient>,
    pub(crate) cc: Vec<Recipient>,
    pub(crate) bcc: Vec<Recipient>,
    pub(crate) subject: String,
    pub(crate) text: String,
    pub(crate) answers: Option<(AnswerKind, Which)>,
    pub(crate) has_files: bool,
}

impl Draft {
    pub(crate) fn name(&self, from: &Address) -> Digest {
        Digest::of(&[from.as_str().as_bytes(), b"\n", self.number.bytes()].concat())
    }

    pub(crate) fn recipients(&self) -> Vec<&Recipient> {
        let mut all = Vec::<&Recipient>::new();
        for one in self.to.iter().chain(&self.cc).chain(&self.bcc) {
            if !all.iter().any(|known| known.address() == one.address()) {
                all.push(one);
            }
        }
        all
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Thread {
    answered: Option<String>,
    references: Vec<String>,
}

impl Thread {
    // https://www.rfc-editor.org/rfc/rfc5322#section-3.6.4
    pub(crate) fn of(fields: &[u8]) -> Self {
        let fields = String::from_utf8_lossy(fields);
        let answered = ids(&fields, "message-id").into_iter().next();
        let mut references = ids(&fields, "references");
        if references.is_empty() {
            references = ids(&fields, "in-reply-to");
            if references.len() != 1 {
                references.clear();
            }
        }
        references.extend(answered.clone());
        if references.len() > REFERENCES_MAX {
            references.drain(1..=references.len() - REFERENCES_MAX);
        }
        Self {
            answered,
            references,
        }
    }
}

fn ids(fields: &str, name: &str) -> Vec<String> {
    let mut value = String::new();
    let mut is_own = false;
    for line in fields.lines() {
        if line.starts_with([' ', '\t']) {
            if is_own {
                value.push_str(line);
            }
            continue;
        }
        let field = line.split_once(':');
        let field = field.filter(|(own, _)| own.trim_end().eq_ignore_ascii_case(name));
        is_own = field.is_some();
        if let Some((_, start)) = field {
            value.push_str(start);
        }
    }
    let pieces = value.split('<').skip(1);
    let ids = pieces.filter_map(|piece| Some(piece.split_once('>')?.0));
    ids.filter(|id| is_id(id)).map(str::to_owned).collect()
}

fn is_id(id: &str) -> bool {
    let (left, right) = id.split_once('@').unwrap_or_default();
    !left.is_empty()
        && !right.is_empty()
        && id.len() + "<>".len() <= ID_MAX
        && id.bytes().all(|byte| byte.is_ascii_graphic())
}

pub(crate) struct Composed {
    file: Arc<File>,
    length: u64,
}

impl Composed {
    pub(crate) fn write(
        dir: &Path,
        from: &Address,
        draft: &Draft,
        thread: &Thread,
    ) -> io::Result<Self> {
        let file = tempfile::tempfile_in(dir)?;
        let mut out = IoWriter::new(&file);
        let name = draft.name(from).to_string();
        let id = format!("{}@{}", &name[..ID_LENGTH], from.domain());
        field(&mut out, "Date", &Date::now());
        field(&mut out, "Message-ID", &MessageId::new(id));
        let own = Written::new_address(None::<&str>, from.as_str());
        field(&mut out, "From", &own);
        for (name, people) in [("To", &draft.to), ("Cc", &draft.cc)] {
            if !people.is_empty() {
                field(&mut out, name, &list(people));
            }
        }
        field(&mut out, "Subject", &Text::new(on_one_line(&draft.subject)));
        if let Some(answered) = &thread.answered {
            field(&mut out, "In-Reply-To", &MessageId::new(answered.as_str()));
        }
        if !thread.references.is_empty() {
            let ids = thread.references.iter().map(String::as_str);
            field(&mut out, "References", &MessageId::new_list(ids));
        }
        field(&mut out, "MIME-Version", &Raw::new("1.0"));
        MimePart::new("text/plain", with_whole_ends(&draft.text)).write_part(&mut out);
        out.finish()?;
        let length = file.metadata()?.len();
        Ok(Self {
            file: Arc::new(file),
            length,
        })
    }

    pub(crate) fn length(&self) -> u64 {
        self.length
    }

    pub(crate) async fn piece(&self, from: u64) -> io::Result<Vec<u8>> {
        let file = self.file.clone();
        let left = usize::try_from(self.length.saturating_sub(from)).unwrap_or(PIECE);
        let read = spawn_blocking(move || {
            let mut piece = vec![0; left.min(PIECE)];
            file.read_exact_at(&mut piece, from)?;
            Ok(piece)
        });
        let piece = read.await.map_err(io::Error::other).flatten()?;
        match piece.is_empty() {
            true => Err(ErrorKind::UnexpectedEof.into()),
            false => Ok(piece),
        }
    }
}

pub(crate) fn hidden(people: &[Recipient]) -> Vec<u8> {
    let mut line = Vec::new();
    if !people.is_empty() {
        field(&mut line, "Bcc", &list(people));
    }
    line
}

fn field(out: &mut impl Writer, name: &str, value: &impl Header) {
    out.write(name.as_bytes());
    out.write(b": ");
    value.write_header(out, name.len() + 2);
}

fn list(people: &[Recipient]) -> Written<'_> {
    let people = people.iter().map(|one| {
        let name = on_one_line(&one.name);
        let name = (!name.trim().is_empty()).then_some(name);
        Written::new_address(name, one.address())
    });
    Written::new_list(people.collect())
}

fn on_one_line(text: &str) -> String {
    let marks = text.chars();
    marks
        .map(|mark| if mark.is_control() { ' ' } else { mark })
        .collect()
}

fn with_whole_ends(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    text.replace('\n', "\r\n")
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    pub(crate) fn person(name: &str, address: &str) -> Recipient {
        Recipient::parse(name.to_owned(), address.to_owned()).unwrap()
    }

    pub(crate) fn composed(text: &[u8]) -> Composed {
        use std::io::Write;

        let mut file = tempfile::tempfile().unwrap();
        file.write_all(text).unwrap();
        Composed {
            file: Arc::new(file),
            length: text.len() as u64,
        }
    }

    pub(crate) async fn whole(letter: &Composed) -> String {
        let mut bytes = Vec::new();
        while (bytes.len() as u64) < letter.length() {
            bytes.extend(letter.piece(bytes.len() as u64).await.unwrap());
        }
        String::from_utf8(bytes).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use mail_parser::MessageParser;

    use super::testing::{person, whole};
    use super::*;

    fn draft() -> Draft {
        Draft {
            number: Token::fresh().unwrap(),
            to: vec![person("Борис, сын", "boris@example.org")],
            cc: Vec::new(),
            bcc: vec![person("", "clara@example.org")],
            subject: "Привет".to_owned(),
            text: "Первая\nвторая\r\n.\rтретья".to_owned(),
            answers: None,
            has_files: false,
        }
    }

    async fn written(draft: &Draft, thread: &Thread) -> String {
        let home = tempfile::tempdir().unwrap();
        let from = Address::parse("anna@example.org").unwrap();
        let letter = Composed::write(home.path(), &from, draft, thread).unwrap();
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
        whole(&letter).await
    }

    #[tokio::test]
    async fn a_letter_is_read_back_as_it_was_written() {
        let draft = draft();
        let text = written(&draft, &Thread::default()).await;
        assert!(text.is_ascii() && !text.contains("clara"));
        assert!(!text.to_ascii_lowercase().contains("bcc"));
        let bare = text.replace("\r\n", "");
        assert!(!bare.contains(['\r', '\n']));
        let read = MessageParser::new().parse(text.as_bytes()).unwrap();
        assert_eq!(read.subject(), Some("Привет"));
        let to = read.to().unwrap().first().unwrap();
        assert_eq!(to.name(), Some("Борис, сын"));
        assert_eq!(to.address(), Some("boris@example.org"));
        let from = read.from().unwrap().first().unwrap();
        assert_eq!(
            (from.name(), from.address()),
            (None, Some("anna@example.org"))
        );
        let body = read.body_text(0).unwrap();
        assert_eq!(body.trim_end(), "Первая\r\nвторая\r\n.\r\nтретья");
        let id = read.message_id().unwrap();
        assert!(id.len() == ID_LENGTH + "@example.org".len() && id.ends_with("@example.org"));
        assert!(read.date().is_some());
    }

    #[tokio::test]
    async fn nothing_that_is_typed_begins_a_field_of_its_own() {
        let evil = "a\r\nBcc: x@evil.example\r\n\r\nb\0\u{85}";
        let draft = Draft {
            to: vec![person(evil, "boris@example.org")],
            subject: evil.to_owned(),
            text: "only this".to_owned(),
            ..draft()
        };
        let text = written(&draft, &Thread::default()).await;
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(!head.contains("\r\nBcc") && !head.contains('\0'));
        assert_eq!(body.trim_end(), "only this");
        let copy = hidden(&draft.to);
        let copy = String::from_utf8(copy).unwrap();
        assert!(copy.starts_with("Bcc: ") && copy.ends_with("\r\n"));
        assert!(
            copy[..copy.len() - 2]
                .lines()
                .skip(1)
                .all(|line| line.starts_with(' '))
        );
        assert!(hidden(&[]).is_empty());
    }

    #[test]
    fn everyone_is_named_to_the_server_once() {
        let draft = Draft {
            cc: vec![
                person("Boris", "boris@EXAMPLE.org"),
                person("", "Boris@example.org"),
            ],
            ..draft()
        };
        let all: Vec<_> = draft.recipients().iter().map(|one| one.address()).collect();
        assert_eq!(
            all,
            [
                "boris@example.org",
                "Boris@example.org",
                "clara@example.org"
            ]
        );
    }

    fn thread(answered: Option<&str>, references: &[&str]) -> Thread {
        Thread {
            answered: answered.map(str::to_owned),
            references: references.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    #[test]
    fn an_answer_goes_on_with_the_thread_of_its_letter() {
        let long = format!("Message-ID: <{}@a>\r\n", "a".repeat(ID_MAX));
        for (fields, wanted) in [
            (
                "Message-ID: <3@a>\r\nReferences: <1@a>\r\n\t<2@a>\r\nIn-Reply-To: <2@a>\r\n\r\n",
                thread(Some("3@a"), &["1@a", "2@a", "3@a"]),
            ),
            (
                "MESSAGE-ID:<3@a>\r\nIn-Reply-To: <2@a>\r\n\r\n",
                thread(Some("3@a"), &["2@a", "3@a"]),
            ),
            (
                "Message-ID: <3@a>\r\nIn-Reply-To: <1@a> <2@a>\r\n\r\n",
                thread(Some("3@a"), &["3@a"]),
            ),
            ("References: <1@a>\r\n\r\n", thread(None, &["1@a"])),
            (
                "Message-ID: <a b@c> <@a> <a> <\u{44f}@a> <2@a>\r\nReferences: <1@a\r\n",
                thread(Some("2@a"), &["2@a"]),
            ),
            (long.as_str(), Thread::default()),
            ("", Thread::default()),
        ] {
            assert_eq!(Thread::of(fields.as_bytes()), wanted, "{fields}");
        }
    }

    #[tokio::test]
    async fn a_long_thread_keeps_its_first_letter_and_the_last_ones() {
        let all: Vec<_> = (1..=200).map(|number| format!("<{number}@a>")).collect();
        let fields = format!(
            "Message-ID: <201@a>\r\nReferences: {}\r\n\r\n",
            all.join("\r\n ")
        );
        let thread = Thread::of(fields.as_bytes());
        assert_eq!(thread.references.len(), REFERENCES_MAX);
        assert_eq!(thread.references[..2], ["1@a", "153@a"]);
        assert_eq!(thread.references[REFERENCES_MAX - 1], "201@a");
        let text = written(&draft(), &thread).await;
        let read = MessageParser::new().parse(text.as_bytes()).unwrap();
        let references = read.references().as_text_list().unwrap();
        assert_eq!(references.len(), REFERENCES_MAX);
        assert_eq!(read.in_reply_to().as_text(), Some("201@a"));
    }
}
