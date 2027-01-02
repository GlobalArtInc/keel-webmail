use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use axum::http::header::{CONTENT_SECURITY_POLICY, SET_COOKIE};
use futures_util::StreamExt;
use futures_util::future::join_all;
use futures_util::stream::pending;
use mail_parser::{Encoding, MessageParser};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};
use tower::ServiceExt;

use super::*;
use crate::body::Cleaner;
use crate::config::Limits;
use crate::letter::testing::whole;
use crate::letter::{Composed, FILES_BYTES_MAX};
use crate::secret::Token;
use crate::secret::testing::{NEW, RIGHT, WRONG};
use crate::session::Clock;
use crate::source::{
    Action, Cursor, Detail, Difference, Flag, Flagged, Folder, FolderName, Letter, Mailbox, Mark,
    Order, PIECE, Page, Part, Person, Place, Role, Since, Source, Tell, TextPart, Which,
};
use crate::submit::testing::{Smtp, usual};

const START: u64 = 1_800_000_000;

#[derive(Default)]
struct Server {
    passwords: Mutex<HashMap<String, String>>,
    is_away: Mutex<bool>,
    is_stuck: Mutex<bool>,
    is_slow: Mutex<bool>,
    is_cut: Mutex<bool>,
    is_silent: Mutex<bool>,
    asked: AtomicUsize,
    open: AtomicUsize,
    orders: Mutex<Vec<Order>>,
    is_full: Mutex<bool>,
    copies: Mutex<Vec<String>>,
    cut_copy: Mutex<Option<bool>>,
    bell: Notify,
}

impl Server {
    fn set(&self, address: &str, password: &str) {
        let mut passwords = self.passwords.lock().unwrap();
        passwords.insert(address.to_owned(), password.to_owned());
    }
}

struct Door(Arc<Server>);

struct Opened {
    server: Arc<Server>,
    _place: Place,
}

impl Opened {
    fn new(server: &Arc<Server>, place: Place) -> Box<Self> {
        server.open.fetch_add(1, Ordering::SeqCst);
        Box::new(Self {
            server: server.clone(),
            _place: place,
        })
    }

    fn still(&self) -> Result<(), Refusal> {
        match std::mem::take(&mut *self.server.is_cut.lock().unwrap()) {
            true => Err(Refusal::unavailable("cut")),
            false => Ok(()),
        }
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.server.open.fetch_sub(1, Ordering::SeqCst);
    }
}

fn letter(uid: u32) -> Letter {
    Letter {
        uid,
        flags: vec![Flag::Seen],
        received: Some("2027-01-01T00:04:05Z".to_owned()),
        from: Some(Person {
            name: "Boris".to_owned(),
            address: "boris@example.org".to_owned(),
        }),
        to: Vec::new(),
        subject: "Hello".to_owned(),
        has_attachments: false,
        size: 10,
        start: String::new(),
        text: None,
    }
}

const HTML: &str = "<p onclick=alert(1)>Hi <img src=\"cid:logo@example.org\" alt=\"Logo\">\
                    <img src=\"https://evil.example/a.png\"></p><script>alert(1)</script>";

fn listed(path: &str, name: &str, kind: &str) -> Part {
    Part {
        path: path.to_owned(),
        name: name.to_owned(),
        kind: kind.to_owned(),
        charset: String::new(),
        size: 8,
        encoding: Encoding::Base64,
        id: (path == "2").then(|| "logo@example.org".to_owned()),
    }
}

#[async_trait]
impl Mailbox for Opened {
    async fn answers(&mut self) -> Result<(), Refusal> {
        self.still()
    }

    async fn folders(&mut self) -> Result<Vec<Folder>, Refusal> {
        self.still()?;
        Ok(vec![Folder {
            folder: "INBOX".to_owned(),
            name: "INBOX".to_owned(),
            parent: None,
            role: Some(Role::Inbox),
            can_open: true,
            total: Some(2),
            unread: Some(1),
        }])
    }

    async fn page(
        &mut self,
        folder: &FolderName,
        before: Option<Cursor>,
        detail: Detail,
    ) -> Result<Page, Refusal> {
        self.still()?;
        let uid = before.map_or(7, |before| before.uid - 1);
        match (folder.as_str(), detail, before) {
            ("Gone", ..) => Err(Refusal::NoFolder),
            ("Hostile", Detail::Whole, _) => Err(Refusal::Unreadable),
            (_, _, Some(before)) if before.uid_validity != 9 => Err(Refusal::FolderChanged),
            _ => Ok(Page {
                uid_validity: 9,
                highest_mod_seq: Some(1 << 60),
                total: 2,
                next: before.is_none().then_some(Cursor {
                    uid_validity: 9,
                    uid,
                }),
                letters: vec![letter(uid)],
            }),
        }
    }

    async fn changes(
        &mut self,
        folder: &FolderName,
        since: Since,
        detail: Detail,
    ) -> Result<Difference, Refusal> {
        self.still()?;
        if since.uid_validity != 9 {
            return Err(Refusal::FolderChanged);
        }
        if folder.as_str() == "Hostile" && detail == Detail::Whole {
            return Err(Refusal::Unreadable);
        }
        let changed = since.shown.map(|(from, _)| Flagged {
            uid: from,
            flags: vec![Flag::Flagged],
        });
        Ok(Difference {
            uid_validity: 9,
            highest_mod_seq: since.mod_seq.map(|known| known + 1),
            total: 2,
            changed: changed.into_iter().collect(),
            vanished: since.shown.map(|(_, to)| to).into_iter().collect(),
            added: vec![letter(8)],
            reload: false,
        })
    }

    async fn text_start(&mut self, letters: &mut [Letter]) -> Result<(), Refusal> {
        for letter in letters {
            letter.start = "Hi there".to_owned();
        }
        Ok(())
    }

    async fn letter(
        &mut self,
        which: &Which,
        detail: Detail,
    ) -> Result<crate::source::Opened, Refusal> {
        self.still()?;
        let text = TextPart {
            path: "1".to_owned(),
            encoding: Encoding::None,
            charset: "utf-8".to_owned(),
            is_html: which.uid == 7,
        };
        match (which.uid_validity, which.uid, detail) {
            (9, 7 | 8, Detail::Whole) => Ok(crate::source::Opened {
                uid: which.uid,
                cc: vec![Person {
                    name: String::new(),
                    address: "clara@example.org".to_owned(),
                }],
                subject: "Hello".to_owned(),
                sent: Some("2027-01-01T00:04:05Z".to_owned()),
                size: 100,
                text: Some(text),
                parts: vec![
                    listed("2", "logo.png", "image/png"),
                    listed("3", "Отчёт.svg", "image/svg+xml"),
                ],
                ..Default::default()
            }),
            (9, 11, Detail::Whole) => Ok(crate::source::Opened {
                uid: 11,
                parts: vec![Part {
                    charset: "windows-1251".to_owned(),
                    ..listed("4", "Письмо.txt", "text/plain")
                }],
                ..Default::default()
            }),
            (9, 6, Detail::Whole) => Err(Refusal::Unreadable),
            (9, 6, Detail::Bounded) => Ok(crate::source::Opened {
                uid: 6,
                ..Default::default()
            }),
            (9, ..) => Err(Refusal::NoLetter),
            _ => Err(Refusal::FolderChanged),
        }
    }

    async fn piece(&mut self, which: &Which, path: &str, from: u32) -> Result<Vec<u8>, Refusal> {
        self.still()?;
        match (path, which.uid, from) {
            ("1", 7, 0) => Ok(HTML.into()),
            ("1", ..) => Ok(b"<b>Hi</b> https://example.org".to_vec()),
            ("2", ..) => Ok(b"iVBORw0KGgo=".to_vec()),
            ("3", ..) => Ok(b"PHN2Zz4=".to_vec()),
            ("4", ..) => Ok(b"z/Do4uXy".to_vec()),
            ("", 7 | 8, 0) => Ok(vec![b'a'; PIECE]),
            ("", 4, from) if from < 3 * PIECE as u32 => Ok(vec![b'a'; PIECE]),
            ("", 4 | 7, _) => Ok(b"end".to_vec()),
            _ => Err(Refusal::NoLetter),
        }
    }

    async fn act(&mut self, order: &Order) -> Result<(), Refusal> {
        self.still()?;
        if order.folder.as_str() == "Bare" {
            return Err(Refusal::NoTrash);
        }
        self.server.orders.lock().unwrap().push(order.clone());
        Ok(())
    }

    async fn thread(&mut self, which: &Which) -> Result<Vec<u8>, Refusal> {
        self.still()?;
        if *self.server.is_silent.lock().unwrap() {
            std::future::pending::<()>().await;
        }
        match which.uid {
            7 => Ok(b"Message-ID: <7@example.org>\r\n\r\n".to_vec()),
            _ => Err(Refusal::NoLetter),
        }
    }

    async fn keep(
        &mut self,
        hidden: &[u8],
        letter: &Composed,
        is_begun: &mut bool,
    ) -> Result<(), Refusal> {
        self.still()?;
        if *self.server.is_full.lock().unwrap() {
            return Err(Refusal::unavailable("full"));
        }
        if let Some(is_cut_within) = self.server.cut_copy.lock().unwrap().take() {
            *is_begun = is_cut_within;
            return Err(Refusal::unavailable("cut"));
        }
        *is_begun = true;
        let hidden = String::from_utf8(hidden.to_vec()).unwrap();
        let copy = format!("{hidden}{}", whole(letter).await);
        self.server.copies.lock().unwrap().push(copy);
        Ok(())
    }

    async fn watch(&mut self, _: Tell<'_>) -> Result<(), Refusal> {
        Ok(())
    }

    async fn news(&mut self, tell: Tell<'_>) -> Refusal {
        loop {
            self.server.bell.notified().await;
            tell(FolderName::parse("Счета").unwrap(), None);
        }
    }

    async fn sign_out(self: Box<Self>) {}
}

#[async_trait]
impl Source for Door {
    async fn sign_in(
        &self,
        address: &Address,
        password: &Secret,
        place: Place,
    ) -> Result<Box<dyn Mailbox>, Refusal> {
        self.0.asked.fetch_add(1, Ordering::SeqCst);
        let is_stuck = *self.0.is_stuck.lock().unwrap();
        if is_stuck {
            sleep(Duration::from_secs(600)).await;
        }
        let is_slow = *self.0.is_slow.lock().unwrap();
        if is_slow {
            sleep(Duration::from_secs(2)).await;
        }
        if *self.0.is_away.lock().unwrap() {
            return Err(Refusal::Unavailable("away".to_owned()));
        }
        let passwords = self.0.passwords.lock().unwrap();
        match passwords.get(address.as_str()) {
            Some(own) if own == password.reveal() => Ok(Opened::new(&self.0, place)),
            _ => Err(Refusal::Denied),
        }
    }
}

const INDEX: &[u8] = b"<!doctype html><mail-root></mail-root>";

fn page(name: &str) -> Option<Cow<'static, [u8]>> {
    let bytes: &[u8] = match name {
        "index.html" => INDEX,
        "main-4GOZ7ABC.js" => b"let plain;",
        "main-4GOZ7ABC.js.br" => b"packed",
        "media/plex-QWERTY23.woff2" => b"font",
        "words/ru.json" => b"{}",
        "mark.svg" => b"<svg/>",
        "a.bin" => b"bytes",
        ".gitignore" => b"*",
        _ => return None,
    };
    Some(Cow::Borrowed(bytes))
}

struct Site {
    home: tempfile::TempDir,
    time: Arc<AtomicU64>,
    server: Arc<Server>,
    outbox: Arc<Outbox>,
    uploads: Arc<Uploads>,
    router: Router,
    base: &'static str,
    host: &'static str,
}

#[derive(Debug)]
struct Answer {
    status: u16,
    headers: HeaderMap,
    body: Value,
    bytes: Vec<u8>,
}

impl Answer {
    fn code(&self) -> (u16, &str) {
        (self.status, self.body["code"].as_str().unwrap_or_default())
    }

    fn takes_the_session(&self) -> bool {
        self.cookies() == [GONE]
    }

    fn cookies(&self) -> Vec<&str> {
        let values = self.headers.get_all(SET_COOKIE).iter();
        values.map(|value| value.to_str().unwrap()).collect()
    }

    fn jar(&self) -> String {
        let pairs = self.cookies().into_iter();
        let pairs: Vec<_> = pairs.filter_map(|line| line.split(';').next()).collect();
        pairs.join("; ")
    }
}

impl Site {
    fn new(base: &'static str, host: &'static str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let server = Arc::new(Server::default());
        server.set("anna@example.org", &RIGHT);
        Self::built(base, host, home, server, None)
    }

    fn built(
        base: &'static str,
        host: &'static str,
        home: tempfile::TempDir,
        server: Arc<Server>,
        smtp: Option<&Smtp>,
    ) -> Self {
        let time = Arc::new(AtomicU64::new(START));
        let shown = time.clone();
        let clock: Clock = Arc::new(move || shown.load(Ordering::SeqCst));
        let source = Arc::new(Door(server.clone()));
        let most = Limits::default().mail_connections;
        let connections = Arc::new(Connections::new(source, most));
        let sessions = Sessions::open(home.path().join("s"), clock.clone());
        let sessions = Arc::new(sessions.unwrap());
        let checks = Arc::new(Checks::new(connections.clone(), Duration::from_secs(30)));
        let uploads = Uploads::open(home.path(), sessions.clone(), clock.clone());
        let uploads = Arc::new(uploads.unwrap());
        let watches = Watches::new(
            connections.clone(),
            sessions.clone(),
            checks.clone(),
            uploads.clone(),
            256,
        );
        let socket = smtp.map(|smtp| smtp.socket.clone());
        let mut outbox = Outbox::open(home.path(), socket, clock.clone()).unwrap();
        outbox.patience = Duration::from_secs(1);
        let outbox = Arc::new(outbox);
        let mut app = App::new(
            BasePath::try_from(base.to_owned()).unwrap(),
            Turns::new(Cleaner::inside()),
            sessions,
            Arc::new(Browsers::open(home.path().join("d"), clock).unwrap()),
            Guard::new(&Limits::default()),
            Arc::new(watches),
            outbox.clone(),
        );
        app.files = page;
        Self {
            home,
            time,
            server,
            outbox,
            uploads,
            router: router(app),
            base: if base == "/" { "" } else { base },
            host,
        }
    }

    fn own() -> Self {
        Self::new("/", "webmail.example.org")
    }

    fn sending() -> (Self, Arc<Smtp>) {
        let Self { home, server, .. } = Self::own();
        let smtp = Smtp::start(home.path());
        let own = "webmail.example.org";
        (Self::built("/", own, home, server, Some(&smtp)), smtp)
    }

    fn restarted(self, smtp: &Smtp) -> Self {
        let Self { home, server, .. } = self;
        Self::built("/", "webmail.example.org", home, server, Some(smtp))
    }

    fn panel() -> Self {
        Self::new("/webmail", "panel.example.org:1500")
    }

    fn request(&self, method: &str, path: &str) -> axum::http::request::Builder {
        Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.base))
            .header("host", self.host)
            .header("x-real-ip", "192.0.2.1")
    }

    fn change(&self, path: &str) -> axum::http::request::Builder {
        self.request("POST", path)
            .header("origin", format!("https://{}", self.host))
            .header("x-keel-mail", "1")
            .header("content-type", "application/json")
    }

    async fn send(&self, request: Request<Body>) -> Answer {
        let response = self.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 1 << 20).await.unwrap();
        Answer {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            bytes: bytes.to_vec(),
        }
    }

    async fn sign_in(&self, login: &str, password: &str, jar: &str) -> Answer {
        let body = json!({ "login": login, "password": password }).to_string();
        let request = self.change("/api/sign-in").header("cookie", jar);
        self.send(request.body(body.into()).unwrap()).await
    }

    async fn act(&self, own: &str, jar: &str, body: &Value) -> Answer {
        let path = format!("{own}/letters/act");
        let request = self.change(&path).header("cookie", jar);
        self.send(request.body(body.to_string().into()).unwrap())
            .await
    }

    async fn mail(&self, own: &str, jar: &str, body: &Value) -> Answer {
        let path = format!("{own}/send");
        let request = self.change(&path).header("cookie", jar);
        self.send(request.body(body.to_string().into()).unwrap())
            .await
    }

    async fn declare(&self, own: &str, jar: &str, name: &str, size: usize) -> Answer {
        let body = json!({ "name": name, "type": "text/csv", "size": size }).to_string();
        let path = format!("{own}/uploads");
        let request = self.change(&path).header("cookie", jar);
        self.send(request.body(body.into()).unwrap()).await
    }

    async fn piece(&self, upload: &str, jar: &str, from: usize, piece: &[u8]) -> Answer {
        let path = format!("{upload}?from={from}");
        let request = self.change(&path).header("cookie", jar);
        self.send(request.body(piece.to_vec().into()).unwrap())
            .await
    }

    async fn upload(&self, own: &str, jar: &str, name: &str, bytes: &[u8]) -> String {
        let answer = self.declare(own, jar, name, bytes.len()).await;
        let number = answer.body["upload"].as_str().unwrap();
        let path = format!("{own}/uploads/{number}");
        let mut received = 0;
        for piece in bytes.chunks(PIECE_MAX) {
            let answer = self.piece(&path, jar, received, piece).await;
            received += piece.len();
            assert_eq!(answer.body["received"], received);
        }
        number.to_owned()
    }

    async fn post(&self, path: &str, jar: &str) -> Answer {
        let request = self.change(path).header("cookie", jar);
        self.send(request.body(Body::empty()).unwrap()).await
    }

    async fn get(&self, path: &str, jar: &str) -> Answer {
        let request = self.request("GET", path).header("cookie", jar);
        self.send(request.body(Body::empty()).unwrap()).await
    }

    async fn open(&self, path: &str, jar: &str) -> Response {
        let request = self.request("GET", path).header("cookie", jar);
        let request = request.body(Body::empty()).unwrap();
        self.router.clone().oneshot(request).await.unwrap()
    }

    async fn listen(&self, jar: &str) -> Response {
        self.open("/api/events", jar).await
    }

    async fn me(&self, jar: &str) -> Answer {
        self.get("/api/me", jar).await
    }

    async fn enter(&self) -> (String, String) {
        let answer = self.sign_in("anna", &RIGHT, "").await;
        let own = format!("/api/m/{}", answer.body["box"].as_str().unwrap());
        (answer.jar(), own)
    }
}

const GONE: &str = "__Host-keel_mail=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0";
const SIGNED_OUT: (u16, &str) = (401, "signed_out");
const FAILED: (u16, &str) = (401, "sign_in_failed");

#[tokio::test(start_paused = true)]
async fn a_browser_signs_in_and_out_on_a_name_of_its_own() {
    let site = Site::own();
    let answer = site.sign_in("anna", &RIGHT, "").await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body["address"], "anna@example.org");
    let cookies = answer.cookies();
    assert!(cookies[0].starts_with("__Host-keel_mail="));
    assert!(cookies[0].ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict"));
    assert!(cookies[1].starts_with("__Host-keel_mail_known="));
    let jar = answer.jar();
    assert_eq!(site.me(&jar).await.status, 200);
    let left = site.post("/api/sign-out", &jar).await;
    assert_eq!(left.status, 204);
    assert!(left.takes_the_session());
    assert_eq!(site.me(&jar).await.code(), SIGNED_OUT);
}

#[tokio::test(start_paused = true)]
async fn under_a_path_of_the_panel_the_routes_keep_to_it_and_the_cookie_to_the_host() {
    let site = Site::panel();
    assert_eq!(site.sign_in("anna", &RIGHT, "").await.code(), FAILED);
    let answer = site.sign_in("anna@example.org", &RIGHT, "").await;
    let cookies = answer.cookies();
    assert!(cookies[0].starts_with("__Host-keel_mail="));
    assert!(cookies[0].ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict"));
    assert!(!cookies.iter().any(|cookie| cookie.contains("Domain")));
    let jar = format!("__Host-keel_session=panel; {}", answer.jar());
    assert_eq!(site.me(&jar).await.status, 200);
    for path in ["/api/me", "/webmail/api/none", "/webmailer/api/me"] {
        let request = site.request("GET", "").uri(path).header("cookie", &jar);
        let answer = site.send(request.body(Body::empty()).unwrap()).await;
        assert_eq!(answer.code(), (404, "not_found"), "{path}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_that_is_remembered_has_a_cookie_with_an_age() {
    let site = Site::own();
    let body = json!({ "login": "anna", "password": RIGHT.as_str(), "remember": true });
    let request = site.change("/api/sign-in").body(body.to_string().into());
    let answer = site.send(request.unwrap()).await;
    assert!(answer.cookies()[0].ends_with("; Max-Age=7776000"));
}

#[tokio::test(start_paused = true)]
async fn every_failed_sign_in_gets_the_same_answer() {
    let site = Site::own();
    let start = tokio::time::Instant::now();
    let wrong = site.sign_in("anna", &WRONG, "").await;
    assert_eq!(wrong.code(), FAILED);
    assert!(start.elapsed() >= FAILS_AFTER);
    for (login, password) in [
        ("nobody", RIGHT.clone()),
        ("a b", RIGHT.clone()),
        ("anna", String::new()),
        ("anna", format!("{}\r\n", *RIGHT)),
    ] {
        let start = tokio::time::Instant::now();
        let answer = site.sign_in(login, &password, "").await;
        assert!(start.elapsed() >= FAILS_AFTER);
        assert_eq!((answer.status, &answer.body), (wrong.status, &wrong.body));
        assert_eq!(answer.headers, wrong.headers);
    }
}

#[tokio::test(start_paused = true)]
async fn a_mail_server_that_is_away_is_not_a_wrong_password() {
    let site = Site::own();
    let jar = site.sign_in("anna", &RIGHT, "").await.jar();
    *site.server.is_away.lock().unwrap() = true;
    for _ in 0..30 {
        let answer = site.sign_in("anna", &RIGHT, "").await;
        assert_eq!(answer.code(), (503, "mail_unavailable"));
    }
    assert_eq!(site.me(&jar).await.code(), (503, "mail_unavailable"));
    *site.server.is_away.lock().unwrap() = false;
    assert_eq!(site.me(&jar).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn a_changed_password_ends_every_session_of_the_mailbox() {
    let site = Site::own();
    site.server.set("boris@example.org", &RIGHT);
    let first = site.sign_in("anna", &RIGHT, "").await.jar();
    let second = site.sign_in("anna", &RIGHT, "").await.jar();
    let other = site.sign_in("boris", &RIGHT, "").await.jar();
    assert_eq!(site.sign_in("anna", &WRONG, "").await.code(), FAILED);
    assert_eq!(site.me(&second).await.status, 200);
    site.server.set("anna@example.org", &NEW);
    assert_eq!(site.me(&first).await.code(), SIGNED_OUT);
    site.server.set("anna@example.org", &RIGHT);
    assert_eq!(site.me(&second).await.code(), SIGNED_OUT);
    assert_eq!(site.me(&other).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn signing_out_everywhere_ends_all_sessions_and_forgets_the_other_browsers() {
    let site = Site::own();
    let first = site.sign_in("anna", &RIGHT, "").await.jar();
    let second = site.sign_in("anna", &RIGHT, "").await.jar();
    let stranger = site.post("/api/sign-out-everywhere", "").await;
    assert_eq!(stranger.code(), SIGNED_OUT);
    let left = site.post("/api/sign-out-everywhere", &first).await;
    assert_eq!(left.status, 204);
    assert_eq!(left.cookies()[0], GONE);
    assert_eq!(site.me(&second).await.code(), SIGNED_OUT);
    for _ in 0..10 {
        assert_eq!(site.sign_in("anna", &WRONG, "").await.code(), FAILED);
    }
    for former in [&first, &second] {
        assert_eq!(site.sign_in("anna", &RIGHT, former).await.status, 429);
    }
    assert_eq!(site.sign_in("anna", &RIGHT, &left.jar()).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn signing_out_everywhere_asks_the_mail_server_first() {
    let site = Site::own();
    let jar = site.sign_in("anna", &RIGHT, "").await.jar();
    assert_eq!(site.me(&jar).await.status, 200);
    *site.server.is_away.lock().unwrap() = true;
    let away = site.post("/api/sign-out-everywhere", &jar).await;
    assert_eq!(away.code(), (503, "mail_unavailable"));
    *site.server.is_away.lock().unwrap() = false;
    assert_eq!(site.me(&jar).await.status, 200);
    site.server.set("anna@example.org", &NEW);
    let refused = site.post("/api/sign-out-everywhere", &jar).await;
    assert_eq!(refused.code(), SIGNED_OUT);
    assert!(refused.takes_the_session());
    for _ in 0..10 {
        assert_eq!(site.sign_in("anna", &WRONG, "").await.code(), FAILED);
    }
    assert_eq!(site.sign_in("anna", &NEW, "").await.status, 429);
    assert_eq!(site.sign_in("anna", &NEW, &jar).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn a_passed_check_is_not_repeated_for_half_a_minute() {
    let site = Site::own();
    let jar = site.sign_in("anna", &RIGHT, "").await.jar();
    let asked = || site.server.asked.load(Ordering::SeqCst);
    let before = asked();
    for _ in 0..5 {
        assert_eq!(site.me(&jar).await.status, 200);
    }
    assert_eq!(asked(), before + 1);
    sleep(Duration::from_secs(30)).await;
    site.server.set("anna@example.org", &NEW);
    assert_eq!(site.me(&jar).await.code(), SIGNED_OUT);
}

#[tokio::test(start_paused = true)]
async fn a_second_sign_in_ends_the_former_session_of_the_browser() {
    let site = Site::own();
    let former = site.sign_in("anna", &RIGHT, "").await.jar();
    let jar = site.sign_in("anna", &RIGHT, &former).await.jar();
    assert_eq!(site.me(&former).await.code(), SIGNED_OUT);
    assert_eq!(site.me(&jar).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn only_a_dead_session_the_browser_brought_is_taken_from_it() {
    let site = Site::own();
    let jar = site.sign_in("anna", &RIGHT, "").await.jar();
    for (brought, is_taken) in [
        (String::new(), false),
        (format!("{jar}; {jar}"), false),
        ("__Host-keel_mail=damaged".to_owned(), true),
    ] {
        let answer = site.me(&brought).await;
        assert_eq!(answer.code(), SIGNED_OUT);
        assert_eq!(answer.takes_the_session(), is_taken, "{brought}");
        assert_eq!(answer.cookies().is_empty(), !is_taken);
    }
    site.post("/api/sign-out", &jar).await;
    assert!(site.me(&jar).await.takes_the_session());
}

#[tokio::test(start_paused = true)]
async fn a_damaged_cookie_of_another_site_does_not_hide_ours() {
    let site = Site::own();
    let jar = site.sign_in("anna", &RIGHT, "").await.jar();
    let line = [b"other=\xff\xfe; ", jar.as_bytes()].concat();
    let request = site.request("GET", "/api/me").header("cookie", line);
    let answer = site.send(request.body(Body::empty()).unwrap()).await;
    assert_eq!(answer.status, 200);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_takes_too_long_is_answered_and_still_counted() {
    let site = Site::own();
    *site.server.is_stuck.lock().unwrap() = true;
    for _ in 0..10 {
        let answer = site.sign_in("anna", &RIGHT, "").await;
        assert_eq!(answer.code(), (503, "too_slow"));
    }
    assert_eq!(site.sign_in("anna", &RIGHT, "").await.status, 429);
}

#[tokio::test(start_paused = true)]
async fn a_panel_on_a_bare_ipv6_address_is_served() {
    let site = Site::new("/webmail", "[2001:db8::1]:1500");
    let answer = site.sign_in("anna@example.org", &RIGHT, "").await;
    assert_eq!(answer.status, 200);
    let policy = answer.headers[CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(policy.contains("connect-src 'self';"));
}

#[tokio::test(start_paused = true)]
async fn a_change_needs_the_origin_of_the_page_and_the_header_of_the_client() {
    let site = Site::panel();
    for (origin, own, is_taken) in [
        (Some("https://panel.example.org:1500"), Some("1"), true),
        (Some("https://panel.example.org"), Some("1"), false),
        (Some("http://panel.example.org:1500"), Some("1"), false),
        (Some("https://evil.example"), Some("1"), false),
        (Some("null"), Some("1"), false),
        (None, Some("1"), false),
        (Some("https://panel.example.org:1500"), None, false),
    ] {
        let mut request = site.request("POST", "/api/sign-out");
        for (name, value) in [("origin", origin), ("x-keel-mail", own)] {
            if let Some(value) = value {
                request = request.header(name, value);
            }
        }
        let answer = site.send(request.body(Body::empty()).unwrap()).await;
        let wanted = if is_taken { 204 } else { 403 };
        assert_eq!(answer.status, wanted, "{origin:?} {own:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_request_without_one_address_and_one_host_is_refused() {
    let site = Site::own();
    let plain = || Request::builder().uri("/api/me");
    for request in [
        plain().header("host", "webmail.example.org"),
        plain().header("x-real-ip", "192.0.2.1"),
        site.request("GET", "/api/me")
            .header("x-real-ip", "192.0.2.2"),
        plain()
            .header("x-real-ip", "somewhere")
            .header("host", "a.org"),
        plain()
            .header("x-real-ip", "192.0.2.1")
            .header("host", "a;b"),
    ] {
        let answer = site.send(request.body(Body::empty()).unwrap()).await;
        assert_eq!(answer.code(), (400, "bad_request"));
    }
}

#[tokio::test(start_paused = true)]
async fn a_body_that_is_not_understood_is_not_repeated() {
    let site = Site::own();
    let long = format!("{{\"login\":\"{}\"}}", "a".repeat(BODY_MAX));
    for body in [
        "{\"login\":\"anna\",\"password\":\"right\",\"remember\":\"hunter2\"}",
        "{",
        &long,
    ] {
        let request = site.change("/api/sign-in").body(body.to_owned().into());
        let answer = site.send(request.unwrap()).await;
        assert_eq!(answer.code(), (400, "bad_request"));
        assert!(!answer.body.to_string().contains("hunter2"));
    }
}

#[tokio::test(start_paused = true)]
async fn guessing_is_stopped_before_it_reaches_the_mail_server() {
    let site = Site::own();
    let jar = site.sign_in("anna", &RIGHT, "").await.jar();
    for _ in 0..10 {
        assert_eq!(site.sign_in("anna", &WRONG, "").await.code(), FAILED);
    }
    let asked = site.server.asked.load(Ordering::SeqCst);
    let stopped = site.sign_in("anna", &RIGHT, "").await;
    assert_eq!(stopped.code(), (429, "too_many_attempts"));
    assert!(
        stopped.body["retryAfter"]
            .as_u64()
            .is_some_and(|wait| wait <= 60)
    );
    assert_eq!(site.server.asked.load(Ordering::SeqCst), asked);
    assert_eq!(site.sign_in("anna", &RIGHT, &jar).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn every_answer_carries_the_headers_of_the_client() {
    let site = Site::panel();
    let answer = site.me("").await;
    let policy = answer.headers[CONTENT_SECURITY_POLICY].to_str().unwrap();
    for part in ["connect-src", "form-action", "frame-src"] {
        let wanted = format!("{part} https://panel.example.org:1500/webmail/;");
        assert!(policy.contains(&wanted), "{policy}");
    }
    assert!(policy.contains("frame-ancestors 'none'"));
    assert_eq!(answer.headers["cache-control"], "no-store");
    assert_eq!(answer.headers["x-content-type-options"], "nosniff");
    let own = Site::own().me("").await;
    let policy = own.headers[CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(policy.contains("connect-src https://webmail.example.org/;"));
}

#[tokio::test(start_paused = true)]
async fn a_box_is_open_only_to_the_session_it_belongs_to() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let (_, other) = site.enter().await;
    assert_ne!(own, other);
    let me = site.me(&jar).await;
    assert_eq!(own, format!("/api/m/{}", me.body["box"].as_str().unwrap()));
    let asked = site.server.asked.load(Ordering::SeqCst);
    for path in [&other, "/api/m/", "/api/m/anna@example.org", "/api/m/%ff"] {
        for rest in ["/folders", "/letters?folder=INBOX"] {
            let answer = site.get(&format!("{path}{rest}"), &jar).await;
            assert_eq!(answer.code(), (404, "not_found"), "{path}{rest}");
        }
    }
    let stranger = site.get(&format!("{own}/folders"), "").await;
    assert_eq!(stranger.code(), SIGNED_OUT);
    assert_eq!(site.server.asked.load(Ordering::SeqCst), asked);
    assert_eq!(site.get(&format!("{own}/folders"), &jar).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn folders_and_letters_are_answered_as_the_contract_says() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let folders = site.get(&format!("{own}/folders"), &jar).await;
    let inbox = json!({
        "folder": "INBOX", "name": "INBOX", "parent": null, "role": "inbox",
        "canOpen": true, "total": 2, "unread": 1,
    });
    assert_eq!(folders.body, json!({ "folders": [inbox] }));
    let letters = site.get(&format!("{own}/letters?folder=INBOX"), &jar).await;
    let hello = json!({
        "uid": 7, "flags": ["seen"], "received": "2027-01-01T00:04:05Z",
        "from": { "name": "Boris", "address": "boris@example.org" }, "to": [],
        "subject": "Hello", "hasAttachments": false, "size": 10, "start": "Hi there",
    });
    let page = json!({
        "uidValidity": 9, "highestModSeq": "1152921504606846976", "total": 2,
        "next": "9.7", "letters": [hello],
    });
    assert_eq!(letters.body, page);
    let path = format!("{own}/letters?folder=INBOX&before=9.7");
    let older = site.get(&path, &jar).await;
    assert_eq!(older.body["letters"][0]["uid"], 6);
    assert_eq!(older.body["next"], Value::Null);
}

#[tokio::test(start_paused = true)]
async fn a_question_about_letters_is_checked_before_it_is_asked() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let asked = site.server.asked.load(Ordering::SeqCst);
    for query in [
        "",
        "folder=",
        "folder=a%00",
        "folder=a%0d%0aA1%20LOGOUT",
        "folder=INBOX&before=7",
        "folder=INBOX&before=9.-1",
        "folder=INBOX&limit=1000",
    ] {
        let answer = site.get(&format!("{own}/letters?{query}"), &jar).await;
        assert_eq!(answer.code(), (400, "bad_request"), "{query}");
    }
    assert_eq!(site.server.asked.load(Ordering::SeqCst), asked);
    for (query, code) in [
        ("folder=Gone", (404, "no_folder")),
        ("folder=INBOX&before=8.7", (409, "folder_changed")),
    ] {
        let answer = site.get(&format!("{own}/letters?{query}"), &jar).await;
        assert_eq!(answer.code(), code);
    }
}

#[tokio::test(start_paused = true)]
async fn the_changes_of_a_folder_are_answered_as_the_contract_says() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    for (query, code) in [
        ("folder=INBOX", (400, "bad_request")),
        ("folder=INBOX&uidValidity=9&since=x", (400, "bad_request")),
        (
            "folder=INBOX&uidValidity=9&since=5&from=1",
            (400, "bad_request"),
        ),
        (
            "folder=INBOX&uidValidity=9&since=5&from=3&to=2",
            (400, "bad_request"),
        ),
        (
            "folder=INBOX&uidValidity=9&since=5&from=0&to=2",
            (400, "bad_request"),
        ),
        (
            "folder=INBOX&uidValidity=8&since=5",
            (409, "folder_changed"),
        ),
    ] {
        let answer = site
            .get(&format!("{own}/letters/changes?{query}"), &jar)
            .await;
        assert_eq!(answer.code(), code, "{query}");
    }
    for folder in ["INBOX", "Hostile"] {
        let path = format!(
            "{own}/letters/changes?folder={folder}&uidValidity=9&since=1152921504606846976&from=3&to=7"
        );
        let answer = site.get(&path, &jar).await;
        assert_eq!(answer.body["added"][0]["start"], "Hi there");
        let mut body = answer.body;
        body["added"] = json!([]);
        assert_eq!(
            body,
            json!({
                "uidValidity": 9, "highestModSeq": "1152921504606846977", "total": 2,
                "changed": [{ "uid": 3, "flags": ["flagged"] }], "vanished": [7],
                "added": [], "reload": false,
            })
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_order_about_letters_is_checked_and_carried_out() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let order = |uids: Value, action: Value| json!({ "folder": "INBOX", "uidValidity": 9, "uids": uids, "action": action });
    let many: Vec<u32> = (1..=501).collect();
    let mut odd = order(json!([1]), json!("delete"));
    odd["all"] = json!(true);
    for body in [
        odd,
        order(json!([]), json!("delete")),
        order(json!([0]), json!("delete")),
        order(json!(["1:*"]), json!("delete")),
        order(json!(many), json!("delete")),
        order(json!([1]), json!("expunge")),
        order(json!([1]), json!({ "flags": {} })),
        order(json!([1]), json!({ "flags": { "add": ["deleted"] } })),
        order(
            json!([1]),
            json!({ "flags": { "add": ["seen"], "remove": ["seen"] } }),
        ),
        order(
            json!([1]),
            json!({ "flags": { "add": ["seen"], "set": [] } }),
        ),
        order(json!([1]), json!({ "move": { "to": "INBOX" } })),
        order(json!([1]), json!({ "move": { "to": "a\r\nb" } })),
    ] {
        let answer = site.act(&own, &jar, &body).await;
        assert_eq!(answer.code(), (400, "bad_request"), "{body}");
    }
    let bare = json!({ "folder": "Bare", "uidValidity": 9, "uids": [1], "action": "delete" });
    let answer = site.act(&own, &jar, &bare).await;
    assert_eq!(answer.code(), (409, "no_trash"));
    assert!(site.server.orders.lock().unwrap().is_empty());
    let stranger = site.act("/api/m/other", &jar, &bare).await;
    assert_eq!(stranger.code(), (404, "not_found"));
    let wanted = |action| Order {
        folder: FolderName::parse("INBOX").unwrap(),
        uid_validity: 9,
        uids: (1..=500).collect(),
        action,
    };
    for (action, meant) in [
        (json!("delete"), Action::Delete),
        (
            json!({ "move": { "to": "Old" } }),
            Action::Move(FolderName::parse("Old").unwrap()),
        ),
        (
            json!({ "flags": { "add": ["seen", "forwarded"], "remove": ["flagged"] } }),
            Action::Mark {
                add: vec![Mark::Seen, Mark::Forwarded],
                remove: vec![Mark::Flagged],
            },
        ),
    ] {
        *site.server.is_cut.lock().unwrap() = true;
        let answer = site
            .act(&own, &jar, &order(json!(many[..500]), action))
            .await;
        assert_eq!(answer.status, 204);
        let orders = std::mem::take(&mut *site.server.orders.lock().unwrap());
        assert_eq!(orders, [wanted(meant)]);
    }
}

#[tokio::test(start_paused = true)]
async fn news_are_told_until_the_session_signs_out() {
    let site = Site::own();
    assert_eq!(site.get("/api/events", "").await.code(), SIGNED_OUT);
    let (jar, own) = site.enter().await;
    let response = site.listen(&jar).await;
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.headers()["cache-control"], "no-store");
    let mut lines = response.into_body().into_data_stream();
    assert_eq!(lines.next().await.unwrap().unwrap(), ":\n\n");
    site.server.bell.notify_one();
    let number = own.rsplit('/').next().unwrap();
    let event = format!("data: {{\"box\":\"{number}\",\"folder\":\"Счета\"}}\n\n");
    assert_eq!(lines.next().await.unwrap().unwrap(), event);
    for _ in 0..3 {
        assert_eq!(lines.next().await.unwrap().unwrap(), ":\n\n");
    }
    let mut more = Vec::new();
    for _ in 0..4 {
        more.push(site.listen(&jar).await);
    }
    let refused = site.get("/api/events", &jar).await;
    assert_eq!(refused.code(), (429, "too_many_streams"));
    site.post("/api/sign-out", &jar).await;
    let end = timeout(Duration::from_secs(2), lines.next()).await;
    assert!(end.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn listening_does_not_prolong_a_session_and_ends_with_it() {
    let site = Site::own();
    let (jar, _) = site.enter().await;
    let (other, _) = site.enter().await;
    site.time.fetch_add(12 * 60 * 60 - 1, Ordering::SeqCst);
    let mut lines = site.listen(&jar).await.into_body().into_data_stream();
    assert_eq!(lines.next().await.unwrap().unwrap(), ":\n\n");
    assert_eq!(lines.next().await.unwrap().unwrap(), ":\n\n");
    site.time.fetch_add(1, Ordering::SeqCst);
    let end = timeout(Duration::from_secs(26), lines.next()).await;
    assert!(end.unwrap().is_none());
    assert_eq!(site.me(&jar).await.code(), SIGNED_OUT);
    assert_eq!(site.me(&other).await.code(), SIGNED_OUT);
}

#[tokio::test(start_paused = true)]
async fn a_session_that_ends_while_its_events_begin_leaves_no_watch() {
    let site = Site::own();
    let (jar, _) = site.enter().await;
    *site.server.is_slow.lock().unwrap() = true;
    let signs_out = async {
        sleep(Duration::from_secs(1)).await;
        site.post("/api/sign-out", &jar).await
    };
    let (answer, left) = tokio::join!(site.get("/api/events", &jar), signs_out);
    assert_eq!(left.status, 204);
    assert_eq!(answer.code(), SIGNED_OUT);
    let asked = site.server.asked.load(Ordering::SeqCst);
    sleep(Duration::from_secs(10)).await;
    assert_eq!(site.server.asked.load(Ordering::SeqCst), asked);
    assert_eq!(site.server.open.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn a_former_password_gets_no_events_though_the_mailbox_is_watched() {
    let site = Site::own();
    let (former, _) = site.enter().await;
    site.server.set("anna@example.org", &NEW);
    let jar = site.sign_in("anna", &NEW, "").await.jar();
    let mut lines = site.listen(&jar).await.into_body().into_data_stream();
    assert_eq!(lines.next().await.unwrap().unwrap(), ":\n\n");
    let refused = site.get("/api/events", &former).await;
    assert_eq!(refused.code(), SIGNED_OUT);
    assert!(refused.takes_the_session());
    let end = timeout(Duration::from_secs(2), lines.next()).await;
    assert!(end.unwrap().is_none());
    assert_eq!(site.me(&jar).await.code(), SIGNED_OUT);
}

#[tokio::test(start_paused = true)]
async fn an_open_stream_ends_when_its_own_password_no_longer_fits() {
    let site = Site::own();
    let (former, _) = site.enter().await;
    let lines = site.listen(&former).await.into_body().into_data_stream();
    site.server.set("anna@example.org", &NEW);
    let jar = site.sign_in("anna", &NEW, "").await.jar();
    let _watched = site.listen(&jar).await;
    let rest = timeout(Duration::from_secs(301), lines.count()).await;
    assert_eq!(rest.unwrap(), 12);
    assert_eq!(site.me(&former).await.code(), SIGNED_OUT);
}

#[tokio::test(start_paused = true)]
async fn events_need_a_mail_server_that_answers_and_the_session_outlives_it() {
    let site = Site::own();
    let (jar, _) = site.enter().await;
    *site.server.is_away.lock().unwrap() = true;
    let away = site.get("/api/events", &jar).await;
    assert_eq!(away.code(), (503, "mail_unavailable"));
    *site.server.is_away.lock().unwrap() = false;
    let lines = site.listen(&jar).await.into_body().into_data_stream();
    *site.server.is_away.lock().unwrap() = true;
    let rest = timeout(Duration::from_secs(301), lines.count()).await;
    assert!(rest.is_ok());
    *site.server.is_away.lock().unwrap() = false;
    assert_eq!(site.me(&jar).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn signing_out_everywhere_ends_every_stream_and_the_watch() {
    let site = Site::own();
    let (first, _) = site.enter().await;
    let (second, _) = site.enter().await;
    let mut lines = site.listen(&first).await.into_body().into_data_stream();
    assert!(lines.next().await.is_some());
    assert_eq!(site.server.open.load(Ordering::SeqCst), 1);
    let left = site.post("/api/sign-out-everywhere", &second).await;
    assert_eq!(left.status, 204);
    let end = timeout(Duration::from_secs(2), lines.next()).await;
    assert!(end.unwrap().is_none());
    assert_eq!(site.server.open.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn a_page_with_a_letter_that_cannot_be_read_comes_without_structure() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let answer = site
        .get(&format!("{own}/letters?folder=Hostile"), &jar)
        .await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body["letters"][0]["subject"], "Hello");
}

#[tokio::test(start_paused = true)]
async fn one_connection_serves_the_requests_of_a_session_and_ends_with_it() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let count = || {
        let asked = site.server.asked.load(Ordering::SeqCst);
        (asked, site.server.open.load(Ordering::SeqCst))
    };
    let folders = format!("{own}/folders");
    for _ in 0..3 {
        assert_eq!(site.get(&folders, &jar).await.status, 200);
        assert_eq!(site.me(&jar).await.status, 200);
    }
    assert_eq!(count(), (2, 1));
    *site.server.is_cut.lock().unwrap() = true;
    assert_eq!(site.get(&folders, &jar).await.status, 200);
    assert_eq!(count(), (3, 1));
    site.post("/api/sign-out", &jar).await;
    sleep(Duration::from_millis(1)).await;
    assert_eq!(count().1, 0);
}

#[tokio::test(start_paused = true)]
async fn a_refused_password_ends_the_connections_of_the_whole_mailbox() {
    let site = Site::own();
    let (first, first_box) = site.enter().await;
    let (second, second_box) = site.enter().await;
    let (third, _) = site.enter().await;
    let folders = |own: &str| format!("{own}/folders");
    site.get(&folders(&first_box), &first).await;
    site.get(&folders(&second_box), &second).await;
    assert_eq!(site.server.open.load(Ordering::SeqCst), 2);
    site.server.set("anna@example.org", &NEW);
    assert_eq!(site.me(&third).await.code(), SIGNED_OUT);
    sleep(Duration::from_millis(1)).await;
    assert_eq!(site.server.open.load(Ordering::SeqCst), 0);
    let answer = site.get(&folders(&first_box), &first).await;
    assert_eq!(answer.code(), SIGNED_OUT);
    assert!(answer.takes_the_session());
}

fn about(uid: u32) -> String {
    format!("folder=INBOX&uidValidity=9&uid={uid}")
}

#[tokio::test(start_paused = true)]
async fn an_open_letter_is_answered_as_the_contract_says() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let letter = site.get(&format!("{own}/letter?{}", about(7)), &jar).await;
    let wanted = json!({
        "uid": 7, "from": null, "to": [], "replyTo": [], "hasMorePeople": false,
        "cc": [{ "name": "", "address": "clara@example.org" }], "subject": "Hello",
        "sent": "2027-01-01T00:04:05Z", "size": 100, "hasRemotePictures": true, "isReduced": false,
        "attachments": [{ "part": "3", "name": "Отчёт.svg", "type": "image/svg+xml", "size": 8 }],
    });
    assert_eq!(letter.body, wanted);
    let plain = site.get(&format!("{own}/letter?{}", about(8)), &jar).await;
    assert_eq!(plain.body["attachments"].as_array().unwrap().len(), 2);
    assert_eq!(plain.body["hasRemotePictures"], false);
    let hostile = site.get(&format!("{own}/letter?{}", about(6)), &jar).await;
    assert_eq!(hostile.body["isReduced"], true);
}

#[tokio::test(start_paused = true)]
async fn only_the_text_of_a_letter_may_be_framed_and_it_runs_nothing() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let answer = site
        .get(&format!("{own}/letter/body?{}", about(7)), &jar)
        .await;
    assert_eq!(answer.status, 200);
    let policy = "default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; \
                  form-action 'none'; base-uri 'none'; frame-ancestors 'self'; \
                  sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox";
    assert_eq!(answer.headers[CONTENT_SECURITY_POLICY], policy);
    assert_eq!(answer.headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(answer.headers["x-content-type-options"], "nosniff");
    assert_eq!(answer.headers["referrer-policy"], "no-referrer");
    assert_eq!(answer.headers["x-frame-options"], "SAMEORIGIN");
    let page = String::from_utf8(answer.bytes).unwrap();
    let picture = "part?folder=INBOX&amp;uidValidity=9&amp;uid=7&amp;part=2&amp;picture=true";
    assert!(page.contains(picture), "{page}");
    for gone in ["evil", "alert", "onclick"] {
        assert!(!page.contains(gone), "{page}");
    }
    let plain = site
        .get(&format!("{own}/letter/body?{}", about(8)), &jar)
        .await;
    let page = String::from_utf8(plain.bytes).unwrap();
    assert!(page.contains("&lt;b&gt;Hi&lt;/b&gt; <a "), "{page}");
    for (which, path, jar) in [
        (
            "a letter that is gone",
            format!("letter/body?{}", about(5)),
            jar.as_str(),
        ),
        ("no session", format!("letter/body?{}", about(7)), ""),
        ("the contents", format!("letter?{}", about(7)), &jar),
        ("a part", format!("letter/part?{}&part=3", about(7)), &jar),
        ("the whole", format!("letter/raw?{}", about(7)), &jar),
        ("the folders", "folders".to_owned(), &jar),
    ] {
        let answer = site.get(&format!("{own}/{path}"), jar).await;
        let policy = answer.headers[CONTENT_SECURITY_POLICY].to_str().unwrap();
        let is_closed = policy.contains("frame-ancestors 'none'");
        assert!(is_closed, "{which}");
        assert_eq!(answer.headers["x-frame-options"], "DENY", "{which}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_part_is_a_download_and_only_a_picture_is_shown() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let path = |rest: &str| format!("{own}/letter/part?{}&{rest}", about(7));
    let file = site.get(&path("part=3"), &jar).await;
    assert_eq!((file.status, file.bytes.as_slice()), (200, &b"<svg>"[..]));
    assert_eq!(file.headers["content-type"], "application/octet-stream");
    let name = "attachment; filename=\"_____.svg\"; \
                filename*=UTF-8''%D0%9E%D1%82%D1%87%D1%91%D1%82%2Esvg";
    assert_eq!(file.headers["content-disposition"], name);
    assert_eq!(file.headers["x-content-type-options"], "nosniff");
    let policy = file.headers[CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(policy.ends_with("; sandbox"), "{policy}");
    let picture = site.get(&path("part=2&picture=true"), &jar).await;
    assert_eq!(picture.headers["content-type"], "image/png");
    let disposition = picture.headers["content-disposition"].to_str().unwrap();
    assert!(disposition.starts_with("attachment;"));
    let plain = site.get(&path("part=2"), &jar).await;
    assert_eq!(plain.headers["content-type"], "application/octet-stream");
    for none in [
        "part=3&picture=true",
        "part=1",
        "part=4",
        "part=2.1",
        "part=",
    ] {
        let answer = site.get(&path(none), &jar).await;
        assert_eq!(answer.code(), (404, "not_found"), "{none}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_whole_letter_is_sent_by_pieces_and_a_lost_end_is_seen() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let raw = site
        .get(&format!("{own}/letter/raw?{}", about(7)), &jar)
        .await;
    assert_eq!(raw.bytes.len(), PIECE + 3);
    assert!(raw.bytes.ends_with(b"aend"));
    let name = raw.headers["content-disposition"].to_str().unwrap();
    assert!(name.starts_with("attachment; filename=\"letter-7.eml\";"));
    for is_over in [false, true] {
        let uid = if is_over { 7 } else { 8 };
        let path = format!("{own}/letter/raw?{}", about(uid));
        let response = site.open(&path, &jar).await;
        assert_eq!(response.status(), 200);
        let mut pieces = response.into_body().into_data_stream();
        assert_eq!(pieces.next().await.unwrap().unwrap().len(), PIECE);
        if is_over {
            site.post("/api/sign-out", &jar).await;
        }
        assert!(pieces.next().await.unwrap().is_err());
        assert!(pieces.next().await.is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn a_download_keeps_its_connection_though_others_sign_out() {
    let site = Site::own();
    site.server.set("boris@example.org", &RIGHT);
    let (jar, own) = site.enter().await;
    let response = site
        .open(&format!("{own}/letter/raw?{}", about(4)), &jar)
        .await;
    let mut pieces = response.into_body().into_data_stream();
    assert!(pieces.next().await.unwrap().is_ok());
    let before = site.server.asked.load(Ordering::SeqCst);
    for _ in 0..3 {
        let other = site.sign_in("boris", &RIGHT, "").await.jar();
        site.post("/api/sign-out", &other).await;
        assert!(pieces.next().await.unwrap().is_ok());
    }
    assert!(pieces.next().await.is_none());
    assert_eq!(site.server.asked.load(Ordering::SeqCst), before + 3);
}

#[tokio::test(start_paused = true)]
async fn only_so_many_downloads_of_a_session_are_open_at_one_time() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let path = format!("{own}/letter/raw?{}", about(4));
    let mut open = Vec::new();
    for _ in 0..16 {
        let response = site.open(&path, &jar).await;
        assert_eq!(response.status(), 200);
        open.push(response);
    }
    let refused = site.get(&path, &jar).await;
    assert_eq!(refused.code(), (429, "too_many_streams"));
    open.pop();
    open.push(site.open(&path, &jar).await);
    let part = format!("{own}/letter/part?{}&part=2", about(7));
    let leave = async {
        sleep(Duration::from_secs(1)).await;
        site.post("/api/sign-out", &jar).await;
        open.clear();
    };
    let (raw, part, ()) = tokio::join!(site.get(&path, &jar), site.get(&part, &jar), leave);
    assert_eq!(raw.code(), SIGNED_OUT);
    assert_eq!(part.code(), SIGNED_OUT);
}

#[tokio::test(start_paused = true)]
async fn a_question_about_one_letter_is_checked_before_it_is_asked() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    for way in ["letter", "letter/body", "letter/raw", "letter/part"] {
        let part = if way == "letter/part" { "&part=2" } else { "" };
        let ask = async |query: &str| {
            let path = format!("{own}/{way}?{query}{part}");
            site.get(&path, &jar).await
        };
        for bad in [
            "",
            "folder=INBOX&uid=7",
            "folder=INBOX&uidValidity=9",
            "folder=INBOX&uidValidity=9&uid=0",
            "folder=INBOX&uidValidity=9&uid=7&more=1",
            "folder=&uidValidity=9&uid=7",
            "folder=a%0D%0Ab&uidValidity=9&uid=7",
        ] {
            assert_eq!(ask(bad).await.code(), (400, "bad_request"), "{way} {bad}");
        }
        if way != "letter/raw" {
            let other = ask("folder=INBOX&uidValidity=8&uid=7").await;
            assert_eq!(other.code(), (409, "folder_changed"), "{way}");
        }
        assert_eq!(ask(&about(5)).await.code(), (404, "not_found"), "{way}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_path_without_its_closing_slash_leads_to_the_page() {
    for base in ["/webmail", "/a/b"] {
        let site = Site::new(base, "panel.example.org:1500");
        let moved = site.get("", "").await;
        assert_eq!(moved.status, 307);
        assert_eq!(moved.headers["location"], format!("{base}/"));
        let index = site.get("/", "").await;
        assert_eq!((index.status, index.bytes.as_slice()), (200, INDEX));
    }
    let index = Site::own().get("/", "").await;
    assert_eq!((index.status, index.bytes.as_slice()), (200, INDEX));
    assert!(!index.headers.contains_key("location"));
}

#[tokio::test(start_paused = true)]
async fn the_page_keeps_the_policy_of_the_client_and_is_never_framed() {
    let site = Site::panel();
    let api = site.me("").await;
    for path in ["/", "/index.html", "/main-4GOZ7ABC.js", "/words/ru.json"] {
        let answer = site.get(path, "").await;
        assert_eq!(answer.status, 200, "{path}");
        let policy = &answer.headers[CONTENT_SECURITY_POLICY];
        assert_eq!(policy, &api.headers[CONTENT_SECURITY_POLICY], "{path}");
        let policy = policy.to_str().unwrap();
        assert!(policy.contains("frame-ancestors 'none'") && !policy.contains("unsafe"));
        assert_eq!(answer.headers["x-frame-options"], "DENY", "{path}");
        assert_eq!(answer.headers["x-content-type-options"], "nosniff");
    }
}

#[tokio::test(start_paused = true)]
async fn a_file_has_its_type_and_lasts_when_its_name_has_a_hash() {
    let site = Site::panel();
    let lasting = "public, max-age=31536000, immutable";
    for (path, kind, cache) in [
        ("/", "text/html; charset=utf-8", "no-store"),
        (
            "/main-4GOZ7ABC.js",
            "text/javascript; charset=utf-8",
            lasting,
        ),
        ("/media/plex-QWERTY23.woff2", "font/woff2", lasting),
        ("/words/ru.json", "application/json", "no-store"),
        ("/mark.svg", "image/svg+xml", "no-store"),
        ("/a.bin", "application/octet-stream", "no-store"),
    ] {
        let answer = site.get(path, "").await;
        assert_eq!(answer.headers["content-type"], kind, "{path}");
        assert_eq!(answer.headers["cache-control"], cache, "{path}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_packed_file_is_sent_only_to_a_browser_that_takes_it() {
    let site = Site::panel();
    let plain = site.get("/main-4GOZ7ABC.js", "").await;
    assert_eq!(plain.bytes, b"let plain;");
    assert_eq!(plain.headers["vary"], "Accept-Encoding");
    assert!(!plain.headers.contains_key("content-encoding"));
    for (method, body) in [("GET", &b"packed"[..]), ("HEAD", b"")] {
        let request = site.request(method, "/main-4GOZ7ABC.js");
        let request = request.header("accept-encoding", "gzip, br");
        let packed = site.send(request.body(Body::empty()).unwrap()).await;
        assert_eq!((packed.status, packed.bytes.as_slice()), (200, body));
        assert_eq!(packed.headers["content-encoding"], "br");
        assert_eq!(packed.headers["vary"], "Accept-Encoding");
        assert_eq!(packed.headers["content-length"], "6");
        assert_eq!(
            packed.headers["content-type"],
            "text/javascript; charset=utf-8"
        );
    }
    let request = site.request("GET", "/").header("accept-encoding", "br");
    let index = site.send(request.body(Body::empty()).unwrap()).await;
    assert_eq!(index.bytes, INDEX);
    assert!(!index.headers.contains_key("vary"));
}

#[tokio::test(start_paused = true)]
async fn what_is_not_of_the_page_is_not_found() {
    let site = Site::panel();
    for path in [
        "/none",
        "/inbox/",
        "/media",
        "/.gitignore",
        "/main-4GOZ7ABC.js.br",
        "//index.html",
        "/../index.html",
        "/index%2Ehtml",
    ] {
        let answer = site.get(path, "").await;
        assert_eq!(answer.code(), (404, "not_found"), "{path}");
        assert_eq!(answer.headers["cache-control"], "no-store");
    }
    for path in ["", "/", "/mark.svg"] {
        let answer = site.post(path, "").await;
        assert_eq!(answer.code(), (404, "not_found"), "POST {path}");
    }
    let bare = Request::builder().uri("/webmail/");
    let answer = site.send(bare.body(Body::empty()).unwrap()).await;
    assert_eq!(answer.code(), (400, "bad_request"));
}

fn fresh_number() -> String {
    Token::<16>::fresh().unwrap().text().to_string()
}

fn to_boris() -> Value {
    json!({
        "number": fresh_number(),
        "to": [{ "name": "Борис", "address": "boris@example.org" }],
        "bcc": [{ "address": "clara@example.org" }],
        "subject": "Привет",
        "text": "Первая\nвторая",
    })
}

fn state(answer: &Answer) -> (u16, &str) {
    let state = answer.body["state"].as_str();
    (answer.status, state.unwrap_or_else(|| answer.code().1))
}

const SENT: (u16, &str) = (200, "sent");
const WITHOUT_COPY: (u16, &str) = (200, "sent_without_copy");
const UNKNOWN: (u16, &str) = (200, "unknown");
const SENDING: (u16, &str) = (200, "sending");
const AWAY: (u16, &str) = (503, "mail_unavailable");

#[tokio::test]
async fn a_letter_is_sent_and_kept_once_for_its_number() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    assert_eq!(site.me(&jar).await.body["canSend"], true);
    let mut letter = to_boris();
    letter["answers"] = json!({ "kind": "reply", "folder": "INBOX", "uidValidity": 9, "uid": 7 });
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    let site = site.restarted(&smtp);
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    let sent = smtp.letters.lock().unwrap().clone();
    let copies = site.server.copies.lock().unwrap().clone();
    assert_eq!((sent.len(), copies.len()), (1, 1));
    assert!(sent[0].contains("\r\nIn-Reply-To: <7@example.org>\r\n"));
    assert!(!sent[0].contains("clara"));
    assert_eq!(
        copies[0],
        format!("Bcc: <clara@example.org>\r\n{}", sent[0])
    );
    let orders = site.server.orders.lock().unwrap().clone();
    let marked = Action::Mark {
        add: vec![Mark::Answered],
        remove: Vec::new(),
    };
    assert_eq!((orders[0].uids[0], &orders[0].action), (7, &marked));
}

#[tokio::test]
async fn an_answer_to_a_letter_that_is_gone_goes_without_its_thread() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let mut letter = to_boris();
    letter["answers"] = json!({ "kind": "reply", "folder": "INBOX", "uidValidity": 9, "uid": 3 });
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    assert!(!smtp.letters.lock().unwrap()[0].contains("In-Reply-To"));
}

#[tokio::test(start_paused = true)]
async fn a_mail_server_that_falls_silent_about_a_thread_holds_no_letter() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let mut letter = to_boris();
    letter["answers"] = json!({ "kind": "reply", "folder": "INBOX", "uidValidity": 9, "uid": 7 });
    *site.server.is_silent.lock().unwrap() = true;
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENDING);
    sleep(Duration::from_millis(28_500)).await;
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), AWAY);
    assert!(smtp.commands.lock().unwrap().is_empty());
    *site.server.is_silent.lock().unwrap() = false;
    tokio::time::resume();
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    assert!(smtp.letters.lock().unwrap()[0].contains("\r\nIn-Reply-To: <7@example.org>\r\n"));
}

#[tokio::test]
async fn a_letter_that_was_lost_after_its_end_is_never_sent_again() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let letter = to_boris();
    smtp.answer(|command| match command {
        "." => None,
        _ => usual(command),
    });
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), UNKNOWN);
    smtp.answer(usual);
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), UNKNOWN);
    let site = site.restarted(&smtp);
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), UNKNOWN);
    assert_eq!(smtp.letters.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_letter_that_was_refused_or_cut_before_its_end_may_be_sent_again() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let letter = to_boris();
    for (step, answer, wanted) in [
        ("DATA", None, AWAY),
        ("DATA", Some("421 4.3.2 closing"), AWAY),
        (".", Some("451 4.7.1 too many"), (503, "try_later")),
        (".", Some("554 5.7.1 no"), (422, "letter_refused")),
        (".", Some("552 5.3.4 large"), (413, "letter_too_large")),
    ] {
        smtp.answer(move |command| match command == step {
            true => answer,
            false => usual(command),
        });
        assert_eq!(state(&site.mail(&own, &jar, &letter).await), wanted);
    }
    smtp.letters.lock().unwrap().clear();
    smtp.answer(usual);
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    assert_eq!(smtp.letters.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn two_requests_with_one_number_wait_for_one_letter() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let letter = to_boris();
    let slow = smtp.hold.lock().await;
    let (one, other) = tokio::join!(
        site.mail(&own, &jar, &letter),
        site.mail(&own, &jar, &letter)
    );
    assert_eq!((state(&one), state(&other)), (SENDING, SENDING));
    drop(slow);
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    assert_eq!(smtp.letters.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_mailbox_has_eight_letters_on_the_way_and_all_of_them_go() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let slow = smtp.hold.lock().await;
    let letters: Vec<_> = (0..9).map(|_| to_boris()).collect();
    let first = letters[..8]
        .iter()
        .map(|letter| site.mail(&own, &jar, letter));
    for answer in join_all(first).await {
        assert_eq!(state(&answer), SENDING);
    }
    let ninth = site.mail(&own, &jar, &letters[8]).await;
    assert_eq!(state(&ninth), (503, "try_later"));
    assert_eq!(state(&site.mail(&own, &jar, &letters[0]).await), SENDING);
    drop(slow);
    let settled = timeout(Duration::from_secs(20), site.outbox.settled());
    settled.await.unwrap();
    assert_eq!(smtp.letters.lock().unwrap().len(), 8);
}

#[tokio::test]
async fn a_letter_whose_copy_is_refused_is_still_sent() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let letter = to_boris();
    *site.server.is_full.lock().unwrap() = true;
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), WITHOUT_COPY);
    *site.server.is_full.lock().unwrap() = false;
    let site = site.restarted(&smtp);
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), WITHOUT_COPY);
    assert_eq!(smtp.letters.lock().unwrap().len(), 1);
    assert!(site.server.copies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_copy_is_tried_again_only_when_no_byte_of_it_was_sent() {
    let (site, _smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let folders = format!("{own}/folders");
    for (is_cut_within, wanted, count) in [(false, SENT, 1), (true, WITHOUT_COPY, 0)] {
        assert_eq!(site.get(&folders, &jar).await.status, 200);
        *site.server.cut_copy.lock().unwrap() = Some(is_cut_within);
        assert_eq!(state(&site.mail(&own, &jar, &to_boris()).await), wanted);
        let copies = std::mem::take(&mut *site.server.copies.lock().unwrap());
        assert_eq!(copies.len(), count);
    }
}

#[tokio::test]
async fn a_refused_password_ends_the_sessions_only_when_the_mailbox_refuses_it_too() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    smtp.answer(|command| match command.starts_with("AUTH") {
        true => Some("535 5.7.8 wrong"),
        false => usual(command),
    });
    assert_eq!(state(&site.mail(&own, &jar, &to_boris()).await), AWAY);
    assert_eq!(site.me(&jar).await.status, 200);
    site.server.set("anna@example.org", &NEW);
    let answer = site.mail(&own, &jar, &to_boris()).await;
    assert_eq!(answer.code(), SIGNED_OUT);
    assert!(answer.takes_the_session());
}

#[tokio::test]
async fn a_request_that_cannot_become_a_letter_never_reaches_the_server() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let changed = |key: &str, value: Value| {
        let mut letter = to_boris();
        letter[key] = value;
        letter
    };
    let evil = "anna@example.org>\r\nRCPT TO:<x@evil.example";
    let people = vec![json!({ "address": "a@example.org" }); 100];
    let bad = (400, "bad_request");
    for (letter, wanted) in [
        (
            changed("to", json!([{ "address": evil }])),
            (422, "recipients_refused"),
        ),
        (changed("to", json!(people)), bad),
        (changed("subject", json!("a".repeat(1001))), bad),
        (changed("number", json!("1")), bad),
        (changed("from", json!("x@example.org")), bad),
        (
            changed("uploads", json!([fresh_number()])),
            (410, "upload_gone"),
        ),
        (
            changed("text", json!("a".repeat(SEND_MAX))),
            (413, "letter_too_large"),
        ),
    ] {
        let answer = site.mail(&own, &jar, &letter).await;
        assert_eq!(state(&answer), wanted);
        if wanted.0 == 422 {
            assert_eq!(answer.body["recipients"], json!([evil]));
        }
    }
    let nobody = json!({ "number": fresh_number(), "to": [], "subject": "", "text": "" });
    assert_eq!(state(&site.mail(&own, &jar, &nobody).await), bad);
    assert_eq!(site.mail(&own, "", &to_boris()).await.code(), SIGNED_OUT);
    assert!(smtp.commands.lock().unwrap().is_empty());
}

fn unfinished(site: &Site, own: &str, jar: &str) {
    let request = site.change(&format!("{own}/send")).header("cookie", jar);
    let body = Body::from_stream(pending::<Result<Vec<u8>, std::io::Error>>());
    let request = request.body(body).unwrap();
    tokio::spawn(site.router.clone().oneshot(request));
}

const READ: (u16, &str) = (409, "no_sending");
const TRY_LATER: (u16, &str) = (503, "try_later");

#[tokio::test(start_paused = true)]
async fn a_session_has_two_letters_read_at_once() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let (other_jar, other) = site.enter().await;
    for _ in 0..2 {
        unfinished(&site, &own, &jar);
    }
    sleep(Duration::from_secs(1)).await;
    let refused = site.mail(&own, &jar, &to_boris()).await;
    assert_eq!(state(&refused), TRY_LATER);
    let read = site.mail(&other, &other_jar, &to_boris()).await;
    assert_eq!(state(&read), READ);
    sleep(Duration::from_secs(30)).await;
    assert_eq!(state(&site.mail(&own, &jar, &to_boris()).await), READ);
}

#[tokio::test(start_paused = true)]
async fn sixteen_letters_are_read_at_once_by_the_program() {
    let site = Site::own();
    for _ in 0..8 {
        let (jar, own) = site.enter().await;
        unfinished(&site, &own, &jar);
        unfinished(&site, &own, &jar);
    }
    let (jar, own) = site.enter().await;
    sleep(Duration::from_secs(1)).await;
    let refused = site.mail(&own, &jar, &to_boris()).await;
    assert_eq!(state(&refused), TRY_LATER);
}

#[tokio::test]
async fn a_letter_longer_than_other_requests_is_sent_whole() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let mut letter = to_boris();
    letter["text"] = json!("words of a letter\n".repeat(6000));
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    let sent = smtp.letters.lock().unwrap()[0].clone();
    assert_eq!(sent.matches("words of a letter").count(), 6000);
}

#[tokio::test]
async fn without_a_socket_nothing_is_sent() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    assert_eq!(site.me(&jar).await.body["canSend"], false);
    let refused = (409, "no_sending");
    assert_eq!(state(&site.mail(&own, &jar, &to_boris()).await), refused);
    let path = format!("{own}/uploads/{}/remove", fresh_number());
    assert_eq!(state(&site.post(&path, &jar).await), refused);
}

#[tokio::test(start_paused = true)]
async fn the_words_of_a_letter_are_given_to_be_quoted() {
    let site = Site::own();
    let (jar, own) = site.enter().await;
    let path = format!("{own}/letter/text?folder=INBOX&uidValidity=9&uid=7");
    let answer = site.get(&path, &jar).await;
    let text = answer.body["text"].as_str().unwrap();
    assert!(text.contains("Hi") && !text.contains("alert"));
    assert_eq!(answer.body["isCut"], false);
}

const UPLOAD_GONE: (u16, &str) = (410, "upload_gone");
const NO_ROOM: (u16, &str) = (507, "no_room");
const BAD: (u16, &str) = (400, "bad_request");

fn files_of(letter: &str) -> Vec<(String, String, Vec<u8>)> {
    let read = MessageParser::new().parse(letter.as_bytes()).unwrap();
    let files = read.attachments().map(|part| {
        let kind = part.content_type().unwrap();
        (
            part.attachment_name().unwrap().to_owned(),
            format!("{}/{}", kind.ctype(), kind.subtype().unwrap()),
            part.decoded().into_owned(),
        )
    });
    files.collect()
}

#[tokio::test]
async fn a_file_is_taken_by_pieces_and_goes_with_its_letter() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let bytes = vec![b'x'; PIECE_MAX + 10];
    let declared = site.declare(&own, &jar, "../Смета.csv", bytes.len()).await;
    assert_eq!(declared.body["received"], 0);
    let number = declared.body["upload"].as_str().unwrap();
    let path = format!("{own}/uploads/{number}");
    let mut letter = to_boris();
    letter["uploads"] = json!([number]);
    for (from, piece, received) in [
        (1, &bytes[..5], 0),
        (0, &bytes[..PIECE_MAX], PIECE_MAX),
        (0, &bytes[..PIECE_MAX], PIECE_MAX),
        (7, &[], PIECE_MAX),
    ] {
        let answer = site.piece(&path, &jar, from, piece).await;
        assert_eq!(
            (answer.status, &answer.body["received"]),
            (200, &json!(received))
        );
        assert_eq!(answer.body["upload"], number);
    }
    for (from, piece) in [(PIECE_MAX, &bytes[..11]), (PIECE_MAX, &bytes[..])] {
        assert_eq!(site.piece(&path, &jar, from, piece).await.code(), BAD);
    }
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), BAD);
    let rest = &bytes[PIECE_MAX..];
    let answer = site.piece(&path, &jar, PIECE_MAX, rest).await;
    assert_eq!(answer.body["received"], bytes.len());
    smtp.answer(|command| match command {
        "DATA" => Some("451 4.7.1 later"),
        _ => usual(command),
    });
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), TRY_LATER);
    smtp.answer(usual);
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    let sent = smtp.letters.lock().unwrap()[0].clone();
    let file = ("Смета.csv".to_owned(), "text/csv".to_owned(), bytes);
    assert!(files_of(&sent) == [file]);
    assert_eq!(site.piece(&path, &jar, 0, &[]).await.code(), UPLOAD_GONE);
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    let site = site.restarted(&smtp);
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    assert_eq!(smtp.letters.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_file_belongs_to_its_session_and_goes_with_it() {
    let (site, _smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let (other_jar, other) = site.enter().await;
    let number = site.upload(&own, &jar, "a.csv", b"bytes").await;
    let theirs = format!("{other}/uploads/{number}");
    let path = format!("{own}/uploads/{number}");
    let answer = site.piece(&theirs, &other_jar, 0, b"evil").await;
    assert_eq!(answer.code(), UPLOAD_GONE);
    let mut letter = to_boris();
    letter["uploads"] = json!([number]);
    let answer = site.mail(&other, &other_jar, &letter).await;
    assert_eq!(state(&answer), UPLOAD_GONE);
    let removed = site.post(&format!("{theirs}/remove"), &other_jar).await;
    assert_eq!(removed.status, 204);
    assert_eq!(site.piece(&path, &jar, 0, &[]).await.status, 200);
    for _ in 0..2 {
        let removed = site.post(&format!("{path}/remove"), &jar).await;
        assert_eq!(removed.status, 204);
    }
    assert_eq!(site.piece(&path, &jar, 0, &[]).await.code(), UPLOAD_GONE);
}

#[tokio::test]
async fn room_is_taken_by_the_size_that_was_told_until_the_session_ends() {
    let (site, _smtp) = Site::sending();
    let whole = usize::try_from(FILES_BYTES_MAX).unwrap();
    let (mut jar, mut own) = site.enter().await;
    for leave in ["/api/sign-out", "/api/sign-out-everywhere", "/api/sign-out"] {
        let large = site.declare(&own, &jar, "a", whole + 1).await;
        assert_eq!(large.code(), (413, "letter_too_large"));
        for _ in 0..2 {
            assert_eq!(site.declare(&own, &jar, "a", whole).await.status, 200);
        }
        assert_eq!(site.declare(&own, &jar, "a", 1).await.code(), NO_ROOM);
        assert_eq!(site.post(leave, &jar).await.status, 204);
        (jar, own) = site.enter().await;
    }
    assert_eq!(site.declare(&own, &jar, "a", whole).await.status, 200);
}

#[tokio::test]
async fn a_file_nobody_asks_about_is_gone_after_six_hours() {
    let (site, _smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let whole = usize::try_from(FILES_BYTES_MAX).unwrap();
    let mut paths = Vec::new();
    for _ in 0..2 {
        let answer = site.declare(&own, &jar, "a", whole).await;
        let number = answer.body["upload"].as_str().unwrap();
        paths.push(format!("{own}/uploads/{number}"));
    }
    for _ in 0..2 {
        site.time.fetch_add(5 * 60 * 60, Ordering::SeqCst);
        assert_eq!(site.piece(&paths[0], &jar, 0, &[]).await.status, 200);
    }
    let gone = site.piece(&paths[1], &jar, 0, &[]).await;
    assert_eq!(gone.code(), UPLOAD_GONE);
    assert_eq!(site.declare(&own, &jar, "a", 1).await.code(), NO_ROOM);
    site.uploads.sweep().unwrap();
    assert_eq!(site.declare(&own, &jar, "a", 1).await.status, 200);
    std::fs::remove_dir_all(site.home.path().join("s")).unwrap();
    std::fs::create_dir(site.home.path().join("s")).unwrap();
    site.uploads.sweep().unwrap();
    let (jar, own) = site.enter().await;
    for _ in 0..2 {
        assert_eq!(site.declare(&own, &jar, "a", whole).await.status, 200);
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_has_two_pieces_read_at_once_and_a_strange_number_none() {
    let (site, _smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let number = site.upload(&own, &jar, "a.csv", b"bytes").await;
    let path = format!("{own}/uploads/{number}");
    let unfinished = |path: &str| {
        let request = site.change(&format!("{path}?from=0"));
        let body = Body::from_stream(pending::<Result<Vec<u8>, std::io::Error>>());
        let request = request.header("cookie", &jar).body(body).unwrap();
        tokio::spawn(site.router.clone().oneshot(request))
    };
    for _ in 0..2 {
        drop(unfinished(&path));
    }
    sleep(Duration::from_secs(1)).await;
    let refused = site.piece(&path, &jar, 0, &[]).await;
    assert_eq!(refused.code(), (429, "too_many_streams"));
    let strange = unfinished(&format!("{own}/uploads/{}", fresh_number()));
    let strange = timeout(Duration::from_secs(1), strange).await;
    assert_eq!(strange.unwrap().unwrap().unwrap().status(), 410);
    sleep(Duration::from_secs(30)).await;
    assert_eq!(site.piece(&path, &jar, 0, &[]).await.status, 200);
}

#[tokio::test]
async fn a_letter_is_passed_on_with_the_files_that_were_chosen() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let number = site.upload(&own, &jar, "own.csv", b"own").await;
    let passed = |uid: u32, kind: &str, parts: &[&str]| {
        let mut letter = to_boris();
        letter["uploads"] = json!([number]);
        letter["answers"] = json!({
            "kind": kind, "folder": "INBOX", "uidValidity": 9, "uid": uid, "parts": parts,
        });
        letter
    };
    let gone = (409, "original_gone");
    let twenty: Vec<_> = (1..=20).map(|part| part.to_string()).collect();
    let twenty: Vec<_> = twenty.iter().map(String::as_str).collect();
    for (letter, wanted) in [
        (passed(7, "forward", &["2", "4"]), gone),
        (passed(7, "forward", &["1"]), gone),
        (passed(5, "forward", &["2"]), gone),
        (passed(7, "reply", &["2"]), BAD),
        (passed(7, "forward", &["2", "2"]), BAD),
        (passed(7, "forward", &twenty), (413, "letter_too_large")),
    ] {
        assert_eq!(state(&site.mail(&own, &jar, &letter).await), wanted);
    }
    assert!(smtp.commands.lock().unwrap().is_empty());
    let letter = passed(7, "forward", &["3", "2"]);
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    let sent = smtp.letters.lock().unwrap()[0].clone();
    assert!(!sent.contains("In-Reply-To"));
    let file =
        |name: &str, kind: &str, bytes: &[u8]| (name.to_owned(), kind.to_owned(), bytes.to_vec());
    let wanted = [
        file("Отчёт.svg", "image/svg+xml", b"<svg>"),
        file("logo.png", "image/png", b"\x89PNG\r\n\x1a\n"),
        file("own.csv", "text/csv", b"own"),
    ];
    assert_eq!(files_of(&sent), wanted);
    let orders = site.server.orders.lock().unwrap().clone();
    let marked = Action::Mark {
        add: vec![Mark::Forwarded],
        remove: Vec::new(),
    };
    assert_eq!(orders[0].action, marked);
}

fn passed_on(uid: u32, part: &str) -> Value {
    let mut letter = to_boris();
    letter["answers"] = json!({
        "kind": "forward", "folder": "INBOX", "uidValidity": 9, "uid": uid, "parts": [part],
    });
    letter
}

#[tokio::test]
async fn a_text_that_is_passed_on_keeps_its_charset() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let letter = passed_on(11, "4");
    assert_eq!(state(&site.mail(&own, &jar, &letter).await), SENT);
    let sent = smtp.letters.lock().unwrap()[0].clone();
    let read = MessageParser::new().parse(sent.as_bytes()).unwrap();
    let text = read.attachments().next().unwrap();
    let kind = text.content_type().unwrap();
    assert_eq!(kind.attribute("charset"), Some("windows-1251"));
    assert_eq!(text.text().as_deref(), Some("Привет"));
}

#[tokio::test]
async fn files_that_are_passed_on_count_together_with_the_uploads() {
    let (site, smtp) = Site::sending();
    let (jar, own) = site.enter().await;
    let whole = usize::try_from(FILES_BYTES_MAX).unwrap();
    let number = site.upload(&own, &jar, "a", &vec![b'x'; whole - 1]).await;
    let mut letter = passed_on(7, "3");
    letter["uploads"] = json!([number]);
    let answer = site.mail(&own, &jar, &letter).await;
    assert_eq!(state(&answer), (413, "letter_too_large"));
    assert!(smtp.commands.lock().unwrap().is_empty());
}
