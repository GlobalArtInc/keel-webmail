use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::wire::{Code, Failure, Folders, Letters};
use super::{App, Shared, refused};
use crate::connections::Ticket;
use crate::session::Session;
use crate::source::{Cursor, Detail, Folder, FolderName, Page, Refusal};

type Number = Result<Path<String>, PathRejection>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Which {
    folder: String,
    before: Option<String>,
}

pub(super) async fn folders(
    State(app): State<Shared>,
    number: Number,
    headers: HeaderMap,
) -> Response {
    match every_folder(&app, number, &headers).await {
        Ok(folders) => Json(Folders { folders }).into_response(),
        Err(failure) => refused(failure, &headers),
    }
}

pub(super) async fn letters(
    State(app): State<Shared>,
    number: Number,
    which: Result<Query<Which>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    match one_page(&app, number, which, &headers).await {
        Ok(page) => Json(Letters::from(page)).into_response(),
        Err(failure) => refused(failure, &headers),
    }
}

async fn every_folder(
    app: &App,
    number: Number,
    headers: &HeaderMap,
) -> Result<Vec<Folder>, Failure> {
    let (session, ticket) = entered(app, number, headers).await?;
    let outcome = list(app, &session, ticket).await;
    app.judged(&session.address, outcome).await
}

async fn one_page(
    app: &App,
    number: Number,
    which: Result<Query<Which>, QueryRejection>,
    headers: &HeaderMap,
) -> Result<Page, Failure> {
    let (session, ticket) = entered(app, number, headers).await?;
    let Ok(Query(which)) = which else {
        return Err(Code::BadRequest.into());
    };
    let folder = FolderName::parse(&which.folder).ok_or(Code::BadRequest)?;
    let before = match which.before {
        Some(text) => Some(Cursor::parse(&text).ok_or(Code::BadRequest)?),
        None => None,
    };
    let outcome = page(app, &session, ticket, &folder, before).await;
    app.judged(&session.address, outcome).await
}

async fn entered(
    app: &App,
    number: Number,
    headers: &HeaderMap,
) -> Result<(Session, Ticket), Failure> {
    let (session, ticket) = app.resumed(headers).await?;
    match number {
        Ok(Path(number)) if number == session.number => Ok((session, ticket)),
        _ => Err(Code::NotFound.into()),
    }
}

async fn list(app: &App, session: &Session, ticket: Ticket) -> Result<Vec<Folder>, Refusal> {
    loop {
        let mut lease = app.connections.lease(session, ticket).await?;
        let outcome = lease.mailbox.folders().await;
        if let Some(outcome) = app.connections.settle(lease, outcome) {
            return outcome;
        }
    }
}

async fn page(
    app: &App,
    session: &Session,
    ticket: Ticket,
    folder: &FolderName,
    before: Option<Cursor>,
) -> Result<Page, Refusal> {
    let mut detail = Detail::Whole;
    loop {
        let mut lease = app.connections.lease(session, ticket).await?;
        let mut outcome = lease.mailbox.page(folder, before, detail).await;
        if let Ok(page) = &mut outcome
            && let Err(refusal) = lease.mailbox.text_start(&mut page.letters).await
        {
            tracing::warn!(
                ?refusal,
                "a page is shown without the starts of its letters"
            );
            return outcome;
        }
        match app.connections.settle(lease, outcome) {
            Some(Err(Refusal::Unreadable)) if detail == Detail::Whole => {
                tracing::warn!("a page is read again without the structure of its letters");
                detail = Detail::WithoutStructure;
            }
            Some(outcome) => return outcome,
            None => {}
        }
    }
}
