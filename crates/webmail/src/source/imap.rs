use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_imap::error::Error;
use async_imap::imap_proto::{Response, Status};
use async_imap::{Client, Session};
use async_trait::async_trait;
use tokio::net::UnixStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;

use super::{Mailbox, Purpose, Refusal, Source};
use crate::address::Address;
use crate::secret::Secret;

const PLACE_WITHIN: Duration = Duration::from_secs(5);
const SIGN_IN_WITHIN: Duration = Duration::from_secs(15);
const SIGN_OUT_WITHIN: Duration = Duration::from_secs(3);
const SIGN_IN_SHARE: usize = 4;

pub(crate) struct Imap {
    socket: PathBuf,
    sign_ins: Arc<Semaphore>,
    sessions: Arc<Semaphore>,
}

struct Open {
    session: Session<UnixStream>,
    _place: OwnedSemaphorePermit,
}

impl Imap {
    pub(crate) fn new(socket: PathBuf, most: NonZeroUsize) -> Self {
        let sign_ins = (most.get() / SIGN_IN_SHARE).max(1);
        let sessions = (most.get() - sign_ins).max(1);
        Self {
            socket,
            sign_ins: Arc::new(Semaphore::new(sign_ins)),
            sessions: Arc::new(Semaphore::new(sessions)),
        }
    }

    async fn place(&self, purpose: Purpose) -> Result<OwnedSemaphorePermit, Refusal> {
        let places = match purpose {
            Purpose::SignIn => &self.sign_ins,
            Purpose::Session => &self.sessions,
        };
        timeout(PLACE_WITHIN, places.clone().acquire_owned())
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| Refusal::unavailable("no connection came free in time"))
    }

    async fn connect(
        &self,
        address: &Address,
        password: &Secret,
        place: OwnedSemaphorePermit,
    ) -> Result<Open, Refusal> {
        let stream = UnixStream::connect(&self.socket)
            .await
            .map_err(|error| Refusal::unavailable(format!("no connection: {}", error.kind())))?;
        let mut client = Client::new(stream);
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
        purpose: Purpose,
    ) -> Result<Box<dyn Mailbox>, Refusal> {
        let place = self.place(purpose).await?;
        match timeout(SIGN_IN_WITHIN, self.connect(address, password, place)).await {
            Ok(Ok(open)) => Ok(Box::new(open)),
            Ok(Err(refusal)) => Err(refusal),
            Err(_) => Err(Refusal::unavailable("no answer in time")),
        }
    }
}

#[async_trait]
impl Mailbox for Open {
    async fn sign_out(mut self: Box<Self>) {
        match timeout(SIGN_OUT_WITHIN, self.session.logout()).await {
            Ok(Ok(())) => {}
            _ => tracing::debug!("the mail server did not answer the sign-out"),
        }
    }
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
    let Some(rest) = words.strip_prefix('[') else {
        return Refusal::Denied;
    };
    let end = rest.find(|mark: char| !mark.is_ascii_alphanumeric() && mark != '-');
    match &rest[..end.unwrap_or(0)] {
        "AUTHENTICATIONFAILED" | "AUTHORIZATIONFAILED" | "EXPIRED" | "CONTACTADMIN" => {
            Refusal::Denied
        }
        code => Refusal::unavailable(format!("the sign-in was answered with [{code}]")),
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    use super::*;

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
        let imap = Imap::new(socket, NonZeroUsize::MIN);
        let address = Address::parse("anna@example.org").unwrap();
        let password = Secret::new("a \"b\" \\c".to_owned());
        let place = imap.place(Purpose::SignIn).await.unwrap();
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
        let imap = Imap::new(PathBuf::from("/nonexistent/imap.sock"), NonZeroUsize::MIN);
        let address = Address::parse("anna@example.org").unwrap();
        let password = Secret::new("x".to_owned());
        let refusal = imap.sign_in(&address, &password, Purpose::SignIn).await;
        assert!(matches!(refusal.err(), Some(Refusal::Unavailable(_))));
    }

    #[tokio::test(start_paused = true)]
    async fn sign_ins_cannot_take_the_places_of_sessions() {
        let most = NonZeroUsize::new(8).unwrap();
        let imap = Imap::new(PathBuf::from("/nonexistent/imap.sock"), most);
        let first = imap.place(Purpose::SignIn).await.unwrap();
        let _second = imap.place(Purpose::SignIn).await.unwrap();
        assert!(imap.place(Purpose::SignIn).await.is_err());
        let mut sessions = Vec::new();
        for _ in 0..6 {
            sessions.push(imap.place(Purpose::Session).await.unwrap());
        }
        assert!(imap.place(Purpose::Session).await.is_err());
        drop(first);
        assert!(imap.place(Purpose::SignIn).await.is_ok());
    }
}
