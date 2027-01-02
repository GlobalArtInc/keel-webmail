use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::FutureExt;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::address::{Address, Recipient};
use crate::letter::Composed;
use crate::secret::Secret;

const CONNECT_WITHIN: Duration = Duration::from_secs(5);
const ANSWER_WITHIN: Duration = Duration::from_secs(30);
const WRITE_WITHIN: Duration = Duration::from_mins(1);
const VERDICT_WITHIN: Duration = Duration::from_mins(2);
const LEAVE_WITHIN: Duration = Duration::from_secs(2);
const LINE_MAX: u64 = 2048;
const LINES_MAX: usize = 100;
const REFUSED_MAX: usize = 10;
const NOT_ALLOWED: &str = "5.7.1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Failed {
    Away,
    Denied,
    Later,
    Letter,
    TooLarge,
    Recipients(Vec<String>),
    Internal,
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Greeting,
    Hello,
    SignIn,
    From,
    To,
    Data,
    Verdict,
}

impl Step {
    fn failed(self, code: u16) -> Failed {
        match (self, code) {
            (Self::Verdict, 400..=499) => Failed::Later,
            (_, 421) => Failed::Away,
            (_, 400..=499) => Failed::Later,
            (Self::SignIn, 535) => Failed::Denied,
            (Self::Greeting | Self::Hello | Self::SignIn, _) => Failed::Away,
            (_, 552) => Failed::TooLarge,
            (_, 500..=599) => Failed::Letter,
            (Self::Verdict, _) => Failed::Lost,
            _ => Failed::Away,
        }
    }
}

pub(crate) struct Envelope<'a> {
    pub(crate) from: &'a Address,
    pub(crate) password: &'a Secret,
    pub(crate) to: Vec<&'a Recipient>,
}

pub(crate) async fn submit(
    socket: &Path,
    envelope: &Envelope<'_>,
    letter: &Composed,
    noted: impl Future<Output = io::Result<()>>,
) -> Result<(), Failed> {
    let mailbox = envelope.from;
    let stream = match timeout(CONNECT_WITHIN, UnixStream::connect(socket)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => return Err(broken(mailbox, Step::Greeting, &error)),
        Err(_) => return Err(late(mailbox, Step::Greeting)),
    };
    let (read, write) = stream.into_split();
    let mut talk = Talk {
        read: BufReader::new(read),
        write,
        mailbox,
        is_in_letter: false,
    };
    let outcome = talk.carry(envelope, letter, noted).await;
    if !talk.is_in_letter {
        talk.leave().await;
    }
    outcome
}

fn broken(mailbox: &Address, step: Step, error: &io::Error) -> Failed {
    let reason = error.kind();
    tracing::warn!(%mailbox, ?step, %reason, "the conversation about a letter broke");
    Failed::Away
}

fn late(mailbox: &Address, step: Step) -> Failed {
    tracing::warn!(%mailbox, ?step, "the mail server did not answer about a letter in time");
    Failed::Away
}

struct Answer {
    code: u16,
    texts: Vec<String>,
}

impl Answer {
    fn is_good(&self) -> bool {
        (200..=299).contains(&self.code)
    }

    fn status(&self) -> Option<&str> {
        let word = self.texts.first()?.split(' ').next()?;
        let mut numbers = word.split('.');
        let is_status = numbers
            .by_ref()
            .take(3)
            .filter(|one| is_number(one))
            .count()
            == 3;
        (is_status && numbers.next().is_none()).then_some(word)
    }

    fn offers(&self, name: &str) -> bool {
        let mut words = self.texts.iter().filter_map(|text| text.split(' ').next());
        words.any(|word| word.eq_ignore_ascii_case(name))
    }
}

fn is_number(text: &str) -> bool {
    (1..=3).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn line_of(line: &[u8]) -> Option<(u16, bool, String)> {
    let line = line.strip_suffix(b"\n")?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let (code, rest) = line.split_at_checked(3)?;
    let code = std::str::from_utf8(code)
        .ok()
        .filter(|code| is_number(code));
    let code = code?.parse().ok()?;
    let is_last = match rest.first() {
        None | Some(b' ') => true,
        Some(b'-') => false,
        Some(_) => return None,
    };
    let text = rest.get(1..).unwrap_or_default();
    Some((code, is_last, String::from_utf8_lossy(text).into_owned()))
}

struct Talk<'a> {
    read: BufReader<OwnedReadHalf>,
    write: OwnedWriteHalf,
    mailbox: &'a Address,
    is_in_letter: bool,
}

impl Talk<'_> {
    async fn carry(
        &mut self,
        envelope: &Envelope<'_>,
        letter: &Composed,
        noted: impl Future<Output = io::Result<()>>,
    ) -> Result<(), Failed> {
        self.ask(Step::Greeting, b"").await?;
        let hello = self.ask(Step::Hello, b"EHLO localhost\r\n").await?;
        self.ask(Step::SignIn, &sign_in(envelope)).await?;
        let size = match hello.offers("SIZE") {
            true => format!(" SIZE={}", letter.length()),
            false => String::new(),
        };
        let from = format!("MAIL FROM:<{}>{size}\r\n", envelope.from.as_str());
        self.ask(Step::From, from.as_bytes()).await?;
        self.name(&envelope.to).await?;
        self.ask(Step::Data, b"DATA\r\n").await?;
        self.is_in_letter = true;
        self.hand_over(letter, noted).await
    }

    async fn name(&mut self, recipients: &[&Recipient]) -> Result<(), Failed> {
        let mut refused = Vec::new();
        let mut later = 0;
        for one in recipients {
            let to = format!("RCPT TO:<{}>\r\n", one.address());
            let answer = self.say(Step::To, to.as_bytes()).await?;
            if answer.is_good() {
                continue;
            }
            match self.refused(Step::To, &answer) {
                Failed::Later => later += 1,
                Failed::Letter | Failed::TooLarge if answer.status() != Some(NOT_ALLOWED) => {
                    refused.push(one.given.clone());
                }
                failed => return Err(failed),
            }
            if refused.len() + later == REFUSED_MAX {
                break;
            }
        }
        match (refused.is_empty(), later) {
            (true, 0) => Ok(()),
            (true, _) => Err(Failed::Later),
            (false, _) => Err(Failed::Recipients(refused)),
        }
    }

    async fn hand_over(
        &mut self,
        letter: &Composed,
        noted: impl Future<Output = io::Result<()>>,
    ) -> Result<(), Failed> {
        let mut body = Body::default();
        let mut at = 0;
        while at < letter.length() {
            let piece = letter.piece(at).await.map_err(|error| {
                tracing::error!(%error, "a letter could not be read back");
                Failed::Internal
            })?;
            at += piece.len() as u64;
            match timeout(WRITE_WITHIN, self.write.write_all(&body.sent(&piece))).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return Err(broken(self.mailbox, Step::Data, &error)),
                Err(_) => return Err(late(self.mailbox, Step::Data)),
            }
        }
        self.still_listens().await?;
        noted.await.map_err(|error| {
            tracing::error!(%error, "a letter could not be noted, so it was not sent");
            Failed::Internal
        })?;
        let verdict = async {
            self.write.write_all(body.end()).await?;
            self.answer().await
        };
        let answer = match timeout(VERDICT_WITHIN, verdict).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(error)) => {
                broken(self.mailbox, Step::Verdict, &error);
                return Err(Failed::Lost);
            }
            Err(_) => {
                late(self.mailbox, Step::Verdict);
                return Err(Failed::Lost);
            }
        };
        self.is_in_letter = false;
        match answer.code {
            200..=299 => Ok(()),
            _ => Err(self.refused(Step::Verdict, &answer)),
        }
    }

    async fn still_listens(&mut self) -> Result<(), Failed> {
        let early = self.read.fill_buf().now_or_never();
        match early.map(|early| early.map(<[u8]>::is_empty)) {
            None => Ok(()),
            Some(Ok(false)) => {
                let answer = self.say(Step::Data, b"").await?;
                Err(self.refused(Step::Data, &answer))
            }
            Some(Ok(true)) => {
                let error = ErrorKind::UnexpectedEof.into();
                Err(broken(self.mailbox, Step::Data, &error))
            }
            Some(Err(error)) => Err(broken(self.mailbox, Step::Data, &error)),
        }
    }

    async fn ask(&mut self, step: Step, command: &[u8]) -> Result<Answer, Failed> {
        let answer = self.say(step, command).await?;
        let is_awaited = match step {
            Step::Data => answer.code == 354,
            _ => answer.is_good(),
        };
        match is_awaited {
            true => Ok(answer),
            false => Err(self.refused(step, &answer)),
        }
    }

    async fn say(&mut self, step: Step, command: &[u8]) -> Result<Answer, Failed> {
        let said = async {
            self.write.write_all(command).await?;
            self.answer().await
        };
        match timeout(ANSWER_WITHIN, said).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(error)) => Err(broken(self.mailbox, step, &error)),
            Err(_) => Err(late(self.mailbox, step)),
        }
    }

    async fn answer(&mut self) -> io::Result<Answer> {
        let mut texts = Vec::new();
        while texts.len() < LINES_MAX {
            let mut line = Vec::new();
            let mut limited = (&mut self.read).take(LINE_MAX);
            if limited.read_until(b'\n', &mut line).await? == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            let (code, is_last, text) = line_of(&line).ok_or(ErrorKind::InvalidData)?;
            texts.push(text);
            if is_last {
                return Ok(Answer { code, texts });
            }
        }
        Err(ErrorKind::InvalidData.into())
    }

    fn refused(&self, step: Step, answer: &Answer) -> Failed {
        let (code, status) = (answer.code, answer.status());
        let mailbox = self.mailbox;
        tracing::warn!(%mailbox, ?step, code, status, "the mail server refused a letter");
        step.failed(code)
    }

    async fn leave(&mut self) {
        let left = async {
            self.write.write_all(b"QUIT\r\n").await?;
            self.answer().await
        };
        match timeout(LEAVE_WITHIN, left).await {
            Ok(Ok(_)) => {}
            _ => tracing::debug!("the mail server did not answer the end of a conversation"),
        }
    }
}

fn sign_in(envelope: &Envelope<'_>) -> Zeroizing<Vec<u8>> {
    let (name, password) = (envelope.from.as_str(), envelope.password.reveal());
    let mut plain = Zeroizing::new(Vec::with_capacity(name.len() + password.len() + 2));
    for piece in ["\0", name, "\0", password] {
        plain.extend_from_slice(piece.as_bytes());
    }
    let encoded = Zeroizing::new(STANDARD.encode(&*plain));
    let mut command = Zeroizing::new(Vec::with_capacity(encoded.len() + 13));
    for piece in ["AUTH PLAIN ", encoded.as_str(), "\r\n"] {
        command.extend_from_slice(piece.as_bytes());
    }
    command
}

struct Body {
    tail: [u8; 2],
}

impl Default for Body {
    fn default() -> Self {
        Self { tail: *b"\r\n" }
    }
}

impl Body {
    // https://www.rfc-editor.org/rfc/rfc5321#section-4.5.2
    fn sent(&mut self, piece: &[u8]) -> Vec<u8> {
        let mut sent = Vec::with_capacity(piece.len() + piece.len() / 64 + 1);
        for byte in piece {
            if *byte == b'.' && self.tail[1] == b'\n' {
                sent.push(b'.');
            }
            sent.push(*byte);
            self.tail = [self.tail[1], *byte];
        }
        sent
    }

    fn end(&self) -> &'static [u8] {
        match &self.tail {
            b"\r\n" => b".\r\n",
            _ => b"\r\n.\r\n",
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use tokio::net::UnixListener;

    use super::*;

    type Script = Box<dyn Fn(&str) -> Option<&'static str> + Send>;

    pub(crate) struct Smtp {
        pub(crate) socket: PathBuf,
        pub(crate) script: Mutex<Script>,
        pub(crate) commands: Mutex<Vec<String>>,
        pub(crate) letters: Mutex<Vec<String>>,
        pub(crate) hold: tokio::sync::Mutex<()>,
    }

    pub(crate) fn usual(command: &str) -> Option<&'static str> {
        Some(match command.split([' ', ':']).next() {
            Some("") => "220 ready",
            Some("EHLO") => "250-here\r\n250-SIZE 50000000\r\n250 AUTH PLAIN",
            Some("AUTH") => "235 2.7.0 in",
            Some("DATA") => "354 go on",
            Some("QUIT") => "221 2.0.0 bye",
            _ => "250 2.0.0 ok",
        })
    }

    impl Smtp {
        pub(crate) fn start(home: &Path) -> Arc<Self> {
            let socket = home.join("submit.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let smtp = Arc::new(Self {
                socket,
                script: Mutex::new(Box::new(usual)),
                commands: Mutex::default(),
                letters: Mutex::default(),
                hold: tokio::sync::Mutex::default(),
            });
            let server = smtp.clone();
            tokio::spawn(async move {
                loop {
                    let (stream, _) = listener.accept().await.unwrap();
                    let server = server.clone();
                    tokio::spawn(async move { server.talk(stream).await });
                }
            });
            smtp
        }

        pub(crate) fn answer(
            &self,
            script: impl Fn(&str) -> Option<&'static str> + Send + 'static,
        ) {
            *self.script.lock().unwrap() = Box::new(script);
        }

        fn says(&self, command: &str) -> Option<&'static str> {
            let script = self.script.lock().unwrap();
            (*script)(command)
        }

        async fn talk(&self, stream: UnixStream) -> Option<()> {
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read);
            let mut command = String::new();
            loop {
                let answer = self.says(&command)?;
                let sent = write.write_all(format!("{answer}\r\n").as_bytes()).await;
                sent.ok()?;
                let mut line = String::new();
                if answer.starts_with("354") {
                    let mut letter = String::new();
                    while line != ".\r\n" {
                        letter.push_str(&line);
                        line.clear();
                        if lines.read_line(&mut line).await.ok()? == 0 {
                            return None;
                        }
                    }
                    self.letters.lock().unwrap().push(letter);
                    drop(self.hold.lock().await);
                    command = ".".to_owned();
                    continue;
                }
                if lines.read_line(&mut line).await.ok()? == 0 {
                    return None;
                }
                command = line.trim_end().to_owned();
                self.commands.lock().unwrap().push(command.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::ready;

    use super::testing::{Smtp, usual};
    use super::*;
    use crate::letter::PIECE;
    use crate::letter::testing::{composed, person};

    async fn sent(smtp: &Smtp, to: &[&str], letter: &[u8]) -> Result<(), Failed> {
        let to: Vec<_> = to.iter().map(|one| person("", one)).collect();
        let envelope = Envelope {
            from: &Address::parse("anna@example.org").unwrap(),
            password: &Secret::new("pass word".to_owned()),
            to: to.iter().collect(),
        };
        submit(&smtp.socket, &envelope, &composed(letter), ready(Ok(()))).await
    }

    const THREE: [&str; 3] = ["boris@example.org", "Clara@example.org", "dora@example.org"];

    #[tokio::test]
    async fn a_conversation_names_everyone_once_and_ends_with_a_goodbye() {
        let home = tempfile::tempdir().unwrap();
        let smtp = Smtp::start(home.path());
        assert_eq!(sent(&smtp, &THREE, b"a\r\n").await, Ok(()));
        let commands = smtp.commands.lock().unwrap().clone();
        let auth = format!(
            "AUTH PLAIN {}",
            STANDARD.encode("\0anna@example.org\0pass word")
        );
        let wanted = [
            "EHLO localhost",
            &auth,
            "MAIL FROM:<anna@example.org> SIZE=3",
            "RCPT TO:<boris@example.org>",
            "RCPT TO:<Clara@example.org>",
            "RCPT TO:<dora@example.org>",
            "DATA",
            "QUIT",
        ];
        assert_eq!(commands, wanted);
    }

    #[tokio::test]
    async fn a_dot_at_the_start_of_a_line_is_doubled_across_pieces() {
        let home = tempfile::tempdir().unwrap();
        let smtp = Smtp::start(home.path());
        for before in [PIECE - 2, PIECE - 1, PIECE] {
            let start = "a".repeat(before);
            let letter = format!("{start}\r\n.b.\r\n..");
            assert_eq!(sent(&smtp, &THREE, letter.as_bytes()).await, Ok(()));
            let heard = smtp.letters.lock().unwrap().pop().unwrap();
            assert!(heard == format!("{start}\r\n..b.\r\n...\r\n"), "{before}");
        }
    }

    #[tokio::test]
    async fn a_letter_goes_to_everyone_or_to_nobody() {
        let home = tempfile::tempdir().unwrap();
        let smtp = Smtp::start(home.path());
        let clara = || Failed::Recipients(vec!["Clara@example.org".to_owned()]);
        for (to_clara, to_dora, failed) in [
            ("550 5.1.1 nobody", "250 2.1.5 ok", clara()),
            ("550 5.1.1 nobody", "450 4.2.0 wait", clara()),
            ("450 4.2.0 wait", "250 2.1.5 ok", Failed::Later),
            ("553 5.7.1 not yours", "250 2.1.5 ok", Failed::Letter),
            ("421 4.3.2 closing", "250 2.1.5 ok", Failed::Away),
        ] {
            smtp.answer(move |command| match command {
                "RCPT TO:<Clara@example.org>" => Some(to_clara),
                "RCPT TO:<dora@example.org>" => Some(to_dora),
                _ => usual(command),
            });
            smtp.commands.lock().unwrap().clear();
            assert_eq!(sent(&smtp, &THREE, b"a\r\n").await, Err(failed));
            let commands = smtp.commands.lock().unwrap().clone();
            assert!(!commands.contains(&"DATA".to_owned()));
            assert_eq!(commands.last().unwrap(), "QUIT");
        }
        assert!(smtp.letters.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn after_ten_refusals_nobody_else_is_named() {
        let home = tempfile::tempdir().unwrap();
        let smtp = Smtp::start(home.path());
        smtp.answer(|command| match command.starts_with("RCPT") {
            true => Some("550 5.1.1 nobody"),
            false => usual(command),
        });
        let all: Vec<_> = (0..20).map(|one| format!("a{one}@example.org")).collect();
        let all: Vec<_> = all.iter().map(String::as_str).collect();
        let refused = all[..10].iter().map(|one| (*one).to_owned()).collect();
        let outcome = sent(&smtp, &all, b"a\r\n").await;
        assert_eq!(outcome, Err(Failed::Recipients(refused)));
    }

    #[tokio::test]
    async fn every_refusal_says_what_became_of_the_letter() {
        let home = tempfile::tempdir().unwrap();
        let smtp = Smtp::start(home.path());
        for (step, answer, failed) in [
            ("", Some("554 5.3.2 no"), Failed::Away),
            ("", None, Failed::Away),
            ("EHLO", Some("no SMTP"), Failed::Away),
            ("AUTH", Some("535 5.7.8 wrong"), Failed::Denied),
            ("AUTH", Some("454 4.7.0 later"), Failed::Later),
            ("AUTH", Some("503 5.5.1 no such"), Failed::Away),
            ("MAIL", Some("552 5.3.4 too large"), Failed::TooLarge),
            ("MAIL", Some("550 5.7.1 no"), Failed::Letter),
            ("MAIL", Some("451 4.7.1 too many"), Failed::Later),
            ("DATA", Some("421 4.3.2 closing"), Failed::Away),
            ("DATA", None, Failed::Away),
            (".", Some("451 4.3.0 later"), Failed::Later),
            (".", Some("421 4.3.0 later"), Failed::Later),
            (".", Some("552 5.3.4 too large"), Failed::TooLarge),
            (".", Some("554 5.7.1 no"), Failed::Letter),
            (".", Some("what"), Failed::Lost),
            (".", None, Failed::Lost),
        ] {
            smtp.answer(
                move |command| match command.split([' ', ':']).next() == Some(step) {
                    true => answer,
                    false => usual(command),
                },
            );
            let outcome = sent(&smtp, &THREE, b"a\r\n").await;
            assert_eq!(outcome, Err(failed), "{step:?} {answer:?}");
        }
    }

    #[tokio::test]
    async fn a_letter_that_cannot_be_noted_is_not_ended() {
        let home = tempfile::tempdir().unwrap();
        let smtp = Smtp::start(home.path());
        let to = person("", "boris@example.org");
        let envelope = Envelope {
            from: &Address::parse("anna@example.org").unwrap(),
            password: &Secret::new("x".to_owned()),
            to: vec![&to],
        };
        let noted = ready(Err(io::Error::other("full")));
        let outcome = submit(&smtp.socket, &envelope, &composed(b"a\r\n"), noted).await;
        assert_eq!(outcome, Err(Failed::Internal));
        let commands = smtp.commands.lock().unwrap().clone();
        assert_eq!(commands.last().unwrap(), "DATA");
        assert!(smtp.letters.lock().unwrap().is_empty());
    }
}
