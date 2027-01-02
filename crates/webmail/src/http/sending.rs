use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde::Deserialize;

use super::reading::{Number, entered};
use super::wire::{Code, Failure, NewUpload, Send};
use super::{App, Shared, refused};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Piece {
    #[expect(dead_code, reason = "files are not taken yet")]
    from: u32,
}

pub(super) type Numbers = Result<Path<(String, String)>, PathRejection>;

pub(super) async fn send(
    State(app): State<Shared>,
    number: Number,
    headers: HeaderMap,
    body: Result<Json<Send>, JsonRejection>,
) -> Response {
    refused(taken(&app, number, &headers, body.is_ok()).await, &headers)
}

pub(super) async fn new_upload(
    State(app): State<Shared>,
    number: Number,
    headers: HeaderMap,
    body: Result<Json<NewUpload>, JsonRejection>,
) -> Response {
    refused(taken(&app, number, &headers, body.is_ok()).await, &headers)
}

pub(super) async fn upload_piece(
    State(app): State<Shared>,
    numbers: Numbers,
    piece: Result<Query<Piece>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    let number = numbers.map(|Path((number, _))| Path(number));
    refused(taken(&app, number, &headers, piece.is_ok()).await, &headers)
}

pub(super) async fn remove_upload(
    State(app): State<Shared>,
    numbers: Numbers,
    headers: HeaderMap,
) -> Response {
    let number = numbers.map(|Path((number, _))| Path(number));
    refused(taken(&app, number, &headers, true).await, &headers)
}

async fn taken(app: &App, number: Number, headers: &HeaderMap, is_read: bool) -> Failure {
    match entered(app, number, headers).await {
        Err(failure) => failure,
        Ok(_) if is_read => Code::NoSending.into(),
        Ok(_) => Code::BadRequest.into(),
    }
}
