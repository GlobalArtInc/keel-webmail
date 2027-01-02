use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout};

use crate::connections::{Connections, Ticket};
use crate::secret::Digest;
use crate::session::Session;
use crate::source::Refusal;

const TURNS: usize = 4;
const TURN_WITHIN: Duration = Duration::from_secs(5);
const MOST_REMEMBERED: usize = 4096;

type Outcome = Result<(), Refusal>;
type Last = Arc<tokio::sync::Mutex<Option<(Instant, Outcome)>>>;

struct Entry {
    mailbox: Digest,
    last: Last,
    used: Instant,
}

#[derive(Default)]
struct State {
    sessions: HashMap<Digest, Entry>,
    mailboxes: HashMap<Digest, Arc<Semaphore>>,
}

pub(crate) struct Checks {
    connections: Arc<Connections>,
    fresh_for: Duration,
    most: usize,
    state: Mutex<State>,
}

impl Checks {
    pub(crate) fn new(connections: Arc<Connections>, fresh_for: Duration) -> Self {
        Self {
            connections,
            fresh_for,
            most: MOST_REMEMBERED,
            state: Mutex::default(),
        }
    }

    pub(crate) fn connections(&self) -> Arc<Connections> {
        self.connections.clone()
    }

    pub(crate) async fn check(&self, session: &Session, ticket: Ticket) -> Outcome {
        let asked = Instant::now();
        let last = self.last(session, asked);
        let mut last = last.lock().await;
        if let Some((at, outcome)) = &*last {
            let is_shared = *at > asked;
            let is_fresh = outcome.is_ok() && at.elapsed() < self.fresh_for;
            if is_shared || is_fresh {
                return outcome.clone();
            }
        }
        let outcome = match self.connections.answers(session, ticket).await {
            true => Ok(()),
            false => self.ask(session).await,
        };
        *last = Some((Instant::now(), outcome.clone()));
        outcome
    }

    pub(crate) async fn ask(&self, session: &Session) -> Outcome {
        let turns = self.turns(session.address.digest());
        let _turn = timeout(TURN_WITHIN, turns.acquire_owned())
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| Refusal::unavailable("too many checks of one mailbox"))?;
        let mailbox = self.connections.open(session).await?;
        mailbox.sign_out().await;
        Ok(())
    }

    pub(crate) fn forget(&self, session: &Digest) {
        self.hold().sessions.remove(session);
    }

    pub(crate) fn forget_mailbox(&self, mailbox: Digest) {
        self.hold()
            .sessions
            .retain(|_, entry| entry.mailbox != mailbox);
    }

    fn last(&self, session: &Session, now: Instant) -> Last {
        let mut state = self.hold();
        if let Some(entry) = state.sessions.get_mut(&session.name) {
            entry.used = now;
            return entry.last.clone();
        }
        if state.sessions.len() >= self.most {
            state.sessions.retain(|_, entry| {
                Arc::strong_count(&entry.last) > 1 || entry.used.elapsed() < self.fresh_for
            });
        }
        let last = Last::default();
        if state.sessions.len() < self.most {
            let entry = Entry {
                mailbox: session.address.digest(),
                last: last.clone(),
                used: now,
            };
            state.sessions.insert(session.name, entry);
        }
        last
    }

    fn turns(&self, mailbox: Digest) -> Arc<Semaphore> {
        let mut state = self.hold();
        state
            .mailboxes
            .retain(|_, turns| Arc::strong_count(turns) > 1);
        let turns = state.mailboxes.entry(mailbox);
        turns
            .or_insert_with(|| Arc::new(Semaphore::new(TURNS)))
            .clone()
    }

    fn hold(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use tokio::time::{advance, sleep};

    use super::*;
    use crate::address::Address;
    use crate::secret::Secret;
    use crate::secret::testing::{RIGHT, WRONG};
    use crate::source::testing::Counted;
    use crate::source::{Mailbox, Place, Source};

    const FRESH: Duration = Duration::from_secs(30);
    const LONG: Duration = Duration::from_secs(1);

    #[derive(Default)]
    struct Slow {
        asked: AtomicUsize,
        open: AtomicUsize,
        most: AtomicUsize,
    }

    #[async_trait]
    impl Source for Slow {
        async fn sign_in(
            &self,
            _: &Address,
            password: &Secret,
            place: Place,
        ) -> Result<Box<dyn Mailbox>, Refusal> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            let open = self.open.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(open, Ordering::SeqCst);
            sleep(LONG).await;
            self.open.fetch_sub(1, Ordering::SeqCst);
            if password.reveal() == RIGHT.as_str() {
                Ok(Box::new(Counted::new(Arc::default(), place)))
            } else {
                Err(Refusal::Denied)
            }
        }
    }

    fn session(name: u8, password: &str) -> Session {
        Session {
            name: Digest::of(&[name]),
            address: Address::parse("anna@example.org").unwrap(),
            password: Secret::new(password.to_owned()),
            number: String::new(),
        }
    }

    fn bench(remembered: usize) -> (Arc<Slow>, Arc<Checks>) {
        let source = Arc::new(Slow::default());
        let most = NonZeroUsize::new(64).unwrap();
        let connections = Arc::new(Connections::new(source.clone(), most));
        let mut checks = Checks::new(connections, FRESH);
        checks.most = remembered;
        (source, Arc::new(checks))
    }

    async fn check(checks: &Checks, session: &Session) -> Outcome {
        checks.check(session, checks.connections.ticket()).await
    }

    async fn all(checks: &Arc<Checks>, sessions: Vec<Session>) -> Vec<Outcome> {
        let tasks = sessions.into_iter().map(|session| {
            let checks = checks.clone();
            tokio::spawn(async move { check(&checks, &session).await })
        });
        let mut outcomes = Vec::new();
        for task in tasks.collect::<Vec<_>>() {
            outcomes.push(task.await.unwrap());
        }
        outcomes
    }

    #[tokio::test(start_paused = true)]
    async fn a_passed_check_holds_for_its_time_until_it_is_forgotten() {
        let (source, checks) = bench(8);
        let asked = || source.asked.load(Ordering::SeqCst);
        let own = session(1, &RIGHT);
        for _ in 0..3 {
            check(&checks, &own).await.unwrap();
        }
        assert_eq!(asked(), 1);
        check(&checks, &session(2, &RIGHT)).await.unwrap();
        assert_eq!(asked(), 2);
        advance(FRESH).await;
        check(&checks, &own).await.unwrap();
        assert_eq!(asked(), 3);
        checks.forget(&own.name);
        check(&checks, &own).await.unwrap();
        checks.forget_mailbox(own.address.digest());
        check(&checks, &own).await.unwrap();
        assert_eq!(asked(), 5);
    }

    #[tokio::test(start_paused = true)]
    async fn checks_of_one_session_at_one_time_become_one() {
        for (password, outcome) in [(&RIGHT, Ok(())), (&WRONG, Err(Refusal::Denied))] {
            let (source, checks) = bench(8);
            let same = (0..10).map(|_| session(1, password)).collect();
            assert_eq!(all(&checks, same).await, vec![outcome.clone(); 10]);
            assert_eq!(source.asked.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_is_not_remembered() {
        let (source, checks) = bench(8);
        let own = session(1, &WRONG);
        for _ in 0..2 {
            assert_eq!(check(&checks, &own).await, Err(Refusal::Denied));
        }
        assert_eq!(source.asked.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn one_mailbox_has_four_checks_at_a_time() {
        let (source, checks) = bench(64);
        let many = (0..12).map(|name| session(name, &RIGHT)).collect();
        assert!(all(&checks, many).await.iter().all(Result::is_ok));
        assert_eq!(source.most.load(Ordering::SeqCst), TURNS);
        let more = (100..140).map(|name| session(name, &RIGHT)).collect();
        let outcomes = all(&checks, more).await;
        assert!(matches!(outcomes[39], Err(Refusal::Unavailable(_))));
    }

    #[tokio::test(start_paused = true)]
    async fn the_memory_of_checks_is_bounded() {
        let (_, checks) = bench(4);
        for name in 0..20 {
            check(&checks, &session(name, &RIGHT)).await.unwrap();
            assert!(checks.hold().sessions.len() <= 4);
        }
    }
}
