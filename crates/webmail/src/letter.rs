use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mail_builder::headers::Header;
use mail_builder::headers::address::Address as Written;
use mail_builder::headers::content_type::ContentType;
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
use crate::uploads::Kept;

pub(crate) const PIECE: usize = 64 * 1024;
pub(crate) const FILES_BYTES_MAX: u64 = 35_000_000;
const LINE_BYTES: usize = 57;
const PACKED_AT_ONCE: usize = LINE_BYTES * 1024;
const TYPE_MAX: usize = 127;
const DEFAULT_CHARSET: &str = "us-ascii";
const ANY_BYTES: &str = "application/octet-stream";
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
    pub(crate) uploads: Vec<Digest>,
    pub(crate) parts: Vec<String>,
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
        files: &[Attached],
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
        let text = MimePart::new("text/plain", with_whole_ends(&draft.text));
        if files.is_empty() {
            text.write_part(&mut out);
        } else {
            mix(&mut out, text, files)?;
        }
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

pub(crate) struct Attached {
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) charset: Option<String>,
    pub(crate) size: u64,
    pub(crate) kept: Arc<Kept>,
}

impl Attached {
    fn write(&self, out: &mut impl Writer) -> io::Result<()> {
        let name = ContentType::new("attachment").attribute("filename", self.name.as_str());
        let mut kind = ContentType::new(self.kind.as_str());
        if let Some(charset) = &self.charset {
            kind = kind.attribute("charset", charset.as_str());
        }
        field(out, "Content-Type", &kind);
        field(out, "Content-Disposition", &name);
        out.write(b"Content-Transfer-Encoding: base64\r\n\r\n");
        let mut bytes = vec![0; PACKED_AT_ONCE];
        let mut lines = String::with_capacity(PACKED_AT_ONCE * 3 / 2);
        let mut at = 0;
        while at < self.size {
            let left = usize::try_from(self.size - at).unwrap_or(PACKED_AT_ONCE);
            let bytes = &mut bytes[..left.min(PACKED_AT_ONCE)];
            self.kept.read(bytes, at)?;
            at += bytes.len() as u64;
            lines.clear();
            for line in bytes.chunks(LINE_BYTES) {
                STANDARD.encode_string(line, &mut lines);
                lines.push_str("\r\n");
            }
            out.write(lines.as_bytes());
        }
        Ok(())
    }
}

// https://www.rfc-editor.org/rfc/rfc2045#section-5.1
pub(crate) fn file_type(kind: &str) -> String {
    let is_mark = |mark: u8| mark.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?=".contains(&mark);
    let is_token = |word: &str| (1..=TYPE_MAX).contains(&word.len()) && word.bytes().all(is_mark);
    let kind = kind.to_ascii_lowercase();
    let is_plain = kind.split_once('/').is_some_and(|(main, sub)| {
        is_token(main) && is_token(sub) && !["message", "multipart"].contains(&main)
    });
    if is_plain { kind } else { ANY_BYTES.to_owned() }
}

pub(crate) fn charset_of(kind: &str, charset: &str) -> Option<String> {
    let is_mark = |mark: u8| mark.is_ascii_alphanumeric() || b"-_".contains(&mark);
    let is_token = (1..=TYPE_MAX).contains(&charset.len()) && charset.bytes().all(is_mark);
    let is_told = is_token && !charset.eq_ignore_ascii_case(DEFAULT_CHARSET);
    (is_told && kind.starts_with("text/")).then(|| charset.to_ascii_lowercase())
}

fn mix(out: &mut impl Writer, text: MimePart<'_>, files: &[Attached]) -> io::Result<()> {
    let boundary = format!("=_{}", *Token::<16>::fresh()?.text());
    let kind = ContentType::new("multipart/mixed").attribute("boundary", boundary.as_str());
    field(out, "Content-Type", &kind);
    out.write(format!("\r\n--{boundary}\r\n").as_bytes());
    text.write_part(out);
    for file in files {
        out.write(format!("\r\n--{boundary}\r\n").as_bytes());
        file.write(out)?;
    }
    out.write(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok(())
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
            uploads: Vec::new(),
            parts: Vec::new(),
        }
    }

    async fn written(draft: &Draft, thread: &Thread) -> String {
        written_with(draft, thread, &[]).await
    }

    async fn written_with(draft: &Draft, thread: &Thread, files: &[Attached]) -> String {
        let home = tempfile::tempdir().unwrap();
        let from = Address::parse("anna@example.org").unwrap();
        let letter = Composed::write(home.path(), &from, draft, thread, files).unwrap();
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

    fn file(name: &str, kind: &str, bytes: &[u8]) -> Attached {
        let kept = Kept::from(tempfile::tempfile().unwrap());
        kept.write(bytes, 0).unwrap();
        Attached {
            name: name.to_owned(),
            kind: file_type(kind),
            charset: None,
            size: bytes.len() as u64,
            kept: Arc::new(kept),
        }
    }

    #[tokio::test]
    async fn files_are_read_back_as_they_were_attached() {
        let bytes = |length: usize| (0..length).map(|at| (at % 251) as u8).collect::<Vec<_>>();
        let long = format!("{}.pdf", "Отчёт за год ".repeat(12).trim_end());
        let sent = [
            ("empty.txt", "text/plain", bytes(0)),
            ("a \"b\".bin", "application/x-a", bytes(1)),
            (long.as_str(), "application/pdf", bytes(PACKED_AT_ONCE)),
            ("letter.eml", "message/rfc822", bytes(PACKED_AT_ONCE + 58)),
        ];
        let files = sent
            .iter()
            .map(|(name, kind, bytes)| file(name, kind, bytes));
        let files: Vec<_> = files.collect();
        let draft = Draft {
            text: "words\r\n--=_".to_owned(),
            ..draft()
        };
        let text = written_with(&draft, &Thread::default(), &files).await;
        assert!(text.is_ascii() && text.lines().all(|line| line.len() <= 78));
        let read = MessageParser::new().parse(text.as_bytes()).unwrap();
        let words = read.body_text(0).unwrap();
        assert_eq!(words.trim_end(), "words\r\n--=_");
        assert_eq!(read.attachments().len(), sent.len());
        for (part, (name, kind, bytes)) in read.attachments().zip(&sent) {
            assert_eq!(part.attachment_name(), Some(*name));
            assert!(*part.decoded() == bytes[..], "{name}");
            let own = part.content_type().unwrap();
            let own = format!("{}/{}", own.ctype(), own.subtype().unwrap());
            assert_eq!(own, file_type(kind));
        }
    }

    #[test]
    fn a_type_is_two_plain_words_or_any_bytes() {
        for kind in ["image/PNG", "application/vnd.a+b"] {
            assert_eq!(file_type(kind), kind.to_ascii_lowercase());
        }
        let long = format!("a/{}", "b".repeat(TYPE_MAX + 1));
        for kind in [
            "",
            "text",
            "text/",
            "/plain",
            "a/b/c",
            "text/plain; charset=utf-8",
            "text/plain\r\nBcc: x",
            "text/\u{44f}",
            "message/rfc822",
            "Multipart/Mixed",
            long.as_str(),
        ] {
            assert_eq!(file_type(kind), ANY_BYTES, "{kind}");
        }
    }

    #[test]
    fn a_charset_is_one_plain_word_of_a_text() {
        let known = Some("windows-1251".to_owned());
        assert_eq!(charset_of("text/plain", "Windows-1251"), known);
        assert!(charset_of("text/csv", "shift_jis").is_some());
        let long = "a".repeat(TYPE_MAX + 1);
        for (kind, charset) in [
            ("image/png", "utf-8"),
            ("text/plain", ""),
            ("text/plain", "US-ASCII"),
            ("text/plain", "utf-8\r\nBcc: x"),
            ("text/plain", "utf-8\"; name=\"a"),
            ("text/plain", "utf-8''a"),
            ("text/plain", "\u{44f}"),
            ("text/plain", long.as_str()),
        ] {
            assert_eq!(charset_of(kind, charset), None, "{kind} {charset}");
        }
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
        let references = read.references().unwrap();
        assert_eq!(references.len(), REFERENCES_MAX);
        assert_eq!(read.in_reply_to().unwrap().first(), Some("201@a"));
    }
}
