use std::collections::BTreeSet;

use async_imap::imap_proto::{BodyContentCommon, BodyContentSinglePart, BodyParams, BodyStructure};
use mail_parser::{Encoding, MessageParser};

use super::letter::{charset, encoding, is_attached};
use super::quote::plain;
use crate::source::Part;
use crate::source::text::{TextPart, file_name, header};

const PARTS_MAX: usize = 1000;
const NO_NAME: &str = "attachment";
const NO_NAME_LETTER: &str = "letter.eml";

#[derive(Default)]
struct Choice {
    text: Option<TextPart>,
    others: BTreeSet<String>,
}

pub(super) fn parts(line: &[u8], body: &BodyStructure<'_>) -> (Option<TextPart>, Vec<Part>) {
    let choice = choice(body, "");
    let mut shown = choice.others;
    shown.extend(choice.text.iter().map(|text| text.path.clone()));
    let mut parts = Vec::new();
    walk(line, body, "", &mut |part| {
        if parts.len() < PARTS_MAX && !shown.contains(&part.path) {
            parts.push(part);
        }
    });
    (choice.text, parts)
}

fn inside(path: &str, at: usize) -> String {
    match path {
        "" => (at + 1).to_string(),
        _ => format!("{path}.{}", at + 1),
    }
}

fn of_a_leaf(path: &str) -> String {
    if path.is_empty() { "1" } else { path }.to_owned()
}

fn choice(body: &BodyStructure<'_>, path: &str) -> Choice {
    match body {
        BodyStructure::Text { common, other, .. } if !is_attached(common) => {
            let subtype = &common.ty.subtype;
            let is_html = subtype.eq_ignore_ascii_case("html");
            let text = (is_html || subtype.eq_ignore_ascii_case("plain")).then(|| TextPart {
                path: of_a_leaf(path),
                encoding: encoding(other),
                charset: charset(&common.ty.params),
                is_html,
            });
            Choice {
                text,
                ..Choice::default()
            }
        }
        BodyStructure::Multipart { common, bodies, .. } => {
            let choices = bodies.iter().enumerate();
            let choices = choices.map(|(at, body)| choice(body, &inside(path, at)));
            let mut choices = choices.filter(|choice| choice.text.is_some());
            if common.ty.subtype.eq_ignore_ascii_case("alternative") {
                richest(choices.collect())
            } else {
                choices.next().unwrap_or_default()
            }
        }
        _ => Choice::default(),
    }
}

fn richest(mut choices: Vec<Choice>) -> Choice {
    let is_html = |choice: &Choice| choice.text.as_ref().is_some_and(|text| text.is_html);
    let at = choices.iter().rposition(is_html).unwrap_or_default();
    if choices.is_empty() {
        return Choice::default();
    }
    let mut best = choices.swap_remove(at);
    for other in choices {
        best.others.extend(other.others);
        best.others.extend(other.text.map(|text| text.path));
    }
    best
}

fn walk(line: &[u8], body: &BodyStructure<'_>, path: &str, take: &mut impl FnMut(Part)) {
    match body {
        BodyStructure::Multipart { bodies, .. } => {
            for (at, body) in bodies.iter().enumerate() {
                walk(line, body, &inside(path, at), take);
            }
        }
        BodyStructure::Basic { common, other, .. }
        | BodyStructure::Text { common, other, .. }
        | BodyStructure::Message { common, other, .. } => {
            take(part(line, common, other, of_a_leaf(path)));
        }
    }
}

fn part(
    line: &[u8],
    common: &BodyContentCommon<'_>,
    other: &BodyContentSinglePart<'_>,
    path: String,
) -> Part {
    let kind = format!("{}/{}", common.ty.ty, common.ty.subtype);
    let kind = header(kind.to_ascii_lowercase().as_bytes());
    let encoding = encoding(other);
    let id = other.id.as_ref().map(|id| plain(line, id.as_bytes()));
    let id = id.map(|id| {
        let id = String::from_utf8_lossy(&id).into_owned();
        id.trim().trim_matches(['<', '>']).to_owned()
    });
    let name = name(line, common).unwrap_or_else(|| {
        let is_letter = kind == "message/rfc822";
        if is_letter { NO_NAME_LETTER } else { NO_NAME }.to_owned()
    });
    Part {
        path,
        name,
        kind,
        charset: charset(&common.ty.params),
        size: size(other.octets, encoding),
        encoding,
        id: id.filter(|id| !id.is_empty()),
    }
}

fn size(octets: u32, encoding: Encoding) -> u32 {
    match encoding {
        Encoding::Base64 => octets / 78 * 57 + octets % 78 * 3 / 4,
        _ => octets,
    }
}

fn name(line: &[u8], common: &BodyContentCommon<'_>) -> Option<String> {
    let disposition = common.disposition.as_ref().map(|one| &one.params);
    disposition
        .and_then(|params| named(line, params, "filename"))
        .or_else(|| named(line, &common.ty.params, "name"))
}

fn named(line: &[u8], params: &BodyParams<'_>, key: &str) -> Option<String> {
    let mut field = b"Content-Disposition: attachment".to_vec();
    for (own, value) in params.iter().flatten() {
        let own = own.to_ascii_lowercase();
        let Some(rest) = own.strip_prefix(key) else {
            continue;
        };
        let is_section = rest
            .bytes()
            .all(|byte| byte == b'*' || byte.is_ascii_digit());
        if !is_section || rest.len() > 8 {
            continue;
        }
        field.extend_from_slice(format!(";\r\n filename{rest}=").as_bytes());
        let value = plain(line, value.as_bytes());
        let is_coded = rest.ends_with('*');
        if !is_coded {
            field.push(b'"');
        }
        for byte in value.iter().filter(|byte| !byte.is_ascii_control()) {
            match byte {
                b'"' if !is_coded => field.push(b'_'),
                b'\\' if !is_coded => field.extend_from_slice(b"\\\\"),
                b'"' | b'\\' | b';' | b' ' if is_coded => {}
                _ => field.push(*byte),
            }
        }
        if !is_coded {
            field.push(b'"');
        }
    }
    field.extend_from_slice(b"\r\n\r\n");
    let fields = MessageParser::new().parse_headers(&field)?;
    let disposition = fields.content_disposition()?;
    let name = disposition.attribute("filename")?;
    file_name(&header(name.as_bytes()))
}

#[cfg(fuzzing)]
pub(crate) fn names_of_any_part(name: &[u8]) -> Vec<String> {
    use async_imap::imap_proto::{AttributeValue, Response};
    let mut names = Vec::new();
    for key in ["filename", "filename*", "filename*0*"] {
        let start = format!(
            "* 1 FETCH (UID 7 BODYSTRUCTURE (\"a\" \"b\" NIL NIL NIL \"7bit\" 1 NIL \
             (\"attachment\" (\"{key}\" {{{}}}\r\n",
            name.len()
        );
        let line = [start.as_bytes(), name, b"))))\r\n"].concat();
        let Ok((_, Response::Fetch(_, attributes))) = Response::parse(&line) else {
            continue;
        };
        for attribute in &attributes {
            if let AttributeValue::BodyStructure(body) = attribute {
                names.extend(parts(&line, body).1.into_iter().map(|part| part.name));
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use async_imap::imap_proto::{AttributeValue, Response};

    use super::*;

    const PLAIN: &str = "(\"text\" \"plain\" NIL NIL NIL \"7bit\" 10 1)";
    const HTML: &str = "(\"text\" \"html\" NIL NIL NIL \"quoted-printable\" 10 1)";
    const LOGO: &str = "(\"image\" \"png\" NIL \"<logo@example.org>\" NIL \"base64\" 780)";
    const PDF: &str = "(\"Application\" \"PDF\" NIL NIL NIL \"base64\" 80 NIL \
                       (\"attachment\" (\"filename\" \"a \\\"b\\\".pdf\")))";

    fn read(body: &str) -> (Option<TextPart>, Vec<Part>) {
        let line = format!("* 1 FETCH (UID 7 BODYSTRUCTURE {body})\r\n");
        let (_, response) = Response::parse(line.as_bytes()).unwrap();
        let Response::Fetch(_, attributes) = response else {
            panic!("not a letter");
        };
        let body = attributes.iter().find_map(|attribute| match attribute {
            AttributeValue::BodyStructure(body) => Some(body),
            _ => None,
        });
        parts(line.as_bytes(), body.unwrap())
    }

    #[test]
    fn the_richest_text_is_shown_and_the_rest_is_listed() {
        let choice = format!("({PLAIN}{HTML} \"alternative\")");
        let related = format!("({HTML}{LOGO} \"related\")");
        let calendar = "(\"text\" \"calendar\" NIL NIL NIL \"7bit\" 1 1)";
        for (body, text, listed) in [
            (PLAIN.to_owned(), Some("1"), vec![]),
            (format!("({choice}{PDF} \"mixed\")"), Some("1.2"), vec!["2"]),
            (
                format!("({PLAIN}{related} \"alternative\")"),
                Some("2.1"),
                vec!["2.2"],
            ),
            (
                format!("({PLAIN}{calendar} \"alternative\")"),
                Some("1"),
                vec!["2"],
            ),
            (
                format!("({PLAIN}{PDF}{HTML} \"mixed\")"),
                Some("1"),
                vec!["2", "3"],
            ),
            (PDF.to_owned(), None, vec!["1"]),
            (format!("({PDF}{LOGO} \"mixed\")"), None, vec!["1", "2"]),
        ] {
            let (shown, parts) = read(&body);
            assert_eq!(shown.as_ref().map(|one| one.path.as_str()), text, "{body}");
            let paths: Vec<_> = parts.iter().map(|one| one.path.as_str()).collect();
            assert_eq!(paths, listed, "{body}");
        }
    }

    #[test]
    fn a_part_is_told_by_its_name_kind_and_size() {
        let (_, parts) = read(&format!("({PDF}{LOGO} \"mixed\")"));
        let wanted = [
            Part {
                path: "1".to_owned(),
                name: "a _b_.pdf".to_owned(),
                kind: "application/pdf".to_owned(),
                charset: String::new(),
                size: 58,
                encoding: Encoding::Base64,
                id: None,
            },
            Part {
                path: "2".to_owned(),
                name: NO_NAME.to_owned(),
                kind: "image/png".to_owned(),
                charset: String::new(),
                size: 570,
                encoding: Encoding::Base64,
                id: Some("logo@example.org".to_owned()),
            },
        ];
        assert_eq!(parts, wanted);
        let text = "(\"text\" \"plain\" (\"charset\" \"windows-1251\") NIL NIL \"base64\" 8 1 \
                    NIL (\"attachment\" NIL))";
        assert_eq!(read(text).1[0].charset, "windows-1251");
    }

    #[test]
    fn a_name_is_read_in_every_form_it_is_sent_in() {
        for (params, name) in [
            (
                "\"filename\" \"=?utf-8?B?0J/RgNC40LLQtdGC?=.txt\"",
                "Привет.txt",
            ),
            ("\"filename*\" \"utf-8''%D0%9F%D1%80.txt\"", "Пр.txt"),
            (
                "\"filename*0*\" \"utf-8''%D0%9F\" \"filename*1*\" \"%D1%80\" \"filename*2\" \".txt\"",
                "Пр.txt",
            ),
            ("\"filename\" \"../../etc/passwd\"", "passwd"),
            ("\"filename*\" \"utf-8''a%E2%80%AEgpj.exe\"", "agpj.exe"),
            (
                "\"filename*\" \"utf-8''a%0D%0AX-Evil%3A%201\"",
                "a X-Evil_ 1",
            ),
            ("\"size\" \"1\"", NO_NAME),
        ] {
            let body =
                format!("(\"a\" \"b\" NIL NIL NIL \"7bit\" 1 NIL (\"attachment\" ({params})))");
            assert_eq!(read(&body).1[0].name, name, "{params}");
        }
        let typed = "(\"a\" \"b\" (\"name\" \"c.txt\") NIL NIL \"7bit\" 1)";
        assert_eq!(read(typed).1[0].name, "c.txt");
        let envelope = "(NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL)";
        let letter =
            format!("(\"message\" \"rfc822\" NIL NIL NIL \"7bit\" 99 {envelope} {PLAIN} 5)");
        let (text, parts) = read(&letter);
        assert!(text.is_none());
        assert_eq!(parts[0].name, NO_NAME_LETTER);
    }
}
