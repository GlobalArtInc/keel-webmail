use axum::extract::State;
use axum::http::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_TYPE, LOCATION, VARY};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

use super::Shared;
use super::visitor::Kind;
use super::wire::{Code, Failure};
use crate::config::BasePath;
use crate::page::Files;

const INDEX: &str = "index.html";
const PACKED: &str = ".br";
const HASH: usize = 8;
const ANY_BYTES: &str = "application/octet-stream";
const TYPES: [(&str, &str); 8] = [
    ("html", "text/html; charset=utf-8"),
    ("js", "text/javascript; charset=utf-8"),
    ("css", "text/css; charset=utf-8"),
    ("json", "application/json"),
    ("svg", "image/svg+xml"),
    ("woff2", "font/woff2"),
    ("woff", "font/woff"),
    ("txt", "text/plain; charset=utf-8"),
];

pub(super) async fn page(
    State(app): State<Shared>,
    method: Method,
    address: Uri,
    headers: HeaderMap,
) -> Response {
    let is_read = matches!(method, Method::GET | Method::HEAD);
    let rest = address.path().strip_prefix(app.base.prefix());
    let answer = match rest.filter(|_| is_read) {
        Some("") if !app.base.is_root() => Some(moved(&app.base)),
        Some("/") => shown(app.files, INDEX, &headers),
        Some(rest) => rest
            .strip_prefix('/')
            .and_then(|name| shown(app.files, name, &headers)),
        None => None,
    };
    answer.unwrap_or_else(|| Failure::from(Code::NotFound).into_response())
}

fn moved(base: &BasePath) -> Response {
    let to = format!("{}/", base.prefix());
    (StatusCode::TEMPORARY_REDIRECT, [(LOCATION, to)]).into_response()
}

fn shown(files: Files, name: &str, headers: &HeaderMap) -> Option<Response> {
    if name.starts_with('.') || name.ends_with(PACKED) {
        return None;
    }
    let plain = files(name)?;
    let packed = files(&format!("{name}{PACKED}"));
    let has_packed = packed.is_some();
    let packed = packed.filter(|_| takes_packed(headers));
    let is_packed = packed.is_some();
    let mut response = packed.unwrap_or(plain).into_response();
    let head = response.headers_mut();
    head.insert(CONTENT_TYPE, HeaderValue::from_static(kind(name)));
    if has_packed {
        head.insert(VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if is_packed {
        head.insert(CONTENT_ENCODING, HeaderValue::from_static("br"));
    }
    if has_hash(name) {
        response.extensions_mut().insert(Kind::Lasting);
    }
    Some(response)
}

fn kind(name: &str) -> &'static str {
    let ending = name.rsplit_once('.').map(|(_, ending)| ending);
    let found = TYPES.iter().find(|(own, _)| Some(*own) == ending);
    found.map_or(ANY_BYTES, |(_, kind)| kind)
}

fn has_hash(name: &str) -> bool {
    let stem = name.rsplit_once('.').map(|(stem, _)| stem);
    let hash = stem.and_then(|stem| stem.rsplit_once('-'));
    hash.is_some_and(|(_, hash)| {
        let is_own = |mark: u8| mark.is_ascii_uppercase() || (b'2'..=b'7').contains(&mark);
        hash.len() == HASH && hash.bytes().all(is_own)
    })
}

fn takes_packed(headers: &HeaderMap) -> bool {
    let sent = headers.get_all(ACCEPT_ENCODING).iter();
    let mut offers = sent
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','));
    offers.any(|offer| {
        let (name, weight) = offer.split_once(';').unwrap_or((offer, ""));
        name.trim().eq_ignore_ascii_case("br") && !is_nothing(weight)
    })
}

fn is_nothing(weight: &str) -> bool {
    let weight = weight.trim().to_ascii_lowercase();
    let number = weight.strip_prefix("q=").map(str::parse);
    number == Some(Ok(0.0_f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_name_with_the_hash_of_the_build_lasts() {
        for (name, wanted) in [
            ("main-4GOZ7ABC.js", true),
            ("media/ibm-plex-sans-latin-400-normal-QWERTY23.woff2", true),
            ("index.html", false),
            ("mark.svg", false),
            ("words/ru.json", false),
            ("media/ibm-plex-sans-licence.txt", false),
            ("main-4GOZ7AB.js", false),
            ("main-4goz7abc.js", false),
            ("main-4GOZ7ABC", false),
        ] {
            assert_eq!(has_hash(name), wanted, "{name}");
        }
    }

    #[test]
    fn a_packed_file_goes_to_whoever_asks_for_it() {
        for (sent, wanted) in [
            ("gzip, deflate, br, zstd", true),
            ("BR;q=0.5", true),
            ("gzip", false),
            ("gzip, br;q=0", false),
            ("br; q=0.000", false),
            ("*", false),
            ("", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(ACCEPT_ENCODING, HeaderValue::from_static(sent));
            assert_eq!(takes_packed(&headers), wanted, "{sent}");
        }
        assert!(!takes_packed(&HeaderMap::new()));
    }
}
