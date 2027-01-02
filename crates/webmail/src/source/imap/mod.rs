mod act;
mod changes;
mod keep;
mod letter;
mod listing;
mod meter;
mod numbers;
mod parts;
mod quote;
mod watch;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use async_imap::error::Error;
use async_imap::imap_proto::{
    AttributeValue, Capability, MailboxDatum, Outcome, Response, ResponseCode, Status,
    StatusAttribute,
};
use async_imap::{Client, Session};
use async_trait::async_trait;
use tokio::net::UnixStream;
use tokio::time::{Instant, timeout};

use self::letter::{FIELD_BYTES, WHOLE_FIELD_BYTES, fill, fill_whole, uid};
use self::listing::Listing;
use self::meter::{ANSWER_MAX, LIST_MAX, Metered};
use self::numbers::set;
use self::quote::plain;
use super::text::{START_BYTES, start};
use super::{
    Cursor, Detail, Difference, Folder, FolderName, Letter, Mailbox, Opened, Order, PAGE, PIECE,
    Page, Place, Refusal, Since, Source, Tell, Which,
};
use crate::address::Address;
use crate::letter::Composed;
use crate::secret::Secret;

#[cfg(fuzzing)]
pub(crate) use self::letter::read_any_field;
#[cfg(fuzzing)]
pub(crate) use self::parts::names_of_any_part;
pub(crate) use self::quote::quoted;

const SIGN_IN_WITHIN: Duration = Duration::from_secs(15);
const SIGN_OUT_WITHIN: Duration = Duration::from_secs(3);
const ROUNDS: usize = 3;
const ABOUT: &str = "UID FLAGS INTERNALDATE RFC822.SIZE";
const FIELDS: [&str; 3] = ["FROM", "TO", "SUBJECT"];
const WHOLE_FIELDS: [&str; 6] = ["FROM", "TO", "CC", "REPLY-TO", "SUBJECT", "DATE"];
const LIST: &str = "LIST \"\" \"*\" RETURN (SPECIAL-USE STATUS (MESSAGES UNSEEN))";

pub(crate) struct Imap {
    socket: PathBuf,
}

struct Examined {
    folder: FolderName,
    uid_validity: u32,
    highest_mod_seq: Option<u64>,
    total: u32,
}

struct Open {
    session: Session<Metered>,
    tells_vanished: Option<bool>,
    examined: Option<Examined>,
    _place: Place,
}

impl Imap {
    pub(crate) fn new(socket: PathBuf) -> Self {
        Self { socket }
    }

    async fn connect(
        &self,
        address: &Address,
        password: &Secret,
        place: Place,
    ) -> Result<Open, Refusal> {
        let stream = UnixStream::connect(&self.socket)
            .await
            .map_err(|error| Refusal::unavailable(format!("no connection: {}", error.kind())))?;
        let mut client = Client::new(Metered::new(stream));
        let greeting = client
            .read_response()
            .await
            .map_err(|error| Refusal::unavailable(format!("no greeting: {}", error.kind())))?;
        let is_ready = greeting.is_some_and(|greeting| {
            matches!(
                greeting.parsed(),
                Response::Data {
                    status: Status::Ok,
                    ..
                }
            )
        });
        if !is_ready {
            return Err(Refusal::unavailable("the greeting is not OK"));
        }
        match client.login(address.as_str(), password.reveal()).await {
            Ok(session) => Ok(Open {
                session,
                tells_vanished: None,
                examined: None,
                _place: place,
            }),
            Err((error, _)) => Err(refusal(&error)),
        }
    }
}

#[async_trait]
impl Source for Imap {
    async fn sign_in(
        &self,
        address: &Address,
        password: &Secret,
        place: Place,
    ) -> Result<Box<dyn Mailbox>, Refusal> {
        match timeout(SIGN_IN_WITHIN, self.connect(address, password, place)).await {
            Ok(Ok(open)) => Ok(Box::new(open)),
            Ok(Err(refusal)) => Err(refusal),
            Err(_) => Err(Refusal::unavailable("no answer in time")),
        }
    }
}

enum Reply {
    Done,
    Expunged,
    No(Refusal),
    Bad,
}

impl Examined {
    fn follow(&mut self, response: &Response<'_>) {
        match response {
            Response::MailboxData(MailboxDatum::Exists(count)) => self.total = *count,
            Response::Expunge(_) => self.total = self.total.saturating_sub(1),
            Response::Vanished {
                earlier: false,
                uids,
            } => {
                let count = uids.iter().fold(0_u32, |count, run| {
                    let more = run.end().abs_diff(*run.start()).saturating_add(1);
                    count.saturating_add(more)
                });
                self.total = self.total.saturating_sub(count);
            }
            Response::MailboxData(MailboxDatum::Status { status, .. }) => {
                for attribute in status {
                    if let StatusAttribute::HighestModSeq(number) = attribute {
                        self.highest_mod_seq = Some(*number);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Open {
    async fn ask(
        &mut self,
        command: &str,
        take: impl FnMut(&[u8], &Response<'_>) + Send,
    ) -> Result<(), Refusal> {
        match self.reply(command, take).await? {
            Reply::Done | Reply::Expunged => Ok(()),
            Reply::No(refusal) => Err(refusal),
            Reply::Bad => Err(not_understood()),
        }
    }

    async fn reply(
        &mut self,
        command: &str,
        mut take: impl FnMut(&[u8], &Response<'_>) + Send,
    ) -> Result<Reply, Refusal> {
        let asked = Instant::now();
        let verb = command.split(' ').next();
        let most = match verb {
            Some("LIST" | "NOOP" | "NOTIFY" | "STATUS") => LIST_MAX,
            _ => ANSWER_MAX,
        };
        self.session.get_mut().refill(most);
        let tag = self
            .session
            .run_command(command)
            .await
            .map_err(|error| refusal(&error))?;
        loop {
            let answer = arrived(self.session.read_response().await)?;
            match answer.parsed() {
                Response::Done {
                    tag: own,
                    status,
                    outcome,
                } if *own == tag => {
                    let milliseconds = asked.elapsed().as_millis();
                    tracing::debug!(verb, milliseconds, "the mail server answered");
                    return Ok(reply(status, outcome));
                }
                response => {
                    if let Some(examined) = &mut self.examined {
                        examined.follow(response);
                    }
                    take(answer.borrow_owner(), response);
                }
            }
        }
    }

    async fn enable(&mut self) -> Result<(), Refusal> {
        if self.tells_vanished.is_none() {
            let mut is_enabled = false;
            self.reply("ENABLE QRESYNC", |_, response| {
                if let Response::Capabilities(enabled) = response {
                    is_enabled = enabled.iter().any(|one| {
                        matches!(one, Capability::Atom(name) if name.eq_ignore_ascii_case("QRESYNC"))
                    });
                }
            })
            .await?;
            self.tells_vanished = Some(is_enabled);
        }
        Ok(())
    }

    async fn is_still_open(&mut self, folder: &FolderName) -> Result<bool, Refusal> {
        let examined = self.examined.as_ref();
        let Some(known) = examined.filter(|one| one.folder == *folder) else {
            return Ok(false);
        };
        let known = known.uid_validity;
        let status = format!("STATUS {} (UIDVALIDITY HIGHESTMODSEQ)", quoted(folder));
        for _ in 0..ROUNDS {
            let mut is_same = false;
            let outcome = self.ask(&status, |_, response| {
                if let Response::MailboxData(MailboxDatum::Status { status, .. }) = response {
                    is_same = status.contains(&StatusAttribute::UidValidity(known));
                }
            });
            match outcome.await {
                Ok(()) if is_same => {}
                Ok(()) | Err(Refusal::NoFolder) => return Ok(false),
                Err(refusal) => return Err(refusal),
            }
            let mut is_news = false;
            self.ask("NOOP", |_, _| is_news = true).await?;
            if !is_news {
                break;
            }
        }
        Ok(true)
    }

    async fn examine(&mut self, folder: &FolderName) -> Result<(u32, Option<u64>, u32), Refusal> {
        if !self.is_still_open(folder).await? {
            self.examined = None;
            self.enable().await?;
            let mut total = 0;
            let mut validity = None;
            let mut highest_mod_seq = None;
            let examine = format!("EXAMINE {}", quoted(folder));
            self.ask(&examine, |_, response| match response {
                Response::MailboxData(MailboxDatum::Exists(count)) => total = *count,
                Response::Data { outcome, .. } => match outcome.code {
                    Some(ResponseCode::UidValidity(number)) => validity = Some(number),
                    Some(ResponseCode::HighestModSeq(number)) => highest_mod_seq = Some(number),
                    _ => {}
                },
                _ => {}
            })
            .await?;
            self.examined = Some(Examined {
                folder: folder.clone(),
                uid_validity: validity
                    .ok_or_else(|| Refusal::unavailable("the folder has no UIDVALIDITY"))?,
                highest_mod_seq,
                total,
            });
        }
        let examined = self.examined.as_ref();
        examined
            .map(|one| (one.uid_validity, one.highest_mod_seq, one.total))
            .ok_or_else(|| Refusal::unavailable("the folder is not open"))
    }

    async fn uid_at(&mut self, number: u32) -> Result<u32, Refusal> {
        let mut found = None;
        self.ask(&format!("FETCH {number} (UID)"), |_, response| {
            if let Response::Fetch(own, attributes) = response
                && *own == number
            {
                found = uid(attributes).or(found);
            }
        })
        .await?;
        found.ok_or_else(|| Refusal::unavailable("a letter has no number"))
    }

    async fn count_before(&mut self, limit: u32, total: u32) -> Result<u32, Refusal> {
        let (mut low, mut high) = (0, total);
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if self.uid_at(middle).await? < limit {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        Ok(low)
    }

    async fn read(
        &mut self,
        low: u32,
        high: u32,
        detail: Detail,
    ) -> Result<BTreeMap<u32, Letter>, Refusal> {
        let asked = match detail {
            Detail::Whole => vec![format!("{ABOUT} ENVELOPE BODYSTRUCTURE")],
            Detail::Bounded => {
                let fields = FIELDS.map(|field| {
                    format!("UID BODY.PEEK[HEADER.FIELDS ({field})]<0.{FIELD_BYTES}>")
                });
                [ABOUT.to_owned()].into_iter().chain(fields).collect()
            }
        };
        let mut wanted: BTreeSet<u32> = (low..=high).collect();
        let mut letters = BTreeMap::<u32, Letter>::new();
        for items in asked {
            if wanted.is_empty() {
                break;
            }
            let mut answered = BTreeSet::new();
            let fetch = format!("FETCH {} ({items})", set(wanted.iter().copied()));
            let reply = self.reply(&fetch, |line, response| {
                if let Response::Fetch(number, attributes) = response
                    && wanted.contains(number)
                {
                    if attributes.iter().any(is_from_the_file) {
                        answered.insert(*number);
                    }
                    fill(letters.entry(*number).or_default(), line, attributes);
                }
            });
            match reply.await? {
                Reply::Done | Reply::Expunged => {}
                Reply::No(refusal) if letters.is_empty() => return Err(refusal),
                Reply::No(_) if detail == Detail::Bounded => {
                    let count = wanted.len() - answered.len();
                    tracing::warn!(
                        count,
                        "letters that cannot be read are shown without headers"
                    );
                    wanted = answered;
                }
                Reply::No(_) => return Err(Refusal::Unreadable),
                Reply::Bad => return Err(not_understood()),
            }
        }
        letters.retain(|_, letter| letter.uid != 0);
        Ok(letters)
    }

    async fn examine_same(&mut self, which: &Which) -> Result<(), Refusal> {
        let (uid_validity, ..) = self.examine(&which.folder).await?;
        match uid_validity == which.uid_validity {
            true => Ok(()),
            false => Err(Refusal::FolderChanged),
        }
    }
}

fn is_from_the_file(attribute: &AttributeValue<'_>) -> bool {
    matches!(
        attribute,
        AttributeValue::Rfc822Size(_) | AttributeValue::BodySection { .. }
    )
}

#[async_trait]
impl Mailbox for Open {
    async fn answers(&mut self) -> Result<(), Refusal> {
        self.ask("NOOP", |_, _| {}).await
    }

    async fn folders(&mut self) -> Result<Vec<Folder>, Refusal> {
        let mut listing = Listing::default();
        self.ask(LIST, |line, response| listing.take(line, response))
            .await?;
        Ok(listing.folders())
    }

    async fn page(
        &mut self,
        folder: &FolderName,
        before: Option<Cursor>,
        detail: Detail,
    ) -> Result<Page, Refusal> {
        let (uid_validity, highest_mod_seq, total) = self.examine(folder).await?;
        let high = match before {
            None => total,
            Some(before) if before.uid_validity != uid_validity => {
                return Err(Refusal::FolderChanged);
            }
            Some(before) => self.count_before(before.uid, total).await?,
        };
        let mut page = Page {
            uid_validity,
            highest_mod_seq,
            total,
            next: None,
            letters: Vec::new(),
        };
        if high == 0 {
            return Ok(page);
        }
        let low = high.saturating_sub(PAGE - 1).max(1);
        let letters = self.read(low, high, detail).await?;
        if low > 1 {
            let uid = match letters.get(&low) {
                Some(letter) => letter.uid,
                None => self.uid_at(low).await?,
            };
            page.next = Some(Cursor { uid_validity, uid });
        }
        page.letters = letters.into_values().rev().collect();
        Ok(page)
    }

    async fn changes(
        &mut self,
        folder: &FolderName,
        since: Since,
        detail: Detail,
    ) -> Result<Difference, Refusal> {
        self.difference(folder, since, detail).await
    }

    async fn text_start(&mut self, letters: &mut [Letter]) -> Result<(), Refusal> {
        let mut paths = BTreeMap::<String, Vec<u32>>::new();
        for letter in &*letters {
            if let Some(part) = &letter.text {
                let uids = paths.entry(part.path.clone()).or_default();
                uids.push(letter.uid);
            }
        }
        for (path, uids) in paths {
            let fetch = format!(
                "UID FETCH {} (UID BODY.PEEK[{path}]<0.{START_BYTES}>)",
                set(uids)
            );
            self.ask(&fetch, |line, response| {
                let Response::Fetch(_, attributes) = response else {
                    return;
                };
                let own = uid(attributes);
                let letter = letters.iter_mut().find(|letter| Some(letter.uid) == own);
                let Some(letter) = letter else {
                    return;
                };
                for attribute in attributes {
                    if let AttributeValue::BodySection {
                        data: Some(data), ..
                    } = attribute
                        && let Some(part) = &letter.text
                    {
                        letter.start = start(&plain(line, data), part);
                    }
                }
            })
            .await?;
        }
        Ok(())
    }

    async fn letter(&mut self, which: &Which, detail: Detail) -> Result<Opened, Refusal> {
        self.examine_same(which).await?;
        let mut items = vec!["UID RFC822.SIZE".to_owned()];
        if detail == Detail::Whole {
            items.push("BODYSTRUCTURE".to_owned());
        }
        items.extend(
            WHOLE_FIELDS
                .map(|field| format!("BODY.PEEK[HEADER.FIELDS ({field})]<0.{WHOLE_FIELD_BYTES}>")),
        );
        let mut opened = Opened::default();
        let fetch = format!("UID FETCH {} ({})", which.uid, items.join(" "));
        self.ask(&fetch, |line, response| {
            if let Response::Fetch(_, attributes) = response
                && uid(attributes) == Some(which.uid)
            {
                fill_whole(&mut opened, line, attributes);
            }
        })
        .await?;
        match opened.uid {
            0 => Err(Refusal::NoLetter),
            _ => Ok(opened),
        }
    }

    async fn piece(&mut self, which: &Which, path: &str, from: u32) -> Result<Vec<u8>, Refusal> {
        self.examine_same(which).await?;
        let mut found = None;
        let fetch = format!(
            "UID FETCH {} (UID BODY.PEEK[{path}]<{from}.{PIECE}>)",
            which.uid
        );
        let reply = self.reply(&fetch, |line, response| {
            let Response::Fetch(_, attributes) = response else {
                return;
            };
            if uid(attributes) != Some(which.uid) {
                return;
            }
            for attribute in attributes {
                if let AttributeValue::BodySection { data, .. } = attribute {
                    found = match data {
                        Some(data) => Some(plain(line, data).into_owned()),
                        None => (from == 0).then(Vec::new),
                    };
                }
            }
        });
        match reply.await? {
            Reply::Done => found.ok_or(Refusal::NoLetter),
            Reply::Expunged => Err(Refusal::NoLetter),
            Reply::No(refusal) => Err(refusal),
            Reply::Bad => Err(not_understood()),
        }
    }

    async fn act(&mut self, order: &Order) -> Result<(), Refusal> {
        self.carry_out(order).await
    }

    async fn thread(&mut self, which: &Which) -> Result<Vec<u8>, Refusal> {
        self.fields_of_thread(which).await
    }

    async fn keep(
        &mut self,
        hidden: &[u8],
        letter: &Composed,
        is_begun: &mut bool,
    ) -> Result<(), Refusal> {
        self.keep_copy(hidden, letter, is_begun).await
    }

    async fn watch(&mut self, standings: Tell<'_>) -> Result<(), Refusal> {
        self.begin_watch(standings).await
    }

    async fn news(&mut self, tell: Tell<'_>) -> Refusal {
        match self.wait(tell).await {
            Err(refusal) => refusal,
            Ok(never) => match never {},
        }
    }

    async fn sign_out(mut self: Box<Self>) {
        match timeout(SIGN_OUT_WITHIN, self.session.logout()).await {
            Ok(Ok(())) => {}
            _ => tracing::debug!("the mail server did not answer the sign-out"),
        }
    }
}

fn not_understood() -> Refusal {
    Refusal::unavailable("the command was not understood")
}

fn reply(status: &Status, outcome: &Outcome<'_>) -> Reply {
    match status {
        Status::Ok => Reply::Done,
        Status::No if outcome.code == Some(ResponseCode::TryCreate) => Reply::No(Refusal::NoFolder),
        Status::No => match outcome.information.as_deref().and_then(code) {
            Some("EXPUNGEISSUED") => Reply::Expunged,
            Some("NONEXISTENT" | "CANNOT") => Reply::No(Refusal::NoFolder),
            Some(code) => Reply::No(Refusal::unavailable(format!("refused with [{code}]"))),
            None => Reply::No(Refusal::unavailable("refused without a reason")),
        },
        _ => Reply::Bad,
    }
}

fn arrived<T>(answer: io::Result<Option<T>>) -> Result<T, Refusal> {
    answer
        .map_err(|error| broken(&error))?
        .ok_or_else(|| Refusal::unavailable("the connection was closed"))
}

fn broken(error: &io::Error) -> Refusal {
    match error.kind() {
        io::ErrorKind::Other => Refusal::Unreadable,
        kind => Refusal::unavailable(format!("the connection broke: {kind}")),
    }
}

fn code(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('[')?;
    let end = rest.find(|mark: char| !mark.is_ascii_alphanumeric() && mark != '-');
    Some(&rest[..end.unwrap_or(0)])
}

fn refusal(error: &Error) -> Refusal {
    match error {
        Error::No(text) => verdict(text),
        Error::Bad(_) => Refusal::unavailable("the sign-in was not understood"),
        Error::Io(error) => Refusal::unavailable(format!("the connection broke: {}", error.kind())),
        Error::ConnectionLost => Refusal::unavailable("the connection was closed"),
        _ => Refusal::unavailable("the sign-in was not answered in IMAP"),
    }
}

fn verdict(text: &str) -> Refusal {
    if text.starts_with("code: Some(Alert), info: ") {
        return Refusal::Denied;
    }
    let Some(words) = text.strip_prefix("code: None, info: Some(\"") else {
        return Refusal::unavailable("the sign-in was refused in an unknown form");
    };
    match code(words) {
        None => Refusal::Denied,
        Some("AUTHENTICATIONFAILED" | "AUTHORIZATIONFAILED" | "EXPIRED" | "CONTACTADMIN") => {
            Refusal::Denied
        }
        Some(code) => Refusal::unavailable(format!("the sign-in was answered with [{code}]")),
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::sync::{Arc, Mutex};

    use mail_parser::Encoding;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    use super::*;
    use crate::source::{Flag, Person, Places, TextPart};

    async fn place() -> Place {
        let places = Places::new(NonZeroUsize::MIN);
        places.for_session().await.unwrap()
    }

    async fn answered(greeting: &str, answer: &str) -> (Result<(), Refusal>, String) {
        let home = tempfile::tempdir().unwrap();
        let socket = home.path().join("imap.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (greeting, answer) = (format!("{greeting}\r\n"), format!("{answer}\r\n"));
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            write.write_all(greeting.as_bytes()).await.unwrap();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            let Some((tag, command)) = line.split_once(' ') else {
                return line;
            };
            let answer = answer.replace("TAG", tag);
            write.write_all(answer.as_bytes()).await.unwrap();
            command.to_owned()
        });
        let imap = Imap::new(socket);
        let address = Address::parse("anna@example.org").unwrap();
        let password = Secret::new("a \"b\" \\c".to_owned());
        let place = place().await;
        let outcome = imap.connect(&address, &password, place).await.map(drop);
        (outcome, server.await.unwrap())
    }

    #[tokio::test]
    async fn a_sign_in_is_one_login_with_the_password_quoted() {
        let (outcome, sent) = answered("* OK ready", "TAG OK [CAPABILITY IMAP4rev1] in").await;
        assert_eq!(outcome, Ok(()));
        assert_eq!(sent, "LOGIN \"anna@example.org\" \"a \\\"b\\\" \\\\c\"\r\n");
    }

    #[tokio::test]
    async fn only_an_answer_about_the_password_denies_the_sign_in() {
        for (answer, is_denied) in [
            ("TAG NO [AUTHENTICATIONFAILED] Authentication failed.", true),
            ("TAG NO [CONTACTADMIN] Login disabled.", true),
            ("TAG NO [ALERT] Refused by a rule.", true),
            ("TAG NO Login failed.", true),
            ("TAG NO [SOMETHING-NEW] Login failed.", false),
            ("TAG NO [PARSE] Login failed.", false),
            ("TAG NO [UNAVAILABLE] Temporary failure.", false),
            ("TAG NO [LIMIT] Too many connections.", false),
            ("TAG BAD Error in IMAP command.", false),
            ("* BYE Disconnected.", false),
        ] {
            let (outcome, _) = answered("* OK ready", answer).await;
            let refusal = outcome.unwrap_err();
            assert_eq!(
                refusal == Refusal::Denied,
                is_denied,
                "{answer}: {refusal:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_connection_that_is_signed_in_already_is_not_used() {
        let (outcome, sent) = answered("* PREAUTH ready", "").await;
        assert!(matches!(outcome, Err(Refusal::Unavailable(_))));
        assert_eq!(sent, "");
    }

    #[tokio::test]
    async fn no_socket_means_the_mail_server_is_away() {
        let imap = Imap::new(PathBuf::from("/nonexistent/imap.sock"));
        let address = Address::parse("anna@example.org").unwrap();
        let password = Secret::new("x".to_owned());
        let refusal = imap.sign_in(&address, &password, place().await).await;
        assert!(matches!(refusal.err(), Some(Refusal::Unavailable(_))));
    }

    pub(super) async fn opened(answer_to: impl Fn(&str) -> String + Send + 'static) -> Open {
        let (near, far) = UnixStream::pair().unwrap();
        tokio::spawn(async move {
            let (read, mut write) = far.into_split();
            write.write_all(b"* OK ready\r\n").await.unwrap();
            let mut lines = BufReader::new(read).lines();
            let mut is_selected = false;
            while let Some(line) = lines.next_line().await.unwrap() {
                let (tag, command) = line.split_once(' ').unwrap();
                match command.split(' ').next() {
                    Some("SELECT" | "EXAMINE") => is_selected = true,
                    Some("UNSELECT") => is_selected = false,
                    _ => {}
                }
                let answer = match command {
                    "ENABLE QRESYNC" if is_selected => "TAG BAD Not now.\r\n".to_owned(),
                    "ENABLE QRESYNC" => "* ENABLED QRESYNC\r\nTAG OK done\r\n".to_owned(),
                    _ if command.starts_with("LOGIN") => "TAG OK in\r\n".to_owned(),
                    _ => answer_to(command),
                };
                if write
                    .write_all(answer.replace("TAG", tag).as_bytes())
                    .await
                    .is_err()
                {
                    return;
                }
                if answer.starts_with('+') {
                    let length = command.rsplit_once('{').unwrap().1;
                    let length: usize = length.trim_end_matches('}').parse().unwrap();
                    let mut literal = vec![0; length + 2];
                    lines.get_mut().read_exact(&mut literal).await.unwrap();
                    let answer = answer_to(&String::from_utf8(literal).unwrap());
                    let answer = answer.replace("TAG", tag);
                    write.write_all(answer.as_bytes()).await.unwrap();
                }
            }
        });
        let mut client = Client::new(Metered::new(near));
        client.read_response().await.unwrap();
        let session = client.login("anna", "x").await;
        let session = session.map_err(|(error, _)| error).unwrap();
        Open {
            session,
            tells_vanished: None,
            examined: None,
            _place: place().await,
        }
    }

    const EMPTY: &str = "ENVELOPE (NIL NIL NIL NIL NIL NIL NIL NIL NIL NIL)";

    pub(super) fn mailbox(uids: Vec<u32>) -> impl Fn(&str) -> String + Send + 'static {
        move |command| {
            if command.starts_with("EXAMINE") {
                let count = uids.len();
                return format!(
                    "* {count} EXISTS\r\n* OK [UIDVALIDITY 9] valid\r\n\
                     * OK [HIGHESTMODSEQ 77] highest\r\nTAG OK [READ-ONLY] done\r\n"
                );
            }
            if !command.starts_with("FETCH") {
                return "TAG OK done\r\n".to_owned();
            }
            let (range, items) = command["FETCH ".len()..].split_once(' ').unwrap();
            let (low, high) = range.split_once(':').unwrap_or((range, range));
            let mut answer = String::new();
            for number in low.parse::<usize>().unwrap()..=high.parse().unwrap() {
                let uid = uids[number - 1];
                let rest = if items == "(UID)" { "" } else { EMPTY };
                answer += &format!("* {number} FETCH (UID {uid} {rest}");
                answer = format!("{})\r\n", answer.trim_end());
            }
            answer + "TAG OK done\r\n"
        }
    }

    pub(super) fn inbox() -> FolderName {
        FolderName::parse("INBOX").unwrap()
    }

    async fn walked(uids: Vec<u32>, mut before: Option<Cursor>) -> Vec<Vec<u32>> {
        let mut open = opened(mailbox(uids)).await;
        let mut pages = Vec::new();
        loop {
            let page = open.page(&inbox(), before, Detail::Whole).await.unwrap();
            pages.push(page.letters.iter().map(|letter| letter.uid).collect());
            before = page.next;
            if before.is_none() {
                return pages;
            }
        }
    }

    fn cursor(uid: u32) -> Option<Cursor> {
        Some(Cursor {
            uid_validity: 9,
            uid,
        })
    }

    #[tokio::test]
    async fn pages_go_from_the_end_to_the_beginning_without_a_gap_or_a_repeat() {
        for count in [0, 1, 50, 51, 120] {
            let uids: Vec<u32> = (1..=count).map(|number| number * 3).collect();
            let pages = walked(uids.clone(), None).await;
            assert_eq!(pages.len(), (count as usize).div_ceil(50).max(1));
            let mut all: Vec<_> = pages.concat();
            all.reverse();
            assert_eq!(all, uids);
        }
    }

    #[tokio::test]
    async fn a_page_before_a_letter_that_is_gone_goes_on_where_it_was() {
        let uids = vec![2, 4, 8, 16, 32];
        for (before, wanted) in [
            (1, vec![]),
            (2, vec![]),
            (3, vec![2]),
            (9, vec![8, 4, 2]),
            (32, vec![16, 8, 4, 2]),
            (u32::MAX, vec![32, 16, 8, 4, 2]),
        ] {
            assert_eq!(walked(uids.clone(), cursor(before)).await, [wanted]);
        }
    }

    #[tokio::test]
    async fn a_page_names_the_state_of_its_folder() {
        let mut open = opened(mailbox(vec![5, 6])).await;
        let page = open.page(&inbox(), None, Detail::Whole).await.unwrap();
        let state = (page.uid_validity, page.highest_mod_seq, page.total);
        assert_eq!(state, (9, Some(77), 2));
        let former = Some(Cursor {
            uid_validity: 8,
            uid: 6,
        });
        let changed = open.page(&inbox(), former, Detail::Whole).await;
        assert_eq!(changed, Err(Refusal::FolderChanged));
        let again = open.page(&inbox(), None, Detail::Whole).await.unwrap();
        assert_eq!(again.letters.len(), 2);
    }

    #[tokio::test]
    async fn a_folder_stays_open_and_what_happens_in_it_is_followed() {
        let uids = Arc::new(Mutex::new(vec![5, 6, 7]));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (kept, log) = (uids.clone(), asked.clone());
        let mut open = opened(move |command| {
            log.lock().unwrap().push(command.to_owned());
            let news = match command {
                "STATUS \"INBOX\" (UIDVALIDITY HIGHESTMODSEQ)" => {
                    match kept.lock().unwrap().contains(&5) {
                        true => "* STATUS INBOX (UIDVALIDITY 9 HIGHESTMODSEQ 77)\r\n",
                        false => "* STATUS INBOX (UIDVALIDITY 9 HIGHESTMODSEQ 90)\r\n",
                    }
                }
                "NOOP" if kept.lock().unwrap().contains(&5) => {
                    *kept.lock().unwrap() = vec![7, 8, 9];
                    "* 1 EXPUNGE\r\n* VANISHED 6\r\n* VANISHED (EARLIER) 1:4\r\n"
                }
                _ => return mailbox(kept.lock().unwrap().clone())(command),
            };
            format!("{news}TAG OK done\r\n")
        })
        .await;
        let first = open.page(&inbox(), None, Detail::Whole).await.unwrap();
        assert_eq!((first.total, first.highest_mod_seq), (3, Some(77)));
        let second = open.page(&inbox(), None, Detail::Whole).await.unwrap();
        assert_eq!((second.total, second.highest_mod_seq), (1, Some(90)));
        let uids: Vec<_> = second.letters.iter().map(|letter| letter.uid).collect();
        assert_eq!(uids, [7]);
        let other = FolderName::parse("Sent").unwrap();
        open.page(&other, None, Detail::Whole).await.unwrap();
        open.page(&inbox(), None, Detail::Whole).await.unwrap();
        let asked = asked.lock().unwrap();
        let verbs: Vec<_> = asked
            .iter()
            .filter_map(|one| one.split(' ').next())
            .collect();
        assert_eq!(
            verbs,
            [
                "EXAMINE", "FETCH", "STATUS", "NOOP", "STATUS", "NOOP", "FETCH", "EXAMINE",
                "FETCH", "EXAMINE", "FETCH"
            ]
        );
    }

    #[tokio::test]
    async fn a_refusal_is_told_by_its_code_and_nothing_else_of_it_is_kept() {
        for (answer, refusal) in [
            ("TAG NO [NONEXISTENT] No such: Secret", Refusal::NoFolder),
            ("TAG NO [CANNOT] Invalid name: Secret", Refusal::NoFolder),
            ("TAG NO [TRYCREATE] No such: Secret", Refusal::NoFolder),
            (
                "TAG NO [SERVERBUG] Secret",
                Refusal::unavailable("refused with [SERVERBUG]"),
            ),
            (
                "TAG NO Secret",
                Refusal::unavailable("refused without a reason"),
            ),
            (
                "TAG BAD Secret",
                Refusal::unavailable("the command was not understood"),
            ),
            ("* 1 FETCH ((Secret", Refusal::Unreadable),
        ] {
            let mut open = opened(move |_| format!("{answer}\r\n")).await;
            let page = open.page(&inbox(), None, Detail::Whole).await;
            assert_eq!(page, Err(refusal), "{answer}");
        }
    }

    #[tokio::test]
    async fn a_bounded_page_keeps_every_letter_whatever_is_known_of_it() {
        let mut open = opened(|command| {
            let field = |number: u32, name: &str, text: &str| {
                let length = text.len();
                format!(
                    "* {number} FETCH (BODY[HEADER.FIELDS ({name})]<0> {{{length}}}\r\n{text})\r\n"
                )
            };
            let answer = match command {
                "EXAMINE \"INBOX\"" => "* 52 EXISTS\r\n* OK [UIDVALIDITY 9] valid\r\n".to_owned(),
                "FETCH 3:52 (UID FLAGS INTERNALDATE RFC822.SIZE)" => {
                    "* 3 FETCH (UID 30 RFC822.SIZE 10)\r\n* 4 FETCH (FLAGS (\\Seen))\r\n\
                     * 4 FETCH (UID 40 RFC822.SIZE 20)\r\n* 5 FETCH (FLAGS (\\Seen))\r\n"
                        .to_owned()
                }
                "FETCH 3:52 (UID BODY.PEEK[HEADER.FIELDS (FROM)]<0.8192>)" => {
                    field(4, "FROM", "From: Anna <anna@example.org>\r\n\r\n")
                }
                "FETCH 3:52 (UID BODY.PEEK[HEADER.FIELDS (TO)]<0.8192>)" => {
                    field(4, "TO", "To: boris@example.org\r\n\r\n")
                }
                "FETCH 3:52 (UID BODY.PEEK[HEADER.FIELDS (SUBJECT)]<0.8192>)" => {
                    field(4, "SUBJECT", "Subject: Hi\r\n\r\n")
                        + "* 3 FETCH (UID 30 BODY[HEADER.FIELDS (SUBJECT)]<0> NIL)\r\n"
                }
                other => panic!("{other}"),
            };
            answer + "TAG OK done\r\n"
        })
        .await;
        let page = open.page(&inbox(), None, Detail::Bounded).await.unwrap();
        assert_eq!(page.next, cursor(30));
        let person = |name: &str, address: &str| Person {
            name: name.to_owned(),
            address: address.to_owned(),
        };
        let known = Letter {
            uid: 40,
            flags: vec![Flag::Seen],
            from: Some(person("Anna", "anna@example.org")),
            to: vec![person("", "boris@example.org")],
            subject: "Hi".to_owned(),
            size: 20,
            ..Letter::default()
        };
        let unknown = Letter {
            uid: 30,
            size: 10,
            ..Letter::default()
        };
        assert_eq!(page.letters, [known, unknown]);
    }

    #[tokio::test]
    async fn a_letter_that_cannot_be_read_hides_neither_itself_nor_the_others() {
        let damaged = |command: &str| {
            let about = "(UID FLAGS INTERNALDATE RFC822.SIZE";
            let (is_named, answer) = match command {
                "EXAMINE \"INBOX\"" => {
                    return "* 3 EXISTS\r\n* OK [UIDVALIDITY 9] valid\r\nTAG OK done\r\n"
                        .to_owned();
                }
                "FETCH 1,3 (UID BODY.PEEK[HEADER.FIELDS (FROM)]<0.8192>)"
                | "FETCH 1,3 (UID BODY.PEEK[HEADER.FIELDS (TO)]<0.8192>)" => {
                    return "TAG OK done\r\n".to_owned();
                }
                "FETCH 1,3 (UID BODY.PEEK[HEADER.FIELDS (SUBJECT)]<0.8192>)" => {
                    return "* 1 FETCH (UID 1 BODY[HEADER.FIELDS (SUBJECT)]<0> \"Subject: Hi\")\r\n\
                            TAG OK done\r\n"
                        .to_owned();
                }
                other => (
                    other.starts_with(&format!("FETCH 1:3 {about}")),
                    "* 1 FETCH (UID 1 RFC822.SIZE 10)\r\n* 2 FETCH (UID 2 FLAGS (\\Seen))\r\n\
                     * 3 FETCH (UID 3 RFC822.SIZE 30)\r\nTAG NO [SERVERBUG] Internal error\r\n",
                ),
            };
            assert!(is_named, "{command}");
            answer.to_owned()
        };
        let mut open = opened(damaged).await;
        let whole = open.page(&inbox(), None, Detail::Whole).await;
        assert_eq!(whole, Err(Refusal::Unreadable));
        let mut open = opened(damaged).await;
        let page = open.page(&inbox(), None, Detail::Bounded).await.unwrap();
        let shown: Vec<_> = page
            .letters
            .iter()
            .map(|one| (one.uid, one.subject.as_str()))
            .collect();
        assert_eq!(shown, [(3, ""), (2, ""), (1, "Hi")]);
        assert_eq!(page.letters[1].flags, [Flag::Seen]);
    }

    #[tokio::test]
    async fn an_answer_without_an_end_is_not_read_forever() {
        let line = format!("* OK {}\r\n", "a".repeat(1000));
        let flood = line.repeat(ANSWER_MAX / line.len() + 100) + "TAG OK done\r\n";
        assert!(flood.len() < LIST_MAX);
        let mut open = opened(move |_| flood.clone()).await;
        for command in [LIST, "STATUS INBOX (MESSAGES)", "NOOP"] {
            assert_eq!(open.ask(command, |_, _| {}).await, Ok(()));
        }
        let outcome = open.ask("UNSELECT", |_, _| {}).await;
        assert_eq!(outcome, Err(Refusal::Unreadable));
    }

    #[tokio::test]
    async fn the_starts_of_texts_are_asked_for_by_their_place_in_the_letter() {
        let mut open = opened(|command| {
            let texts = match command {
                "UID FETCH 5,7 (UID BODY.PEEK[1]<0.1024>)" => {
                    "* 2 FETCH (UID 7 BODY[1]<0> {5}\r\nseven)\r\n\
                     * 9 FETCH (FLAGS (\\Seen))\r\n\
                     * 1 FETCH (UID 5 BODY[1]<0> \"a \\\"b\\\"\")\r\n"
                }
                "UID FETCH 6 (UID BODY.PEEK[1.2]<0.1024>)" => {
                    "* 3 FETCH (UID 6 BODY[1.2]<0> NIL)\r\n"
                }
                other => panic!("{other}"),
            };
            format!("{texts}TAG OK done\r\n")
        })
        .await;
        let mut letters = Vec::new();
        for (uid, path) in [(5, Some("1")), (6, Some("1.2")), (7, Some("1")), (8, None)] {
            letters.push(Letter {
                uid,
                text: path.map(|path| TextPart {
                    path: path.to_owned(),
                    encoding: Encoding::None,
                    charset: String::new(),
                    is_html: false,
                }),
                ..Letter::default()
            });
        }
        open.text_start(&mut letters).await.unwrap();
        let starts: Vec<_> = letters.iter().map(|one| one.start.as_str()).collect();
        assert_eq!(starts, ["a \"b\"", "", "seven", ""]);
    }

    fn which(uid_validity: u32) -> Which {
        Which {
            folder: inbox(),
            uid_validity,
            uid: 7,
        }
    }

    #[tokio::test]
    async fn an_open_letter_is_asked_for_once_and_is_not_marked() {
        let mut open = opened(|command| {
            if command.starts_with("EXAMINE") {
                return "* 1 EXISTS\r\n* OK [UIDVALIDITY 9] valid\r\nTAG OK done\r\n".to_owned();
            }
            assert!(command.starts_with(
                "UID FETCH 7 (UID RFC822.SIZE BODYSTRUCTURE BODY.PEEK[HEADER.FIELDS (FROM)]<0.32768> "
            ));
            assert_eq!(command.matches("BODY.PEEK[").count(), 6, "{command}");
            "* 2 FETCH (UID 8 RFC822.SIZE 1)\r\n\
             * 1 FETCH (UID 7 RFC822.SIZE 10 \
             BODYSTRUCTURE (\"text\" \"html\" NIL NIL NIL \"7bit\" 5 1) \
             BODY[HEADER.FIELDS (SUBJECT)]<0> {15}\r\nSubject: Hi\r\n\r\n)\r\nTAG OK done\r\n"
                .to_owned()
        })
        .await;
        let letter = open.letter(&which(9), Detail::Whole).await.unwrap();
        assert_eq!((letter.uid, letter.size), (7, 10));
        assert_eq!(letter.subject, "Hi");
        assert!(letter.text.unwrap().is_html);
    }

    #[tokio::test]
    async fn a_letter_that_is_gone_or_of_another_folder_is_told_apart() {
        let mut open = opened(|command| match command.split(' ').next() {
            Some("EXAMINE") => {
                "* 1 EXISTS\r\n* OK [UIDVALIDITY 9] valid\r\nTAG OK done\r\n".to_owned()
            }
            Some("STATUS") => "* STATUS \"INBOX\" (UIDVALIDITY 9)\r\nTAG OK done\r\n".to_owned(),
            _ => "TAG OK done\r\n".to_owned(),
        })
        .await;
        let other = open.letter(&which(8), Detail::Whole).await;
        assert_eq!(other, Err(Refusal::FolderChanged));
        assert_eq!(
            open.piece(&which(8), "1", 0).await,
            Err(Refusal::FolderChanged)
        );
        let gone = open.letter(&which(9), Detail::Whole).await;
        assert_eq!(gone, Err(Refusal::NoLetter));
        assert_eq!(open.piece(&which(9), "1", 0).await, Err(Refusal::NoLetter));
    }

    #[tokio::test]
    async fn a_part_is_read_by_pieces() {
        let mut open = opened(|command| {
            let data = match command {
                "UID FETCH 7 (UID BODY.PEEK[1.2]<0.262144>)" => "{3}\r\na\\b",
                "UID FETCH 7 (UID BODY.PEEK[]<262144.262144>)" => "\"a\\\\b\"",
                "UID FETCH 7 (UID BODY.PEEK[1.2]<524288.262144>)" => "\"\"",
                "UID FETCH 7 (UID BODY.PEEK[2]<262144.262144>)"
                | "UID FETCH 7 (UID BODY.PEEK[2]<0.262144>)" => "NIL",
                _ if command.starts_with("UID FETCH") => panic!("{command}"),
                _ if command.starts_with("STATUS") => {
                    return "* STATUS \"INBOX\" (UIDVALIDITY 9)\r\nTAG OK done\r\n".to_owned();
                }
                _ => {
                    return "* 1 EXISTS\r\n* OK [UIDVALIDITY 9] valid\r\nTAG OK done\r\n"
                        .to_owned();
                }
            };
            format!("* 1 FETCH (UID 7 BODY[1]<0> {data})\r\nTAG OK done\r\n")
        })
        .await;
        let piece = PIECE as u32;
        for (path, from, wanted) in [
            ("1.2", 0, &b"a\\b"[..]),
            ("", piece, b"a\\b"),
            ("1.2", 2 * piece, b""),
            ("2", 0, b""),
        ] {
            assert_eq!(open.piece(&which(9), path, from).await.unwrap(), wanted);
        }
        let lost = open.piece(&which(9), "2", piece).await;
        assert_eq!(lost, Err(Refusal::NoLetter));
    }

    #[tokio::test]
    async fn a_part_of_a_letter_that_goes_while_it_is_read_is_not_an_empty_part() {
        for data in ["NIL", "{3}\r\nabc"] {
            let mut open = opened(move |command| match command.starts_with("UID FETCH") {
                true => format!(
                    "* 1 FETCH (UID 7 BODY[2]<0> {data})\r\n\
                     TAG NO [EXPUNGEISSUED] Some messages are gone.\r\n"
                ),
                false => "* 1 EXISTS\r\n* OK [UIDVALIDITY 9] valid\r\nTAG OK done\r\n".to_owned(),
            })
            .await;
            let gone = open.piece(&which(9), "2", 0).await;
            assert_eq!(gone, Err(Refusal::NoLetter), "{data}");
        }
    }
}
