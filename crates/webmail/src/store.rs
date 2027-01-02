use std::fs::{self, DirBuilder, File, Permissions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::secret::Digest;

const VERSION: u8 = 1;
const RECORD_MAX: u64 = 16 * 1024;
const TEMPORARY: &str = ".new-";
const NAME_LENGTH: usize = 64;
const OWN_ONLY: u32 = 0o700;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    version: u8,
    pub(crate) mailbox: String,
    pub(crate) expires: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sealed: Option<String>,
}

impl Record {
    pub(crate) fn new(mailbox: Digest, expires: u64, sealed: Option<String>) -> Self {
        Self {
            version: VERSION,
            mailbox: mailbox.to_string(),
            expires,
            sealed,
        }
    }

    fn read(path: &Path) -> io::Result<Option<Self>> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(RECORD_MAX + 1).read_to_end(&mut bytes)?;
        let is_whole = bytes.len() as u64 <= RECORD_MAX;
        match serde_json::from_slice::<Self>(&bytes) {
            Ok(record) if is_whole && record.version == VERSION => Ok(Some(record)),
            _ => Err(io::Error::new(ErrorKind::InvalidData, "a damaged record")),
        }
    }
}

pub(crate) fn closed_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(OWN_ONLY)
        .create(dir)?;
    fs::set_permissions(dir, Permissions::from_mode(OWN_ONLY))
}

pub(crate) struct Store {
    dir: PathBuf,
    changes: Mutex<()>,
}

impl Store {
    pub(crate) fn open(dir: PathBuf) -> io::Result<Self> {
        closed_dir(&dir)?;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(TEMPORARY) {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(Self {
            dir,
            changes: Mutex::new(()),
        })
    }

    pub(crate) fn read(&self, name: &Digest) -> io::Result<Option<Record>> {
        Record::read(&self.path(name))
    }

    pub(crate) fn get(&self, name: &Digest) -> io::Result<Option<Record>> {
        match self.read(name) {
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                tracing::warn!("a damaged record was passed over");
                Ok(None)
            }
            other => other,
        }
    }

    pub(crate) fn add(&self, name: &Digest, record: &Record, most: usize) -> io::Result<()> {
        let _held = self.hold();
        let own = self.path(name);
        let mut others = self.records_of(&record.mailbox)?;
        others.retain(|(_, path)| *path != own);
        others.sort_unstable();
        let extra = (others.len() + 1).saturating_sub(most);
        for (_, path) in others.iter().take(extra) {
            remove(path)?;
        }
        self.write(name, record)
    }

    pub(crate) fn put(&self, name: &Digest, record: &Record) -> io::Result<()> {
        let _held = self.hold();
        self.write(name, record)
    }

    pub(crate) fn replace(&self, name: &Digest, record: &Record) -> io::Result<bool> {
        let _held = self.hold();
        if !self.path(name).try_exists()? {
            return Ok(false);
        }
        self.write(name, record)?;
        Ok(true)
    }

    pub(crate) fn remove(&self, name: &Digest) -> io::Result<()> {
        let _held = self.hold();
        remove(&self.path(name))
    }

    pub(crate) fn remove_mailbox(&self, mailbox: Digest) -> io::Result<usize> {
        let _held = self.hold();
        let records = self.records_of(&mailbox.to_string())?;
        let mut outcome = Ok(records.len());
        for (_, path) in records {
            if let Err(error) = remove(&path) {
                outcome = Err(error);
            }
        }
        outcome
    }

    pub(crate) fn sweep(&self, now: u64) -> io::Result<usize> {
        self.sweep_when(now, |_| Ok(true))
    }

    pub(crate) fn sweep_late(&self, now: u64, damaged_for: u64) -> io::Result<usize> {
        self.sweep_when(now, |path| {
            let written = fs::metadata(path)?.modified()?;
            let written = written.duration_since(UNIX_EPOCH);
            let written = written.map_err(io::Error::other)?.as_secs();
            Ok(written.saturating_add(damaged_for) <= now)
        })
    }

    fn sweep_when(
        &self,
        now: u64,
        is_damaged_over: impl Fn(&Path) -> io::Result<bool>,
    ) -> io::Result<usize> {
        let mut outcome = Ok(());
        let mut removed = 0;
        for path in self.paths()? {
            let _held = self.hold();
            let is_over = match Record::read(&path) {
                Ok(Some(record)) => Ok(record.expires <= now),
                Ok(None) => Ok(false),
                Err(error) if error.kind() == ErrorKind::InvalidData => is_damaged_over(&path),
                Err(error) => Err(error),
            };
            let is_over = is_over.unwrap_or_else(|error| {
                outcome = Err(error);
                false
            });
            if is_over {
                match remove(&path) {
                    Ok(()) => removed += 1,
                    Err(error) => outcome = Err(error),
                }
            }
        }
        outcome.map(|()| removed)
    }

    fn hold(&self) -> MutexGuard<'_, ()> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn path(&self, name: &Digest) -> PathBuf {
        self.dir.join(name.to_string())
    }

    fn paths(&self) -> io::Result<Vec<PathBuf>> {
        let mut paths = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let is_record = entry.file_name().to_str().is_some_and(|name| {
                name.len() == NAME_LENGTH && name.bytes().all(|byte| byte.is_ascii_hexdigit())
            });
            if is_record {
                paths.push(entry.path());
            }
        }
        Ok(paths)
    }

    fn records_of(&self, mailbox: &str) -> io::Result<Vec<(u64, PathBuf)>> {
        let mut found = Vec::new();
        for path in self.paths()? {
            match Record::read(&path) {
                Ok(Some(record)) if record.mailbox == mailbox => found.push((record.expires, path)),
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::InvalidData => {}
                Err(error) => return Err(error),
            }
        }
        Ok(found)
    }

    fn write(&self, name: &Digest, record: &Record) -> io::Result<()> {
        let mut file = tempfile::Builder::new()
            .prefix(TEMPORARY)
            .tempfile_in(&self.dir)?;
        file.write_all(&serde_json::to_vec(record)?)?;
        file.as_file().sync_all()?;
        file.persist(self.path(name)).map_err(|error| error.error)?;
        File::open(&self.dir)?.sync_all()
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(text: &str) -> Digest {
        Digest::of(text.as_bytes())
    }

    fn record(mailbox: &str, expires: u64) -> Record {
        Record::new(digest(mailbox), expires, None)
    }

    #[test]
    fn records_and_their_directory_are_closed_to_others() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("state/sessions");
        let store = Store::open(dir.clone()).unwrap();
        store.add(&digest("a"), &record("box", 9), 5).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&store.path(&digest("a"))), 0o600);
    }

    #[test]
    fn a_removed_record_is_not_brought_back_by_a_late_change() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::open(home.path().to_owned()).unwrap();
        store.add(&digest("a"), &record("box", 9), 5).unwrap();
        assert!(store.replace(&digest("a"), &record("box", 10)).unwrap());
        store.remove(&digest("a")).unwrap();
        assert!(!store.replace(&digest("a"), &record("box", 11)).unwrap());
        assert!(store.get(&digest("a")).unwrap().is_none());
    }

    #[test]
    fn a_sweep_takes_what_is_over_or_damaged_and_nothing_else() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::open(home.path().to_owned()).unwrap();
        store.add(&digest("old"), &record("box", 10), 5).unwrap();
        store.add(&digest("new"), &record("box", 11), 5).unwrap();
        fs::write(store.path(&digest("bad")), b"{").unwrap();
        fs::write(home.path().join("notes.txt"), b"kept").unwrap();
        assert!(store.get(&digest("bad")).unwrap().is_none());
        assert_eq!(store.sweep(10).unwrap(), 2);
        assert!(store.get(&digest("new")).unwrap().is_some());
        assert!(home.path().join("notes.txt").exists());
    }

    #[test]
    fn a_mailbox_keeps_no_more_records_than_it_may() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::open(home.path().to_owned()).unwrap();
        for (name, expires) in [("a", 3), ("b", 1), ("c", 2)] {
            store
                .add(&digest(name), &record("box", expires), 2)
                .unwrap();
        }
        store.add(&digest("d"), &record("other", 1), 2).unwrap();
        let has = |name| store.get(&digest(name)).unwrap().is_some();
        assert_eq!(
            [has("a"), has("b"), has("c"), has("d")],
            [true, false, true, true]
        );
    }

    #[test]
    fn leftovers_of_an_interrupted_write_are_cleared_at_the_start() {
        let home = tempfile::tempdir().unwrap();
        let leftover = home.path().join(".new-abc");
        fs::write(&leftover, b"half").unwrap();
        Store::open(home.path().to_owned()).unwrap();
        assert!(!leftover.exists());
    }
}
