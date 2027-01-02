use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::address::Address;
use crate::checks::Checks;
use crate::connections::Connections;
use crate::queue::{News, Queue};
use crate::secret::Digest;
use crate::session::{Session, Sessions};
use crate::source::{FolderName, Place, Refusal};
use crate::uploads::Uploads;

const PER_SESSION: usize = 5;
const LINGER: Duration = Duration::from_mins(1);
const LONGEST: Duration = Duration::from_mins(5);
const READY_WITHIN: Duration = Duration::from_secs(30);
const WAIT_FOR_IT: Duration = Duration::from_secs(5);
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_mins(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Starting,
    On,
    Off,
}

enum End {
    Due,
    Denied,
    Crowded,
    Broken { was_on: bool, refusal: Refusal },
}

#[derive(Default)]
struct Known {
    standings: HashMap<FolderName, Option<u64>>,
    is_complete: bool,
}

impl Known {
    fn is_changed(&mut self, folder: FolderName, standing: Option<u64>) -> bool {
        match self.standings.insert(folder, standing) {
            None => self.is_complete,
            Some(former) => former.is_none() || former != standing,
        }
    }
}

struct Reader {
    number: u64,
    session: Arc<Session>,
    queue: Arc<Queue>,
}

struct Watch {
    number: u64,
    session: Arc<Session>,
    readers: Vec<Reader>,
    alone_since: Instant,
    stage: watch::Sender<Stage>,
    task: AbortHandle,
}

impl Watch {
    fn end(self) {
        self.task.abort();
        for reader in self.readers {
            reader.queue.end();
        }
    }

    fn part_with(&mut self, is_meant: impl Fn(&Reader) -> bool) {
        let before = self.readers.len();
        for reader in self.readers.extract_if(.., |reader| is_meant(reader)) {
            reader.queue.end();
        }
        match self.readers.last() {
            Some(reader) => self.session = reader.session.clone(),
            None if before > 0 => self.alone_since = Instant::now(),
            None => {}
        }
    }
}

#[derive(Default)]
struct State {
    watches: HashMap<Digest, Watch>,
    numbers: u64,
    is_stopped: bool,
}

impl State {
    fn number(&mut self) -> u64 {
        self.numbers += 1;
        self.numbers
    }

    fn own(&mut self, mailbox: Digest, number: u64) -> Option<&mut Watch> {
        let watch = self.watches.get_mut(&mailbox)?;
        (watch.number == number).then_some(watch)
    }
}

pub(crate) struct Watches {
    connections: Arc<Connections>,
    sessions: Arc<Sessions>,
    checks: Arc<Checks>,
    uploads: Arc<Uploads>,
    places: Arc<Semaphore>,
    state: Mutex<State>,
}

pub(crate) struct Reading {
    pub(crate) session: Arc<Session>,
    queue: Arc<Queue>,
    stage: watch::Receiver<Stage>,
    mailbox: Digest,
    reader: u64,
    watches: Arc<Watches>,
    _place: OwnedSemaphorePermit,
}

impl Reading {
    pub(crate) async fn begin(&mut self) {
        let is_decided = self.stage.wait_for(|stage| *stage != Stage::Starting);
        drop(timeout(WAIT_FOR_IT, is_decided).await);
        let state = self.watches.hold();
        if let Some(watch) = state.watches.get(&self.mailbox)
            && *watch.stage.borrow() != Stage::On
        {
            self.queue.lose();
        }
    }

    pub(crate) async fn news(&self, not_before: Instant) -> Option<Vec<News>> {
        self.queue.news(not_before).await
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        let mut state = self.watches.hold();
        if let Some(watch) = state.watches.get_mut(&self.mailbox) {
            watch.part_with(|reader| reader.number == self.reader);
        }
    }
}

impl Watches {
    pub(crate) fn checks(&self) -> Arc<Checks> {
        self.checks.clone()
    }

    pub(crate) fn uploads(&self) -> Arc<Uploads> {
        self.uploads.clone()
    }

    pub(crate) fn new(
        connections: Arc<Connections>,
        sessions: Arc<Sessions>,
        checks: Arc<Checks>,
        uploads: Arc<Uploads>,
        most_readers: usize,
    ) -> Self {
        Self {
            connections,
            sessions,
            checks,
            uploads,
            places: Arc::new(Semaphore::new(most_readers)),
            state: Mutex::default(),
        }
    }

    pub(crate) fn subscribe(self: &Arc<Self>, session: Session) -> Option<Reading> {
        let place = self.places.clone().try_acquire_owned().ok()?;
        let mailbox = session.address.digest();
        let session = Arc::new(session);
        let queue = Arc::new(Queue::default());
        let mut state = self.hold();
        let reader = state.number();
        let stage = if state.is_stopped {
            queue.end();
            watch::channel(Stage::Off).1
        } else {
            let number = state.number();
            let watch = state.watches.entry(mailbox).or_insert_with(|| Watch {
                number,
                session: session.clone(),
                readers: Vec::new(),
                alone_since: Instant::now(),
                stage: watch::channel(Stage::Starting).0,
                task: tokio::spawn(self.clone().run(mailbox, number)).abort_handle(),
            });
            let own = watch
                .readers
                .iter()
                .filter(|one| one.session.name == session.name);
            if own.count() >= PER_SESSION {
                return None;
            }
            watch.session = session.clone();
            watch.readers.push(Reader {
                number: reader,
                session: session.clone(),
                queue: queue.clone(),
            });
            watch.stage.subscribe()
        };
        drop(state);
        Some(Reading {
            session,
            queue,
            stage,
            mailbox,
            reader,
            watches: self.clone(),
            _place: place,
        })
    }

    pub(crate) fn close(&self, session: &Digest) {
        self.connections.close(session);
        self.uploads.close(session);
        let is_over = |watch: &mut Watch| {
            let is_own = watch.session.name == *session;
            watch.part_with(|reader| reader.session.name == *session);
            is_own && watch.readers.is_empty()
        };
        let mut state = self.hold();
        for (_, watch) in state.watches.extract_if(|_, watch| is_over(watch)) {
            watch.end();
        }
    }

    pub(crate) fn end_mailbox(&self, address: &Address) -> io::Result<usize> {
        let mailbox = address.digest();
        self.checks.forget_mailbox(mailbox);
        let ended = self.sessions.end_all(address);
        self.connections.close_mailbox(mailbox);
        self.uploads.close_mailbox(mailbox);
        if let Some(watch) = self.hold().watches.remove(&mailbox) {
            watch.end();
        }
        ended
    }

    pub(crate) fn sweep(&self) {
        let is_left =
            |watch: &Watch| watch.readers.is_empty() && watch.alone_since.elapsed() >= LINGER;
        let mut state = self.hold();
        for (_, watch) in state.watches.extract_if(|_, watch| is_left(watch)) {
            watch.end();
        }
    }

    pub(crate) fn stop(&self) {
        let mut state = self.hold();
        state.is_stopped = true;
        for (_, watch) in state.watches.drain() {
            watch.end();
        }
    }

    async fn run(self: Arc<Self>, mailbox: Digest, number: u64) {
        let mut known = Known::default();
        let mut pause = FIRST_PAUSE;
        while let Some(session) = self.wanted(mailbox, number) {
            let begun = Instant::now();
            match self.turn(&session, number, &mut known).await {
                End::Due => pause = FIRST_PAUSE,
                End::Denied => {
                    self.denied(&session.address).await;
                    return;
                }
                End::Crowded => {
                    tracing::debug!("a mailbox is not watched, there are too many connections");
                    self.lose(mailbox, number);
                    sleep(LONGEST_PAUSE).await;
                }
                End::Broken { was_on, refusal } => {
                    tracing::warn!(?refusal, was_on, "a mailbox is not watched for a while");
                    if was_on && begun.elapsed() >= LONGEST_PAUSE {
                        pause = FIRST_PAUSE;
                    }
                    if !was_on || pause > FIRST_PAUSE {
                        self.lose(mailbox, number);
                    }
                    sleep(pause).await;
                    pause = (pause * 2).min(LONGEST_PAUSE);
                }
            }
        }
    }

    async fn turn(&self, session: &Session, number: u64, known: &mut Known) -> End {
        let Ok((place, mut seat)) = self.connections.seat().await else {
            return End::Crowded;
        };
        tokio::select! {
            biased;
            _ = &mut seat.lost => End::Crowded,
            end = self.watch(session, place, number, known) => end,
        }
    }

    async fn watch(&self, session: &Session, place: Place, number: u64, known: &mut Known) -> End {
        let due = Instant::now() + LONGEST;
        let mailbox = session.address.digest();
        let begun = timeout(READY_WITHIN, async {
            let mut open = self.connections.enter(session, place).await?;
            open.watch(&mut |folder, standing| {
                if known.is_changed(folder.clone(), standing) {
                    self.tell(mailbox, number, &folder);
                }
            })
            .await?;
            Ok::<_, Refusal>(open)
        });
        let refusal = match begun.await {
            Ok(Ok(mut open)) => {
                known.is_complete = true;
                self.resume(mailbox, number);
                let mut heard = |folder, standing| {
                    self.tell(mailbox, number, &folder);
                    known.standings.insert(folder, standing);
                };
                return match timeout_at(due, open.news(&mut heard)).await {
                    Err(_) => End::Due,
                    Ok(refusal) => End::Broken {
                        was_on: true,
                        refusal,
                    },
                };
            }
            Ok(Err(Refusal::Denied)) => return End::Denied,
            Ok(Err(refusal)) => refusal,
            Err(_) => Refusal::unavailable("the watch did not begin in time"),
        };
        End::Broken {
            was_on: false,
            refusal,
        }
    }

    async fn denied(self: &Arc<Self>, address: &Address) {
        tracing::warn!(mailbox = %address, "the password no longer fits, every session ends");
        let (watches, address) = (self.clone(), address.clone());
        let ended = tokio::task::spawn_blocking(move || {
            if let Err(error) = watches.end_mailbox(&address) {
                tracing::error!(%error, "the sessions of a mailbox could not be ended");
            }
        });
        if let Err(error) = ended.await {
            tracing::error!(%error, "ending the sessions of a mailbox failed");
        }
    }

    fn wanted(&self, mailbox: Digest, number: u64) -> Option<Arc<Session>> {
        let mut state = self.hold();
        let watch = state.own(mailbox, number)?;
        if watch.readers.is_empty() {
            state.watches.remove(&mailbox);
            return None;
        }
        Some(watch.session.clone())
    }

    fn tell(&self, mailbox: Digest, number: u64, folder: &FolderName) {
        self.each_reader(mailbox, number, None, |queue| queue.tell(folder));
    }

    fn lose(&self, mailbox: Digest, number: u64) {
        self.each_reader(mailbox, number, Some(Stage::Off), Queue::lose);
    }

    fn resume(&self, mailbox: Digest, number: u64) {
        self.each_reader(mailbox, number, Some(Stage::On), Queue::resume);
    }

    fn each_reader(
        &self,
        mailbox: Digest,
        number: u64,
        stage: Option<Stage>,
        change: impl Fn(&Queue),
    ) {
        if let Some(watch) = self.hold().own(mailbox, number) {
            for reader in &watch.readers {
                change(&reader.queue);
            }
            if let Some(stage) = stage {
                watch.stage.send_replace(stage);
            }
        }
    }

    fn hold(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::sync::atomic::{AtomicU64, Ordering};

    use tokio::time::advance;

    use super::*;
    use crate::secret::Secret;
    use crate::secret::testing::{NEW, RIGHT};
    use crate::session::{Clock, Key};
    use crate::source::testing::Post;

    struct Bench {
        _home: tempfile::TempDir,
        post: Arc<Post>,
        sessions: Arc<Sessions>,
        connections: Arc<Connections>,
        watches: Arc<Watches>,
    }

    impl Bench {
        fn new(connections: usize, readers: usize) -> Self {
            let home = tempfile::tempdir().unwrap();
            let post = Arc::new(Post::default());
            let most = NonZeroUsize::new(connections).unwrap();
            let connections = Arc::new(Connections::new(post.clone(), most));
            let time = AtomicU64::new(1_800_000_000);
            let clock: Clock = Arc::new(move || time.load(Ordering::SeqCst));
            let sessions = Sessions::open(home.path().join("s"), clock.clone()).unwrap();
            let sessions = Arc::new(sessions);
            let uploads = Uploads::open(home.path(), sessions.clone(), clock).unwrap();
            let checks = Arc::new(Checks::new(connections.clone(), LINGER));
            let watches = Watches::new(
                connections.clone(),
                sessions.clone(),
                checks,
                Arc::new(uploads),
                readers,
            );
            Self {
                _home: home,
                post,
                sessions,
                connections,
                watches: Arc::new(watches),
            }
        }

        fn key(&self, address: &str) -> Key {
            let address = Address::parse(address).unwrap();
            let password = Secret::new(RIGHT.clone());
            self.sessions.begin(&address, &password, false).unwrap().0
        }

        fn session(&self, key: &Key) -> Session {
            self.sessions.look(key).unwrap().unwrap()
        }

        async fn reading(&self, key: &Key) -> Reading {
            let mut reading = self.watches.subscribe(self.session(key)).unwrap();
            reading.begin().await;
            reading
        }

        fn counts(&self) -> (usize, usize) {
            let signed_in = self.post.signed_in.load(Ordering::SeqCst);
            (signed_in, self.post.open.load(Ordering::SeqCst))
        }
    }

    async fn told(reading: &Reading) -> Option<Vec<News>> {
        let news = reading.news(Instant::now());
        timeout(Duration::from_millis(100), news)
            .await
            .unwrap_or_else(|_| Some(Vec::new()))
    }

    fn folder(name: &str) -> News {
        News::Folder(name.to_owned())
    }

    #[tokio::test(start_paused = true)]
    async fn a_mailbox_has_one_watch_however_many_look_at_it() {
        let bench = Bench::new(60, 8);
        let (first, second) = (bench.key("anna@example.org"), bench.key("anna@example.org"));
        let (one, two) = (bench.reading(&first).await, bench.reading(&second).await);
        assert_eq!(bench.counts(), (1, 1));
        bench.post.ring("Work");
        for reading in [&one, &two] {
            assert_eq!(told(reading).await, Some(vec![folder("Work")]));
            assert_eq!(told(reading).await, Some(Vec::new()));
        }
        drop(one);
        advance(LINGER).await;
        bench.watches.sweep();
        assert_eq!(told(&two).await, Some(Vec::new()));
        drop(two);
        advance(LINGER - Duration::from_secs(1)).await;
        bench.watches.sweep();
        sleep(Duration::from_millis(1)).await;
        assert_eq!(bench.counts(), (1, 1));
        advance(Duration::from_secs(1)).await;
        bench.watches.sweep();
        sleep(Duration::from_millis(1)).await;
        assert_eq!(bench.counts(), (1, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_watch_asks_about_the_password_every_five_minutes_and_misses_nothing() {
        let bench = Bench::new(60, 8);
        let key = bench.key("anna@example.org");
        let reading = bench.reading(&key).await;
        sleep(LONGEST + Duration::from_secs(1)).await;
        assert_eq!(bench.counts(), (2, 1));
        assert_eq!(told(&reading).await, Some(Vec::new()));
        bench.post.standing.fetch_add(1, Ordering::SeqCst);
        sleep(LONGEST).await;
        assert_eq!(bench.counts(), (3, 1));
        assert_eq!(told(&reading).await, Some(vec![folder("INBOX")]));
        *bench.post.password.lock().unwrap() = NEW.clone();
        sleep(LONGEST).await;
        assert_eq!(told(&reading).await, None);
        assert!(!bench.sessions.lasts(&key.name()).unwrap());
        assert_eq!(bench.counts().1, 0);
        assert!(bench.watches.hold().watches.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_mail_server_that_is_away_is_asked_ever_less_often() {
        let bench = Bench::new(60, 8);
        let key = bench.key("anna@example.org");
        bench.post.is_away.store(1, Ordering::SeqCst);
        let reading = bench.reading(&key).await;
        assert_eq!(told(&reading).await, Some(vec![News::Poll]));
        sleep(Duration::from_mins(10)).await;
        let asked = bench.counts().0;
        assert!((12..=16).contains(&asked), "{asked}");
        assert!(bench.sessions.lasts(&key.name()).unwrap());
        told(&reading).await;
        bench.post.is_away.store(0, Ordering::SeqCst);
        sleep(LONGEST_PAUSE).await;
        assert_eq!(told(&reading).await, Some(vec![folder("INBOX")]));
        sleep(LONGEST_PAUSE).await;
        bench.post.cut();
        bench.post.standing.fetch_add(1, Ordering::SeqCst);
        sleep(FIRST_PAUSE * 2).await;
        assert_eq!(told(&reading).await, Some(vec![folder("INBOX")]));
    }

    #[tokio::test(start_paused = true)]
    async fn a_watch_gives_its_connection_to_a_request() {
        let bench = Bench::new(2, 8);
        let (anna, boris) = (
            bench.key("anna@example.org"),
            bench.key("boris@example.org"),
        );
        let reading = bench.reading(&anna).await;
        let begun = Instant::now();
        let lease = bench
            .connections
            .lease(&bench.session(&boris), bench.connections.ticket())
            .await
            .unwrap();
        assert!(begun.elapsed() < Duration::from_secs(1));
        assert_eq!(told(&reading).await, Some(vec![News::Poll]));
        assert_eq!(bench.counts(), (2, 1));
        bench.connections.settle(lease, Ok(()));
        sleep(LONGEST_PAUSE + Duration::from_secs(1)).await;
        assert_eq!(told(&reading).await, Some(vec![folder("INBOX")]));
        assert_eq!(bench.counts(), (3, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn the_readers_are_counted() {
        let bench = Bench::new(60, 7);
        let (anna, other) = (bench.key("anna@example.org"), bench.key("anna@example.org"));
        let open = |key: &Key| bench.watches.subscribe(bench.session(key));
        let mut own: Vec<_> = (0..PER_SESSION).map(|_| open(&anna).unwrap()).collect();
        assert!(open(&anna).is_none());
        let _others = (open(&other).unwrap(), open(&other).unwrap());
        assert!(open(&other).is_none());
        own.pop();
        assert!(open(&other).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn who_signs_out_or_stops_the_program_ends_the_reading() {
        let bench = Bench::new(60, 8);
        let (first, second) = (bench.key("anna@example.org"), bench.key("anna@example.org"));
        let (one, two) = (bench.reading(&first).await, bench.reading(&second).await);
        bench.watches.close(&first.name());
        assert_eq!(told(&one).await, None);
        assert_eq!(told(&two).await, Some(Vec::new()));
        assert_eq!(bench.counts(), (1, 1));
        drop(two);
        bench.watches.close(&second.name());
        sleep(Duration::from_millis(1)).await;
        assert_eq!(bench.counts(), (1, 0));
        let two = bench.reading(&second).await;
        assert_eq!(bench.counts(), (2, 1));
        bench.watches.stop();
        assert_eq!(told(&two).await, None);
        assert_eq!(told(&bench.reading(&second).await).await, None);
        sleep(Duration::from_millis(1)).await;
        assert_eq!(bench.counts(), (2, 0));
    }
}
