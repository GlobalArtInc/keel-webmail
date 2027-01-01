use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;

use super::Refusal;

const WITHIN: Duration = Duration::from_secs(5);
const SIGN_IN_SHARE: usize = 4;

pub(crate) struct Places {
    sign_ins: Arc<Semaphore>,
    sessions: Arc<Semaphore>,
}

pub(crate) struct Place {
    _permit: OwnedSemaphorePermit,
    _own: Option<OwnedSemaphorePermit>,
}

impl Place {
    fn new(permit: OwnedSemaphorePermit) -> Self {
        Self {
            _permit: permit,
            _own: None,
        }
    }

    pub(crate) fn with(self, own: OwnedSemaphorePermit) -> Self {
        Self {
            _own: Some(own),
            ..self
        }
    }
}

impl Places {
    pub(crate) fn new(most: NonZeroUsize) -> Self {
        let sign_ins = (most.get() / SIGN_IN_SHARE).max(1);
        let sessions = (most.get() - sign_ins).max(1);
        Self {
            sign_ins: Arc::new(Semaphore::new(sign_ins)),
            sessions: Arc::new(Semaphore::new(sessions)),
        }
    }

    pub(crate) async fn for_sign_in(&self) -> Result<Place, Refusal> {
        wait(&self.sign_ins).await.map(Place::new)
    }

    pub(crate) async fn for_session(&self) -> Result<Place, Refusal> {
        wait(&self.sessions).await.map(Place::new)
    }

    pub(crate) fn for_session_now(&self) -> Option<Place> {
        let permit = self.sessions.clone().try_acquire_owned().ok()?;
        Some(Place::new(permit))
    }
}

pub(crate) async fn wait(places: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, Refusal> {
    timeout(WITHIN, places.clone().acquire_owned())
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| Refusal::unavailable("no connection came free in time"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn sign_ins_cannot_take_the_places_of_sessions() {
        let places = Places::new(NonZeroUsize::new(8).unwrap());
        let first = places.for_sign_in().await.unwrap();
        let _second = places.for_sign_in().await.unwrap();
        assert!(places.for_sign_in().await.is_err());
        let mut sessions = Vec::new();
        for _ in 0..6 {
            sessions.push(places.for_session().await.unwrap());
        }
        assert!(places.for_session_now().is_none());
        assert!(places.for_session().await.is_err());
        drop(first);
        assert!(places.for_sign_in().await.is_ok());
    }
}
