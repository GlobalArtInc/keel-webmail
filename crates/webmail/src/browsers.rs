use std::io;
use std::path::PathBuf;

use crate::address::Address;
use crate::secret::{Digest, Token};
use crate::session::Clock;
use crate::store::{Record, Store};

pub(crate) const KNOWN_FOR: u64 = 180 * 24 * 60 * 60;
const MOST: usize = 50;

pub(crate) type Browser = Token<32>;

pub(crate) struct Browsers {
    store: Store,
    clock: Clock,
}

pub(crate) fn mark(browser: &Browser, address: &Address) -> Digest {
    Digest::of(&[browser.bytes(), address.as_str().as_bytes()].concat())
}

impl Browsers {
    pub(crate) fn open(dir: PathBuf, clock: Clock) -> io::Result<Self> {
        Ok(Self {
            store: Store::open(dir)?,
            clock,
        })
    }

    pub(crate) fn knows(&self, mark: &Digest) -> io::Result<bool> {
        let now = (self.clock)();
        let record = self.store.get(mark)?;
        Ok(record.is_some_and(|record| record.expires > now))
    }

    pub(crate) fn remember(&self, browser: &Browser, address: &Address) -> io::Result<()> {
        let record = Record::new(address.digest(), (self.clock)() + KNOWN_FOR, None);
        self.store.add(&mark(browser, address), &record, MOST)
    }

    pub(crate) fn forget_all(&self, address: &Address) -> io::Result<usize> {
        self.store.remove_mailbox(address.digest())
    }

    pub(crate) fn sweep(&self) -> io::Result<usize> {
        self.store.sweep((self.clock)())
    }
}
