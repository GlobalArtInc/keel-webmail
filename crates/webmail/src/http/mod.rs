mod cookies;
mod listen;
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
use crate::browsers::{Browser, Browsers, mark};
use crate::checks::Checks;
use crate::config::BasePath;
use crate::guard::{Guard, Subject};
use crate::secret::Secret;
use crate::session::{Session, Sessions};
use crate::source::{Purpose, Refusal, Source};
pub(crate) use listen::listen;
use visitor::{Visitor, admit};
use wire::{Code, Failure, Me, SignIn};

const BODY_MAX: usize = 16 * 1024;
const PASSWORD_MAX: usize = 1024;
const FAILS_AFTER: Duration = Duration::from_secs(3);

pub(crate) type Shared = Arc<App>;

pub(crate) struct App {
    base: BasePath,
    source: Arc<dyn Source>,
    checks: Checks,
    sessions: Arc<Sessions>,
    browsers: Arc<Browsers>,
    guard: Arc<Guard>,
}

impl App {
    pub(crate) fn new(
        base: BasePath,
        source: Arc<dyn Source>,
        checks: Checks,
        sessions: Arc<Sessions>,
        browsers: Arc<Browsers>,
        guard: Arc<Guard>,
    ) -> Self {
        Self {
            base,
            source,
            checks,
            sessions,
            browsers,
            guard,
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

    async fn resumed(&self, headers: &HeaderMap) -> Result<Session, Failure> {
        let key = cookies::session(headers).ok_or(Code::SignedOut)?;
        let session = self
            .stored(move |sessions, _| sessions.resume(&key))
            .await?;
        Ok(session.ok_or(Code::SignedOut)?)
    }

    async fn judged(
        &self,
        session: Session,
        outcome: Result<(), Refusal>,
    ) -> Result<Address, Failure> {
        let address = session.address;
        match outcome {
            Ok(()) => Ok(address),
            Err(Refusal::Denied) => {
                tracing::warn!(mailbox = %address, "the password no longer fits, every session ends");
                self.checks.forget_mailbox(address.digest());
                self.stored(move |sessions, _| sessions.end_all(&address))
                    .await?;
                Err(Code::SignedOut.into())
            }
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
        .method_not_allowed_fallback(wrong_method);
    let whole = if shared.base.is_root() {
        api
    } else {
        Router::new().nest(shared.base.prefix(), api)
    };
    whole
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(BODY_MAX))
        .layer(from_fn_with_state(shared.clone(), admit))
        .with_state(shared)
}

async fn not_found() -> Failure {
    Code::NotFound.into()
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
        Some(address) => {
            app.source
                .sign_in(address, &form.password, Purpose::SignIn)
                .await
        }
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
    let me = Me {
        address: address.to_string(),
    };
    let (key, browser) = app
        .stored(move |sessions, browsers| {
            let key = sessions.begin(&address, &form.password, remember)?;
            browsers.remember(&browser, &address)?;
            if let Some(former) = former {
                sessions.end(&former)?;
            }
            Ok((key, browser))
        })
        .await?;
    tracing::info!(client = %visitor.address, mailbox = me.address, "signed in");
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
        app.stored(move |sessions, _| sessions.end(&key)).await?;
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
    let session = app.resumed(headers).await?;
    let outcome = app.checks.ask(&session).await;
    let address = app.judged(session, outcome).await?;
    app.checks.forget_mailbox(address.digest());
    let browser = Browser::fresh()?;
    let (count, browser) = app
        .stored(move |sessions, browsers| {
            let count = sessions.end_all(&address)?;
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
    let session = app.resumed(headers).await?;
    let outcome = app.checks.check(&session).await;
    let address = app.judged(session, outcome).await?;
    Ok(Me {
        address: address.to_string(),
    })
}
