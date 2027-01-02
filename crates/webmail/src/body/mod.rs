mod clean;
mod limits;
mod links;
mod plain;
mod style;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mail_parser::html_to_text;
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

pub(crate) use clean::{Picture, Pictures};

use crate::source::{TextPart, whole_text};

const WITHIN: Duration = Duration::from_secs(2);
const MEASURED_WITHIN: Duration = Duration::from_millis(500);
const AT_ONCE: usize = 4;
const STYLE: &str = "\
body{margin:16px;font:14px/1.5 system-ui,sans-serif;color:#1b1b1f;background:#fff;\
overflow-wrap:anywhere}\
img,table{max-width:100%}\
pre,.text{white-space:pre-wrap}\
.real{all:initial;margin:0 4px;padding:0 5px;border-radius:4px;\
font:12px/1.5 system-ui,sans-serif;color:#7a3e00;background:#fff0d6;overflow-wrap:anywhere}";

static TURNS: Semaphore = Semaphore::const_new(AT_ONCE);

pub(crate) struct Coded {
    pub(crate) bytes: Vec<u8>,
    pub(crate) part: TextPart,
    pub(crate) is_cut: bool,
}

struct Written {
    text: String,
    is_html: bool,
    is_cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Body {
    pub(crate) page: String,
    pub(crate) has_remote_pictures: bool,
    pub(crate) is_reduced: bool,
    pub(crate) pictures: BTreeSet<String>,
}

impl Body {
    pub(crate) fn empty(is_reduced: bool) -> Self {
        Self {
            page: page(""),
            has_remote_pictures: false,
            is_reduced,
            pictures: BTreeSet::new(),
        }
    }
}

pub(crate) async fn body(coded: Coded, pictures: Pictures) -> Option<Body> {
    let written = spawn_blocking(move || {
        let (text, is_cut) = whole_text(&coded.bytes, &coded.part);
        Written {
            text,
            is_html: coded.part.is_html,
            is_cut: is_cut || coded.is_cut,
        }
    });
    shown(written.await.ok()?, pictures).await
}

async fn shown(written: Written, pictures: Pictures) -> Option<Body> {
    let written = Arc::new(written);
    if written.is_html && !written.is_cut {
        let (own, turn) = (written.clone(), TURNS.acquire().await.ok()?);
        let work = spawn_blocking(move || {
            let _turn = turn;
            clean::cleaned(&own.text, pictures, Instant::now() + MEASURED_WITHIN)
        });
        match timeout(WITHIN, work).await {
            Ok(Ok(Some(cleaned))) => {
                return Some(Body {
                    page: page(&cleaned.html),
                    has_remote_pictures: cleaned.has_remote_pictures,
                    is_reduced: false,
                    pictures: cleaned.pictures,
                });
            }
            Ok(Ok(None)) => tracing::debug!("a letter over the limits is shown as text"),
            Ok(Err(_)) => tracing::error!("a fault while a letter was cleaned"),
            Err(_) => tracing::warn!("a letter took too long to clean"),
        }
    }
    let work = spawn_blocking(move || {
        let text = match written.is_html {
            true => plain::marked_up(&html_to_text(&written.text)),
            false => plain::marked_up(&written.text),
        };
        Body {
            page: page(&text),
            has_remote_pictures: false,
            is_reduced: written.is_html || written.is_cut,
            pictures: BTreeSet::new(),
        }
    });
    work.await.ok()
}

#[cfg(fuzzing)]
pub(crate) fn assert_cleans(html: &str) {
    const ADDRESS: &str = "part?part=2";
    let picture = Picture {
        path: "2".to_owned(),
        address: ADDRESS.to_owned(),
    };
    let pictures = Pictures::from([("a".to_owned(), picture)]);
    let until = Instant::now() + MEASURED_WITHIN;
    if let Some(cleaned) = clean::cleaned(html, pictures, until) {
        clean::checking::assert_is_harmless(&cleaned.html, ADDRESS);
    }
    let text = plain::marked_up(html);
    assert!(!text.contains("<script") && !text.contains("<img"));
}

fn page(body: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <style>{STYLE}</style></head><body>{body}</body></html>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(text: String) -> Written {
        Written {
            text,
            is_html: true,
            is_cut: false,
        }
    }

    #[tokio::test]
    async fn html_is_cleaned_and_text_is_escaped() {
        let sent = "<p>a</p><script>b</script>";
        let body = shown(html(sent.to_owned()), Pictures::new()).await.unwrap();
        assert!(body.page.ends_with("<body><p>a</p></body></html>"));
        assert!(!body.is_reduced);
        let written = Written {
            is_html: false,
            ..html(sent.to_owned())
        };
        let body = shown(written, Pictures::new()).await.unwrap();
        assert!(body.page.contains("&lt;script&gt;b&lt;/script&gt;"));
        assert!(!body.is_reduced);
    }

    #[tokio::test]
    async fn a_letter_over_a_limit_is_shown_as_text() {
        let deep = format!(
            "{}<b>deep</b> & <img src=https://evil.example>",
            "<div>".repeat(5000)
        );
        let cut = Written {
            is_cut: true,
            ..html("<p>deep".to_owned())
        };
        for written in [html(deep), cut] {
            let body = shown(written, Pictures::new()).await.unwrap();
            assert!(body.is_reduced);
            assert!(body.page.contains("deep") && !body.page.contains("<b>"));
            assert!(!body.page.contains("<img"));
        }
    }
}
