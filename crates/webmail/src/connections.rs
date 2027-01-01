use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout};

use crate::address::Address;
use crate::secret::{Digest, Secret};
use crate::session::Session;
use crate::source::{Mailbox, Place, Places, Refusal, Source};

const PER_SESSION: usize = 2;
const TURN_WITHIN: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_mins(1);
const LONGEST: Duration = Duration::from_mins(5);

#[derive(Clone, Copy, Debug)]
pub(crate) struct Ticket(u64);

pub(crate) struct Lease {
    pub(crate) mailbox: Box<dyn Mailbox>,
    opened: Instant,
    is_reused: bool,
    session: Digest,
    ticket: Ticket,
    turn: OwnedSemaphorePermit,
}

struct Idle {
    mailbox: Box<dyn Mailbox>,
    opened: Instant,
    since: Instant,
}

struct Entry {
    mailbox: Digest,
    turns: Arc<Semaphore>,
    idle: Vec<Idle>,
}

#[derive(Default)]
struct State {
    sessions: HashMap<Digest, Entry>,
    waiting: usize,
    endings: u64,
}

pub(crate) struct Connections {
    source: Arc<dyn Source>,
    places: Places,
    state: Mutex<State>,
}

struct Waiting<'a>(&'a Connections);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.hold().waiting -= 1;
    }
}

impl Connections {
    pub(crate) fn new(source: Arc<dyn Source>, most: NonZeroUsize) -> Self {
        Self {
            source,
            places: Places::new(most),
            state: Mutex::default(),
        }
    }

    pub(crate) async fn sign_in(
        &self,
        address: &Address,
        password: &Secret,
    ) -> Result<Box<dyn Mailbox>, Refusal> {
        let place = self.places.for_sign_in().await?;
        self.source.sign_in(address, password, place).await
    }

    pub(crate) async fn open(&self, session: &Session) -> Result<Box<dyn Mailbox>, Refusal> {
        let place = self.place().await?;
        let source = &self.source;
        source
            .sign_in(&session.address, &session.password, place)
            .await
    }

    pub(crate) fn ticket(&self) -> Ticket {
        Ticket(self.hold().endings)
    }

    pub(crate) async fn lease(&self, session: &Session, ticket: Ticket) -> Result<Lease, Refusal> {
        let turn = timeout(TURN_WITHIN, self.turns(session).acquire_owned())
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| Refusal::unavailable("every connection of the session is busy"))?;
        let (mailbox, opened, is_reused) = match self.idle(&session.name) {
            Some(idle) => (idle.mailbox, idle.opened, true),
            None => (self.open(session).await?, Instant::now(), false),
        };
        Ok(Lease {
            mailbox,
            opened,
            is_reused,
            session: session.name,
            ticket,
            turn,
        })
    }

    pub(crate) fn settle<T>(
        &self,
        lease: Lease,
        outcome: Result<T, Refusal>,
    ) -> Option<Result<T, Refusal>> {
        match &outcome {
            Ok(_) | Err(Refusal::NoFolder | Refusal::FolderChanged) => self.give_back(lease),
            Err(Refusal::Unavailable(reason)) if lease.is_reused => {
                tracing::debug!(reason, "a kept connection was of no use, another is taken");
                return None;
            }
            Err(_) => {}
        }
        Some(outcome)
    }

    pub(crate) async fn answers(&self, session: &Session, ticket: Ticket) -> bool {
        let Ok(turn) = self.turns(session).try_acquire_owned() else {
            return false;
        };
        let Some(idle) = self.idle(&session.name) else {
            return false;
        };
        let mut lease = Lease {
            mailbox: idle.mailbox,
            opened: idle.opened,
            is_reused: true,
            session: session.name,
            ticket,
            turn,
        };
        let is_alive = lease.mailbox.answers().await.is_ok();
        if is_alive {
            self.give_back(lease);
        }
        is_alive
    }

    pub(crate) fn close(&self, session: &Digest) {
        self.end(|name, _| name == session);
    }

    pub(crate) fn close_mailbox(&self, mailbox: Digest) {
        self.end(|_, entry| entry.mailbox == mailbox);
    }

    pub(crate) fn sweep(&self) {
        for entry in self.hold().sessions.values_mut() {
            for idle in entry
                .idle
                .extract_if(.., |idle| idle.since.elapsed() >= IDLE)
            {
                part_with(idle.mailbox);
            }
        }
    }

    fn end(&self, is_over: impl Fn(&Digest, &Entry) -> bool) {
        let mut state = self.hold();
        state.endings += 1;
        for (_, entry) in state
            .sessions
            .extract_if(|name, entry| is_over(name, entry))
        {
            for idle in entry.idle {
                part_with(idle.mailbox);
            }
        }
    }

    fn give_back(&self, lease: Lease) {
        let mut state = self.hold();
        let is_kept = state.endings == lease.ticket.0 && state.waiting == 0;
        match state.sessions.get_mut(&lease.session) {
            Some(entry) if is_kept => entry.idle.push(Idle {
                mailbox: lease.mailbox,
                opened: lease.opened,
                since: Instant::now(),
            }),
            _ => part_with(lease.mailbox),
        }
        drop(lease.turn);
    }

    fn turns(&self, session: &Session) -> Arc<Semaphore> {
        let mut state = self.hold();
        state
            .sessions
            .retain(|_, entry| !entry.idle.is_empty() || Arc::strong_count(&entry.turns) > 1);
        let entry = state.sessions.entry(session.name).or_insert_with(|| Entry {
            mailbox: session.address.digest(),
            turns: Arc::new(Semaphore::new(PER_SESSION)),
            idle: Vec::new(),
        });
        entry.turns.clone()
    }

    fn idle(&self, session: &Digest) -> Option<Idle> {
        let mut state = self.hold();
        let entry = state.sessions.get_mut(session)?;
        while let Some(idle) = entry.idle.pop() {
            if idle.opened.elapsed() < LONGEST {
                return Some(idle);
            }
            part_with(idle.mailbox);
        }
        None
    }

    async fn place(&self) -> Result<Place, Refusal> {
        let _waiting = {
            let mut state = self.hold();
            if let Some(place) = self.places.for_session_now() {
                return Ok(place);
            }
            state.waiting += 1;
            let entries = state.sessions.values_mut();
            let oldest = entries
                .filter(|entry| !entry.idle.is_empty())
                .min_by_key(|entry| entry.idle[0].since);
            if let Some(entry) = oldest {
                part_with(entry.idle.remove(0).mailbox);
            }
            Waiting(self)
        };
        self.places.for_session().await
    }

    fn hold(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn part_with(mailbox: Box<dyn Mailbox>) {
    tokio::spawn(mailbox.sign_out());
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use tokio::task::yield_now;
    use tokio::time::advance;

    use super::*;
    use crate::source::testing::Counted;

    #[derive(Default)]
    struct Server {
        signed_in: AtomicUsize,
        open: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Source for Server {
        async fn sign_in(
            &self,
            _: &Address,
            _: &Secret,
            place: Place,
        ) -> Result<Box<dyn Mailbox>, Refusal> {
            self.signed_in.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Counted::new(self.open.clone(), place)))
        }
    }

    impl Server {
        async fn counts(&self) -> (usize, usize) {
            for _ in 0..8 {
                yield_now().await;
            }
            let signed_in = self.signed_in.load(Ordering::SeqCst);
            (signed_in, self.open.load(Ordering::SeqCst))
        }
    }

    fn bench(most: usize) -> (Arc<Server>, Arc<Connections>) {
        let server = Arc::new(Server::default());
        let most = NonZeroUsize::new(most).unwrap();
        (server.clone(), Arc::new(Connections::new(server, most)))
    }

    fn session(name: u8) -> Session {
        Session {
            name: Digest::of(&[name]),
            number: String::new(),
            address: Address::parse("anna@example.org").unwrap(),
            password: Secret::new("right".to_owned()),
        }
    }

    async fn taken(connections: &Connections, name: u8) -> Lease {
        let ticket = connections.ticket();
        connections.lease(&session(name), ticket).await.unwrap()
    }

    async fn used(connections: &Connections, name: u8) {
        let lease = taken(connections, name).await;
        assert_eq!(connections.settle(lease, Ok(())), Some(Ok(())));
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_is_used_again_until_it_rests_for_a_minute() {
        let (server, connections) = bench(8);
        for _ in 0..3 {
            used(&connections, 1).await;
            advance(Duration::from_secs(59)).await;
            connections.sweep();
        }
        assert_eq!(server.counts().await, (1, 1));
        advance(Duration::from_secs(1)).await;
        connections.sweep();
        assert_eq!(server.counts().await, (1, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn no_connection_is_used_for_longer_than_five_minutes() {
        let (server, connections) = bench(8);
        for _ in 0..10 {
            used(&connections, 1).await;
            advance(Duration::from_secs(30)).await;
        }
        assert_eq!(server.counts().await, (1, 1));
        used(&connections, 1).await;
        assert_eq!(server.counts().await, (2, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_has_two_connections_at_most() {
        let (server, connections) = bench(16);
        let first = taken(&connections, 1).await;
        let _second = taken(&connections, 1).await;
        let ticket = connections.ticket();
        let third = connections.lease(&session(1), ticket).await;
        assert!(matches!(third.err(), Some(Refusal::Unavailable(_))));
        connections.settle(first, Ok(()));
        let _third = taken(&connections, 1).await;
        assert_eq!(server.counts().await, (2, 2));
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_free_place_the_connection_that_rests_longest_is_closed() {
        let (server, connections) = bench(4);
        for name in 1..=3 {
            used(&connections, name).await;
            advance(Duration::from_secs(1)).await;
        }
        used(&connections, 4).await;
        assert_eq!(server.counts().await, (4, 3));
        used(&connections, 2).await;
        used(&connections, 3).await;
        assert_eq!(server.counts().await, (4, 3));
        used(&connections, 1).await;
        assert_eq!(server.counts().await, (5, 3));
    }

    #[tokio::test(start_paused = true)]
    async fn who_waits_for_a_place_gets_that_of_a_connection_given_back() {
        let (server, connections) = bench(2);
        let lease = taken(&connections, 1).await;
        let waiting = tokio::spawn({
            let connections = connections.clone();
            async move { used(&connections, 2).await }
        });
        assert_eq!(server.counts().await, (1, 1));
        connections.settle(lease, Ok(()));
        waiting.await.unwrap();
        assert_eq!(server.counts().await, (2, 1));
        let _lease = taken(&connections, 2).await;
        let ticket = connections.ticket();
        assert!(connections.lease(&session(3), ticket).await.is_err());
        assert_eq!(connections.hold().waiting, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_kept_for_a_session_that_ended_meanwhile() {
        let (server, connections) = bench(16);
        used(&connections, 1).await;
        used(&connections, 2).await;
        let early = connections.ticket();
        let busy = taken(&connections, 1).await;
        connections.close(&session(1).name);
        assert_eq!(server.counts().await, (2, 2));
        connections.settle(busy, Ok(()));
        assert_eq!(server.counts().await, (2, 1));
        let late = connections.lease(&session(1), early).await.unwrap();
        connections.settle(late, Ok(()));
        assert_eq!(server.counts().await, (3, 1));
        connections.close_mailbox(session(2).address.digest());
        assert_eq!(server.counts().await, (3, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_connection_that_finished_its_work_is_kept() {
        let (server, connections) = bench(8);
        drop(taken(&connections, 1).await);
        assert_eq!(server.counts().await, (1, 0));
        let away = || Err::<(), _>(Refusal::unavailable("broke"));
        let fresh = taken(&connections, 1).await;
        assert_eq!(connections.settle(fresh, away()), Some(away()));
        assert_eq!(server.counts().await, (2, 0));
        used(&connections, 1).await;
        let kept = taken(&connections, 1).await;
        assert_eq!(connections.settle(kept, away()), None);
        assert_eq!(server.counts().await, (3, 0));
        let missing = taken(&connections, 1).await;
        connections.settle(missing, Err::<(), _>(Refusal::NoFolder));
        assert_eq!(server.counts().await, (4, 1));
    }
}
