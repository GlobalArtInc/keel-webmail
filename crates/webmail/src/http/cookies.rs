use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue};

use crate::browsers::{Browser, KNOWN_FOR};
use crate::config::BasePath;
use crate::session::{Key, LONGEST};

const SESSION: &str = "keel_mail";
const BROWSER: &str = "keel_mail_known";

pub(crate) struct Cookies {
    session: String,
    browser: String,
    attributes: String,
}

impl Cookies {
    pub(crate) fn new(base: &BasePath) -> Self {
        let prefix = if base.is_root() {
            "__Host-"
        } else {
            "__Secure-"
        };
        Self {
            session: format!("{prefix}{SESSION}"),
            browser: format!("{prefix}{BROWSER}"),
            attributes: format!(
                "Path={}; Secure; HttpOnly; SameSite=Strict",
                base.cookie_path()
            ),
        }
    }

    pub(crate) fn session(&self, headers: &HeaderMap) -> Option<Key> {
        Key::parse(only(headers, &self.session)?)
    }

    pub(crate) fn browser(&self, headers: &HeaderMap) -> Option<Browser> {
        Browser::parse(only(headers, &self.browser)?)
    }

    pub(crate) fn give_session(&self, headers: &mut HeaderMap, key: &Key, remember: bool) {
        let age = remember.then_some(LONGEST);
        self.give(headers, &self.session, &key.text(), age);
    }

    pub(crate) fn give_browser(&self, headers: &mut HeaderMap, browser: &Browser) {
        self.give(headers, &self.browser, &browser.text(), Some(KNOWN_FOR));
    }

    pub(crate) fn take_session(&self, headers: &mut HeaderMap) {
        self.give(headers, &self.session, "", Some(0));
    }

    fn give(&self, headers: &mut HeaderMap, name: &str, value: &str, age: Option<u64>) {
        let age = age.map_or_else(String::new, |age| format!("; Max-Age={age}"));
        let text = format!("{name}={value}; {}{age}", self.attributes);
        match HeaderValue::try_from(text) {
            Ok(mut value) => {
                value.set_sensitive(true);
                headers.append(SET_COOKIE, value);
            }
            Err(_) => tracing::error!("a cookie does not fit a header"),
        }
    }
}

fn only<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|line| line.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(own, _)| *own == name)
        .map(|(_, value)| value);
    let value = values.next()?;
    values.next().is_none().then_some(value)
}
