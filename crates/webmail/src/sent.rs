use std::io::{self, ErrorKind};
use std::path::PathBuf;

use crate::secret::Digest;
use crate::session::Clock;
use crate::store::{Record, Store};

const KNOWN_FOR: u64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Handed,
    SentWithoutCopy,
    Sent,
}

impl Stage {
    fn word(self) -> &'static str {
        match self {
            Self::Handed => "handed",
            Self::SentWithoutCopy => "sent_without_copy",
            Self::Sent => "sent",
        }
    }

    fn read(word: Option<&str>) -> Self {
        let known = [Self::SentWithoutCopy, Self::Sent].into_iter();
        let mut known = known.filter(|stage| word == Some(stage.word()));
        known.next().unwrap_or(Self::Handed)
    }
}

pub(crate) struct Journal {
    store: Store,
    clock: Clock,
}

impl Journal {
    pub(crate) fn open(dir: PathBuf, clock: Clock) -> io::Result<Self> {
        Ok(Self {
            store: Store::open(dir)?,
            clock,
        })
    }

    pub(crate) fn find(&self, name: &Digest) -> io::Result<Option<Stage>> {
        let record = match self.store.read(name) {
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                tracing::error!("the record of a letter is damaged, so the letter is in doubt");
                return Ok(Some(Stage::Handed));
            }
            other => other?,
        };
        let record = record.filter(|record| record.expires > (self.clock)());
        Ok(record.map(|record| Stage::read(record.sealed.as_deref())))
    }

    pub(crate) fn write(&self, name: &Digest, mailbox: Digest, stage: Stage) -> io::Result<()> {
        let expires = (self.clock)() + KNOWN_FOR;
        let record = Record::new(mailbox, expires, Some(stage.word().to_owned()));
        self.store.put(name, &record)
    }

    pub(crate) fn forget(&self, name: &Digest) -> io::Result<()> {
        self.store.remove(name)
    }

    pub(crate) fn sweep(&self) -> io::Result<usize> {
        self.store.sweep((self.clock)())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    #[test]
    fn a_number_is_known_for_a_day_with_what_became_of_its_letter() {
        let home = tempfile::tempdir().unwrap();
        let time = Arc::new(AtomicU64::new(1_800_000_000));
        let shown = time.clone();
        let clock: Clock = Arc::new(move || shown.load(Ordering::SeqCst));
        let open = || Journal::open(home.path().to_owned(), clock.clone()).unwrap();
        let (name, mailbox) = (Digest::of(b"1"), Digest::of(b"anna"));
        assert_eq!(open().find(&name).unwrap(), None);
        for stage in [Stage::Handed, Stage::SentWithoutCopy, Stage::Sent] {
            open().write(&name, mailbox, stage).unwrap();
            assert_eq!(open().find(&name).unwrap(), Some(stage));
        }
        time.fetch_add(KNOWN_FOR - 1, Ordering::SeqCst);
        assert_eq!(open().sweep().unwrap(), 0);
        time.fetch_add(1, Ordering::SeqCst);
        assert_eq!(open().find(&name).unwrap(), None);
        assert_eq!(open().sweep().unwrap(), 1);
        open().write(&name, mailbox, Stage::Handed).unwrap();
        open().forget(&name).unwrap();
        assert_eq!(open().find(&name).unwrap(), None);
        std::fs::write(home.path().join(name.to_string()), b"{").unwrap();
        assert_eq!(open().find(&name).unwrap(), Some(Stage::Handed));
    }

    #[test]
    fn a_word_that_is_not_known_leaves_the_letter_in_doubt() {
        for word in [None, Some(""), Some("returned")] {
            assert_eq!(Stage::read(word), Stage::Handed);
        }
    }
}
