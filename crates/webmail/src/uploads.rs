use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustix::fs::statvfs;
use tokio::task::spawn_blocking;
use zeroize::Zeroizing;

use crate::http::wire::{Code, Failure};
use crate::letter::{Attached, FILES_BYTES_MAX, file_type};
use crate::secret::{Digest, Token};
use crate::session::{Clock, Session, Sessions};
use crate::shares::{Places, Readers};
use crate::source::file_name;
use crate::store::closed_dir;

const MOST_OF_MAILBOX: usize = 40;
const BYTES_OF_MAILBOX: u64 = 70_000_000;
const MOST_OF_ALL: usize = 1024;
const BYTES_OF_ALL: u64 = 1_000_000_000;
const LEFT_FREE: u64 = 500_000_000;
const KEPT_FOR: u64 = 6 * 60 * 60;
const NO_NAME: &str = "attachment";

pub(crate) fn key(number: &str) -> Option<Digest> {
    Token::<16>::parse(number).map(|number| Digest::of(number.bytes()))
}

fn hold<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy, Default)]
struct Own {
    count: usize,
    bytes: u64,
}

#[derive(Default)]
struct Ledger {
    mailboxes: HashMap<Digest, Own>,
    count: usize,
    bytes: u64,
    unwritten: u64,
}

impl Ledger {
    fn take(&mut self, mailbox: Digest, size: u64, free: u64) -> bool {
        let own = self.mailboxes.get(&mailbox).copied().unwrap_or_default();
        let has_room = own.count < MOST_OF_MAILBOX
            && own.bytes + size <= BYTES_OF_MAILBOX
            && self.count < MOST_OF_ALL
            && self.bytes + size <= BYTES_OF_ALL
            && free >= self.unwritten + size + LEFT_FREE;
        if has_room {
            let own = Own {
                count: own.count + 1,
                bytes: own.bytes + size,
            };
            self.mailboxes.insert(mailbox, own);
            self.count += 1;
            self.bytes += size;
            self.unwritten += size;
        }
        has_room
    }

    fn give_back(&mut self, mailbox: Digest, size: u64, unwritten: u64) {
        if let Some(own) = self.mailboxes.get_mut(&mailbox) {
            own.count -= 1;
            own.bytes -= size;
            if own.count == 0 {
                self.mailboxes.remove(&mailbox);
            }
        }
        self.count -= 1;
        self.bytes -= size;
        self.unwritten -= unwritten;
    }
}

struct Room {
    ledger: Arc<Mutex<Ledger>>,
    mailbox: Digest,
    size: u64,
    unwritten: AtomicU64,
}

impl Room {
    fn take(
        ledger: &Arc<Mutex<Ledger>>,
        mailbox: Digest,
        size: u64,
        dir: &Path,
    ) -> io::Result<Option<Self>> {
        let mut held = hold(ledger);
        let disk = statvfs(dir)?;
        let free = disk.f_bavail.saturating_mul(disk.f_frsize);
        Ok(held.take(mailbox, size, free).then(|| Self {
            ledger: ledger.clone(),
            mailbox,
            size,
            unwritten: AtomicU64::new(size),
        }))
    }

    fn written(&self, length: u64) {
        let mut ledger = hold(&self.ledger);
        self.unwritten.fetch_sub(length, Ordering::Relaxed);
        ledger.unwritten -= length;
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let unwritten = *self.unwritten.get_mut();
        hold(&self.ledger).give_back(self.mailbox, self.size, unwritten);
    }
}

pub(crate) struct Kept {
    file: File,
    room: Option<Room>,
}

impl From<File> for Kept {
    fn from(file: File) -> Self {
        Self { file, room: None }
    }
}

impl Kept {
    pub(crate) fn read(&self, bytes: &mut [u8], at: u64) -> io::Result<()> {
        self.file.read_exact_at(bytes, at)
    }

    pub(crate) fn write(&self, bytes: &[u8], at: u64) -> io::Result<()> {
        self.file.write_all_at(bytes, at)?;
        if let Some(room) = &self.room {
            room.written(bytes.len() as u64);
        }
        Ok(())
    }
}

pub(crate) struct Upload {
    session: Digest,
    mailbox: Digest,
    name: String,
    kind: String,
    size: u32,
    kept: Arc<Kept>,
    received: Arc<tokio::sync::Mutex<u32>>,
    used: AtomicU64,
}

pub(crate) struct Uploads {
    dir: PathBuf,
    sessions: Arc<Sessions>,
    clock: Clock,
    ledger: Arc<Mutex<Ledger>>,
    held: Mutex<HashMap<Digest, Arc<Upload>>>,
    pub(crate) readers: Readers,
}

impl Uploads {
    pub(crate) fn open(state: &Path, sessions: Arc<Sessions>, clock: Clock) -> io::Result<Self> {
        let dir = state.join("uploads");
        closed_dir(&dir)?;
        Ok(Self {
            dir,
            sessions,
            clock,
            ledger: Arc::default(),
            held: Mutex::default(),
            readers: Readers::new(),
        })
    }

    pub(crate) async fn begin(
        self: &Arc<Self>,
        session: &Session,
        name: &str,
        kind: &str,
        size: u32,
    ) -> Result<Zeroizing<String>, Failure> {
        if u64::from(size) > FILES_BYTES_MAX {
            return Err(Code::LetterTooLarge.into());
        }
        let (uploads, session, mailbox) = (self.clone(), session.name, session.address.digest());
        let name = file_name(name).unwrap_or_else(|| NO_NAME.to_owned());
        let kind = file_type(kind);
        let begun = spawn_blocking(move || {
            let room = Room::take(&uploads.ledger, mailbox, size.into(), &uploads.dir);
            let Some(room) = room.map_err(Failure::of_files)? else {
                tracing::warn!(size, "there is no room for a file of a letter");
                return Err(Code::NoRoom.into());
            };
            let file = tempfile::tempfile_in(&uploads.dir).map_err(Failure::of_files)?;
            uploads.keep(Upload {
                session,
                mailbox,
                name,
                kind,
                size,
                kept: Arc::new(Kept {
                    file,
                    room: Some(room),
                }),
                received: Arc::default(),
                used: AtomicU64::new((uploads.clock)()),
            })
        });
        begun.await.map_err(io::Error::other)?
    }

    fn keep(&self, upload: Upload) -> Result<Zeroizing<String>, Failure> {
        let number = Token::<16>::fresh()?;
        let (key, session) = (Digest::of(number.bytes()), upload.session);
        hold(&self.held).insert(key, Arc::new(upload));
        let lasts = self.sessions.lasts(&session);
        if !matches!(lasts, Ok(true)) {
            self.remove(&session, &[key]);
        }
        match lasts? {
            true => Ok(number.text()),
            false => Err(Code::SignedOut.into()),
        }
    }

    pub(crate) fn find(&self, session: &Digest, key: &Digest) -> Option<Arc<Upload>> {
        let now = (self.clock)();
        let held = hold(&self.held);
        let upload = held.get(key)?;
        let is_own = upload.session == *session && !is_over(upload, now);
        is_own.then(|| {
            upload.used.store(now, Ordering::Relaxed);
            upload.clone()
        })
    }

    pub(crate) async fn add(
        &self,
        upload: Arc<Upload>,
        from: u32,
        piece: Vec<u8>,
        places: Places,
    ) -> Result<u32, Failure> {
        let mut received = upload.received.clone().lock_owned().await;
        if piece.is_empty() || from != *received {
            return Ok(*received);
        }
        let length = u32::try_from(piece.len()).ok();
        let end = length.and_then(|length| from.checked_add(length));
        let end = end.filter(|end| *end <= upload.size);
        let end = end.ok_or(Code::BadRequest)?;
        let written = spawn_blocking(move || {
            let _places = places;
            upload.kept.write(&piece, from.into())?;
            *received = end;
            Ok(end)
        });
        let written = written.await.map_err(io::Error::other).flatten();
        written.map_err(Failure::of_files)
    }

    pub(crate) async fn whole(
        &self,
        session: &Digest,
        keys: &[Digest],
    ) -> Result<Vec<Attached>, Failure> {
        let mut files = Vec::new();
        for key in keys {
            let upload = self.find(session, key).ok_or(Code::UploadGone)?;
            if *upload.received.lock().await != upload.size {
                return Err(Code::BadRequest.into());
            }
            files.push(Attached {
                name: upload.name.clone(),
                kind: upload.kind.clone(),
                charset: None,
                size: upload.size.into(),
                kept: upload.kept.clone(),
            });
        }
        Ok(files)
    }

    pub(crate) fn remove(&self, session: &Digest, keys: &[Digest]) {
        self.part_with(|key, upload| upload.session == *session && keys.contains(key));
    }

    pub(crate) fn close(&self, session: &Digest) {
        self.part_with(|_, upload| upload.session == *session);
    }

    pub(crate) fn close_mailbox(&self, mailbox: Digest) {
        self.part_with(|_, upload| upload.mailbox == mailbox);
    }

    pub(crate) fn sweep(&self) -> io::Result<()> {
        let now = (self.clock)();
        self.part_with(|_, upload| is_over(upload, now));
        let held = hold(&self.held);
        let sessions: HashSet<_> = held.values().map(|upload| upload.session).collect();
        drop(held);
        let mut outcome = Ok(());
        for session in sessions {
            match self.sessions.lasts(&session) {
                Ok(true) => {}
                Ok(false) => self.close(&session),
                Err(error) => outcome = Err(error),
            }
        }
        outcome
    }

    fn part_with(&self, is_meant: impl Fn(&Digest, &Upload) -> bool) {
        let mut held = hold(&self.held);
        let parted = held.extract_if(|key, upload| is_meant(key, upload));
        let parted: Vec<_> = parted.collect();
        drop(held);
        drop(parted);
    }
}

fn is_over(upload: &Upload, now: u64) -> bool {
    upload.used.load(Ordering::Relaxed) + KEPT_FOR <= now
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLENTY: u64 = u64::MAX;

    #[test]
    fn a_mailbox_and_the_program_have_only_so_much_room() {
        let (anna, boris) = (Digest::of(b"anna"), Digest::of(b"boris"));
        let mut ledger = Ledger::default();
        for _ in 0..MOST_OF_MAILBOX {
            assert!(ledger.take(anna, 0, PLENTY));
        }
        assert!(!ledger.take(anna, 0, PLENTY));
        ledger.give_back(anna, 0, 0);
        assert!(!ledger.take(anna, BYTES_OF_MAILBOX + 1, PLENTY));
        assert!(ledger.take(anna, BYTES_OF_MAILBOX, PLENTY));
        assert!(ledger.take(boris, BYTES_OF_MAILBOX, PLENTY));
        let mut others = 0;
        while ledger.take(Digest::of(&[others]), BYTES_OF_MAILBOX, PLENTY) {
            others += 1;
        }
        assert_eq!(ledger.mailboxes.len(), 14);
        assert!(ledger.bytes <= BYTES_OF_ALL);
    }

    #[test]
    fn empty_files_take_the_places_of_the_program_too() {
        let mailbox = |at: usize| Digest::of(&(at / MOST_OF_MAILBOX).to_be_bytes());
        let other = Digest::of(b"other");
        let mut ledger = Ledger::default();
        for at in 0..MOST_OF_ALL {
            assert!(ledger.take(mailbox(at), 0, PLENTY));
        }
        assert!(!ledger.take(other, 0, PLENTY));
        ledger.give_back(mailbox(0), 0, 0);
        assert!(ledger.take(other, 0, PLENTY));
        assert!(!ledger.take(other, 0, PLENTY));
    }

    #[test]
    fn what_was_promised_and_not_written_yet_is_not_promised_again() {
        let (anna, boris) = (Digest::of(b"anna"), Digest::of(b"boris"));
        let ledger = Arc::new(Mutex::new(Ledger::default()));
        assert!(hold(&ledger).take(anna, 100, LEFT_FREE + 100));
        let room = Room {
            ledger: ledger.clone(),
            mailbox: anna,
            size: 100,
            unwritten: AtomicU64::new(100),
        };
        assert!(!hold(&ledger).take(boris, 1, LEFT_FREE + 100));
        room.written(60);
        assert!(!hold(&ledger).take(boris, 1, LEFT_FREE + 40));
        assert!(hold(&ledger).take(boris, 1, LEFT_FREE + 41));
        drop(room);
        let left = hold(&ledger);
        assert_eq!((left.count, left.bytes, left.unwritten), (1, 1, 1));
        assert!(!left.mailboxes.contains_key(&anna));
    }

    #[test]
    fn a_full_disk_is_told_as_no_room() {
        let full = rustix::io::Errno::NOSPC.into();
        assert_eq!(Failure::of_files(full).code(), Code::NoRoom);
        let other = rustix::io::Errno::IO.into();
        assert_eq!(Failure::of_files(other).code(), Code::Internal);
    }
}
