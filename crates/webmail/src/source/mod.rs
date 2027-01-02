mod folder;
mod imap;
mod places;
mod text;

use std::fmt;

use async_trait::async_trait;
use mail_parser::Encoding;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::address::Address;
use crate::letter::Composed;
use crate::secret::Secret;

pub(crate) use folder::FolderName;
pub(crate) use imap::Imap;
#[cfg(fuzzing)]
pub(crate) use imap::{names_of_any_part, quoted, read_any_field};
pub(crate) use places::{Place, Places, wait};
#[cfg(fuzzing)]
pub(crate) use text::read_any_part;
pub(crate) use text::{TextPart, file_name, is_hidden, whole_text};

pub(crate) const PAGE: u32 = 50;
pub(crate) const PIECE: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Denied,
    NoFolder,
    NoTrash,
    FolderChanged,
    NoLetter,
    Unreadable,
    Unavailable(String),
}

impl Refusal {
    pub(crate) fn unavailable(reason: impl Into<String>) -> Self {
        Self::Unavailable(reason.into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Role {
    Inbox,
    Drafts,
    Sent,
    Junk,
    Trash,
    Archive,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Folder {
    pub(crate) folder: String,
    pub(crate) name: String,
    pub(crate) parent: Option<String>,
    pub(crate) role: Option<Role>,
    pub(crate) can_open: bool,
    pub(crate) total: Option<u32>,
    pub(crate) unread: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cursor {
    pub(crate) uid_validity: u32,
    pub(crate) uid: u32,
}

impl Cursor {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (uid_validity, uid) = text.split_once('.')?;
        let cursor = Self {
            uid_validity: uid_validity.parse().ok()?,
            uid: uid.parse().ok()?,
        };
        (cursor.to_string() == text).then_some(cursor)
    }
}

impl fmt::Display for Cursor {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}.{}", self.uid_validity, self.uid)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Flag {
    Seen,
    Flagged,
    Answered,
    Forwarded,
    Draft,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Person {
    pub(crate) name: String,
    pub(crate) address: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Letter {
    pub(crate) uid: u32,
    pub(crate) flags: Vec<Flag>,
    pub(crate) received: Option<String>,
    pub(crate) from: Option<Person>,
    pub(crate) to: Vec<Person>,
    pub(crate) subject: String,
    pub(crate) has_attachments: bool,
    pub(crate) size: u32,
    pub(crate) start: String,
    #[serde(skip)]
    pub(crate) text: Option<TextPart>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Page {
    pub(crate) uid_validity: u32,
    pub(crate) highest_mod_seq: Option<u64>,
    pub(crate) total: u32,
    pub(crate) next: Option<Cursor>,
    pub(crate) letters: Vec<Letter>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Which {
    pub(crate) folder: FolderName,
    pub(crate) uid_validity: u32,
    pub(crate) uid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Part {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) charset: String,
    pub(crate) size: u32,
    pub(crate) encoding: Encoding,
    pub(crate) id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Opened {
    pub(crate) uid: u32,
    pub(crate) from: Option<Person>,
    pub(crate) to: Vec<Person>,
    pub(crate) cc: Vec<Person>,
    pub(crate) reply_to: Vec<Person>,
    pub(crate) has_more_people: bool,
    pub(crate) subject: String,
    pub(crate) sent: Option<String>,
    pub(crate) size: u32,
    pub(crate) text: Option<TextPart>,
    pub(crate) parts: Vec<Part>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Since {
    pub(crate) uid_validity: u32,
    pub(crate) mod_seq: Option<u64>,
    pub(crate) shown: Option<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Flagged {
    pub(crate) uid: u32,
    pub(crate) flags: Vec<Flag>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Difference {
    pub(crate) uid_validity: u32,
    pub(crate) highest_mod_seq: Option<u64>,
    pub(crate) total: u32,
    pub(crate) changed: Vec<Flagged>,
    pub(crate) vanished: Vec<u32>,
    pub(crate) added: Vec<Letter>,
    pub(crate) reload: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mark {
    Seen,
    Flagged,
    Answered,
    Forwarded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Mark { add: Vec<Mark>, remove: Vec<Mark> },
    Move(FolderName),
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Order {
    pub(crate) folder: FolderName,
    pub(crate) uid_validity: u32,
    pub(crate) uids: Vec<u32>,
    pub(crate) action: Action,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Detail {
    Whole,
    Bounded,
}

pub(crate) type Tell<'a> = &'a mut (dyn FnMut(FolderName, Option<u64>) + Send);

#[async_trait]
pub(crate) trait Source: Send + Sync {
    async fn sign_in(
        &self,
        address: &Address,
        password: &Secret,
        place: Place,
    ) -> Result<Box<dyn Mailbox>, Refusal>;
}

#[async_trait]
pub(crate) trait Mailbox: Send {
    async fn answers(&mut self) -> Result<(), Refusal>;

    async fn folders(&mut self) -> Result<Vec<Folder>, Refusal>;

    async fn page(
        &mut self,
        folder: &FolderName,
        before: Option<Cursor>,
        detail: Detail,
    ) -> Result<Page, Refusal>;

    async fn changes(
        &mut self,
        folder: &FolderName,
        since: Since,
        detail: Detail,
    ) -> Result<Difference, Refusal>;

    async fn text_start(&mut self, letters: &mut [Letter]) -> Result<(), Refusal>;

    async fn letter(&mut self, which: &Which, detail: Detail) -> Result<Opened, Refusal>;

    async fn piece(&mut self, which: &Which, path: &str, from: u32) -> Result<Vec<u8>, Refusal>;

    async fn act(&mut self, order: &Order) -> Result<(), Refusal>;

    async fn thread(&mut self, which: &Which) -> Result<Vec<u8>, Refusal>;

    async fn keep(
        &mut self,
        hidden: &[u8],
        letter: &Composed,
        is_begun: &mut bool,
    ) -> Result<(), Refusal>;

    async fn watch(&mut self, standings: Tell<'_>) -> Result<(), Refusal>;

    async fn news(&mut self, tell: Tell<'_>) -> Refusal;

    async fn sign_out(self: Box<Self>);
}

#[cfg(test)]
pub(crate) mod testing {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use tokio::sync::broadcast;

    use super::*;
    use crate::secret::testing::RIGHT;

    pub(crate) struct Counted {
        open: Arc<AtomicUsize>,
        _place: Place,
    }

    impl Counted {
        pub(crate) fn new(open: Arc<AtomicUsize>, place: Place) -> Self {
            open.fetch_add(1, Ordering::SeqCst);
            Self {
                open,
                _place: place,
            }
        }
    }

    impl Drop for Counted {
        fn drop(&mut self) {
            self.open.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl Mailbox for Counted {
        async fn answers(&mut self) -> Result<(), Refusal> {
            Ok(())
        }

        async fn folders(&mut self) -> Result<Vec<Folder>, Refusal> {
            Ok(Vec::new())
        }

        async fn page(
            &mut self,
            _: &FolderName,
            _: Option<Cursor>,
            _: Detail,
        ) -> Result<Page, Refusal> {
            Err(Refusal::NoFolder)
        }

        async fn changes(
            &mut self,
            _: &FolderName,
            _: Since,
            _: Detail,
        ) -> Result<Difference, Refusal> {
            Err(Refusal::NoFolder)
        }

        async fn text_start(&mut self, _: &mut [Letter]) -> Result<(), Refusal> {
            Ok(())
        }

        async fn letter(&mut self, _: &Which, _: Detail) -> Result<Opened, Refusal> {
            Err(Refusal::NoLetter)
        }

        async fn piece(&mut self, _: &Which, _: &str, _: u32) -> Result<Vec<u8>, Refusal> {
            Err(Refusal::NoLetter)
        }

        async fn act(&mut self, _: &Order) -> Result<(), Refusal> {
            Ok(())
        }

        async fn thread(&mut self, _: &Which) -> Result<Vec<u8>, Refusal> {
            Err(Refusal::NoLetter)
        }

        async fn keep(&mut self, _: &[u8], _: &Composed, _: &mut bool) -> Result<(), Refusal> {
            Err(Refusal::NoFolder)
        }

        async fn watch(&mut self, _: Tell<'_>) -> Result<(), Refusal> {
            Ok(())
        }

        async fn news(&mut self, _: Tell<'_>) -> Refusal {
            Refusal::unavailable("nothing is watched")
        }

        async fn sign_out(self: Box<Self>) {}
    }

    pub(crate) struct Post {
        pub(crate) password: Mutex<String>,
        pub(crate) is_away: AtomicUsize,
        pub(crate) standing: AtomicU64,
        pub(crate) signed_in: AtomicUsize,
        pub(crate) open: Arc<AtomicUsize>,
        bell: broadcast::Sender<Option<FolderName>>,
    }

    impl Default for Post {
        fn default() -> Self {
            Self {
                password: Mutex::new(RIGHT.clone()),
                is_away: AtomicUsize::default(),
                standing: AtomicU64::default(),
                signed_in: AtomicUsize::default(),
                open: Arc::default(),
                bell: broadcast::channel(16).0,
            }
        }
    }

    impl Post {
        pub(crate) fn ring(&self, folder: &str) {
            self.bell.send(FolderName::parse(folder)).unwrap();
        }

        pub(crate) fn cut(&self) {
            self.bell.send(None).unwrap();
        }
    }

    struct Watched {
        counted: Counted,
        standing: u64,
        bell: broadcast::Receiver<Option<FolderName>>,
    }

    #[async_trait]
    impl Source for Post {
        async fn sign_in(
            &self,
            _: &Address,
            password: &Secret,
            place: Place,
        ) -> Result<Box<dyn Mailbox>, Refusal> {
            self.signed_in.fetch_add(1, Ordering::SeqCst);
            if self.is_away.load(Ordering::SeqCst) > 0 {
                return Err(Refusal::unavailable("away"));
            }
            if password.reveal() != self.password.lock().unwrap().as_str() {
                return Err(Refusal::Denied);
            }
            Ok(Box::new(Watched {
                counted: Counted::new(self.open.clone(), place),
                standing: self.standing.load(Ordering::SeqCst),
                bell: self.bell.subscribe(),
            }))
        }
    }

    #[async_trait]
    impl Mailbox for Watched {
        async fn answers(&mut self) -> Result<(), Refusal> {
            self.counted.answers().await
        }

        async fn folders(&mut self) -> Result<Vec<Folder>, Refusal> {
            self.counted.folders().await
        }

        async fn page(
            &mut self,
            folder: &FolderName,
            before: Option<Cursor>,
            detail: Detail,
        ) -> Result<Page, Refusal> {
            self.counted.page(folder, before, detail).await
        }

        async fn changes(
            &mut self,
            folder: &FolderName,
            since: Since,
            detail: Detail,
        ) -> Result<Difference, Refusal> {
            self.counted.changes(folder, since, detail).await
        }

        async fn text_start(&mut self, letters: &mut [Letter]) -> Result<(), Refusal> {
            self.counted.text_start(letters).await
        }

        async fn letter(&mut self, which: &Which, detail: Detail) -> Result<Opened, Refusal> {
            self.counted.letter(which, detail).await
        }

        async fn piece(
            &mut self,
            which: &Which,
            path: &str,
            from: u32,
        ) -> Result<Vec<u8>, Refusal> {
            self.counted.piece(which, path, from).await
        }

        async fn act(&mut self, order: &Order) -> Result<(), Refusal> {
            self.counted.act(order).await
        }

        async fn thread(&mut self, which: &Which) -> Result<Vec<u8>, Refusal> {
            self.counted.thread(which).await
        }

        async fn keep(
            &mut self,
            hidden: &[u8],
            letter: &Composed,
            is_begun: &mut bool,
        ) -> Result<(), Refusal> {
            self.counted.keep(hidden, letter, is_begun).await
        }

        async fn watch(&mut self, standings: Tell<'_>) -> Result<(), Refusal> {
            standings(FolderName::inbox(), Some(self.standing));
            Ok(())
        }

        async fn news(&mut self, tell: Tell<'_>) -> Refusal {
            while let Ok(Some(folder)) = self.bell.recv().await {
                tell(folder, None);
            }
            Refusal::unavailable("cut")
        }

        async fn sign_out(self: Box<Self>) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_is_read_back_only_as_it_was_written() {
        let cursor = Cursor {
            uid_validity: 1_800_000_000,
            uid: 42,
        };
        assert_eq!(Cursor::parse(&cursor.to_string()), Some(cursor));
        for broken in ["", "1", "1.", ".1", "1.2.3", "01.2", "1.+2", "1.4294967296"] {
            assert_eq!(Cursor::parse(broken), None, "{broken}");
        }
    }
}
