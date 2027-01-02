use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use crate::address::Address;
use crate::http::wire::{Code, Failure, SentState};
use crate::letter::{Composed, Draft, Thread};
use crate::secret::Digest;
use crate::sent::{Journal, Stage};
use crate::session::{Clock, Session};
use crate::shares::Shares;
use crate::store::closed_dir;
use crate::submit::{Envelope, Failed, submit};

const AT_ONCE: usize = 4;
const AT_ONCE_PER_MAILBOX: usize = 1;
const MOST: usize = 32;
const READ_AT_ONCE: usize = 16;
const READ_AT_ONCE_PER_SESSION: usize = 2;
const READ_TURN_WITHIN: Duration = Duration::from_secs(5);
const MOST_PER_MAILBOX: usize = 8;
const PATIENCE: Duration = Duration::from_secs(20);

pub(crate) type Outcome = Result<SentState, Failure>;
pub(crate) type Awaited = watch::Receiver<Option<Outcome>>;

struct Running {
    mailbox: Digest,
    outcome: Awaited,
}

pub(crate) enum Entered {
    Over(Outcome),
    Running(Awaited),
    Begun(Turn, Awaited),
}

pub(crate) struct Outbox {
    socket: Option<PathBuf>,
    letters: PathBuf,
    journal: Journal,
    places: Arc<Semaphore>,
    own: Shares,
    reading: Arc<Semaphore>,
    own_reading: Shares,
    gate: tokio::sync::Mutex<()>,
    running: Mutex<HashMap<Digest, Running>>,
    quiet: Notify,
    pub(crate) patience: Duration,
}

pub(crate) struct Turn {
    outbox: Arc<Outbox>,
    name: Digest,
    mailbox: Digest,
    sender: watch::Sender<Option<Outcome>>,
    outcome: Option<Outcome>,
}

impl Turn {
    pub(crate) async fn begin(&self) -> Option<[OwnedSemaphorePermit; 2]> {
        let own = self.outbox.own.take(self.mailbox).await?;
        let place = self.outbox.places.clone().acquire_owned().await.ok()?;
        Some([own, place])
    }

    pub(crate) async fn submit(
        &self,
        session: &Session,
        draft: &Draft,
        letter: &Composed,
    ) -> Result<(), Failed> {
        let Some(socket) = &self.outbox.socket else {
            return Err(Failed::Internal);
        };
        let envelope = Envelope {
            from: &session.address,
            password: &session.password,
            to: draft.recipients(),
        };
        let outcome = submit(socket, &envelope, letter, self.write(Stage::Handed)).await;
        match &outcome {
            Ok(()) => self.note(Stage::SentWithoutCopy).await,
            Err(Failed::Lost) => {}
            Err(_) => self.forget().await,
        }
        outcome
    }

    pub(crate) async fn note(&self, stage: Stage) {
        if let Err(error) = self.write(stage).await {
            tracing::error!(%error, ?stage, "what became of a letter could not be noted");
        }
    }

    async fn write(&self, stage: Stage) -> io::Result<()> {
        let (outbox, name, mailbox) = (self.outbox.clone(), self.name, self.mailbox);
        let written = spawn_blocking(move || outbox.journal.write(&name, mailbox, stage));
        written.await.map_err(io::Error::other).flatten()
    }

    async fn forget(&self) {
        let (outbox, name) = (self.outbox.clone(), self.name);
        let forgotten = spawn_blocking(move || outbox.journal.forget(&name));
        if let Err(error) = forgotten.await.map_err(io::Error::other).flatten() {
            tracing::error!(%error, "a letter that was refused is left in doubt");
        }
    }

    pub(crate) fn finish(mut self, outcome: Outcome) {
        self.outcome = Some(outcome);
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.outbox.hold().remove(&self.name);
        self.sender.send_replace(self.outcome.take());
        self.outbox.quiet.notify_waiters();
    }
}

impl Outbox {
    pub(crate) fn open(state: &Path, socket: Option<PathBuf>, clock: Clock) -> io::Result<Self> {
        let letters = state.join("letters");
        closed_dir(&letters)?;
        Ok(Self {
            socket,
            letters,
            journal: Journal::open(state.join("sent"), clock)?,
            places: Arc::new(Semaphore::new(AT_ONCE)),
            own: Shares::new(AT_ONCE_PER_MAILBOX),
            reading: Arc::new(Semaphore::new(READ_AT_ONCE)),
            own_reading: Shares::new(READ_AT_ONCE_PER_SESSION),
            gate: tokio::sync::Mutex::default(),
            running: Mutex::default(),
            quiet: Notify::new(),
            patience: PATIENCE,
        })
    }

    pub(crate) fn can_send(&self) -> bool {
        self.socket.is_some()
    }

    pub(crate) async fn place_to_read(&self, session: Digest) -> Option<[OwnedSemaphorePermit; 2]> {
        let places = async {
            let own = self.own_reading.take(session).await?;
            let place = self.reading.clone().acquire_owned().await.ok()?;
            Some([own, place])
        };
        let places = timeout(READ_TURN_WITHIN, places).await.ok().flatten();
        if places.is_none() {
            tracing::warn!("too many letters are read from browsers at once");
        }
        places
    }

    pub(crate) async fn enter(
        self: &Arc<Self>,
        name: Digest,
        mailbox: Digest,
    ) -> Result<Entered, Failure> {
        let _alone = self.gate.lock().await;
        if let Some(running) = self.hold().get(&name) {
            return Ok(Entered::Running(running.outcome.clone()));
        }
        if let Some(state) = self.known(name).await? {
            return Ok(Entered::Over(Ok(state)));
        }
        let mut running = self.hold();
        let own = running.values().filter(|one| one.mailbox == mailbox);
        if running.len() >= MOST || own.count() >= MOST_PER_MAILBOX {
            tracing::warn!("too many letters wait to be sent");
            return Err(Code::TryLater.into());
        }
        let (sender, outcome) = watch::channel(None);
        let turn = Turn {
            outbox: self.clone(),
            name,
            mailbox,
            sender,
            outcome: None,
        };
        let awaited = outcome.clone();
        running.insert(name, Running { mailbox, outcome });
        Ok(Entered::Begun(turn, awaited))
    }

    pub(crate) async fn outcome(self: &Arc<Self>, name: Digest, mut awaited: Awaited) -> Outcome {
        let outcome = match timeout(self.patience, awaited.wait_for(Option::is_some)).await {
            Ok(Ok(outcome)) => outcome.clone(),
            Ok(Err(_)) => None,
            Err(_) => return Ok(SentState::Sending),
        };
        match outcome {
            Some(outcome) => outcome,
            None => {
                tracing::error!("a letter was left without an outcome");
                self.known(name).await?.ok_or_else(|| Code::Internal.into())
            }
        }
    }

    pub(crate) async fn compose(
        self: &Arc<Self>,
        from: &Address,
        draft: &Arc<Draft>,
        thread: Thread,
    ) -> Result<Composed, Failure> {
        let (outbox, from, draft) = (self.clone(), from.clone(), draft.clone());
        let written =
            spawn_blocking(move || Composed::write(&outbox.letters, &from, &draft, &thread));
        Ok(written.await.map_err(io::Error::other).flatten()?)
    }

    pub(crate) async fn settled(&self) {
        loop {
            let quiet = self.quiet.notified();
            if self.hold().is_empty() {
                return;
            }
            quiet.await;
        }
    }

    pub(crate) fn sweep(&self) -> io::Result<usize> {
        self.journal.sweep()
    }

    async fn known(self: &Arc<Self>, name: Digest) -> io::Result<Option<SentState>> {
        let outbox = self.clone();
        let found = spawn_blocking(move || outbox.journal.find(&name));
        let found = found.await.map_err(io::Error::other).flatten()?;
        Ok(found.map(|stage| match stage {
            Stage::Handed => SentState::Unknown,
            Stage::SentWithoutCopy => SentState::SentWithoutCopy,
            Stage::Sent => SentState::Sent,
        }))
    }

    fn hold(&self) -> MutexGuard<'_, HashMap<Digest, Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
