use std::io;
use std::num::NonZeroU32;
use std::time::Duration;

use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use futures_util::stream::{once, unfold};
use mail_parser::Encoding;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::timeout;

use super::opening::{Asked, opened, piece};
use super::reading::{Number, entered};
use super::visitor::Kind;
use super::wire::{Code, Failure};
use super::{Shared, refused};
use crate::connections::Ticket;
use crate::session::Session;
use crate::shares::Shares;
use crate::source::{FolderName, PIECE, Which};
use crate::unpack::Unpacker;

const PIECE_WITHIN: Duration = Duration::from_secs(30);
const TURN_WITHIN: Duration = Duration::from_secs(20);
const PER_SESSION: usize = 16;
const PER_MAILBOX: usize = 48;
const ANY_BYTES: &str = "application/octet-stream";
const PICTURES: [&str; 8] = [
    "image/png",
    "image/x-png",
    "image/jpeg",
    "image/jpg",
    "image/pjpeg",
    "image/gif",
    "image/webp",
    "image/avif",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AskedPart {
    folder: String,
    uid_validity: u32,
    uid: NonZeroU32,
    part: String,
    #[serde(default)]
    picture: bool,
}

pub(super) struct Downloads {
    sessions: Shares,
    mailboxes: Shares,
}

type Turn = (OwnedSemaphorePermit, OwnedSemaphorePermit);

impl Downloads {
    pub(super) fn new() -> Self {
        Self {
            sessions: Shares::new(PER_SESSION),
            mailboxes: Shares::new(PER_MAILBOX),
        }
    }

    async fn take(&self, session: &Session) -> Result<Turn, Failure> {
        let turn = async {
            let one = self.sessions.take(session.name).await?;
            let own = self.mailboxes.take(session.address.digest()).await?;
            Some((one, own))
        };
        let turn = timeout(TURN_WITHIN, turn).await.ok().flatten();
        turn.ok_or_else(|| Code::TooManyStreams.into())
    }
}

struct Reading {
    _turn: Turn,
    app: Shared,
    session: Session,
    ticket: Ticket,
    which: Which,
    path: String,
    from: u32,
    unpacker: Unpacker,
    is_over: bool,
}

impl Reading {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, Failure> {
        if self.is_over {
            return Ok(None);
        }
        if self.from > 0 {
            self.ticket = self.app.connections.ticket();
            let name = self.session.name;
            let lasts = self.app.stored(move |sessions, _| sessions.lasts(&name));
            if !lasts.await? {
                return Err(Code::SignedOut.into());
            }
        }
        let piece = piece(
            &self.app,
            &self.session,
            self.ticket,
            &self.which,
            &self.path,
            self.from,
        );
        let outcome = timeout(PIECE_WITHIN, piece).await;
        let outcome = outcome.map_err(|_| Code::TooSlow)?;
        let piece = self.app.judged(&self.session.address, outcome).await?;
        self.is_over = piece.len() < PIECE;
        let length = u32::try_from(piece.len()).ok();
        let from = length.and_then(|length| self.from.checked_add(length));
        self.from = from.ok_or(Code::Internal)?;
        let mut bytes = self.unpacker.take(piece);
        if self.is_over {
            self.unpacker.finish(&mut bytes);
        }
        Ok(Some(bytes))
    }

    fn answer(self, first: Vec<u8>, kind: &'static str, name: &str) -> Response {
        let first = once(async { Ok::<_, io::Error>(Bytes::from(first)) });
        let rest = unfold(Some(self), |reading| async {
            let mut reading = reading?;
            match reading.next().await {
                Ok(bytes) => Some((Ok(Bytes::from(bytes?)), Some(reading))),
                Err(failure) => {
                    tracing::warn!(code = ?failure.code(), "a download broke off");
                    Some((
                        Err(io::Error::other("the letter was not read to its end")),
                        None,
                    ))
                }
            }
        });
        let head = [
            (CONTENT_TYPE, HeaderValue::from_static(kind)),
            (CONTENT_DISPOSITION, attached(name)),
        ];
        let body = Body::from_stream(first.chain(rest));
        (head, Extension(Kind::Foreign), body).into_response()
    }
}

pub(super) async fn part(
    State(app): State<Shared>,
    number: Number,
    asked: Result<Query<AskedPart>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    match one_part(&app, number, asked, &headers).await {
        Ok(response) => response,
        Err(failure) => refused(failure, &headers),
    }
}

pub(super) async fn raw(
    State(app): State<Shared>,
    number: Number,
    asked: Result<Query<Asked>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    match whole_letter(&app, number, asked, &headers).await {
        Ok(response) => response,
        Err(failure) => refused(failure, &headers),
    }
}

async fn one_part(
    app: &Shared,
    number: Number,
    asked: Result<Query<AskedPart>, QueryRejection>,
    headers: &HeaderMap,
) -> Result<Response, Failure> {
    let (session, ticket) = entered(app, number, headers).await?;
    let Ok(Query(asked)) = asked else {
        return Err(Code::BadRequest.into());
    };
    let which = Which {
        folder: FolderName::parse(&asked.folder).ok_or(Code::BadRequest)?,
        uid_validity: asked.uid_validity,
        uid: asked.uid.get(),
    };
    let turn = app.downloads.take(&session).await?;
    let outcome = opened(app, &session, ticket, &which).await;
    let (opened, _) = app.judged(&session.address, outcome).await?;
    let mut parts = opened.parts.into_iter();
    let part = parts.find(|part| part.path == asked.part);
    let part = part.ok_or(Code::NotFound)?;
    let mut reading = Reading {
        _turn: turn,
        app: app.clone(),
        session,
        ticket,
        which,
        path: part.path,
        from: 0,
        unpacker: Unpacker::new(part.encoding),
        is_over: false,
    };
    let first = reading.next().await?.unwrap_or_default();
    let kind = match asked.picture {
        true => picture(&first).ok_or(Code::NotFound)?,
        false => ANY_BYTES,
    };
    Ok(reading.answer(first, kind, &part.name))
}

async fn whole_letter(
    app: &Shared,
    number: Number,
    asked: Result<Query<Asked>, QueryRejection>,
    headers: &HeaderMap,
) -> Result<Response, Failure> {
    let (session, ticket) = entered(app, number, headers).await?;
    let which = asked.ok().and_then(|Query(asked)| asked.which());
    let which = which.ok_or(Code::BadRequest)?;
    let name = format!("letter-{}.eml", which.uid);
    let turn = app.downloads.take(&session).await?;
    let mut reading = Reading {
        _turn: turn,
        app: app.clone(),
        session,
        ticket,
        which,
        path: String::new(),
        from: 0,
        unpacker: Unpacker::new(Encoding::None),
        is_over: false,
    };
    let first = reading.next().await?.unwrap_or_default();
    Ok(reading.answer(first, ANY_BYTES, &name))
}

pub(super) fn is_picture(kind: &str) -> bool {
    PICTURES.iter().any(|one| one.eq_ignore_ascii_case(kind))
}

fn picture(bytes: &[u8]) -> Option<&'static str> {
    let is_at = |at: usize, mark: &[u8]| bytes.get(at..).is_some_and(|rest| rest.starts_with(mark));
    if is_at(0, b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if is_at(0, b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if is_at(0, b"GIF87a") || is_at(0, b"GIF89a") {
        Some("image/gif")
    } else if is_at(0, b"RIFF") && is_at(8, b"WEBP") {
        Some("image/webp")
    } else if is_at(4, b"ftypavif") || is_at(4, b"ftypavis") {
        Some("image/avif")
    } else {
        None
    }
}

fn attached(name: &str) -> HeaderValue {
    let is_simple = |mark: char| mark.is_ascii_alphanumeric() || " .-_()".contains(mark);
    let simple = name
        .chars()
        .map(|mark| if is_simple(mark) { mark } else { '_' });
    let simple: String = simple.collect();
    let coded = utf8_percent_encode(name, NON_ALPHANUMERIC);
    HeaderValue::try_from(format!(
        "attachment; filename=\"{simple}\"; filename*=UTF-8''{coded}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_told_by_its_first_bytes() {
        for (bytes, kind) in [
            (&b"\x89PNG\r\n\x1a\n\0"[..], Some("image/png")),
            (b"\xff\xd8\xff\xe0", Some("image/jpeg")),
            (b"GIF89a", Some("image/gif")),
            (b"RIFF\0\0\0\0WEBP", Some("image/webp")),
            (b"\0\0\0\x20ftypavif", Some("image/avif")),
            (b"<svg xmlns=\"http://www.w3.org/2000/svg\">", None),
            (b"<html>", None),
            (b"RIFF\0\0\0\0WAVE", None),
            (b"", None),
        ] {
            assert_eq!(picture(bytes), kind, "{}", bytes.escape_ascii());
        }
    }

    #[test]
    fn the_name_of_a_file_cannot_end_its_header() {
        for (name, header) in [
            (
                "a b.pdf",
                "attachment; filename=\"a b.pdf\"; filename*=UTF-8''a%20b%2Epdf",
            ),
            (
                "Пр\".txt",
                "attachment; filename=\"___.txt\"; filename*=UTF-8''%D0%9F%D1%80%22%2Etxt",
            ),
            (
                "a\r\nb",
                "attachment; filename=\"a__b\"; filename*=UTF-8''a%0D%0Ab",
            ),
        ] {
            assert_eq!(attached(name), header);
        }
    }
}
