use std::convert::Infallible;

use async_imap::imap_proto::{MailboxDatum, Response, Status, StatusAttribute};

use super::meter::ANSWER_MAX;
use super::quote::{named, plain};
use super::{Open, Reply, arrived, refusal};
use crate::source::{FolderName, Refusal, Tell};

const NOTIFY: &str = "NOTIFY SET STATUS (personal (MessageNew MessageExpunge FlagChange))";

fn standing(line: &[u8], response: &Response<'_>) -> Option<(FolderName, Option<u64>)> {
    let Response::MailboxData(MailboxDatum::Status { mailbox, status }) = response else {
        return None;
    };
    let name = plain(line, mailbox.as_bytes());
    let name = str::from_utf8(&name).ok()?;
    let folder = named(name).or_else(|| FolderName::parse(name))?;
    let highest = status.iter().find_map(|attribute| match attribute {
        StatusAttribute::HighestModSeq(number) => Some(*number),
        _ => None,
    });
    Some((folder, highest))
}

impl Open {
    pub(super) async fn begin_watch(&mut self, standings: Tell<'_>) -> Result<(), Refusal> {
        self.examined = None;
        self.enable().await?;
        let reply = self.reply(NOTIFY, |line, response| {
            if let Some((folder, highest)) = standing(line, response) {
                standings(folder, highest);
            }
        });
        if !matches!(reply.await?, Reply::Done) {
            tracing::debug!("the mail server cannot watch every folder, only the inbox is watched");
            let inbox = FolderName::inbox();
            let (_, highest, _) = self.examine(&inbox).await?;
            standings(inbox, highest);
        }
        Ok(())
    }

    pub(super) async fn wait(&mut self, tell: Tell<'_>) -> Result<Infallible, Refusal> {
        self.session
            .run_command("IDLE")
            .await
            .map_err(|error| refusal(&error))?;
        let open = self.examined.as_ref().map(|one| one.folder.clone());
        loop {
            self.session.get_mut().refill(ANSWER_MAX);
            let answer = arrived(self.session.read_response().await)?;
            match answer.parsed() {
                Response::Done { .. } => {
                    return Err(Refusal::unavailable("the mail server stopped waiting"));
                }
                Response::Data {
                    status: Status::No | Status::Bad | Status::Bye,
                    ..
                } => return Err(Refusal::unavailable("news may have got lost")),
                Response::MailboxData(MailboxDatum::Exists(_))
                | Response::Expunge(_)
                | Response::Vanished { .. }
                | Response::Fetch(..) => {
                    if let Some(folder) = &open {
                        tell(folder.clone(), None);
                    }
                }
                response => {
                    if let Some((folder, highest)) = standing(answer.borrow_owner(), response) {
                        tell(folder, highest);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::opened;
    use super::*;
    use crate::source::Mailbox;

    async fn told(
        answer: impl Fn(&str) -> &'static str + Send + 'static,
    ) -> (Vec<String>, Vec<String>, Refusal) {
        let mut open = opened(move |command| answer(command).to_owned()).await;
        let line = |folder: FolderName, highest: Option<u64>| {
            format!("{} {}", folder.as_str(), highest.unwrap_or(0))
        };
        let (mut standings, mut news) = (Vec::new(), Vec::new());
        open.watch(&mut |folder, highest| standings.push(line(folder, highest)))
            .await
            .unwrap();
        let end = open
            .news(&mut |folder, highest| news.push(line(folder, highest)))
            .await;
        (standings, news, end)
    }

    #[tokio::test]
    async fn every_folder_is_watched_where_the_server_can() {
        let (standings, news, end) = told(|command| match command {
            NOTIFY => {
                "* STATUS INBOX (MESSAGES 2 UIDNEXT 3 UIDVALIDITY 9 UNSEEN 0 HIGHESTMODSEQ 5)\r\n\
                 * STATUS \"&BCEERwQ1BEIEMA-\" (MESSAGES 0 HIGHESTMODSEQ 1)\r\nTAG OK done\r\n"
            }
            "IDLE" => {
                "+ idling\r\n* OK Still here\r\n* STATUS INBOX (UIDNEXT 4 HIGHESTMODSEQ 6)\r\n\
                 * STATUS \"&BCEERwQ1BEIEMA-\" (HIGHESTMODSEQ 2)\r\n\
                 * STATUS {10}\r\nСчета (HIGHESTMODSEQ 3)\r\n* STATUS \"R&D \\\"x\\\"\" (HIGHESTMODSEQ 4)\r\n\
                 * NO NOTIFY error, some events may have got lost\r\n"
            }
            other => panic!("{other}"),
        })
        .await;
        assert_eq!(standings, ["INBOX 5", "Счета 1"]);
        assert_eq!(news, ["INBOX 6", "Счета 2", "Счета 3", "R&D \"x\" 4"]);
        assert_eq!(end, Refusal::unavailable("news may have got lost"));
    }

    #[tokio::test]
    async fn only_the_inbox_is_watched_where_the_server_knows_no_better() {
        let (standings, news, end) = told(|command| match command {
            NOTIFY => "TAG BAD Unknown command\r\n",
            "EXAMINE \"INBOX\"" => {
                "* 1 EXISTS\r\n* OK [UIDVALIDITY 9] valid\r\n* OK [HIGHESTMODSEQ 7] highest\r\n\
                 TAG OK done\r\n"
            }
            "IDLE" => "+ idling\r\n* 2 EXISTS\r\n* VANISHED 4\r\n* BYE going\r\n",
            other => panic!("{other}"),
        })
        .await;
        assert_eq!(standings, ["INBOX 7"]);
        assert_eq!(news, ["INBOX 0", "INBOX 0"]);
        assert!(matches!(end, Refusal::Unavailable(_)));
    }
}
