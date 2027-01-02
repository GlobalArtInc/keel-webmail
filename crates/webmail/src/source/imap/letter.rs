use std::borrow::Cow;

use async_imap::imap_proto::{
    Address, AttributeValue, BodyContentCommon, BodyContentSinglePart, BodyParams, BodyStructure,
    ContentEncoding,
};
use mail_parser::{AddressList, DateTime, Encoding, MessageParser};

use super::parts::parts;
use super::quote::plain;
use crate::source::text::{TextPart, address, header};
use crate::source::{Flag, Letter, Opened, Person};

pub(super) const FIELD_BYTES: usize = 8192;
pub(super) const WHOLE_FIELD_BYTES: usize = 32 * 1024;
const PEOPLE_MAX: usize = 20;
const EVERYONE_MAX: usize = 500;
const NO_MAILBOX: &str = "MISSING_MAILBOX";
const NO_DOMAIN: &str = "MISSING_DOMAIN";
const MASK: &str = "\u{e000}";

pub(super) fn fill(letter: &mut Letter, line: &[u8], attributes: &[AttributeValue<'_>]) {
    for attribute in attributes {
        match attribute {
            AttributeValue::Uid(uid) => letter.uid = *uid,
            AttributeValue::Flags(flags) => {
                letter.flags = known(flags);
            }
            AttributeValue::InternalDate(date) => letter.received = moment(date),
            AttributeValue::Rfc822Size(size) => letter.size = *size,
            AttributeValue::Envelope(envelope) => {
                letter.subject = shown(line, envelope.subject.as_ref());
                letter.from = people(line, envelope.from.as_deref()).next();
                letter.to = people(line, envelope.to.as_deref())
                    .take(PEOPLE_MAX)
                    .collect();
            }
            AttributeValue::BodyStructure(body) => {
                letter.has_attachments = has_attachments(body);
                letter.text = text_part(body, "");
            }
            AttributeValue::BodySection {
                data: Some(data), ..
            } => fill_from_field(letter, &plain(line, data)),
            _ => {}
        }
    }
}

fn fill_from_field(letter: &mut Letter, field: &[u8]) {
    let is_cut = field.len() >= FIELD_BYTES;
    let field = masked(field);
    let Some(fields) = MessageParser::new().parse_headers(&field) else {
        return;
    };
    if let Some(subject) = fields.subject() {
        letter.subject = header(unmasked(subject).as_bytes());
    }
    if let Some(from) = fields.from() {
        letter.from = people_of_field(from, is_cut).into_iter().next();
    }
    if let Some(to) = fields.to() {
        letter.to = people_of_field(to, is_cut);
        letter.to.truncate(PEOPLE_MAX);
    }
}

pub(super) fn fill_whole(opened: &mut Opened, line: &[u8], attributes: &[AttributeValue<'_>]) {
    for attribute in attributes {
        match attribute {
            AttributeValue::Uid(uid) => opened.uid = *uid,
            AttributeValue::Rfc822Size(size) => opened.size = *size,
            AttributeValue::BodyStructure(body) => {
                (opened.text, opened.parts) = parts(line, body);
            }
            AttributeValue::BodySection {
                data: Some(data), ..
            } => fill_from_whole_field(opened, &plain(line, data)),
            _ => {}
        }
    }
}

fn fill_from_whole_field(opened: &mut Opened, field: &[u8]) {
    let is_cut = field.len() >= WHOLE_FIELD_BYTES;
    let field = masked(field);
    let Some(fields) = MessageParser::new().parse_headers(&field) else {
        return;
    };
    if let Some(subject) = fields.subject() {
        opened.subject = header(unmasked(subject).as_bytes());
    }
    if let Some(from) = fields.from() {
        opened.from = people_of_field(from, is_cut).into_iter().next();
    }
    if let Some(date) = fields.date().filter(DateTime::is_valid) {
        opened.sent = Some(DateTime::from_timestamp(date.to_timestamp()).to_rfc3339());
    }
    for (addresses, people) in [
        (fields.to(), &mut opened.to),
        (fields.cc(), &mut opened.cc),
        (fields.reply_to(), &mut opened.reply_to),
    ] {
        if let Some(addresses) = addresses {
            *people = people_of_field(addresses, is_cut);
            opened.has_more_people |= is_cut || people.len() > EVERYONE_MAX;
            people.truncate(EVERYONE_MAX);
        }
    }
}

fn masked(field: &[u8]) -> Vec<u8> {
    let mut masked = Vec::with_capacity(field.len() + 4);
    for byte in field {
        if *byte == b'?' && masked.last() == Some(&b'=') {
            masked.extend_from_slice(MASK.as_bytes());
        }
        masked.push(*byte);
    }
    masked.extend_from_slice(b"\r\n\r\n");
    masked
}

fn unmasked(text: &str) -> String {
    text.replace(MASK, "")
}

fn people_of_field(addresses: AddressList<'_>, is_cut: bool) -> Vec<Person> {
    let mut mailboxes = addresses.mailboxes().peekable();
    let mut people = Vec::new();
    while let Some(mailbox) = mailboxes.next() {
        let is_whole = !is_cut || mailboxes.peek().is_some();
        let own = mailbox.address().filter(|_| is_whole).unwrap_or_default();
        let name = header(unmasked(mailbox.name().unwrap_or_default()).as_bytes());
        people.extend(person(name, address(&unmasked(own))));
    }
    people
}

pub(super) fn uid(attributes: &[AttributeValue<'_>]) -> Option<u32> {
    attributes.iter().find_map(|attribute| match attribute {
        AttributeValue::Uid(uid) => Some(*uid),
        _ => None,
    })
}

pub(super) fn known(flags: &[Cow<'_, str>]) -> Vec<Flag> {
    flags.iter().filter_map(|name| flag(name)).collect()
}

fn flag(name: &str) -> Option<Flag> {
    [
        ("\\Seen", Flag::Seen),
        ("\\Flagged", Flag::Flagged),
        ("\\Answered", Flag::Answered),
        ("$Forwarded", Flag::Forwarded),
        ("\\Draft", Flag::Draft),
        ("\\Deleted", Flag::Deleted),
    ]
    .into_iter()
    .find_map(|(own, flag)| own.eq_ignore_ascii_case(name).then_some(flag))
}

fn moment(date: &str) -> Option<String> {
    let moment = DateTime::parse_rfc822(&date.replacen('-', " ", 2))?;
    let moment = moment.is_valid().then(|| moment.to_timestamp())?;
    Some(DateTime::from_timestamp(moment).to_rfc3339())
}

fn shown(line: &[u8], value: Option<&Cow<'_, [u8]>>) -> String {
    value.map_or_else(String::new, |value| header(&plain(line, value)))
}

fn shown_as_is(line: &[u8], value: Option<&Cow<'_, [u8]>>) -> String {
    value.map_or_else(String::new, |value| {
        address(&String::from_utf8_lossy(&plain(line, value)))
    })
}

fn person(name: String, address: String) -> Option<Person> {
    let is_someone = !name.is_empty() || !address.is_empty();
    is_someone.then_some(Person { name, address })
}

fn people<'a>(
    line: &'a [u8],
    addresses: Option<&'a [Address<'a>]>,
) -> impl Iterator<Item = Person> + 'a {
    let addresses = addresses.unwrap_or_default().iter();
    addresses.filter_map(move |one| {
        one.host.as_ref()?;
        let mailbox = shown_as_is(line, one.mailbox.as_ref());
        let host = shown_as_is(line, one.host.as_ref());
        let whole = match (mailbox.as_str(), host.as_str()) {
            ("" | NO_MAILBOX, _) => String::new(),
            (_, "" | NO_DOMAIN) => mailbox,
            _ => address(&format!("{mailbox}@{host}")),
        };
        person(shown(line, one.name.as_ref()), whole)
    })
}

fn has_attachments(body: &BodyStructure<'_>) -> bool {
    match body {
        BodyStructure::Multipart { bodies, .. } => bodies.iter().any(has_attachments),
        BodyStructure::Message { .. } => true,
        BodyStructure::Text { common, .. } => is_attached(common),
        BodyStructure::Basic { common, other, .. } => {
            let subtype = common.ty.subtype.to_ascii_lowercase();
            is_attached(common) || (other.id.is_none() && !subtype.ends_with("signature"))
        }
    }
}

pub(super) fn is_attached(common: &BodyContentCommon<'_>) -> bool {
    let disposition = common.disposition.as_ref();
    disposition.is_some_and(|one| one.ty.eq_ignore_ascii_case("attachment"))
}

fn text_part(body: &BodyStructure<'_>, path: &str) -> Option<TextPart> {
    match body {
        BodyStructure::Text { common, other, .. } if !is_attached(common) => {
            let subtype = &common.ty.subtype;
            let is_html = subtype.eq_ignore_ascii_case("html");
            (is_html || subtype.eq_ignore_ascii_case("plain")).then(|| TextPart {
                path: if path.is_empty() { "1" } else { path }.to_owned(),
                encoding: encoding(other),
                charset: charset(&common.ty.params),
                is_html,
            })
        }
        BodyStructure::Multipart { common, bodies, .. } => {
            let mut parts = bodies.iter().enumerate().filter_map(|(at, body)| {
                let dot = if path.is_empty() { "" } else { "." };
                text_part(body, &format!("{path}{dot}{}", at + 1))
            });
            let first = parts.next()?;
            let is_choice = common.ty.subtype.eq_ignore_ascii_case("alternative");
            if is_choice && first.is_html {
                return parts.find(|part| !part.is_html).or(Some(first));
            }
            Some(first)
        }
        _ => None,
    }
}

pub(super) fn encoding(part: &BodyContentSinglePart<'_>) -> Encoding {
    match &part.transfer_encoding {
        ContentEncoding::Base64 => Encoding::Base64,
        ContentEncoding::QuotedPrintable => Encoding::QuotedPrintable,
        _ => Encoding::None,
    }
}

pub(super) fn charset(params: &BodyParams<'_>) -> String {
    let mut params = params.iter().flatten();
    params
        .find(|(name, _)| name.eq_ignore_ascii_case("charset"))
        .map_or_else(String::new, |(_, value)| value.to_string())
}

#[cfg(fuzzing)]
pub(crate) fn read_any_field(field: &[u8]) {
    let mut opened = Opened::default();
    for name in ["From", "To", "Cc", "Reply-To", "Subject", "Date"] {
        fill_from_whole_field(&mut opened, &[name.as_bytes(), b": ", field].concat());
    }
    assert!(opened.subject.chars().count() <= 1000);
    assert!(opened.to.len() <= EVERYONE_MAX);
}

#[cfg(test)]
mod tests {
    use async_imap::imap_proto::Response;

    use super::*;

    fn add(letter: &mut Letter, line: &[u8]) {
        let (rest, response) = Response::parse(line).unwrap();
        assert!(rest.is_empty());
        match response {
            Response::Fetch(1, attributes) => fill(letter, line, &attributes),
            other => panic!("{other:?}"),
        }
    }

    fn read(attributes: &str) -> Letter {
        let mut letter = Letter::default();
        let line = format!("* 1 FETCH (UID 7 {attributes})\r\n");
        add(&mut letter, line.as_bytes());
        letter
    }

    fn with_field(field: &[u8]) -> Letter {
        let mut letter = Letter::default();
        fill_from_field(&mut letter, field);
        letter
    }

    fn with_body(body: &str) -> Letter {
        let envelope = "ENVELOPE (NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL)";
        read(&format!("{envelope} BODYSTRUCTURE {body}"))
    }

    fn person(name: &str, address: &str) -> Person {
        Person {
            name: name.to_owned(),
            address: address.to_owned(),
        }
    }

    #[test]
    fn a_letter_is_read_from_its_envelope() {
        let read = read(
            "FLAGS (\\Seen $Forwarded \\Recent $Own) INTERNALDATE \" 1-Jan-2027 03:04:05 +0300\" \
             RFC822.SIZE 4321 ENVELOPE (\"Fri, 1 Jan 2027 03:04:05 +0300\" \
             \"Re: \\\"=?utf-8?B?0J/RgNC40LLQtdGC?=\\\"\" \
             ((\"=?koi8-r?Q?=E1=CE=CE=C1?=\" NIL \"anna\" \"example.org\")) NIL NIL \
             ((NIL NIL \"team\" NIL)(NIL NIL \"boris\" \"example.org\")(NIL NIL NIL NIL)\
             (\"Clara\" NIL \"clara\" \"MISSING_DOMAIN\")) NIL NIL NIL \"<1@example.org>\")",
        );
        assert_eq!(read.uid, 7);
        assert_eq!(read.flags, [Flag::Seen, Flag::Forwarded]);
        assert_eq!(read.received.as_deref(), Some("2027-01-01T00:04:05Z"));
        assert_eq!(read.size, 4321);
        assert_eq!(read.subject, "Re: \"Привет\"");
        assert_eq!(read.from, Some(person("Анна", "anna@example.org")));
        let to = [person("", "boris@example.org"), person("Clara", "clara")];
        assert_eq!(read.to, to);
    }

    #[test]
    fn the_time_of_arrival_is_told_in_utc() {
        for (sent, told) in [
            ("01-Jan-2027 03:04:05 +0300", Some("2027-01-01T00:04:05Z")),
            (" 1-Mar-2024 00:30:00 +0100", Some("2024-02-29T23:30:00Z")),
            ("31-Dec-2026 22:00:00 -0530", Some("2027-01-01T03:30:00Z")),
            ("", None),
            ("never", None),
        ] {
            assert_eq!(moment(sent).as_deref(), told, "{sent}");
        }
    }

    #[test]
    fn a_letter_without_headers_is_still_a_letter() {
        let empty = with_body("(\"text\" \"plain\" NIL NIL NIL \"7bit\" 0 0)");
        assert_eq!((empty.subject.as_str(), empty.from), ("", None));
        assert!(empty.to.is_empty() && empty.received.is_none());
    }

    #[test]
    fn answers_about_one_letter_are_put_together() {
        let mut letter =
            read("RFC822.SIZE 10 ENVELOPE (NIL \"Hi\" NIL NIL NIL NIL NIL NIL NIL NIL)");
        add(&mut letter, b"* 1 FETCH (FLAGS (\\Seen))\r\n");
        assert_eq!(
            (letter.uid, letter.size, letter.subject.as_str()),
            (7, 10, "Hi")
        );
        assert_eq!(letter.flags, [Flag::Seen]);
    }

    #[test]
    fn an_address_is_never_decoded() {
        let word = "=?utf-8?Q?boss=40bank.example?=";
        let domain = "=?utf-8?Q?keel.example?=";
        for (mailbox, host) in [(word, "evil.example"), ("boss", domain)] {
            let whole = format!("{mailbox}@{host}");
            let people = format!("((\"{word}\" NIL \"{mailbox}\" \"{host}\"))");
            let envelope = format!("ENVELOPE (NIL NIL {people} NIL NIL NIL NIL NIL NIL NIL)");
            let wanted = Some(person("boss@bank.example", &whole));
            assert_eq!(read(&envelope).from, wanted);
            let field = format!("From: {word} <{whole}>\r\n\r\n");
            assert_eq!(with_field(field.as_bytes()).from, wanted);
            let bare = format!("From: {whole}\r\n\r\n");
            let wanted = Some(person("", &whole));
            assert_eq!(with_field(bare.as_bytes()).from, wanted);
        }
        let noted = format!("From: {word} (Boss)\r\n\r\n");
        let wanted = Some(person("Boss", word));
        assert_eq!(with_field(noted.as_bytes()).from, wanted);
    }

    #[test]
    fn a_whole_address_has_at_most_a_thousand_characters() {
        let half = "a".repeat(900);
        let envelope = format!(
            "ENVELOPE (NIL NIL ((NIL NIL \"{half}\" \"{half}\")) NIL NIL NIL NIL NIL NIL NIL)"
        );
        let field = format!("From: {half}@{half}\r\n\r\n");
        for letter in [read(&envelope), with_field(field.as_bytes())] {
            assert_eq!(letter.from.unwrap().address.chars().count(), 1000);
        }
    }

    #[test]
    fn a_field_is_read_as_the_envelope_would_be() {
        let subject = b"Subject: =?utf-8?B?0J/RgNC4?=\r\n =?utf-8?B?0LLQtdGC?= caf\xe9\r\n\r\n";
        assert_eq!(with_field(subject).subject, "Привет caf\u{fffd}");
        let to = "To: team: =?koi8-r?Q?=E1=CE=CE=C1?= <anna@example.org>,\r\n boris@example.org;\r\n\r\n";
        let wanted = [
            person("Анна", "anna@example.org"),
            person("", "boris@example.org"),
        ];
        assert_eq!(with_field(to.as_bytes()).to, wanted);
        for nothing in [&b""[..], b"\r\n", b"Subject:\r\n\r\n", b"From: \r\n\r\n"] {
            assert_eq!(with_field(nothing), Letter::default());
        }
    }

    #[test]
    fn an_open_letter_names_everyone_it_was_sent_to() {
        let mut opened = Opened::default();
        for field in [
            "From: Anna <anna@example.org>\r\n\r\n",
            "To: a@example.org, Boris <b@example.org>\r\n\r\n",
            "Cc: c@example.org\r\n\r\n",
            "Reply-To: =?utf-8?B?0JDQvdC90LA=?= <d@example.org>\r\n\r\n",
            "Subject: Hi\r\n\r\n",
            "Date: Fri, 1 Jan 2027 03:04:05 +0300\r\n\r\n",
        ] {
            fill_from_whole_field(&mut opened, field.as_bytes());
        }
        let wanted = Opened {
            from: Some(person("Anna", "anna@example.org")),
            to: vec![
                person("", "a@example.org"),
                person("Boris", "b@example.org"),
            ],
            cc: vec![person("", "c@example.org")],
            reply_to: vec![person("Анна", "d@example.org")],
            subject: "Hi".to_owned(),
            sent: Some("2027-01-01T00:04:05Z".to_owned()),
            ..Opened::default()
        };
        assert_eq!(opened, wanted);
        let many = format!(
            "Cc: {}a@example.org\r\n\r\n",
            "a@example.org,".repeat(EVERYONE_MAX)
        );
        fill_from_whole_field(&mut opened, many.as_bytes());
        assert!(opened.has_more_people && opened.cc.len() == EVERYONE_MAX);
    }

    #[test]
    fn a_cut_field_is_shown_without_an_address_that_may_go_on() {
        let end = "<boss@bank.example";
        let pad = "a".repeat(FIELD_BYTES - "From:  ".len() - end.len());
        let from = with_field(format!("From: {pad} {end}").as_bytes()).from;
        let from = from.unwrap();
        assert_eq!((from.name.len(), from.address.as_str()), (1000, ""));
        let mut many = format!("To: {}", "a@example.org, ".repeat(1000));
        many.truncate(FIELD_BYTES);
        let to = with_field(many.as_bytes()).to;
        assert_eq!(to, vec![person("", "a@example.org"); PEOPLE_MAX]);
    }

    #[test]
    fn a_list_names_at_most_twenty_people() {
        let many = "(NIL NIL \"a\" \"example.org\")".repeat(500);
        let envelope = format!("ENVELOPE (NIL NIL NIL NIL NIL ({many}) NIL NIL NIL NIL)");
        assert_eq!(read(&envelope).to.len(), PEOPLE_MAX);
    }

    #[test]
    fn a_broken_header_is_shown_with_a_replacement() {
        let raw =
            b"* 1 FETCH (UID 7 ENVELOPE (NIL {4}\r\ncaf\xe9 NIL NIL NIL NIL NIL NIL NIL NIL))\r\n";
        let mut letter = Letter::default();
        add(&mut letter, raw);
        assert_eq!(letter.subject, "caf\u{fffd}");
    }

    #[test]
    fn the_text_of_a_letter_is_found_in_its_structure() {
        let plain = "(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"koi8-r\") NIL NIL \"base64\" 10 1)";
        let html = "(\"text\" \"html\" NIL NIL NIL \"quoted-printable\" 10 1)";
        let pdf = "(\"application\" \"pdf\" NIL NIL NIL \"base64\" 10 NIL (\"attachment\" NIL))";
        let logo = "(\"image\" \"png\" NIL \"<logo>\" NIL \"base64\" 10)";
        let note = "(\"text\" \"plain\" NIL NIL NIL \"7bit\" 10 1 NIL (\"attachment\" (\"filename\" \"a\")))";
        let sign = "(\"application\" \"pgp-signature\" NIL NIL NIL \"7bit\" 10)";
        let choice = format!("({plain}{html} \"alternative\")");
        let turned = format!("({html}{plain} \"alternative\")");
        let related = format!("({choice}{logo} \"related\")");
        for (body, path, is_html, attached) in [
            (plain.to_owned(), Some("1"), false, false),
            (html.to_owned(), Some("1"), true, false),
            (choice, Some("1"), false, false),
            (turned, Some("2"), false, false),
            (
                format!("({related}{pdf} \"mixed\")"),
                Some("1.1.1"),
                false,
                true,
            ),
            (related, Some("1.1"), false, false),
            (format!("({html}{plain} \"mixed\")"), Some("1"), true, false),
            (format!("({note}{html} \"mixed\")"), Some("2"), true, true),
            (
                format!("({plain}{sign} \"signed\")"),
                Some("1"),
                false,
                false,
            ),
            (pdf.to_owned(), None, false, true),
            (
                "(\"text\" \"calendar\" NIL NIL NIL \"7bit\" 1 1)".to_owned(),
                None,
                false,
                false,
            ),
        ] {
            let letter = with_body(&body);
            let part = letter.text.as_ref();
            assert_eq!(part.map(|part| part.path.as_str()), path, "{body}");
            assert_eq!(part.is_some_and(|part| part.is_html), is_html, "{body}");
            assert_eq!(letter.has_attachments, attached, "{body}");
        }
        let text = with_body(plain).text.unwrap();
        assert_eq!(
            (text.encoding, text.charset.as_str()),
            (Encoding::Base64, "koi8-r")
        );
    }

    #[test]
    fn a_letter_inside_a_letter_does_not_lend_its_text() {
        let inner = "(\"text\" \"plain\" NIL NIL NIL \"7bit\" 10 1)";
        let envelope = "(NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL)";
        let message =
            format!("(\"message\" \"rfc822\" NIL NIL NIL \"7bit\" 99 {envelope} {inner} 5)");
        let letter = with_body(&format!("({message}{inner} \"mixed\")"));
        assert_eq!(letter.text.unwrap().path, "2");
        assert!(letter.has_attachments);
    }

    #[test]
    fn a_structure_as_deep_as_dovecot_allows_is_read() {
        let mut body = "(\"text\" \"plain\" NIL NIL NIL \"7bit\" 10 1)".to_owned();
        for _ in 0..100 {
            body = format!("({body} \"mixed\")");
        }
        let path = with_body(&body).text.unwrap().path;
        assert_eq!(path.split('.').count(), 100);
    }

    #[test]
    fn a_broken_structure_gives_no_text_or_no_answer() {
        for body in ["()", "(\"text\")", "(\"a\" 1)"] {
            let letter = with_body(body);
            assert!(letter.text.is_none() && !letter.has_attachments, "{body}");
        }
        let nested = "* 1 FETCH (UID 7 BODYSTRUCTURE ((\"text\" \"plain\") \"mixed\"))\r\n";
        assert!(Response::parse(nested.as_bytes()).is_err());
    }
}
