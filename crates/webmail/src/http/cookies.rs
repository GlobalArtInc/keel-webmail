use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue};

use crate::browsers::{Browser, KNOWN_FOR};
use crate::session::{Key, LONGEST};

const SESSION: &str = "__Host-keel_mail";
const BROWSER: &str = "__Host-keel_mail_known";
const ATTRIBUTES: &str = "Path=/; Secure; HttpOnly; SameSite=Strict";

pub(crate) fn has_session(headers: &HeaderMap) -> bool {
    only(headers, SESSION).is_some()
}

pub(crate) fn session(headers: &HeaderMap) -> Option<Key> {
    Key::parse(str::from_utf8(only(headers, SESSION)?).ok()?)
}

pub(crate) fn browser(headers: &HeaderMap) -> Option<Browser> {
    Browser::parse(str::from_utf8(only(headers, BROWSER)?).ok()?)
}

pub(crate) fn give_session(headers: &mut HeaderMap, key: &Key, remember: bool) {
    give(headers, SESSION, &key.text(), remember.then_some(LONGEST));
}

pub(crate) fn give_browser(headers: &mut HeaderMap, browser: &Browser) {
    give(headers, BROWSER, &browser.text(), Some(KNOWN_FOR));
}

pub(crate) fn take_session(headers: &mut HeaderMap) {
    give(headers, SESSION, "", Some(0));
}

fn give(headers: &mut HeaderMap, name: &str, value: &str, age: Option<u64>) {
    let age = age.map_or_else(String::new, |age| format!("; Max-Age={age}"));
    match HeaderValue::try_from(format!("{name}={value}; {ATTRIBUTES}{age}")) {
        Ok(mut value) => {
            value.set_sensitive(true);
            headers.append(SET_COOKIE, value);
        }
        Err(_) => tracing::error!("a cookie does not fit a header"),
    }
}

fn only<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a [u8]> {
    let mut values = headers
        .get_all(COOKIE)
        .iter()
        .flat_map(|line| line.as_bytes().split(|byte| *byte == b';'))
        .filter_map(|pair| {
            let pair = pair.trim_ascii();
            let at = pair.iter().position(|byte| *byte == b'=')?;
            (pair[..at] == *name.as_bytes()).then(|| &pair[at + 1..])
        });
    let value = values.next()?;
    values.next().is_none().then_some(value)
}
