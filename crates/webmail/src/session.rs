use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::error::Unspecified;
use ring::hkdf;
use serde::{Deserialize, Serialize, Serializer};
use zeroize::Zeroizing;

use crate::address::Address;
use crate::secret::{Digest, Secret, Token};
use crate::store::{Record, Store};

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
const IDLE: u64 = 12 * HOUR;
const IDLE_REMEMBERED: u64 = 30 * DAY;
pub(crate) const LONGEST: u64 = 90 * DAY;
const MOST: usize = 50;
const PURPOSE: &[u8] = b"keel webmail session v1";
const CONTENT_MAX: usize = 8 * 1024;

pub(crate) type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub(crate) fn system_clock() -> Clock {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs())
    })
}

pub(crate) struct Key {
    id: Token<16>,
    secret: Token<32>,
}

impl Key {
    fn fresh() -> io::Result<Self> {
        Ok(Self {
            id: Token::fresh()?,
            secret: Token::fresh()?,
        })
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (id, secret) = text.split_once('.')?;
        Some(Self {
            id: Token::parse(id)?,
            secret: Token::parse(secret)?,
        })
    }

    pub(crate) fn text(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("{}.{}", *self.id.text(), *self.secret.text()))
    }

    pub(crate) fn name(&self) -> Digest {
        Digest::of(self.id.bytes())
    }

    fn cipher(&self) -> Result<LessSafeKey, Unspecified> {
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, self.id.bytes());
        let derived = salt.extract(self.secret.bytes());
        let info = [PURPOSE];
        let key = UnboundKey::from(derived.expand(&info, &CHACHA20_POLY1305)?);
        Ok(LessSafeKey::new(key))
    }
}

pub(crate) struct Session {
    pub(crate) name: Digest,
    pub(crate) number: String,
    pub(crate) address: Address,
    pub(crate) password: Secret,
}

#[derive(Serialize, Deserialize)]
struct Content {
    number: String,
    address: String,
    #[serde(serialize_with = "revealed")]
    password: Secret,
    #[serde(serialize_with = "revealed_if_any")]
    ring: Option<Secret>,
    created: u64,
    seen: u64,
    remember: bool,
}

fn revealed<S: Serializer>(secret: &Secret, out: S) -> Result<S::Ok, S::Error> {
    out.serialize_str(secret.reveal())
}

fn revealed_if_any<S: Serializer>(secret: &Option<Secret>, out: S) -> Result<S::Ok, S::Error> {
    secret.as_ref().map(Secret::reveal).serialize(out)
}

impl Content {
    fn session(self, name: Digest) -> Option<Session> {
        Address::parse(&self.address).map(|address| Session {
            name,
            number: self.number,
            address,
            password: self.password,
        })
    }

    fn expires(&self) -> u64 {
        let idle = if self.remember { IDLE_REMEMBERED } else { IDLE };
        (self.seen + idle).min(self.created + LONGEST)
    }

    fn seal(&self, key: &Key) -> io::Result<Record> {
        let unsealed = |_| io::Error::other("the session was not sealed");
        let expires = self.expires();
        let mailbox = Digest::of(self.address.as_bytes());
        let mut body = Zeroizing::new(Vec::with_capacity(CONTENT_MAX));
        serde_json::to_writer(&mut *body, self)?;
        let nonce = Token::<NONCE_LEN>::fresh()?;
        let tag = key
            .cipher()
            .map_err(unsealed)?
            .seal_in_place_separate_tag(
                Nonce::try_assume_unique_for_key(nonce.bytes()).map_err(unsealed)?,
                Aad::from(bound(&key.name(), &mailbox.to_string(), expires)),
                &mut body,
            )
            .map_err(unsealed)?;
        let sealed = STANDARD.encode([nonce.bytes(), &body[..], tag.as_ref()].concat());
        Ok(Record::new(mailbox, expires, Some(sealed)))
    }

    fn open(key: &Key, record: &Record) -> Option<Self> {
        let mut bytes = Zeroizing::new(STANDARD.decode(record.sealed.as_deref()?).ok()?);
        let (nonce, body) = bytes.split_first_chunk_mut::<NONCE_LEN>()?;
        let bound = bound(&key.name(), &record.mailbox, record.expires);
        let nonce = Nonce::assume_unique_for_key(*nonce);
        let plain = key
            .cipher()
            .ok()?
            .open_in_place(nonce, Aad::from(bound), body)
            .ok()?;
        serde_json::from_slice(plain).ok()
    }
}

fn bound(name: &Digest, mailbox: &str, expires: u64) -> String {
    format!("{name}\n{mailbox}\n{expires}")
}

pub(crate) struct Sessions {
    store: Store,
    clock: Clock,
}

impl Sessions {
    pub(crate) fn open(dir: PathBuf, clock: Clock) -> io::Result<Self> {
        Ok(Self {
            store: Store::open(dir)?,
            clock,
        })
    }

    pub(crate) fn begin(
        &self,
        address: &Address,
        password: &Secret,
        remember: bool,
    ) -> io::Result<(Key, String)> {
        let key = Key::fresh()?;
        let number = Token::<16>::fresh()?.text().to_string();
        let now = (self.clock)();
        let content = Content {
            number: number.clone(),
            address: address.as_str().to_owned(),
            password: password.clone(),
            ring: None,
            created: now,
            seen: now,
            remember,
        };
        self.store.add(&key.name(), &content.seal(&key)?, MOST)?;
        Ok((key, number))
    }

    pub(crate) fn resume(&self, key: &Key) -> io::Result<Option<Session>> {
        let Some(mut content) = self.content(key)? else {
            return Ok(None);
        };
        let now = (self.clock)();
        if now.saturating_sub(content.seen) >= MINUTE {
            content.seen = now;
            if !self.store.replace(&key.name(), &content.seal(key)?)? {
                return Ok(None);
            }
        }
        Ok(content.session(key.name()))
    }

    pub(crate) fn look(&self, key: &Key) -> io::Result<Option<Session>> {
        let content = self.content(key)?;
        Ok(content.and_then(|content| content.session(key.name())))
    }

    pub(crate) fn lasts(&self, name: &Digest) -> io::Result<bool> {
        let record = self.store.get(name)?;
        Ok(record.is_some_and(|record| record.expires > (self.clock)()))
    }

    fn content(&self, key: &Key) -> io::Result<Option<Content>> {
        let name = key.name();
        let Some(record) = self.store.get(&name)? else {
            return Ok(None);
        };
        let Some(content) = Content::open(key, &record) else {
            tracing::warn!("a session did not open with the key of its browser");
            return Ok(None);
        };
        if record.expires <= (self.clock)() {
            self.store.remove(&name)?;
            return Ok(None);
        }
        Ok(Some(content))
    }

    pub(crate) fn end(&self, key: &Key) -> io::Result<bool> {
        let name = key.name();
        match self.store.get(&name)? {
            Some(record) if Content::open(key, &record).is_some() => {
                self.store.remove(&name)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    pub(crate) fn end_all(&self, address: &Address) -> io::Result<usize> {
        self.store.remove_mailbox(address.digest())
    }

    pub(crate) fn sweep(&self) -> io::Result<usize> {
        self.store.sweep((self.clock)())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    const START: u64 = 1_800_000_000;

    struct Bench {
        home: tempfile::TempDir,
        time: Arc<AtomicU64>,
        sessions: Sessions,
    }

    impl Bench {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let time = Arc::new(AtomicU64::new(START));
            let shown = time.clone();
            let clock: Clock = Arc::new(move || shown.load(Ordering::SeqCst));
            let sessions = Sessions::open(home.path().to_owned(), clock).unwrap();
            Self {
                home,
                time,
                sessions,
            }
        }

        fn begin(&self, address: &str, remember: bool) -> Key {
            let address = Address::parse(address).unwrap();
            let password = Secret::new("correct horse".to_owned());
            self.sessions
                .begin(&address, &password, remember)
                .unwrap()
                .0
        }

        fn is_open(&self, key: &Key) -> bool {
            self.sessions.resume(key).unwrap().is_some()
        }

        fn pass(&self, seconds: u64) {
            self.time.fetch_add(seconds, Ordering::SeqCst);
        }

        fn file(&self, key: &Key) -> PathBuf {
            self.home.path().join(key.name().to_string())
        }
    }

    #[test]
    fn a_session_gives_back_what_it_was_begun_with() {
        let bench = Bench::new();
        let key = bench.begin("anna@example.org", false);
        let again = Key::parse(&key.text()).unwrap();
        let session = bench.sessions.resume(&again).unwrap().unwrap();
        assert_eq!(session.address.as_str(), "anna@example.org");
        assert_eq!(session.password.reveal(), "correct horse");
    }

    #[test]
    fn every_session_has_a_number_of_its_own_and_keeps_it() {
        let bench = Bench::new();
        let (first, second) = (
            bench.begin("anna@example.org", false),
            bench.begin("anna@example.org", false),
        );
        let number = |key: &Key| bench.sessions.resume(key).unwrap().unwrap().number;
        assert_eq!(number(&first).len(), 22);
        assert_eq!(number(&first), number(&first));
        assert_ne!(number(&first), number(&second));
    }

    #[test]
    fn the_file_shows_neither_the_address_nor_the_password() {
        let bench = Bench::new();
        let key = bench.begin("anna@example.org", false);
        let text = fs::read_to_string(bench.file(&key)).unwrap();
        for hidden in ["anna", "example", "correct", "password"] {
            assert!(!text.contains(hidden), "{hidden}");
        }
    }

    #[test]
    fn a_session_ends_after_twelve_idle_hours() {
        let bench = Bench::new();
        let key = bench.begin("anna@example.org", false);
        bench.pass(IDLE - 1);
        assert!(bench.is_open(&key));
        bench.pass(IDLE - 1);
        assert!(bench.is_open(&key));
        bench.pass(IDLE);
        assert!(!bench.is_open(&key));
        assert!(!bench.file(&key).exists());
    }

    #[test]
    fn looking_at_a_session_does_not_prolong_it() {
        let bench = Bench::new();
        let key = bench.begin("anna@example.org", false);
        let name = key.name();
        bench.pass(IDLE - 1);
        assert!(bench.sessions.look(&key).unwrap().is_some());
        assert!(bench.sessions.lasts(&name).unwrap());
        bench.pass(1);
        assert!(!bench.sessions.lasts(&name).unwrap());
        assert!(bench.sessions.look(&key).unwrap().is_none());
    }

    #[test]
    fn a_remembered_session_ends_after_thirty_idle_days() {
        let bench = Bench::new();
        let key = bench.begin("anna@example.org", true);
        bench.pass(IDLE_REMEMBERED - 1);
        assert!(bench.is_open(&key));
        bench.pass(IDLE_REMEMBERED);
        assert!(!bench.is_open(&key));
    }

    #[test]
    fn no_session_outlives_ninety_days() {
        let bench = Bench::new();
        let key = bench.begin("anna@example.org", true);
        for _ in 0..8 {
            bench.pass(11 * DAY);
            assert!(bench.is_open(&key));
        }
        bench.pass(2 * DAY - 1);
        assert!(bench.is_open(&key));
        bench.pass(1);
        assert!(!bench.is_open(&key));
    }

    #[test]
    fn a_sweep_removes_sessions_nobody_came_back_to() {
        let bench = Bench::new();
        let short = bench.begin("anna@example.org", false);
        let long = bench.begin("anna@example.org", true);
        bench.pass(IDLE);
        assert_eq!(bench.sessions.sweep().unwrap(), 1);
        assert!(!bench.file(&short).exists());
        assert!(bench.is_open(&long));
    }

    #[test]
    fn a_cookie_without_a_file_opens_nothing() {
        let bench = Bench::new();
        assert!(!bench.is_open(&Key::fresh().unwrap()));
    }

    #[test]
    fn a_file_does_not_open_or_close_without_the_secret_of_the_cookie() {
        let bench = Bench::new();
        let key = bench.begin("anna@example.org", false);
        let stranger = Key {
            id: Token::parse(&key.id.text()).unwrap(),
            secret: Token::fresh().unwrap(),
        };
        assert!(!bench.is_open(&stranger));
        assert!(!bench.sessions.end(&stranger).unwrap());
        assert!(bench.is_open(&key));
    }

    #[test]
    fn a_file_of_another_session_does_not_open() {
        let bench = Bench::new();
        let anna = bench.begin("anna@example.org", false);
        let boris = bench.begin("boris@example.org", false);
        fs::copy(bench.file(&anna), bench.file(&boris)).unwrap();
        assert!(!bench.is_open(&boris));
    }

    #[test]
    fn a_changed_file_does_not_open() {
        let bench = Bench::new();
        let key = bench.begin("anna@example.org", false);
        let text = fs::read_to_string(bench.file(&key)).unwrap();
        let expires = START + IDLE;
        let later = text.replace(&expires.to_string(), &(expires + DAY).to_string());
        assert_ne!(text, later);
        for broken in [later.as_str(), &text[..text.len() / 2], ""] {
            fs::write(bench.file(&key), broken).unwrap();
            assert!(!bench.is_open(&key));
        }
    }

    #[test]
    fn ending_all_sessions_leaves_those_of_other_mailboxes() {
        let bench = Bench::new();
        let first = bench.begin("anna@example.org", false);
        let second = bench.begin("anna@example.org", true);
        let other = bench.begin("boris@example.org", false);
        let anna = Address::parse("anna@example.org").unwrap();
        assert_eq!(bench.sessions.end_all(&anna).unwrap(), 2);
        assert!(!bench.is_open(&first) && !bench.is_open(&second));
        assert!(bench.is_open(&other));
    }

    #[test]
    fn the_content_has_a_place_for_the_key_of_the_ring() {
        let key = Key::fresh().unwrap();
        let content = Content {
            number: "number".to_owned(),
            address: "anna@example.org".to_owned(),
            password: Secret::new("correct horse".to_owned()),
            ring: Some(Secret::new("ring".to_owned())),
            created: START,
            seen: START,
            remember: false,
        };
        let opened = Content::open(&key, &content.seal(&key).unwrap()).unwrap();
        assert_eq!(opened.ring.unwrap().reveal(), "ring");
    }
}
