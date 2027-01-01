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

use super::{Mailbox, Refusal, Source};
use crate::address::Address;
use crate::secret::Secret;

const SIGN_IN_WITHIN: Duration = Duration::from_secs(20);
const SIGN_OUT_WITHIN: Duration = Duration::from_secs(3);
const CODE_MARK: &str = "info: Some(\"[";

pub(crate) struct Imap {
    socket: PathBuf,
    places: Arc<Semaphore>,
}

struct Open {
    session: Session<UnixStream>,
    _place: OwnedSemaphorePermit,
}

impl Imap {
    pub(crate) fn new(socket: PathBuf, most: NonZeroUsize) -> Self {
        Self {
            socket,
            places: Arc::new(Semaphore::new(most.get())),
        }
    }

    async fn connect(&self, address: &Address, password: &Secret) -> Result<Open, Refusal> {
        let place = self
            .places
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| unavailable("the connections are closed"))?;
        let stream = UnixStream::connect(&self.socket)
            .await
            .map_err(|error| unavailable(format!("no connection: {}", error.kind())))?;
        let mut client = Client::new(stream);
        let greeting = client
            .read_response()
            .await
            .map_err(|error| unavailable(format!("no greeting: {}", error.kind())))?;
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
            return Err(unavailable("the greeting is not OK"));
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
    ) -> Result<Box<dyn Mailbox>, Refusal> {
        match timeout(SIGN_IN_WITHIN, self.connect(address, password)).await {
            Ok(Ok(open)) => Ok(Box::new(open)),
            Ok(Err(refusal)) => Err(refusal),
            Err(_) => Err(unavailable("no answer in time")),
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

fn unavailable(reason: impl Into<String>) -> Refusal {
    Refusal::Unavailable(reason.into())
}

fn refusal(error: &Error) -> Refusal {
    match error {
        Error::No(text) => match code(text) {
            None
            | Some("AUTHENTICATIONFAILED" | "AUTHORIZATIONFAILED" | "EXPIRED" | "CONTACTADMIN") => {
                Refusal::Denied
            }
            Some(code) => unavailable(format!("the sign-in was answered with {code}")),
        },
        Error::Bad(_) => unavailable("the sign-in was not understood"),
        Error::Io(error) => unavailable(format!("the connection broke: {}", error.kind())),
        Error::ConnectionLost => unavailable("the connection was closed"),
        _ => unavailable("the sign-in was not answered in IMAP"),
    }
}

fn code(text: &str) -> Option<&str> {
    let (_, rest) = text.split_once(CODE_MARK)?;
    let end = rest.find(|mark: char| !mark.is_ascii_alphanumeric() && mark != '-')?;
    Some(&rest[..end])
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
        let outcome = imap.connect(&address, &password).await.map(drop);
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
        let refusal = imap.sign_in(&address, &Secret::new("x".to_owned())).await;
        assert!(matches!(refusal.err(), Some(Refusal::Unavailable(_))));
    }

    #[test]
    fn the_imap_library_cannot_log_what_it_sends() {
        assert!(log::STATIC_MAX_LEVEL < log::LevelFilter::Trace);
    }
}
