use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::config::Limits;
use crate::secret::Digest;

const WINDOW: Duration = Duration::from_mins(10);
const FORGET: Duration = Duration::from_hours(1);
const FIRST_PAUSE: Duration = Duration::from_mins(1);
const LONGEST_PAUSE: Duration = Duration::from_mins(15);
const IN_FLIGHT: Duration = Duration::from_secs(2);
const MOST_COUNTED: usize = 16 * 1024;
const NETWORK_OF_ONE: u128 = !0 << 64;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Subject {
    Mailbox(Digest),
    Browser(Digest),
    Nobody,
}

pub(crate) struct Guard {
    counters: Mutex<Counters>,
}

struct Counters {
    addresses: Counter<IpAddr>,
    mailboxes: Counter<Digest>,
    browsers: Counter<Digest>,
}

impl Guard {
    pub(crate) fn new(limits: &Limits) -> Arc<Self> {
        let address = limits.failures_per_address.get() as usize;
        let mailbox = limits.failures_per_mailbox.get() as usize;
        Arc::new(Self {
            counters: Mutex::new(Counters {
                addresses: Counter::new(address, MOST_COUNTED),
                mailboxes: Counter::new(mailbox, MOST_COUNTED),
                browsers: Counter::new(mailbox, MOST_COUNTED),
            }),
        })
    }

    pub(crate) fn begin(
        self: &Arc<Self>,
        address: IpAddr,
        subject: Subject,
        now: Instant,
    ) -> Result<Attempt, Duration> {
        let address = network(address);
        let mut counters = self.hold();
        let waits = [
            counters.addresses.wait(&address, now),
            match &subject {
                Subject::Mailbox(mailbox) => counters.mailboxes.wait(mailbox, now),
                Subject::Browser(browser) => counters.browsers.wait(browser, now),
                Subject::Nobody => None,
            },
        ];
        if let Some(wait) = waits.into_iter().flatten().max() {
            return Err(wait);
        }
        counters.addresses.take(address, now);
        match subject {
            Subject::Mailbox(mailbox) => counters.mailboxes.take(mailbox, now),
            Subject::Browser(browser) => counters.browsers.take(browser, now),
            Subject::Nobody => {}
        }
        Ok(Attempt {
            guard: self.clone(),
            address,
            subject,
            has_failed: true,
        })
    }

    fn settle(&self, address: IpAddr, subject: Subject, has_failed: bool, now: Instant) {
        let mut counters = self.hold();
        counters.addresses.settle(&address, has_failed, now);
        match subject {
            Subject::Mailbox(mailbox) => counters.mailboxes.settle(&mailbox, has_failed, now),
            Subject::Browser(browser) => counters.browsers.settle(&browser, has_failed, now),
            Subject::Nobody => {}
        }
    }

    fn hold(&self) -> MutexGuard<'_, Counters> {
        self.counters.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[must_use]
pub(crate) struct Attempt {
    guard: Arc<Guard>,
    address: IpAddr,
    subject: Subject,
    has_failed: bool,
}

impl Attempt {
    pub(crate) fn forgive(mut self) {
        self.has_failed = false;
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.guard
            .settle(self.address, self.subject, self.has_failed, Instant::now());
    }
}

fn network(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(address) => IpAddr::V6(Ipv6Addr::from_bits(address.to_bits() & NETWORK_OF_ONE)),
        address => address,
    }
}

#[derive(Default)]
struct Entry {
    failures: VecDeque<Instant>,
    pending: usize,
    pauses: u32,
    until: Option<Instant>,
}

impl Entry {
    fn refresh(&mut self, now: Instant) {
        self.failures
            .retain(|at| now.saturating_duration_since(*at) < WINDOW);
        let is_forgotten = self
            .until
            .is_some_and(|until| now.saturating_duration_since(until) >= FORGET);
        if is_forgotten {
            self.until = None;
            self.pauses = 0;
        }
    }

    fn is_empty(&self) -> bool {
        self.failures.is_empty() && self.pending == 0 && self.until.is_none()
    }
}

struct Counter<K> {
    limit: usize,
    most: usize,
    entries: HashMap<K, Entry>,
}

impl<K: Clone + Eq + Hash> Counter<K> {
    fn new(limit: usize, most: usize) -> Self {
        Self {
            limit,
            most,
            entries: HashMap::new(),
        }
    }

    fn wait(&mut self, key: &K, now: Instant) -> Option<Duration> {
        let entry = self.entries.get_mut(key)?;
        entry.refresh(now);
        if let Some(until) = entry.until
            && until > now
        {
            return Some(until - now);
        }
        let is_open = if entry.pauses == 0 {
            entry.failures.len() + entry.pending < self.limit
        } else {
            entry.pending == 0
        };
        (!is_open).then_some(IN_FLIGHT)
    }

    fn take(&mut self, key: K, now: Instant) {
        if self.entries.len() >= self.most && !self.entries.contains_key(&key) {
            self.make_room(now);
        }
        self.entries.entry(key).or_default().pending += 1;
    }

    fn settle(&mut self, key: &K, has_failed: bool, now: Instant) {
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        entry.pending = entry.pending.saturating_sub(1);
        entry.refresh(now);
        if has_failed {
            entry.failures.push_back(now);
            if entry.pauses > 0 || entry.failures.len() >= self.limit {
                entry.until = Some(now + pause(entry.pauses));
                entry.pauses += 1;
            }
        }
        if entry.is_empty() {
            self.entries.remove(key);
        }
    }

    fn make_room(&mut self, now: Instant) {
        self.entries.retain(|_, entry| {
            entry.refresh(now);
            !entry.is_empty()
        });
        if self.entries.len() < self.most {
            return;
        }
        let mut ranks: Vec<_> = self
            .entries
            .iter()
            .map(|(key, entry)| {
                let rank = (entry.pending > 0, entry.pauses, entry.failures.len());
                (rank, entry.failures.back().copied(), key.clone())
            })
            .collect();
        ranks.sort_unstable_by(|one, other| (one.0, one.1).cmp(&(other.0, other.1)));
        for (_, _, key) in ranks.into_iter().take(self.most.div_ceil(8)) {
            self.entries.remove(&key);
        }
    }
}

fn pause(before: u32) -> Duration {
    FIRST_PAUSE
        .saturating_mul(1 << before.min(4))
        .min(LONGEST_PAUSE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn counter(limit: usize) -> (Counter<u32>, Instant) {
        (Counter::new(limit, 8), Instant::now())
    }

    fn fail(counter: &mut Counter<u32>, key: u32, now: Instant) {
        assert_eq!(counter.wait(&key, now), None);
        counter.take(key, now);
        counter.settle(&key, true, now);
    }

    fn address(text: &str) -> IpAddr {
        network(text.parse().unwrap())
    }

    #[test]
    fn the_pause_begins_at_the_limit_and_grows_to_a_quarter_of_an_hour() {
        let (mut counter, mut now) = counter(3);
        fail(&mut counter, 1, now);
        fail(&mut counter, 1, now);
        for minutes in [1, 2, 4, 8, 15, 15] {
            fail(&mut counter, 1, now);
            let pause = Duration::from_mins(minutes);
            assert_eq!(counter.wait(&1, now), Some(pause));
            now += pause;
        }
        assert_eq!(counter.wait(&2, now), None);
    }

    #[test]
    fn failures_older_than_ten_minutes_do_not_count() {
        let (mut counter, now) = counter(3);
        fail(&mut counter, 1, now);
        fail(&mut counter, 1, now + SECOND);
        fail(&mut counter, 1, now + WINDOW);
        assert_eq!(counter.wait(&1, now + WINDOW), None);
    }

    #[test]
    fn pauses_are_forgotten_after_a_quiet_hour() {
        let (mut counter, now) = counter(1);
        fail(&mut counter, 1, now);
        let later = now + FIRST_PAUSE + FORGET;
        fail(&mut counter, 1, later);
        assert_eq!(counter.wait(&1, later), Some(FIRST_PAUSE));
    }

    #[test]
    fn a_forgiven_attempt_is_not_counted() {
        let (mut counter, now) = counter(1);
        counter.take(1, now);
        counter.settle(&1, false, now);
        assert_eq!(counter.wait(&1, now), None);
        assert!(counter.entries.is_empty());
    }

    #[test]
    fn attempts_still_in_flight_count_towards_the_limit() {
        let (mut counter, now) = counter(2);
        counter.take(1, now);
        counter.take(1, now);
        assert_eq!(counter.wait(&1, now), Some(IN_FLIGHT));
        counter.settle(&1, true, now);
        counter.settle(&1, true, now);
        let after = now + FIRST_PAUSE;
        assert_eq!(counter.wait(&1, after), None);
        counter.take(1, after);
        assert_eq!(counter.wait(&1, after), Some(IN_FLIGHT));
    }

    #[test]
    fn a_flood_of_keys_stays_bounded_and_does_not_free_the_paused() {
        let (mut counter, now) = counter(2);
        fail(&mut counter, 1, now);
        fail(&mut counter, 1, now);
        for key in 100..200 {
            fail(&mut counter, key, now);
            assert!(counter.entries.len() <= 8);
        }
        assert!(counter.wait(&1, now).is_some());
    }

    #[test]
    fn a_network_of_ipv6_counts_as_one_address() {
        assert_eq!(address("2001:db8:0:1::5"), address("2001:db8:0:1:ffff::9"));
        assert_ne!(address("2001:db8:0:1::5"), address("2001:db8:0:2::5"));
        assert_eq!(address("::ffff:192.0.2.1"), address("192.0.2.1"));
        assert_ne!(address("192.0.2.1"), address("192.0.2.2"));
    }

    #[test]
    fn a_known_browser_is_not_shut_out_by_the_failures_of_others() {
        let guard = Guard::new(&Limits::default());
        let now = Instant::now();
        let mailbox = Digest::of(b"anna");
        for last in 1..=10 {
            let from = IpAddr::from([192, 0, 2, last]);
            drop(guard.begin(from, Subject::Mailbox(mailbox), now).unwrap());
        }
        let from = IpAddr::from([198, 51, 100, 1]);
        assert!(guard.begin(from, Subject::Mailbox(mailbox), now).is_err());
        let browser = Subject::Browser(Digest::of(b"browser"));
        for _ in 0..10 {
            drop(guard.begin(from, browser, now).unwrap());
        }
        assert!(guard.begin(from, browser, now).is_err());
    }

    #[test]
    fn an_address_is_paused_over_all_the_mailboxes_it_tries() {
        let guard = Guard::new(&Limits::default());
        let now = Instant::now();
        let from = IpAddr::from([192, 0, 2, 1]);
        for number in 0..20_u8 {
            let mailbox = Subject::Mailbox(Digest::of(&[number]));
            drop(guard.begin(from, mailbox, now).unwrap());
        }
        assert!(guard.begin(from, Subject::Nobody, now).is_err());
        let other = IpAddr::from([192, 0, 2, 2]);
        guard.begin(other, Subject::Nobody, now).unwrap().forgive();
    }
}
