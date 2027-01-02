use std::num::NonZeroU32;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Deserialize;
use url::form_urlencoded;

use super::fetching::is_picture;
use super::reading::{Number, bounded, entered};
use super::visitor::Kind;
use super::wire::{Code, Contents, Failure};
use super::{App, Shared, refused};
use crate::body::{Body, Coded, Picture, Pictures, body as shown_body};
use crate::connections::Ticket;
use crate::session::Session;
use crate::source::{Detail, FolderName, Opened, PIECE, Part, Refusal, Which};

const ENCODED_MAX: usize = 3 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Asked {
    folder: String,
    uid_validity: u32,
    uid: NonZeroU32,
}

impl Asked {
    pub(super) fn which(self) -> Option<Which> {
        Some(Which {
            folder: FolderName::parse(&self.folder)?,
            uid_validity: self.uid_validity,
            uid: self.uid.get(),
        })
    }
}

pub(super) async fn letter(
    State(app): State<Shared>,
    number: Number,
    asked: Result<Query<Asked>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    match shown(&app, number, asked, &headers).await {
        Ok((opened, body)) => Json(Contents::new(opened, &body)).into_response(),
        Err(failure) => refused(failure, &headers),
    }
}

pub(super) async fn body(
    State(app): State<Shared>,
    number: Number,
    asked: Result<Query<Asked>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    match shown(&app, number, asked, &headers).await {
        Ok((_, body)) => {
            let kind = [(CONTENT_TYPE, "text/html; charset=utf-8")];
            (kind, Extension(Kind::Letter), body.page).into_response()
        }
        Err(failure) => refused(failure, &headers),
    }
}

async fn shown(
    app: &App,
    number: Number,
    asked: Result<Query<Asked>, QueryRejection>,
    headers: &HeaderMap,
) -> Result<(Opened, Body), Failure> {
    let (session, ticket) = entered(app, number, headers).await?;
    let which = asked.ok().and_then(|Query(asked)| asked.which());
    let which = which.ok_or(Code::BadRequest)?;
    let outcome = opened(app, &session, ticket, &which).await;
    let (opened, is_whole) = app.judged(&session.address, outcome).await?;
    let Some(part) = opened.text.clone() else {
        return Ok((opened, Body::empty(!is_whole)));
    };
    let outcome = text(app, &session, ticket, &which, &part.path).await;
    let (bytes, is_cut) = app.judged(&session.address, outcome).await?;
    let coded = Coded {
        bytes,
        part,
        is_cut,
    };
    let (mailbox, pictures) = (session.address.digest(), pictures(&which, &opened.parts));
    let body = shown_body(&app.turns, mailbox, coded, pictures).await;
    Ok((opened, body.ok_or(Code::Internal)?))
}

fn pictures(which: &Which, parts: &[Part]) -> Pictures {
    let mut pictures = Pictures::new();
    for part in parts.iter().filter(|part| is_picture(&part.kind)) {
        if let Some(id) = &part.id {
            pictures.entry(id.clone()).or_insert_with(|| Picture {
                path: part.path.clone(),
                address: address(which, &part.path),
            });
        }
    }
    pictures
}

fn address(which: &Which, path: &str) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("folder", which.folder.as_str())
        .append_pair("uidValidity", &which.uid_validity.to_string())
        .append_pair("uid", &which.uid.to_string())
        .append_pair("part", path)
        .append_pair("picture", "true")
        .finish();
    format!("part?{query}")
}

pub(super) async fn opened(
    app: &App,
    session: &Session,
    ticket: Ticket,
    which: &Which,
) -> Result<(Opened, bool), Refusal> {
    let mut detail = Detail::Whole;
    loop {
        let mut lease = app.connections.lease(session, ticket).await?;
        let outcome = lease.mailbox.letter(which, detail).await;
        match app.connections.settle(lease, outcome) {
            Some(Err(Refusal::Unreadable)) if detail == Detail::Whole => detail = bounded(),
            Some(outcome) => return outcome.map(|opened| (opened, detail == Detail::Whole)),
            None => {}
        }
    }
}

pub(super) async fn piece(
    app: &App,
    session: &Session,
    ticket: Ticket,
    which: &Which,
    path: &str,
    from: u32,
) -> Result<Vec<u8>, Refusal> {
    loop {
        let mut lease = app.connections.lease(session, ticket).await?;
        let outcome = lease.mailbox.piece(which, path, from).await;
        if let Some(outcome) = app.connections.settle(lease, outcome) {
            return outcome;
        }
    }
}

async fn text(
    app: &App,
    session: &Session,
    ticket: Ticket,
    which: &Which,
    path: &str,
) -> Result<(Vec<u8>, bool), Refusal> {
    let mut bytes = Vec::new();
    for at in 0..ENCODED_MAX / PIECE {
        let from = u32::try_from(at * PIECE).map_err(|_| Refusal::Unreadable)?;
        let piece = piece(app, session, ticket, which, path, from).await?;
        let is_last = piece.len() < PIECE;
        bytes.extend(piece);
        if is_last {
            return Ok((bytes, false));
        }
    }
    Ok((bytes, true))
}

#[cfg(test)]
mod tests {
    use mail_parser::Encoding;

    use super::*;

    #[test]
    fn only_what_is_shown_as_a_picture_is_taken_from_the_attachments() {
        let kinds = [
            "image/png",
            "application/pdf",
            "image/svg+xml",
            "image/heic",
            "Image/JPEG",
        ];
        let parts = kinds.into_iter().enumerate().map(|(at, kind)| Part {
            path: at.to_string(),
            name: "a".to_owned(),
            kind: kind.to_owned(),
            size: 1,
            encoding: Encoding::Base64,
            id: Some(format!("{at}@example.org")),
        });
        let which = Which {
            folder: FolderName::parse("INBOX").unwrap(),
            uid_validity: 9,
            uid: 7,
        };
        let taken = pictures(&which, &parts.collect::<Vec<_>>());
        let mut taken: Vec<_> = taken.into_values().map(|picture| picture.path).collect();
        taken.sort();
        assert_eq!(taken, ["0", "4"]);
    }
}
