use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

use super::reading::{Number, entered};
use super::wire::{Act, Code, Failure};
use super::{App, Shared, refused};
use crate::connections::Ticket;
use crate::session::Session;
use crate::source::{Order, Refusal};

pub(super) async fn act(
    State(app): State<Shared>,
    number: Number,
    headers: HeaderMap,
    body: Result<Json<Act>, JsonRejection>,
) -> Response {
    match acted(&app, number, &headers, body).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(failure) => refused(failure, &headers),
    }
}

async fn acted(
    app: &App,
    number: Number,
    headers: &HeaderMap,
    body: Result<Json<Act>, JsonRejection>,
) -> Result<(), Failure> {
    let (session, ticket) = entered(app, number, headers).await?;
    let order = body.ok().and_then(|Json(act)| act.order());
    let order = order.ok_or(Code::BadRequest)?;
    let outcome = carried_out(app, &session, ticket, &order).await;
    app.judged(&session.address, outcome).await
}

pub(super) async fn carried_out(
    app: &App,
    session: &Session,
    ticket: Ticket,
    order: &Order,
) -> Result<(), Refusal> {
    loop {
        let mut lease = app.connections.lease(session, ticket).await?;
        let outcome = lease.mailbox.act(order).await;
        if let Some(outcome) = app.connections.settle(lease, outcome) {
            return outcome;
        }
    }
}
