mod acting;
mod cookies;
mod events;
mod fetching;
mod listen;
mod opening;
mod reading;
mod sending;
mod showing;
mod uploading;
mod visitor;
pub(crate) mod wire;

#[cfg(test)]
mod tests;

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tokio::time::sleep_until;

use crate::address::Address;
use crate::body::Turns;
use crate::browsers::{Browser, Browsers, mark};
use crate::checks::Checks;
use crate::config::BasePath;
use crate::connections::{Connections, Ticket};
use crate::guard::{Guard, Subject};
use crate::outbox::Outbox;
use crate::page::{Files, built_in};
use crate::secret::Secret;
use crate::session::{Session, Sessions};
use crate::source::Refusal;
use crate::uploads::Uploads;
use crate::watches::Watches;
use fetching::Downloads;
pub(crate) use listen::listen;
use visitor::{Visitor, admit};
use wire::{Code, Failure, Me, SignIn};

const BODY_MAX: usize = 16 * 1024;
const SEND_MAX: usize = 512 * 1024;
const PIECE_MAX: usize = 512 * 1024;
const PASSWORD_MAX: usize = 1024;
const FAILS_AFTER: Duration = Duration::from_secs(3);

pub(crate) type Shared = Arc<App>;

pub(crate) struct App {
    base: BasePath,
    connections: Arc<Connections>,
    checks: Arc<Checks>,
    sessions: Arc<Sessions>,
    browsers: Arc<Browsers>,
    guard: Arc<Guard>,
    watches: Arc<Watches>,
    outbox: Arc<Outbox>,
    uploads: Arc<Uploads>,
    turns: Turns,
    downloads: Downloads,
    files: Files,
}

impl App {
    pub(crate) fn new(
        base: BasePath,
        turns: Turns,
        sessions: Arc<Sessions>,
        browsers: Arc<Browsers>,
        guard: Arc<Guard>,
        watches: Arc<Watches>,
        outbox: Arc<Outbox>,
    ) -> Self {
        let checks = watches.checks();
        Self {
            base,
            turns,
            connections: checks.connections(),
            checks,
            sessions,
            browsers,
            guard,
            uploads: watches.uploads(),
            watches,
            outbox,
            downloads: Downloads::new(),
            files: built_in,
        }
    }

    async fn stored<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Sessions, &Browsers) -> io::Result<T> + Send + 'static,
    ) -> Result<T, Failure> {
        let (sessions, browsers) = (self.sessions.clone(), self.browsers.clone());
        let done = tokio::task::spawn_blocking(move || work(&sessions, &browsers)).await;
        Ok(done.map_err(io::Error::other)??)
    }

    async fn resumed(&self, headers: &HeaderMap) -> Result<(Session, Ticket), Failure> {
        let key = cookies::session(headers).ok_or(Code::SignedOut)?;
        let ticket = self.connections.ticket();
        let session = self
            .stored(move |sessions, _| sessions.resume(&key))
            .await?;
        Ok((session.ok_or(Code::SignedOut)?, ticket))
    }

    async fn judged<T>(
        &self,
        address: &Address,
        outcome: Result<T, Refusal>,
    ) -> Result<T, Failure> {
        match outcome {
            Ok(done) => Ok(done),
            Err(Refusal::Denied) => {
                tracing::warn!(mailbox = %address, "the password no longer fits, every session ends");
                let (address, watches) = (address.clone(), self.watches.clone());
                self.stored(move |_, _| watches.end_mailbox(&address))
                    .await?;
                Err(Code::SignedOut.into())
            }
            Err(Refusal::NoFolder) => Err(Code::NoFolder.into()),
            Err(Refusal::NoTrash) => Err(Code::NoTrash.into()),
            Err(Refusal::FolderChanged) => Err(Code::FolderChanged.into()),
            Err(Refusal::NoLetter) => Err(Code::NotFound.into()),
            Err(Refusal::Unreadable) => Err(away("the answer could not be read")),
            Err(Refusal::Unavailable(reason)) => Err(away(&reason)),
        }
    }
}

fn away(reason: &str) -> Failure {
    tracing::error!(reason, "the mail server is unavailable");
    Code::MailUnavailable.into()
}

fn refused(failure: Failure, headers: &HeaderMap) -> Response {
    let is_over = failure.code() == Code::SignedOut && cookies::has_session(headers);
    let mut response = failure.into_response();
    if is_over {
        cookies::take_session(response.headers_mut());
    }
    response
}

pub(crate) fn router(app: App) -> Router {
    let shared = Arc::new(app);
    let api = Router::new()
        .route("/api/sign-in", post(sign_in))
        .route("/api/sign-out", post(sign_out))
        .route("/api/sign-out-everywhere", post(sign_out_everywhere))
        .route("/api/me", get(me))
        .route("/api/events", get(events::events))
        .route("/api/m/{box}/folders", get(reading::folders))
        .route("/api/m/{box}/letter", get(opening::letter))
        .route("/api/m/{box}/letter/body", get(opening::body))
        .route("/api/m/{box}/letter/part", get(fetching::part))
        .route("/api/m/{box}/letter/raw", get(fetching::raw))
        .route("/api/m/{box}/letter/text", get(opening::quote))
        .route("/api/m/{box}/letters", get(reading::letters))
        .route("/api/m/{box}/letters/changes", get(reading::changes))
        .route("/api/m/{box}/letters/act", post(acting::act))
        .route(
            "/api/m/{box}/send",
            post(sending::send).layer(DefaultBodyLimit::max(SEND_MAX)),
        )
        .route("/api/m/{box}/uploads", post(uploading::begin))
        .route(
            "/api/m/{box}/uploads/{upload}",
            post(uploading::add).layer(DefaultBodyLimit::max(PIECE_MAX)),
        )
        .route(
            "/api/m/{box}/uploads/{upload}/remove",
            post(uploading::remove),
        )
        .method_not_allowed_fallback(wrong_method);
    let whole = if shared.base.is_root() {
        api
    } else {
        Router::new().nest(shared.base.prefix(), api)
    };
    whole
        .fallback(showing::page)
        .layer(DefaultBodyLimit::max(BODY_MAX))
        .layer(from_fn_with_state(shared.clone(), admit))
        .with_state(shared)
}

async fn wrong_method() -> Failure {
    Code::WrongMethod.into()
}

async fn sign_in(
    State(app): State<Shared>,
    Extension(visitor): Extension<Visitor>,
    headers: HeaderMap,
    body: Result<Json<SignIn>, JsonRejection>,
) -> Result<Response, Failure> {
    let start = tokio::time::Instant::now();
    let Ok(Json(form)) = body else {
        return Err(Code::BadRequest.into());
    };
    let address = Address::complete(&form.login, &visitor.host);
    let browser = cookies::browser(&headers);
    let subject = subject(&app, address.as_ref(), browser.as_ref()).await?;
    let attempt = app
        .guard
        .begin(visitor.address, subject, Instant::now())
        .map_err(|wait| {
            tracing::warn!(client = %visitor.address, "too many failed sign-ins");
            Failure::too_many(wait)
        })?;
    let address = address.filter(|_| is_sendable(&form.password));
    let outcome = match &address {
        Some(address) => app.connections.sign_in(address, &form.password).await,
        None => Err(Refusal::Denied),
    };
    let (address, mailbox) = match (address, outcome) {
        (Some(address), Ok(mailbox)) => (address, mailbox),
        (_, Err(Refusal::Unavailable(reason))) => {
            attempt.forgive();
            return Err(away(&reason));
        }
        _ => {
            drop(attempt);
            tracing::warn!(client = %visitor.address, "a sign-in was refused");
            sleep_until(start + FAILS_AFTER).await;
            return Err(Code::SignInFailed.into());
        }
    };
    attempt.forgive();
    mailbox.sign_out().await;
    let former = cookies::session(&headers);
    if let Some(former) = &former {
        app.checks.forget(&former.name());
    }
    let browser = browser.map_or_else(Browser::fresh, Ok)?;
    let remember = form.remember;
    let mailbox = address.to_string();
    let watches = app.watches.clone();
    let (key, number, browser) = app
        .stored(move |sessions, browsers| {
            let (key, number) = sessions.begin(&address, &form.password, remember)?;
            browsers.remember(&browser, &address)?;
            if let Some(former) = former
                && sessions.end(&former)?
            {
                watches.close(&former.name());
            }
            Ok((key, number, browser))
        })
        .await?;
    tracing::info!(client = %visitor.address, mailbox, "signed in");
    let me = Me {
        address: mailbox,
        number,
        can_send: app.outbox.can_send(),
    };
    let mut response = Json(me).into_response();
    let headers = response.headers_mut();
    cookies::give_session(headers, &key, remember);
    cookies::give_browser(headers, &browser);
    Ok(response)
}

async fn subject(
    app: &App,
    address: Option<&Address>,
    browser: Option<&Browser>,
) -> Result<Subject, Failure> {
    let Some(address) = address else {
        return Ok(Subject::Nobody);
    };
    if let Some(browser) = browser {
        let mark = mark(browser, address);
        if app.stored(move |_, browsers| browsers.knows(&mark)).await? {
            return Ok(Subject::Browser(mark));
        }
    }
    Ok(Subject::Mailbox(address.digest()))
}

fn is_sendable(password: &Secret) -> bool {
    let text = password.reveal();
    (1..=PASSWORD_MAX).contains(&text.len()) && !text.contains(['\0', '\r', '\n'])
}

async fn sign_out(State(app): State<Shared>, headers: HeaderMap) -> Result<Response, Failure> {
    if let Some(key) = cookies::session(&headers) {
        app.checks.forget(&key.name());
        let watches = app.watches.clone();
        app.stored(move |sessions, _| {
            if sessions.end(&key)? {
                watches.close(&key.name());
            }
            Ok(())
        })
        .await?;
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    cookies::take_session(response.headers_mut());
    Ok(response)
}

async fn sign_out_everywhere(State(app): State<Shared>, headers: HeaderMap) -> Response {
    match ended_everywhere(&app, &headers).await {
        Ok(browser) => {
            let mut response = StatusCode::NO_CONTENT.into_response();
            cookies::take_session(response.headers_mut());
            cookies::give_browser(response.headers_mut(), &browser);
            response
        }
        Err(failure) => refused(failure, &headers),
    }
}

async fn ended_everywhere(app: &App, headers: &HeaderMap) -> Result<Browser, Failure> {
    let (session, _) = app.resumed(headers).await?;
    let outcome = app.checks.ask(&session).await;
    app.judged(&session.address, outcome).await?;
    let address = session.address;
    let watches = app.watches.clone();
    let browser = Browser::fresh()?;
    let (count, browser) = app
        .stored(move |_, browsers| {
            let count = watches.end_mailbox(&address)?;
            browsers.forget_all(&address)?;
            browsers.remember(&browser, &address)?;
            Ok((count, browser))
        })
        .await?;
    tracing::info!(count, "signed out everywhere");
    Ok(browser)
}

async fn me(State(app): State<Shared>, headers: HeaderMap) -> Response {
    match seen(&app, &headers).await {
        Ok(me) => Json(me).into_response(),
        Err(failure) => refused(failure, &headers),
    }
}

async fn seen(app: &App, headers: &HeaderMap) -> Result<Me, Failure> {
    let (session, ticket) = app.resumed(headers).await?;
    let outcome = app.checks.check(&session, ticket).await;
    app.judged(&session.address, outcome).await?;
    Ok(Me {
        address: session.address.to_string(),
        number: session.number,
        can_send: app.outbox.can_send(),
    })
}
