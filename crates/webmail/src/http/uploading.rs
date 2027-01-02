use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, RequestExt};
use futures_util::StreamExt;
use serde::Deserialize;

use super::reading::{Number, entered};
use super::wire::{Code, Failure, NewUpload, Upload};
use super::{App, PIECE_MAX, Shared, refused};
use crate::session::Session;
use crate::uploads::key;

type Numbers = Result<Path<(String, String)>, PathRejection>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Start {
    from: u32,
}

pub(super) async fn begin(
    State(app): State<Shared>,
    number: Number,
    headers: HeaderMap,
    body: Result<Json<NewUpload>, JsonRejection>,
) -> Response {
    match begun(&app, number, &headers, body).await {
        Ok(upload) => Json(upload).into_response(),
        Err(failure) => refused(failure, &headers),
    }
}

pub(super) async fn add(
    State(app): State<Shared>,
    numbers: Numbers,
    start: Result<Query<Start>, QueryRejection>,
    headers: HeaderMap,
    request: Request,
) -> Response {
    match added(&app, numbers, start, &headers, request).await {
        Ok(upload) => Json(upload).into_response(),
        Err(failure) => refused(failure, &headers),
    }
}

pub(super) async fn remove(
    State(app): State<Shared>,
    numbers: Numbers,
    headers: HeaderMap,
) -> Response {
    match removed(&app, numbers, &headers).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(failure) => refused(failure, &headers),
    }
}

async fn begun(
    app: &App,
    number: Number,
    headers: &HeaderMap,
    body: Result<Json<NewUpload>, JsonRejection>,
) -> Result<Upload, Failure> {
    let (session, _) = entered(app, number, headers).await?;
    let Ok(Json(file)) = body else {
        return Err(Code::BadRequest.into());
    };
    can_send(app)?;
    let begun = app
        .uploads
        .begin(&session, &file.name, &file.kind, file.size);
    Ok(Upload {
        upload: begun.await?.to_string(),
        received: 0,
    })
}

async fn added(
    app: &App,
    numbers: Numbers,
    start: Result<Query<Start>, QueryRejection>,
    headers: &HeaderMap,
    request: Request,
) -> Result<Upload, Failure> {
    let (session, number) = session_and_number(app, numbers, headers).await?;
    let Ok(Query(Start { from })) = start else {
        return Err(Code::BadRequest.into());
    };
    can_send(app)?;
    let upload = key(&number).and_then(|key| app.uploads.find(&session.name, &key));
    let upload = upload.ok_or(Code::UploadGone)?;
    let places = app.uploads.readers.take(session.name).await;
    let places = places.ok_or(Code::TooManyStreams)?;
    let piece = read(request).await?;
    Ok(Upload {
        upload: number,
        received: app.uploads.add(upload, from, piece, places).await?,
    })
}

async fn removed(app: &App, numbers: Numbers, headers: &HeaderMap) -> Result<(), Failure> {
    let (session, number) = session_and_number(app, numbers, headers).await?;
    can_send(app)?;
    if let Some(key) = key(&number) {
        app.uploads.remove(&session.name, &[key]);
    }
    Ok(())
}

async fn session_and_number(
    app: &App,
    numbers: Numbers,
    headers: &HeaderMap,
) -> Result<(Session, String), Failure> {
    let (number, upload) = match numbers {
        Ok(Path((number, upload))) => (Ok(Path(number)), upload),
        Err(rejection) => (Err(rejection), String::new()),
    };
    let (session, _) = entered(app, number, headers).await?;
    Ok((session, upload))
}

fn can_send(app: &App) -> Result<(), Failure> {
    match app.outbox.can_send() {
        true => Ok(()),
        false => Err(Code::NoSending.into()),
    }
}

async fn read(request: Request) -> Result<Vec<u8>, Failure> {
    let mut sent = request.into_limited_body().into_data_stream();
    let mut piece = Vec::with_capacity(PIECE_MAX);
    while let Some(bytes) = sent.next().await {
        piece.extend_from_slice(&bytes.map_err(|_| Code::BadRequest)?);
    }
    Ok(piece)
}
