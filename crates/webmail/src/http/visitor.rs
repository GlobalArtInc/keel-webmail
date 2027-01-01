use std::net::IpAddr;

use axum::extract::{Request, State};
use axum::http::header::{AsHeaderName, CONTENT_SECURITY_POLICY, HOST, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::Shared;
use super::wire::{Code, Failure};
use crate::address::Host;
use crate::config::BasePath;

const REAL_ADDRESS: &str = "x-real-ip";
const OWN_HEADER: &str = "x-keel-mail";
const FIXED: [(&str, &str); 6] = [
    ("cache-control", "no-store"),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
    ("referrer-policy", "no-referrer"),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
];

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
            next.run(request).await
        }
        Some(_) => Failure::from(Code::WrongOrigin).into_response(),
    };
    dress(response.headers_mut(), host.as_ref(), &shared.base);
    response
}

fn dress(headers: &mut HeaderMap, host: Option<&Host>, base: &BasePath) {
    let own = host.map_or_else(
        || "'none'".to_owned(),
        |host| format!("{}{}/", host.origin(), base.prefix()),
    );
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
