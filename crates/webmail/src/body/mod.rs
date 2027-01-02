mod child;
mod clean;
mod links;
mod plain;
mod style;
mod visible;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use mail_parser::html_to_text;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::spawn_blocking;
use tokio::time::timeout;

pub use child::{Cleaner, clean_letter};
pub(crate) use clean::{Picture, Pictures};

use crate::secret::Digest;
use crate::shares::Shares;
use crate::source::{TextPart, whole_text};

const TURN_WITHIN: Duration = Duration::from_secs(2);
const AT_ONCE: usize = 2;
const PER_MAILBOX: usize = 1;
const STYLE: &str = "\
body{margin:16px;font:14px/1.5 system-ui,sans-serif;color:#1b1b1f;background:#fff;\
overflow-wrap:anywhere}\
img,table{max-width:100%}\
pre,.text{white-space:pre-wrap}\
.real{all:initial;position:relative;direction:ltr;unicode-bidi:isolate-override;margin:0 4px;padding:0 5px;border-radius:4px;\
font:12px/1.5 system-ui,sans-serif;color:#7a3e00;background:#fff0d6;overflow-wrap:anywhere}";

pub(crate) struct Turns {
    cleaner: Cleaner,
    all: Arc<Semaphore>,
    own: Shares,
}

type Turn = (OwnedSemaphorePermit, OwnedSemaphorePermit);

impl Turns {
    pub(crate) fn new(cleaner: Cleaner) -> Self {
        Self {
            cleaner,
            all: Arc::new(Semaphore::new(AT_ONCE)),
            own: Shares::new(PER_MAILBOX),
        }
    }

    async fn take(&self, mailbox: Digest) -> Option<Turn> {
        let turn = async {
            let own = self.own.take(mailbox).await?;
            let one = self.all.clone().acquire_owned().await.ok()?;
            Some((own, one))
        };
        timeout(TURN_WITHIN, turn).await.ok().flatten()
    }
}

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

pub(crate) async fn body(
    turns: &Turns,
    mailbox: Digest,
    coded: Coded,
    pictures: Pictures,
) -> Option<Body> {
    let written = spawn_blocking(move || {
        let (text, is_cut) = whole_text(&coded.bytes, &coded.part);
        Written {
            text,
            is_html: coded.part.is_html,
            is_cut: is_cut || coded.is_cut,
        }
    });
    shown(turns, mailbox, written.await.ok()?, pictures).await
}

async fn shown(
    turns: &Turns,
    mailbox: Digest,
    written: Written,
    pictures: Pictures,
) -> Option<Body> {
    let written = Arc::new(written);
    if written.is_html && !written.is_cut {
        match turns.take(mailbox).await {
            Some(turn) => {
                let cleaner = turns.cleaner.clone();
                if let Some(body) = cleaned(cleaner, turn, written.clone(), pictures).await {
                    return Some(body);
                }
            }
            None => tracing::warn!("a letter waited too long for its turn to be cleaned"),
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

async fn cleaned(
    cleaner: Cleaner,
    turn: Turn,
    written: Arc<Written>,
    pictures: Pictures,
) -> Option<Body> {
    let work = tokio::spawn(async move {
        let cleaned = cleaner.cleaned(&written.text, &pictures).await;
        drop(turn);
        cleaned
    });
    match work.await {
        Ok(cleaned) => cleaned.map(|cleaned| Body {
            page: page(&cleaned.html),
            has_remote_pictures: cleaned.has_remote_pictures,
            is_reduced: false,
            pictures: cleaned.pictures,
        }),
        Err(_) => {
            tracing::error!("a fault while a letter was cleaned");
            None
        }
    }
}

#[cfg(fuzzing)]
pub(crate) fn assert_cleans(html: &str) {
    const ADDRESS: &str = "part?part=2";
    let picture = Picture {
        path: "2".to_owned(),
        address: ADDRESS.to_owned(),
    };
    let pictures = Pictures::from([("a".to_owned(), picture)]);
    let cleaned = clean::cleaned(html, pictures);
    clean::checking::assert_is_harmless(&cleaned.html, ADDRESS);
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
    use crate::address::Address;

    fn mailbox(name: &str) -> Digest {
        Address::parse(&format!("{name}@example.org"))
            .unwrap()
            .digest()
    }

    async fn opened(cleaner: Cleaner, written: Written) -> Body {
        let turns = Turns::new(cleaner);
        let body = shown(&turns, mailbox("anna"), written, Pictures::new());
        body.await.unwrap()
    }

    fn html(text: &str) -> Written {
        Written {
            text: text.to_owned(),
            is_html: true,
            is_cut: false,
        }
    }

    #[tokio::test]
    async fn html_is_cleaned_and_text_is_escaped() {
        let sent = "<p>a</p><script>b</script>";
        let body = opened(Cleaner::inside(), html(sent)).await;
        assert!(body.page.ends_with("<body><p>a</p></body></html>"));
        assert!(!body.is_reduced);
        let written = Written {
            is_html: false,
            ..html(sent)
        };
        let body = opened(Cleaner::inside(), written).await;
        assert!(body.page.contains("&lt;script&gt;b&lt;/script&gt;"));
        assert!(!body.is_reduced);
    }

    #[tokio::test]
    async fn a_letter_that_is_not_cleaned_is_shown_as_text() {
        let sent = "<div><b>deep</b> & <img src=https://evil.example>";
        let missing = Cleaner {
            program: "/no/such/program".into(),
            args: Vec::new(),
        };
        let cut = Written {
            is_cut: true,
            ..html(sent)
        };
        for (cleaner, written) in [(missing, html(sent)), (Cleaner::inside(), cut)] {
            let body = opened(cleaner, written).await;
            assert!(body.is_reduced);
            assert!(body.page.contains("deep") && !body.page.contains("<b>"));
            assert!(!body.page.contains("<img"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_letter_waits_for_its_turn_only_so_long_and_then_comes_as_text() {
        let turns = Turns::new(Cleaner::inside());
        let (anna, boris) = (mailbox("anna"), mailbox("boris"));
        let _held = turns.take(anna).await.unwrap();
        let letter = || html("<p>a <b>b</b></p>");
        let body = shown(&turns, anna, letter(), Pictures::new()).await;
        let body = body.unwrap();
        assert!(
            body.is_reduced && body.page.contains("a b"),
            "{}",
            body.page
        );
        let other = shown(&turns, boris, letter(), Pictures::new()).await;
        assert!(other.unwrap().page.contains("<b>b</b>"));
        let _other = turns.take(boris).await.unwrap();
        let last = shown(&turns, mailbox("clara"), letter(), Pictures::new()).await;
        assert!(last.unwrap().is_reduced);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_request_that_breaks_off_leaves_its_turn_to_the_process_until_that_is_dead() {
        let home = tempfile::tempdir().unwrap();
        let number = home.path().join("number");
        let script = "echo $$ >\"$0.new\"; mv \"$0.new\" \"$0\"; exec sleep 60";
        let turns = Turns::new(Cleaner {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into(), number.clone().into()],
        });
        let begun = async {
            loop {
                if let Ok(number) = std::fs::read_to_string(&number) {
                    return format!("/proc/{}", number.trim());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let process = tokio::select! {
            _ = shown(&turns, mailbox("anna"), html("<p>a</p>"), Pictures::new()) => panic!("an answer that nobody gave"),
            process = begun => process,
        };
        let is_alive = || std::path::Path::new(&process).exists();
        assert!(is_alive());
        assert_eq!(turns.all.available_permits(), AT_ONCE - 1);
        let whole = turns.all.acquire_many(AT_ONCE as u32);
        let _whole = timeout(Duration::from_secs(10), whole).await.unwrap();
        assert!(!is_alive());
    }
}
