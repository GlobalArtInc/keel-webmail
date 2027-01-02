use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{FromRequest, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use super::acting::carried_out;
use super::opening::{opened, piece};
use super::reading::{Number, entered};
use super::wire::{Code, Failure, Send, Sent, SentState};
use super::{Shared, refused};
use crate::connections::Ticket;
use crate::letter::{
    AnswerKind, Attached, Composed, Draft, FILES_BYTES_MAX, Thread, charset_of, file_type, hidden,
};
use crate::outbox::{Entered, Outcome, Turn};
use crate::sent::Stage;
use crate::session::Session;
use crate::source::{Action, Mark, Order, PIECE, Part, Refusal, Which};
use crate::submit::Failed;
use crate::unpack::Unpacker;

const COPY_WITHIN: Duration = Duration::from_mins(1);
const MARK_WITHIN: Duration = Duration::from_secs(10);
const ORIGINAL_WITHIN: Duration = Duration::from_secs(30);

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
    let reading = app.outbox.readers.take(session.name).await;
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

async fn in_time<T>(read: impl Future<Output = Result<T, Refusal>>) -> Result<T, Refusal> {
    let late = |_| Err(Refusal::unavailable("a letter was not read in time"));
    timeout(ORIGINAL_WITHIN, read).await.unwrap_or_else(late)
}

struct Sending {
    app: Shared,
    session: Session,
    ticket: Ticket,
    draft: Arc<Draft>,
}

impl Sending {
    async fn carry(&self, turn: &Turn) -> Outcome {
        let uploads = &self.app.uploads;
        let (session, chosen) = (&self.session.name, &self.draft.uploads);
        let own = uploads.whole(session, chosen).await?;
        let size = own.iter().map(|file| file.size).sum();
        let left = FILES_BYTES_MAX.checked_sub(size);
        let left = left.ok_or(Code::LetterTooLarge)?;
        let _places = turn.begin().await.ok_or(Code::Internal)?;
        let mut files = self.forwarded(left).await?;
        files.extend(own);
        let thread = self.thread().await?;
        let address = &self.session.address;
        let outbox = &self.app.outbox;
        let letter = outbox.compose(address, &self.draft, thread, files);
        let letter = letter.await?;
        if let Err(failed) = turn.submit(&self.session, &self.draft, &letter).await {
            return self.explained(failed).await;
        }
        uploads.remove(session, chosen);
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

    async fn forwarded(&self, mut left: u64) -> Result<Vec<Attached>, Failure> {
        let mut files = Vec::new();
        let Some((AnswerKind::Forward, which)) = &self.draft.answers else {
            return Ok(files);
        };
        if self.draft.parts.is_empty() {
            return Ok(files);
        }
        let original = self
            .of_original(opened(&self.app, &self.session, self.ticket, which))
            .await?;
        for path in &self.draft.parts {
            let part = original.0.parts.iter().find(|part| part.path == *path);
            let part = part.ok_or(Code::OriginalGone)?;
            files.push(self.file(which, part, &mut left).await?);
        }
        Ok(files)
    }

    async fn file(&self, which: &Which, part: &Part, left: &mut u64) -> Result<Attached, Failure> {
        let kept = Arc::new(self.app.outbox.file().await?);
        let mut unpacker = Unpacker::new(part.encoding);
        let mut size = 0;
        let mut from = 0u32;
        loop {
            let ticket = self.ticket().await?;
            let read = piece(&self.app, &self.session, ticket, which, &part.path, from);
            let read = self.of_original(read).await?;
            let is_last = read.len() < PIECE;
            let length = u32::try_from(read.len()).ok();
            let next = length.and_then(|length| from.checked_add(length));
            from = next.ok_or(Code::LetterTooLarge)?;
            let mut bytes = unpacker.take(read);
            if is_last {
                unpacker.finish(&mut bytes);
            }
            let length = bytes.len() as u64;
            *left = left.checked_sub(length).ok_or(Code::LetterTooLarge)?;
            let (file, at) = (kept.clone(), size);
            let written = spawn_blocking(move || file.write(&bytes, at)).await;
            let written = written.map_err(io::Error::other).flatten();
            written.map_err(Failure::of_files)?;
            size += length;
            if is_last {
                let kind = file_type(&part.kind);
                return Ok(Attached {
                    name: part.name.clone(),
                    charset: charset_of(&kind, &part.charset),
                    kind,
                    size,
                    kept,
                });
            }
        }
    }

    async fn ticket(&self) -> Result<Ticket, Failure> {
        let fresh = self.app.connections.ticket();
        let name = self.session.name;
        let lasts = self.app.stored(move |sessions, _| sessions.lasts(&name));
        Ok(if lasts.await? { fresh } else { self.ticket })
    }

    async fn of_original<T>(
        &self,
        read: impl Future<Output = Result<T, Refusal>>,
    ) -> Result<T, Failure> {
        match in_time(read).await {
            Err(Refusal::NoFolder | Refusal::FolderChanged | Refusal::NoLetter) => {
                Err(Code::OriginalGone.into())
            }
            outcome => self.app.judged(&self.session.address, outcome).await,
        }
    }

    async fn thread(&self) -> Result<Thread, Failure> {
        let Some((AnswerKind::Reply, which)) = &self.draft.answers else {
            return Ok(Thread::default());
        };
        match in_time(self.fields_of_thread(which)).await {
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

    async fn fields_of_thread(&self, which: &Which) -> Result<Vec<u8>, Refusal> {
        let connections = &self.app.connections;
        loop {
            let mut lease = connections.lease(&self.session, self.ticket).await?;
            let outcome = lease.mailbox.thread(which).await;
            if let Some(outcome) = connections.settle(lease, outcome) {
                return outcome;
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
