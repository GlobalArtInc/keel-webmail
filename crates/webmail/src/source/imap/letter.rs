use std::borrow::Cow;

use async_imap::imap_proto::{
    Address, AttributeValue, BodyContentCommon, BodyContentSinglePart, BodyParams, BodyStructure,
    ContentEncoding,
};
use mail_parser::{DateTime, Encoding};

use super::quote::plain;
use crate::source::text::{TextPart, header};
use crate::source::{Flag, Letter, Person};

const PEOPLE_MAX: usize = 20;
const NO_MAILBOX: &str = "MISSING_MAILBOX";
const NO_DOMAIN: &str = "MISSING_DOMAIN";

pub(super) fn letter(line: &[u8], attributes: &[AttributeValue<'_>]) -> Option<Letter> {
    let mut letter = Letter {
        uid: uid(attributes)?,
        flags: Vec::new(),
        received: None,
        from: None,
        to: Vec::new(),
        subject: String::new(),
        has_attachments: false,
        size: 0,
        start: String::new(),
        text: None,
    };
    let mut is_whole = false;
    for attribute in attributes {
        match attribute {
            AttributeValue::Flags(flags) => {
                letter.flags = flags.iter().filter_map(|name| flag(name)).collect();
            }
            AttributeValue::InternalDate(date) => letter.received = moment(date),
            AttributeValue::Rfc822Size(size) => letter.size = *size,
            AttributeValue::Envelope(envelope) => {
                is_whole = true;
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
            _ => {}
        }
    }
    is_whole.then_some(letter)
}

pub(super) fn uid(attributes: &[AttributeValue<'_>]) -> Option<u32> {
    attributes.iter().find_map(|attribute| match attribute {
        AttributeValue::Uid(uid) => Some(*uid),
        _ => None,
    })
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

fn people<'a>(
    line: &'a [u8],
    addresses: Option<&'a [Address<'a>]>,
) -> impl Iterator<Item = Person> + 'a {
    let addresses = addresses.unwrap_or_default().iter();
    addresses.filter_map(move |address| {
        address.host.as_ref()?;
        let mailbox = shown(line, address.mailbox.as_ref());
        let host = shown(line, address.host.as_ref());
        let name = shown(line, address.name.as_ref());
        let address = match (mailbox.as_str(), host.as_str()) {
            ("" | NO_MAILBOX, _) => String::new(),
            (_, "" | NO_DOMAIN) => mailbox,
            _ => format!("{mailbox}@{host}"),
        };
        let is_someone = !name.is_empty() || !address.is_empty();
        is_someone.then_some(Person { name, address })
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

fn is_attached(common: &BodyContentCommon<'_>) -> bool {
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

fn encoding(part: &BodyContentSinglePart<'_>) -> Encoding {
    match &part.transfer_encoding {
        ContentEncoding::Base64 => Encoding::Base64,
        ContentEncoding::QuotedPrintable => Encoding::QuotedPrintable,
        _ => Encoding::None,
    }
}

fn charset(params: &BodyParams<'_>) -> String {
    let mut params = params.iter().flatten();
    params
        .find(|(name, _)| name.eq_ignore_ascii_case("charset"))
        .map_or_else(String::new, |(_, value)| value.to_string())
}

#[cfg(test)]
mod tests {
    use async_imap::imap_proto::Response;

    use super::*;

    fn read(attributes: &str) -> Option<Letter> {
        let line = format!("* 1 FETCH (UID 7 {attributes})\r\n");
        let (rest, response) = Response::parse(line.as_bytes()).unwrap();
        assert!(rest.is_empty());
        match response {
            Response::Fetch(1, attributes) => letter(line.as_bytes(), &attributes),
            other => panic!("{other:?}"),
        }
    }

    fn with_body(body: &str) -> Letter {
        let envelope = "ENVELOPE (NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL)";
        read(&format!("{envelope} BODYSTRUCTURE {body}")).unwrap()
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
        )
        .unwrap();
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
    fn news_about_flags_is_not_a_letter() {
        assert_eq!(read("FLAGS (\\Seen)"), None);
    }

    #[test]
    fn a_list_names_at_most_twenty_people() {
        let many = "(NIL NIL \"a\" \"example.org\")".repeat(500);
        let envelope = format!("ENVELOPE (NIL NIL NIL NIL NIL ({many}) NIL NIL NIL NIL)");
        assert_eq!(read(&envelope).unwrap().to.len(), PEOPLE_MAX);
    }

    #[test]
    fn a_broken_header_is_shown_with_a_replacement() {
        let raw =
            b"* 1 FETCH (UID 7 ENVELOPE (NIL {4}\r\ncaf\xe9 NIL NIL NIL NIL NIL NIL NIL NIL))\r\n";
        let (_, response) = Response::parse(raw).unwrap();
        let Response::Fetch(_, attributes) = response else {
            panic!("not a letter");
        };
        assert_eq!(letter(raw, &attributes).unwrap().subject, "caf\u{fffd}");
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
