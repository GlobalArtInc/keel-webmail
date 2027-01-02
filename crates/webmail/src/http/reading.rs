use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::wire::{Changes, Code, Failure, Folders, Letters};
use super::{App, Shared, refused};
use crate::connections::{Lease, Ticket};
use crate::session::Session;
use crate::source::{Cursor, Detail, Difference, Folder, FolderName, Letter, Page, Refusal, Since};

pub(super) type Number = Result<Path<String>, PathRejection>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Which {
    folder: String,
    before: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Shown {
    folder: String,
    uid_validity: u32,
    since: Option<String>,
    from: Option<u32>,
    to: Option<u32>,
}

impl Shown {
    fn read(self) -> Option<(FolderName, Since)> {
        let mod_seq = match self.since {
            Some(text) => Some(text.parse().ok()?),
            None => None,
        };
        let shown = match (self.from, self.to) {
            (None, None) => None,
            (Some(from), Some(to)) if (1..=to).contains(&from) => Some((from, to)),
            _ => return None,
        };
        let since = Since {
            uid_validity: self.uid_validity,
            mod_seq,
            shown,
        };
        Some((FolderName::parse(&self.folder)?, since))
    }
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

pub(super) async fn changes(
    State(app): State<Shared>,
    number: Number,
    shown: Result<Query<Shown>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    match one_difference(&app, number, shown, &headers).await {
        Ok(difference) => Json(Changes::from(difference)).into_response(),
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

async fn one_difference(
    app: &App,
    number: Number,
    shown: Result<Query<Shown>, QueryRejection>,
    headers: &HeaderMap,
) -> Result<Difference, Failure> {
    let (session, ticket) = entered(app, number, headers).await?;
    let shown = shown.ok().and_then(|Query(shown)| shown.read());
    let (folder, since) = shown.ok_or(Code::BadRequest)?;
    let outcome = difference(app, &session, ticket, &folder, since).await;
    app.judged(&session.address, outcome).await
}

pub(super) async fn entered(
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
            && !are_started(&mut lease, &mut page.letters).await
        {
            return outcome;
        }
        match app.connections.settle(lease, outcome) {
            Some(Err(Refusal::Unreadable)) if detail == Detail::Whole => detail = bounded(),
            Some(outcome) => return outcome,
            None => {}
        }
    }
}

async fn difference(
    app: &App,
    session: &Session,
    ticket: Ticket,
    folder: &FolderName,
    since: Since,
) -> Result<Difference, Refusal> {
    let mut detail = Detail::Whole;
    loop {
        let mut lease = app.connections.lease(session, ticket).await?;
        let mut outcome = lease.mailbox.changes(folder, since, detail).await;
        if let Ok(difference) = &mut outcome
            && !are_started(&mut lease, &mut difference.added).await
        {
            return outcome;
        }
        match app.connections.settle(lease, outcome) {
            Some(Err(Refusal::Unreadable)) if detail == Detail::Whole => detail = bounded(),
            Some(outcome) => return outcome,
            None => {}
        }
    }
}

async fn are_started(lease: &mut Lease, letters: &mut [Letter]) -> bool {
    match lease.mailbox.text_start(letters).await {
        Ok(()) => true,
        Err(refusal) => {
            tracing::warn!(?refusal, "letters are shown without their starts");
            false
        }
    }
}

pub(super) fn bounded() -> Detail {
    tracing::warn!("letters are read again with a bounded part of their headers");
    Detail::Bounded
}
