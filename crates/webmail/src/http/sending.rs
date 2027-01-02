use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{FromRequest, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use tokio::time::timeout;

use super::acting::carried_out;
use super::reading::{Number, entered};
use super::wire::{Code, Failure, NewUpload, Send, Sent, SentState};
use super::{App, Shared, refused};
use crate::connections::Ticket;
use crate::letter::{AnswerKind, Composed, Draft, Thread, hidden};
use crate::outbox::{Entered, Outcome, Turn};
use crate::sent::Stage;
use crate::session::Session;
use crate::source::{Action, Mark, Order, Refusal};
use crate::submit::Failed;

const COPY_WITHIN: Duration = Duration::from_mins(1);
const MARK_WITHIN: Duration = Duration::from_secs(10);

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
    request: Request,
) -> Response {
    match accepted(&app, number, &headers, request).await {
        Ok(state) => Json(Sent { state }).into_response(),
        Err(failure) => refused(failure, &headers),
    }
}

async fn accepted(app: &Shared, number: Number, headers: &HeaderMap, request: Request) -> Outcome {
    let (session, ticket) = entered(app, number, headers).await?;
    let reading = app.outbox.place_to_read(session.name).await;
    let reading = reading.ok_or(Code::TryLater)?;
    let draft = match Json::<Send>::from_request(request, app).await {
        Ok(Json(send)) => send.draft()?,
        Err(rejection) if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return Err(Code::LetterTooLarge.into());
        }
        Err(_) => return Err(Code::BadRequest.into()),
    };
    if !app.outbox.can_send() {
        return Err(Code::NoSending.into());
    }
    let name = draft.name(&session.address);
    let entered = app.outbox.enter(name, session.address.digest()).await?;
    let awaited = match entered {
        Entered::Over(outcome) => return outcome,
        Entered::Running(awaited) => {
            drop(draft);
            awaited
        }
        Entered::Begun(turn, awaited) => {
            let order = Sending {
                app: app.clone(),
                session,
                ticket,
                draft: Arc::new(draft),
            };
            tokio::spawn(async move {
                let outcome = order.carry(&turn).await;
                turn.finish(outcome);
            });
            awaited
        }
    };
    drop(reading);
    app.outbox.outcome(name, awaited).await
}

struct Sending {
    app: Shared,
    session: Session,
    ticket: Ticket,
    draft: Arc<Draft>,
}

impl Sending {
    async fn carry(&self, turn: &Turn) -> Outcome {
        let _places = turn.begin().await.ok_or(Code::Internal)?;
        if self.draft.has_files {
            return Err(Code::UploadGone.into());
        }
        let thread = self.thread().await?;
        let address = &self.session.address;
        let letter = self.app.outbox.compose(address, &self.draft, thread);
        let letter = letter.await?;
        if let Err(failed) = turn.submit(&self.session, &self.draft, &letter).await {
            return self.explained(failed).await;
        }
        let (recipients, size) = (self.draft.recipients().len(), letter.length());
        tracing::info!(mailbox = %address, recipients, size, "a letter was sent");
        let state = match timeout(COPY_WITHIN, self.keep(&letter)).await {
            Ok(Ok(())) => {
                turn.note(Stage::Sent).await;
                SentState::Sent
            }
            Ok(Err(refusal)) => {
                tracing::warn!(mailbox = %address, ?refusal, "a sent letter has no copy");
                SentState::SentWithoutCopy
            }
            Err(_) => {
                tracing::warn!(mailbox = %address, "a sent letter has no copy in time");
                SentState::SentWithoutCopy
            }
        };
        self.mark_original().await;
        Ok(state)
    }

    async fn thread(&self) -> Result<Thread, Failure> {
        let Some((AnswerKind::Reply, which)) = &self.draft.answers else {
            return Ok(Thread::default());
        };
        let connections = &self.app.connections;
        let outcome = loop {
            let lease = connections.lease(&self.session, self.ticket).await;
            let mut lease = match lease {
                Ok(lease) => lease,
                Err(refusal) => break Err(refusal),
            };
            let outcome = lease.mailbox.thread(which).await;
            if let Some(outcome) = connections.settle(lease, outcome) {
                break outcome;
            }
        };
        match outcome {
            Err(
                refusal @ (Refusal::NoFolder
                | Refusal::FolderChanged
                | Refusal::NoLetter
                | Refusal::Unreadable),
            ) => {
                tracing::info!(?refusal, "an answer goes without the thread of its letter");
                Ok(Thread::default())
            }
            outcome => {
                let fields = self.app.judged(&self.session.address, outcome).await?;
                Ok(Thread::of(&fields))
            }
        }
    }

    async fn explained(&self, failed: Failed) -> Outcome {
        let code = match failed {
            Failed::Lost => return Ok(SentState::Unknown),
            Failed::Recipients(addresses) => return Err(Failure::of_recipients(addresses)),
            Failed::Denied => {
                let address = &self.session.address;
                let outcome = self.app.checks.ask(&self.session).await;
                self.app.judged(address, outcome).await?;
                tracing::error!(mailbox = %address, "the password fits for reading, not for sending");
                Code::MailUnavailable
            }
            Failed::Away => Code::MailUnavailable,
            Failed::Later => Code::TryLater,
            Failed::Letter => Code::LetterRefused,
            Failed::TooLarge => Code::LetterTooLarge,
            Failed::Internal => Code::Internal,
        };
        Err(code.into())
    }

    async fn keep(&self, letter: &Composed) -> Result<(), Refusal> {
        let hidden = hidden(&self.draft.bcc);
        let connections = &self.app.connections;
        let mut is_begun = false;
        loop {
            let mut lease = connections.lease(&self.session, self.ticket).await?;
            let outcome = lease.mailbox.keep(&hidden, letter, &mut is_begun).await;
            let known = outcome.clone();
            match connections.settle(lease, outcome) {
                Some(outcome) => return outcome,
                None if is_begun => return known,
                None => {}
            }
        }
    }

    async fn mark_original(&self) {
        let Some((kind, which)) = &self.draft.answers else {
            return;
        };
        let mark = match kind {
            AnswerKind::Reply => Mark::Answered,
            AnswerKind::Forward => Mark::Forwarded,
        };
        let order = Order {
            folder: which.folder.clone(),
            uid_validity: which.uid_validity,
            uids: vec![which.uid],
            action: Action::Mark {
                add: vec![mark],
                remove: Vec::new(),
            },
        };
        let marked = carried_out(&self.app, &self.session, self.ticket, &order);
        match timeout(MARK_WITHIN, marked).await {
            Ok(Ok(())) => {}
            other => tracing::debug!(?other, "the letter that was answered is not marked"),
        }
    }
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
