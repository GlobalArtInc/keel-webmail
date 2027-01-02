use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::secret::Digest;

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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::timeout;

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
