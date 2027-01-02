use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;

use crate::secret::Digest;

const READ_AT_ONCE: usize = 16;
const READ_AT_ONCE_PER_SESSION: usize = 2;
const READ_TURN_WITHIN: Duration = Duration::from_secs(5);

pub(crate) type Places = [OwnedSemaphorePermit; 2];

pub(crate) struct Shares {
    each: usize,
    held: Mutex<HashMap<Digest, Arc<Semaphore>>>,
}

impl Shares {
    pub(crate) fn new(each: usize) -> Self {
        Self {
            each,
            held: Mutex::default(),
        }
    }

    pub(crate) async fn take(&self, own: Digest) -> Option<OwnedSemaphorePermit> {
        self.of(own).acquire_owned().await.ok()
    }

    fn of(&self, own: Digest) -> Arc<Semaphore> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.retain(|_, share| Arc::strong_count(share) > 1);
        let share = held.entry(own);
        share
            .or_insert_with(|| Arc::new(Semaphore::new(self.each)))
            .clone()
    }
}

pub(crate) struct Readers {
    places: Arc<Semaphore>,
    own: Shares,
}

impl Readers {
    pub(crate) fn new() -> Self {
        Self {
            places: Arc::new(Semaphore::new(READ_AT_ONCE)),
            own: Shares::new(READ_AT_ONCE_PER_SESSION),
        }
    }

    pub(crate) async fn take(&self, session: Digest) -> Option<Places> {
        let places = async {
            let own = self.own.take(session).await?;
            let place = self.places.clone().acquire_owned().await.ok()?;
            Some([own, place])
        };
        let places = timeout(READ_TURN_WITHIN, places).await.ok().flatten();
        if places.is_none() {
            tracing::warn!("too many letters and files are read from browsers at once");
        }
        places
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::Address;

    fn digest(name: &str) -> Digest {
        Address::parse(&format!("{name}@example.org"))
            .unwrap()
            .digest()
    }

    #[tokio::test(start_paused = true)]
    async fn one_waits_for_its_own_share_and_not_for_that_of_others() {
        let shares = Shares::new(1);
        let (anna, boris) = (digest("anna"), digest("boris"));
        let first = shares.take(anna).await;
        let second = timeout(Duration::from_secs(1), shares.take(anna)).await;
        assert!(second.is_err());
        let other = shares.take(boris).await;
        drop((first, other));
        let _again = shares.take(anna).await.unwrap();
        assert_eq!(shares.held.lock().unwrap().len(), 1);
    }
}
