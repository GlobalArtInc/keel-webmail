mod cookies;
mod visitor;
pub(crate) mod wire;

#[cfg(test)]
mod tests;

use std::io;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};

use crate::address::Address;
use crate::browsers::{Browser, Browsers, mark};
use crate::config::BasePath;
use crate::guard::{Guard, Subject};
use crate::secret::Secret;
use crate::session::{Session, Sessions};
use crate::source::{Refusal, Source};
use cookies::Cookies;
use visitor::{Visitor, admit};
use wire::{Code, Failure, Me, SignIn};

const BODY_MAX: usize = 16 * 1024;
const PASSWORD_MAX: usize = 1024;

pub(crate) type Shared = Arc<App>;

pub(crate) struct App {
    base: BasePath,
    cookies: Cookies,
    source: Box<dyn Source>,
    sessions: Arc<Sessions>,
    browsers: Arc<Browsers>,
    guard: Arc<Guard>,
}

impl App {
    pub(crate) fn new(
        base: BasePath,
        source: Box<dyn Source>,
        sessions: Arc<Sessions>,
        browsers: Arc<Browsers>,
        guard: Arc<Guard>,
    ) -> Self {
        Self {
            cookies: Cookies::new(&base),
            base,
            source,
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
        let key = self.cookies.session(headers).ok_or(Code::SignedOut)?;
        let session = self
            .stored(move |sessions, _| sessions.resume(&key))
            .await?;
        Ok(session.ok_or(Code::SignedOut)?)
    }

    fn left(&self, code: StatusCode) -> Response {
        let mut response = code.into_response();
        self.cookies.take_session(response.headers_mut());
        response
    }

    fn refused(&self, failure: Failure) -> Response {
        let is_signed_out = failure.code() == Code::SignedOut;
        let mut response = failure.into_response();
        if is_signed_out {
            self.cookies.take_session(response.headers_mut());
        }
        response
    }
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
    let Ok(Json(form)) = body else {
        return Err(Code::BadRequest.into());
    };
    let address = Address::complete(&form.login, &visitor.host);
    let browser = app.cookies.browser(&headers);
    let subject = subject(&app, address.as_ref(), browser.as_ref()).await?;
    let attempt = app
        .guard
        .begin(visitor.address, subject, Instant::now())
        .map_err(|wait| {
            tracing::warn!(client = %visitor.address, "too many failed sign-ins");
            Failure::too_many(wait)
        })?;
    let Some(address) = address.filter(|_| is_sendable(&form.password)) else {
        return Err(Code::SignInFailed.into());
    };
    match app.source.sign_in(&address, &form.password).await {
        Ok(mailbox) => {
            attempt.forgive();
            mailbox.sign_out().await;
        }
        Err(Refusal::Denied) => {
            tracing::warn!(client = %visitor.address, "a sign-in was refused");
            return Err(Code::SignInFailed.into());
        }
        Err(Refusal::Unavailable(reason)) => {
            attempt.forgive();
            tracing::error!(reason, "the mail server is unavailable");
            return Err(Code::MailUnavailable.into());
        }
    }
    let former = app.cookies.session(&headers);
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
    app.cookies.give_session(headers, &key, remember);
    app.cookies.give_browser(headers, &browser);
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
    if let Some(key) = app.cookies.session(&headers) {
        app.stored(move |sessions, _| sessions.end(&key)).await?;
    }
    Ok(app.left(StatusCode::NO_CONTENT))
}

async fn sign_out_everywhere(State(app): State<Shared>, headers: HeaderMap) -> Response {
    let ended = async {
        let session = app.resumed(&headers).await?;
        app.stored(move |sessions, _| sessions.end_all(&session.address))
            .await
    };
    match ended.await {
        Ok(count) => {
            tracing::info!(count, "signed out everywhere");
            app.left(StatusCode::NO_CONTENT)
        }
        Err(failure) => app.refused(failure),
    }
}

async fn me(State(app): State<Shared>, headers: HeaderMap) -> Response {
    match seen(&app, &headers).await {
        Ok(me) => Json(me).into_response(),
        Err(failure) => app.refused(failure),
    }
}

async fn seen(app: &App, headers: &HeaderMap) -> Result<Me, Failure> {
    let Session { address, password } = app.resumed(headers).await?;
    match app.source.sign_in(&address, &password).await {
        Ok(mailbox) => {
            mailbox.sign_out().await;
            Ok(Me {
                address: address.to_string(),
            })
        }
        Err(Refusal::Denied) => {
            tracing::warn!(mailbox = %address, "the password no longer fits, every session ends");
            app.stored(move |sessions, _| sessions.end_all(&address))
                .await?;
            Err(Code::SignedOut.into())
        }
        Err(Refusal::Unavailable(reason)) => {
            tracing::error!(reason, "the mail server is unavailable");
            Err(Code::MailUnavailable.into())
        }
    }
}
