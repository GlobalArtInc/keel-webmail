use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use axum::http::header::{CONTENT_SECURITY_POLICY, SET_COOKIE};
use serde_json::{Value, json};
use tokio::time::sleep;
use tower::ServiceExt;

use super::*;
use crate::config::Limits;
use crate::session::Clock;
use crate::source::Mailbox;

const START: u64 = 1_800_000_000;

#[derive(Default)]
struct Server {
    passwords: Mutex<HashMap<String, String>>,
    is_away: Mutex<bool>,
    is_stuck: Mutex<bool>,
    asked: AtomicUsize,
}

impl Server {
    fn set(&self, address: &str, password: &str) {
        let mut passwords = self.passwords.lock().unwrap();
        passwords.insert(address.to_owned(), password.to_owned());
    }
}

struct Door(Arc<Server>);

struct Opened;

#[async_trait]
impl Mailbox for Opened {
    async fn sign_out(self: Box<Self>) {}
}

#[async_trait]
impl Source for Door {
    async fn sign_in(
        &self,
        address: &Address,
        password: &Secret,
        _: Purpose,
    ) -> Result<Box<dyn Mailbox>, Refusal> {
        self.0.asked.fetch_add(1, Ordering::SeqCst);
        let is_stuck = *self.0.is_stuck.lock().unwrap();
        if is_stuck {
            sleep(Duration::from_secs(600)).await;
        }
        if *self.0.is_away.lock().unwrap() {
            return Err(Refusal::Unavailable("away".to_owned()));
        }
        let passwords = self.0.passwords.lock().unwrap();
        match passwords.get(address.as_str()) {
            Some(own) if own == password.reveal() => Ok(Box::new(Opened)),
            _ => Err(Refusal::Denied),
        }
    }
}

struct Site {
    _home: tempfile::TempDir,
    server: Arc<Server>,
    router: Router,
    base: &'static str,
    host: &'static str,
}

#[derive(Debug)]
struct Answer {
    status: u16,
    headers: HeaderMap,
    body: Value,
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
        let time = Arc::new(AtomicU64::new(START));
        let clock: Clock = Arc::new(move || time.load(Ordering::SeqCst));
        let server = Arc::new(Server::default());
        server.set("anna@example.org", "right");
        let source = Arc::new(Door(server.clone()));
        let app = App::new(
            BasePath::try_from(base.to_owned()).unwrap(),
            source.clone(),
            Checks::new(source, Duration::from_secs(30)),
            Arc::new(Sessions::open(home.path().join("s"), clock.clone()).unwrap()),
            Arc::new(Browsers::open(home.path().join("d"), clock).unwrap()),
            Guard::new(&Limits::default()),
        );
        Self {
            _home: home,
            server,
            router: router(app),
            base: if base == "/" { "" } else { base },
            host,
        }
    }

    fn own() -> Self {
        Self::new("/", "webmail.example.org")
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
        }
    }

    async fn sign_in(&self, login: &str, password: &str, jar: &str) -> Answer {
        let body = json!({ "login": login, "password": password }).to_string();
        let request = self.change("/api/sign-in").header("cookie", jar);
        self.send(request.body(body.into()).unwrap()).await
    }

    async fn post(&self, path: &str, jar: &str) -> Answer {
        let request = self.change(path).header("cookie", jar);
        self.send(request.body(Body::empty()).unwrap()).await
    }

    async fn me(&self, jar: &str) -> Answer {
        let request = self.request("GET", "/api/me").header("cookie", jar);
        self.send(request.body(Body::empty()).unwrap()).await
    }
}

const GONE: &str = "__Host-keel_mail=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0";
const SIGNED_OUT: (u16, &str) = (401, "signed_out");
const FAILED: (u16, &str) = (401, "sign_in_failed");

#[tokio::test(start_paused = true)]
async fn a_browser_signs_in_and_out_on_a_name_of_its_own() {
    let site = Site::own();
    let answer = site.sign_in("anna", "right", "").await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, json!({ "address": "anna@example.org" }));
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
    assert_eq!(site.sign_in("anna", "right", "").await.code(), FAILED);
    let answer = site.sign_in("anna@example.org", "right", "").await;
    let cookies = answer.cookies();
    assert!(cookies[0].starts_with("__Host-keel_mail="));
    assert!(cookies[0].ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict"));
    assert!(!cookies.iter().any(|cookie| cookie.contains("Domain")));
    let jar = format!("__Host-keel_session=panel; {}", answer.jar());
    assert_eq!(site.me(&jar).await.status, 200);
    for path in [
        "/api/me",
        "/webmail",
        "/webmail/api/none",
        "/webmailer/api/me",
    ] {
        let request = site.request("GET", "").uri(path).header("cookie", &jar);
        let answer = site.send(request.body(Body::empty()).unwrap()).await;
        assert_eq!(answer.code(), (404, "not_found"), "{path}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_that_is_remembered_has_a_cookie_with_an_age() {
    let site = Site::own();
    let body = json!({ "login": "anna", "password": "right", "remember": true });
    let request = site.change("/api/sign-in").body(body.to_string().into());
    let answer = site.send(request.unwrap()).await;
    assert!(answer.cookies()[0].ends_with("; Max-Age=7776000"));
}

#[tokio::test(start_paused = true)]
async fn every_failed_sign_in_gets_the_same_answer() {
    let site = Site::own();
    let start = tokio::time::Instant::now();
    let wrong = site.sign_in("anna", "wrong", "").await;
    assert_eq!(wrong.code(), FAILED);
    assert!(start.elapsed() >= FAILS_AFTER);
    for (login, password) in [
        ("nobody", "right"),
        ("a b", "right"),
        ("anna", ""),
        ("anna", "right\r\n"),
    ] {
        let start = tokio::time::Instant::now();
        let answer = site.sign_in(login, password, "").await;
        assert!(start.elapsed() >= FAILS_AFTER);
        assert_eq!((answer.status, &answer.body), (wrong.status, &wrong.body));
        assert_eq!(answer.headers, wrong.headers);
    }
}

#[tokio::test(start_paused = true)]
async fn a_mail_server_that_is_away_is_not_a_wrong_password() {
    let site = Site::own();
    let jar = site.sign_in("anna", "right", "").await.jar();
    *site.server.is_away.lock().unwrap() = true;
    for _ in 0..30 {
        let answer = site.sign_in("anna", "right", "").await;
        assert_eq!(answer.code(), (503, "mail_unavailable"));
    }
    assert_eq!(site.me(&jar).await.code(), (503, "mail_unavailable"));
    *site.server.is_away.lock().unwrap() = false;
    assert_eq!(site.me(&jar).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn a_changed_password_ends_every_session_of_the_mailbox() {
    let site = Site::own();
    site.server.set("boris@example.org", "right");
    let first = site.sign_in("anna", "right", "").await.jar();
    let second = site.sign_in("anna", "right", "").await.jar();
    let other = site.sign_in("boris", "right", "").await.jar();
    assert_eq!(site.sign_in("anna", "wrong", "").await.code(), FAILED);
    assert_eq!(site.me(&second).await.status, 200);
    site.server.set("anna@example.org", "new");
    assert_eq!(site.me(&first).await.code(), SIGNED_OUT);
    site.server.set("anna@example.org", "right");
    assert_eq!(site.me(&second).await.code(), SIGNED_OUT);
    assert_eq!(site.me(&other).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn signing_out_everywhere_ends_all_sessions_and_forgets_the_other_browsers() {
    let site = Site::own();
    let first = site.sign_in("anna", "right", "").await.jar();
    let second = site.sign_in("anna", "right", "").await.jar();
    let stranger = site.post("/api/sign-out-everywhere", "").await;
    assert_eq!(stranger.code(), SIGNED_OUT);
    let left = site.post("/api/sign-out-everywhere", &first).await;
    assert_eq!(left.status, 204);
    assert_eq!(left.cookies()[0], GONE);
    assert_eq!(site.me(&second).await.code(), SIGNED_OUT);
    for _ in 0..10 {
        assert_eq!(site.sign_in("anna", "wrong", "").await.code(), FAILED);
    }
    for former in [&first, &second] {
        assert_eq!(site.sign_in("anna", "right", former).await.status, 429);
    }
    assert_eq!(site.sign_in("anna", "right", &left.jar()).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn signing_out_everywhere_asks_the_mail_server_first() {
    let site = Site::own();
    let jar = site.sign_in("anna", "right", "").await.jar();
    assert_eq!(site.me(&jar).await.status, 200);
    *site.server.is_away.lock().unwrap() = true;
    let away = site.post("/api/sign-out-everywhere", &jar).await;
    assert_eq!(away.code(), (503, "mail_unavailable"));
    *site.server.is_away.lock().unwrap() = false;
    assert_eq!(site.me(&jar).await.status, 200);
    site.server.set("anna@example.org", "new");
    let refused = site.post("/api/sign-out-everywhere", &jar).await;
    assert_eq!(refused.code(), SIGNED_OUT);
    assert!(refused.takes_the_session());
    for _ in 0..10 {
        assert_eq!(site.sign_in("anna", "wrong", "").await.code(), FAILED);
    }
    assert_eq!(site.sign_in("anna", "new", "").await.status, 429);
    assert_eq!(site.sign_in("anna", "new", &jar).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn a_passed_check_is_not_repeated_for_half_a_minute() {
    let site = Site::own();
    let jar = site.sign_in("anna", "right", "").await.jar();
    let asked = || site.server.asked.load(Ordering::SeqCst);
    let before = asked();
    for _ in 0..5 {
        assert_eq!(site.me(&jar).await.status, 200);
    }
    assert_eq!(asked(), before + 1);
    sleep(Duration::from_secs(30)).await;
    site.server.set("anna@example.org", "new");
    assert_eq!(site.me(&jar).await.code(), SIGNED_OUT);
}

#[tokio::test(start_paused = true)]
async fn a_second_sign_in_ends_the_former_session_of_the_browser() {
    let site = Site::own();
    let former = site.sign_in("anna", "right", "").await.jar();
    let jar = site.sign_in("anna", "right", &former).await.jar();
    assert_eq!(site.me(&former).await.code(), SIGNED_OUT);
    assert_eq!(site.me(&jar).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn only_a_dead_session_the_browser_brought_is_taken_from_it() {
    let site = Site::own();
    let jar = site.sign_in("anna", "right", "").await.jar();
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
    let jar = site.sign_in("anna", "right", "").await.jar();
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
        let answer = site.sign_in("anna", "right", "").await;
        assert_eq!(answer.code(), (503, "too_slow"));
    }
    assert_eq!(site.sign_in("anna", "right", "").await.status, 429);
}

#[tokio::test(start_paused = true)]
async fn a_panel_on_a_bare_ipv6_address_is_served() {
    let site = Site::new("/webmail", "[2001:db8::1]:1500");
    let answer = site.sign_in("anna@example.org", "right", "").await;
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
    let jar = site.sign_in("anna", "right", "").await.jar();
    for _ in 0..10 {
        assert_eq!(site.sign_in("anna", "wrong", "").await.code(), FAILED);
    }
    let asked = site.server.asked.load(Ordering::SeqCst);
    let stopped = site.sign_in("anna", "right", "").await;
    assert_eq!(stopped.code(), (429, "too_many_attempts"));
    assert!(
        stopped.body["retryAfter"]
            .as_u64()
            .is_some_and(|wait| wait <= 60)
    );
    assert_eq!(site.server.asked.load(Ordering::SeqCst), asked);
    assert_eq!(site.sign_in("anna", "right", &jar).await.status, 200);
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
