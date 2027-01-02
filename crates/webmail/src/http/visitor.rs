use std::net::IpAddr;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::header::{
    AsHeaderName, CACHE_CONTROL, CONTENT_SECURITY_POLICY, HOST, ORIGIN, X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::time::timeout;

use super::Shared;
use super::wire::{Code, Failure};
use crate::address::Host;
use crate::config::BasePath;

const REAL_ADDRESS: &str = "x-real-ip";
const ANSWER_WITHIN: Duration = Duration::from_secs(30);
const OWN_HEADER: &str = "x-keel-mail";
const FIXED: [(&str, &str); 6] = [
    ("cache-control", "no-store"),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
    ("referrer-policy", "no-referrer"),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
];

const LETTER: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; \
    form-action 'none'; base-uri 'none'; frame-ancestors 'self'; \
    sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox";
const FOREIGN: &str = "default-src 'none'; base-uri 'none'; form-action 'none'; \
    frame-ancestors 'none'; sandbox";
const LASTING: &str = "public, max-age=31536000, immutable";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Letter,
    Foreign,
    Lasting,
}

#[derive(Clone)]
pub(crate) struct Visitor {
    pub(crate) address: IpAddr,
    pub(crate) host: Host,
}

impl Visitor {
    fn of(headers: &HeaderMap) -> Option<Self> {
        Some(Self {
            address: only(headers, REAL_ADDRESS)?.parse().ok()?,
            host: Host::parse(only(headers, HOST)?)?,
        })
    }

    fn sent(&self, headers: &HeaderMap) -> bool {
        only(headers, ORIGIN) == Some(self.host.origin().as_str())
            && only(headers, OWN_HEADER) == Some("1")
    }
}

pub(crate) async fn admit(
    State(shared): State<Shared>,
    mut request: Request,
    next: Next,
) -> Response {
    let visitor = Visitor::of(request.headers());
    let host = visitor.as_ref().map(|visitor| visitor.host.clone());
    let is_read = matches!(*request.method(), Method::GET | Method::HEAD);
    let mut response = match visitor {
        None => Failure::from(Code::BadRequest).into_response(),
        Some(visitor) if is_read || visitor.sent(request.headers()) => {
            request.extensions_mut().insert(visitor);
            timeout(ANSWER_WITHIN, next.run(request))
                .await
                .unwrap_or_else(|_| Failure::from(Code::TooSlow).into_response())
        }
        Some(_) => Failure::from(Code::WrongOrigin).into_response(),
    };
    let kind = response.extensions().get::<Kind>().copied();
    dress(response.headers_mut(), host.as_ref(), &shared.base);
    if let Some(kind) = kind {
        dress_apart(response.headers_mut(), kind);
    }
    response
}

fn dress_apart(headers: &mut HeaderMap, kind: Kind) {
    let policy = match kind {
        Kind::Letter => LETTER,
        Kind::Foreign => FOREIGN,
        Kind::Lasting => {
            headers.insert(CACHE_CONTROL, HeaderValue::from_static(LASTING));
            return;
        }
    };
    headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(policy));
    if kind == Kind::Letter {
        headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
        headers.insert("x-dns-prefetch-control", HeaderValue::from_static("off"));
    }
}

fn dress(headers: &mut HeaderMap, host: Option<&Host>, base: &BasePath) {
    let own = match host {
        None => "'none'".to_owned(),
        Some(host) if host.is_literal() => "'self'".to_owned(),
        Some(host) => format!("{}{}/", host.origin(), base.prefix()),
    };
    let policy = format!(
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
         font-src 'self'; connect-src {own}; form-action {own}; frame-src {own}; \
         base-uri 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'"
    );
    let policy = HeaderValue::try_from(policy)
        .unwrap_or_else(|_| HeaderValue::from_static("default-src 'none'"));
    headers.insert(CONTENT_SECURITY_POLICY, policy);
    for (name, value) in FIXED {
        headers.insert(name, HeaderValue::from_static(value));
    }
}

fn only(headers: &HeaderMap, name: impl AsHeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?;
    values
        .next()
        .is_none()
        .then(|| value.to_str().ok())
        .flatten()
}
