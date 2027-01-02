use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use tokio::time::{Instant, timeout};

use crate::address::Address;
use crate::secret::{Digest, Secret};
use crate::session::Session;
use crate::source::{Mailbox, Place, Places, Refusal, Source, wait};

const PER_SESSION: usize = 2;
const PER_MAILBOX: usize = 8;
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

pub(crate) struct Seat {
    pub(crate) lost: oneshot::Receiver<()>,
    number: u64,
    connections: Arc<Connections>,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut state = self.connections.hold();
        state.seated.retain(|(number, _)| *number != self.number);
    }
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

struct Own {
    places: Arc<Semaphore>,
    waiting: usize,
}

impl Default for Own {
    fn default() -> Self {
        Self {
            places: Arc::new(Semaphore::new(PER_MAILBOX)),
            waiting: 0,
        }
    }
}

#[derive(Default)]
struct State {
    sessions: HashMap<Digest, Entry>,
    mailboxes: HashMap<Digest, Own>,
    seated: Vec<(u64, oneshot::Sender<()>)>,
    seats: u64,
    waiting: usize,
    endings: u64,
}

pub(crate) struct Connections {
    source: Arc<dyn Source>,
    places: Places,
    state: Mutex<State>,
}

impl State {
    fn own(&mut self, mailbox: Digest) -> &mut Own {
        self.mailboxes
            .retain(|_, own| own.waiting > 0 || Arc::strong_count(&own.places) > 1);
        self.mailboxes.entry(mailbox).or_default()
    }

    fn part_with_oldest(&mut self, is_meant: impl Fn(&Entry) -> bool) -> bool {
        let oldest = self
            .sessions
            .values_mut()
            .filter(|entry| !entry.idle.is_empty() && is_meant(entry))
            .min_by_key(|entry| entry.idle[0].since);
        match oldest {
            Some(entry) => {
                part_with(entry.idle.remove(0).mailbox);
                true
            }
            None => false,
        }
    }

    fn unseat_oldest(&mut self) {
        if !self.seated.is_empty() {
            let (_, lost) = self.seated.remove(0);
            lost.send(()).ok();
        }
    }
}

struct Waiting<'a>(&'a Connections);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.hold().waiting -= 1;
    }
}

struct WaitingForOwn<'a>(&'a Connections, Digest);

impl Drop for WaitingForOwn<'_> {
    fn drop(&mut self) {
        if let Some(own) = self.0.hold().mailboxes.get_mut(&self.1) {
            own.waiting -= 1;
        }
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
        self.enter(session, place).await
    }

    pub(crate) async fn seat(self: &Arc<Self>) -> Result<(Place, Seat), Refusal> {
        let free = {
            let mut state = self.hold();
            let free = self.places.for_session_now();
            if free.is_none() && !state.part_with_oldest(|_| true) {
                return Err(Refusal::unavailable("every connection is taken"));
            }
            free
        };
        let place = match free {
            Some(place) => place,
            None => self.places.for_session().await?,
        };
        let (sender, lost) = oneshot::channel();
        let mut state = self.hold();
        if state.waiting > 0 {
            return Err(Refusal::unavailable("requests wait for a connection"));
        }
        state.seats += 1;
        let number = state.seats;
        state.seated.push((number, sender));
        drop(state);
        let connections = self.clone();
        let seat = Seat {
            lost,
            number,
            connections,
        };
        Ok((place, seat))
    }

    pub(crate) async fn enter(
        &self,
        session: &Session,
        place: Place,
    ) -> Result<Box<dyn Mailbox>, Refusal> {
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
            None => {
                let own = self.own_place(session.address.digest()).await?;
                let place = self.place().await?.with(own);
                let mailbox = self.enter(session, place).await?;
                (mailbox, Instant::now(), false)
            }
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
            Ok(_)
            | Err(
                Refusal::NoFolder | Refusal::NoTrash | Refusal::FolderChanged | Refusal::NoLetter,
            ) => {
                self.give_back(lease);
            }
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
        let State {
            sessions,
            mailboxes,
            ..
        } = &mut *state;
        let is_wanted = |entry: &Entry| {
            let own = mailboxes.get(&entry.mailbox);
            own.is_some_and(|own| own.waiting > 0)
        };
        match sessions.get_mut(&lease.session) {
            Some(entry) if is_kept && !is_wanted(entry) => entry.idle.push(Idle {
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
            if !state.part_with_oldest(|_| true) {
                state.unseat_oldest();
            }
            Waiting(self)
        };
        self.places.for_session().await
    }

    async fn own_place(&self, mailbox: Digest) -> Result<OwnedSemaphorePermit, Refusal> {
        let (places, _waiting) = {
            let mut state = self.hold();
            let own = state.own(mailbox);
            let places = own.places.clone();
            if let Ok(permit) = places.clone().try_acquire_owned() {
                return Ok(permit);
            }
            own.waiting += 1;
            state.part_with_oldest(|entry| entry.mailbox == mailbox);
            (places, WaitingForOwn(self, mailbox))
        };
        wait(&places).await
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
        session_of(name, "anna@example.org")
    }

    fn session_of(name: u8, address: &str) -> Session {
        Session {
            name: Digest::of(&[name]),
            number: String::new(),
            address: Address::parse(address).unwrap(),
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
    async fn the_sessions_of_a_mailbox_share_eight_connections() {
        let (server, connections) = bench(64);
        for name in 1..=8 {
            used(&connections, name).await;
            advance(Duration::from_millis(1)).await;
        }
        let other = session_of(100, "boris@example.org");
        let ticket = connections.ticket();
        let lease = connections.lease(&other, ticket).await.unwrap();
        connections.settle(lease, Ok(()));
        assert_eq!(server.counts().await, (9, 9));
        used(&connections, 9).await;
        assert_eq!(server.counts().await, (10, 9));
        let mut busy = Vec::new();
        for name in 2..=9 {
            busy.push(taken(&connections, name).await);
        }
        assert_eq!(server.counts().await, (10, 9));
        let refused = connections.lease(&session(1), ticket).await;
        assert!(matches!(refused.err(), Some(Refusal::Unavailable(_))));
        connections.lease(&other, ticket).await.unwrap();
        connections.open(&session(1)).await.unwrap();
        let waiting = tokio::spawn({
            let connections = connections.clone();
            async move { used(&connections, 1).await }
        });
        server.counts().await;
        connections.settle(busy.remove(0), Ok(()));
        waiting.await.unwrap();
        busy.clear();
        assert!(
            connections
                .hold()
                .mailboxes
                .values()
                .all(|own| own.waiting == 0)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_seat_gives_way_after_the_connections_that_rest() {
        let (_, connections) = bench(4);
        let is_lost = |seat: &mut Seat| seat.lost.try_recv().is_ok();
        let (first, mut first_seat) = connections.seat().await.unwrap();
        let (_second, mut second_seat) = connections.seat().await.unwrap();
        used(&connections, 1).await;
        used(&connections, 2).await;
        assert!(!is_lost(&mut first_seat) && !is_lost(&mut second_seat));
        let busy = taken(&connections, 2).await;
        assert!(connections.seat().await.is_err());
        let waiting = tokio::spawn({
            let connections = connections.clone();
            async move { used(&connections, 3).await }
        });
        yield_now().await;
        assert!(is_lost(&mut first_seat) && !is_lost(&mut second_seat));
        drop((first, first_seat));
        waiting.await.unwrap();
        let (_third, _third_seat) = connections.seat().await.unwrap();
        drop(busy);
        drop(second_seat);
        assert_eq!(connections.hold().seated.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_seat_is_not_taken_while_a_request_waits() {
        let (_, connections) = bench(2);
        used(&connections, 1).await;
        let (seat, ()) = tokio::join!(connections.seat(), used(&connections, 2));
        assert!(seat.is_err());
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
