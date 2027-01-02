use async_imap::imap_proto::{Response, ResponseCode};

use super::listing::Listing;
use super::numbers::set;
use super::quote::quoted;
use super::{Open, ROUNDS, Reply, not_understood};
use crate::source::{Action, FolderName, Mark, Order, Refusal, Role};

pub(super) const LIST_ROLES: &str = "LIST \"\" \"*\" RETURN (SPECIAL-USE)";

fn names(marks: &[Mark]) -> String {
    let names = marks.iter().map(|mark| match mark {
        Mark::Seen => "\\Seen",
        Mark::Flagged => "\\Flagged",
        Mark::Answered => "\\Answered",
        Mark::Forwarded => "$Forwarded",
    });
    names.collect::<Vec<_>>().join(" ")
}

impl Open {
    pub(super) async fn carry_out(&mut self, order: &Order) -> Result<(), Refusal> {
        self.examined = None;
        self.enable().await?;
        let mut uid_validity = None;
        let select = format!("SELECT {}", quoted(&order.folder));
        self.ask(&select, |_, response| {
            if let Response::Data { outcome, .. } = response
                && let Some(ResponseCode::UidValidity(number)) = outcome.code
            {
                uid_validity = Some(number);
            }
        })
        .await?;
        let outcome = match uid_validity == Some(order.uid_validity) {
            true => self.change(order).await,
            false => Err(Refusal::FolderChanged),
        };
        match outcome {
            Err(Refusal::Unavailable(_) | Refusal::Unreadable) => outcome,
            _ => self.ask("UNSELECT", |_, _| {}).await.and(outcome),
        }
    }

    async fn change(&mut self, order: &Order) -> Result<(), Refusal> {
        let letters = set(order.uids.iter().copied());
        match &order.action {
            Action::Mark { add, remove } => {
                for (sign, marks) in [('+', add), ('-', remove)] {
                    if !marks.is_empty() {
                        let marks = names(marks);
                        let store = format!("UID STORE {letters} {sign}FLAGS.SILENT ({marks})");
                        self.ask(&store, |_, _| {}).await?;
                    }
                }
                Ok(())
            }
            Action::Move(to) => self.carry(&letters, to).await,
            Action::Delete => {
                let trash = self.trash_for(&order.folder).await?;
                if trash != order.folder {
                    return self.carry(&letters, &trash).await;
                }
                let store = format!("UID STORE {letters} +FLAGS.SILENT (\\Deleted)");
                self.ask(&store, |_, _| {}).await?;
                self.ask(&format!("UID EXPUNGE {letters}"), |_, _| {}).await
            }
        }
    }

    async fn carry(&mut self, letters: &str, to: &FolderName) -> Result<(), Refusal> {
        let carry = format!("UID MOVE {letters} {}", quoted(to));
        for _ in 0..ROUNDS {
            match self.reply(&carry, |_, _| {}).await? {
                Reply::Done => return Ok(()),
                Reply::Expunged => {}
                Reply::No(refusal) => return Err(refusal),
                Reply::Bad => return Err(not_understood()),
            }
        }
        Err(Refusal::unavailable("letters went while they were moved"))
    }

    pub(super) async fn folders_for(&mut self, role: Role) -> Result<Vec<FolderName>, Refusal> {
        let mut listing = Listing::default();
        self.ask(LIST_ROLES, |line, response| listing.take(line, response))
            .await?;
        let folders = listing.folders().into_iter();
        let own = folders
            .filter(|one| one.role == Some(role) && one.can_open)
            .filter_map(|one| FolderName::parse(&one.folder));
        Ok(own.collect())
    }

    async fn trash_for(&mut self, folder: &FolderName) -> Result<FolderName, Refusal> {
        let mut trash = self.folders_for(Role::Trash).await?;
        match trash.iter().position(|one| one == folder) {
            Some(at) => Ok(trash.swap_remove(at)),
            None => trash.into_iter().next().ok_or(Refusal::NoTrash),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::tests::opened;
    use super::*;
    use crate::source::Mailbox;

    const TRASH: &str = "* LIST () \"/\" INBOX\r\n* LIST (\\Trash) \"/\" \"Bin\"\r\n";

    fn name(text: &str) -> FolderName {
        FolderName::parse(text).unwrap()
    }

    async fn done(
        folder: &str,
        uid_validity: u32,
        action: Action,
        answer: impl Fn(&str) -> &'static str + Send + 'static,
    ) -> (Result<(), Refusal>, Vec<String>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let mut open = opened(move |command| {
            log.lock().unwrap().push(command.to_owned());
            let answer = match command.starts_with("SELECT") {
                true => "* OK [UIDVALIDITY 9] valid\r\n",
                false => answer(command),
            };
            match answer.contains("TAG") {
                true => answer.to_owned(),
                false => format!("{answer}TAG OK done\r\n"),
            }
        })
        .await;
        let order = Order {
            folder: name(folder),
            uid_validity,
            uids: vec![7, 5, 6, 9],
            action,
        };
        let outcome = open.act(&order).await;
        assert!(open.examined.is_none());
        assert_eq!(open.tells_vanished, Some(true));
        let asked = asked.lock().unwrap().clone();
        (outcome, asked)
    }

    fn listed(command: &str) -> &'static str {
        match command.starts_with("LIST") {
            true => TRASH,
            false => "",
        }
    }

    #[tokio::test]
    async fn every_action_names_its_letters_and_leaves_the_folder() {
        let marks = Action::Mark {
            add: vec![Mark::Seen, Mark::Forwarded],
            remove: vec![Mark::Flagged, Mark::Answered],
        };
        for (folder, action, commands) in [
            (
                "INBOX",
                marks,
                vec![
                    "UID STORE 5:7,9 +FLAGS.SILENT (\\Seen $Forwarded)",
                    "UID STORE 5:7,9 -FLAGS.SILENT (\\Flagged \\Answered)",
                ],
            ),
            (
                "INBOX",
                Action::Move(name("a \"b\"")),
                vec!["UID MOVE 5:7,9 \"a \\\"b\\\"\""],
            ),
            (
                "INBOX",
                Action::Delete,
                vec![LIST_ROLES, "UID MOVE 5:7,9 \"Bin\""],
            ),
            (
                "Bin",
                Action::Delete,
                vec![
                    LIST_ROLES,
                    "UID STORE 5:7,9 +FLAGS.SILENT (\\Deleted)",
                    "UID EXPUNGE 5:7,9",
                ],
            ),
        ] {
            let (outcome, asked) = done(folder, 9, action, listed).await;
            assert_eq!(outcome, Ok(()));
            assert_eq!(asked[0], format!("SELECT \"{folder}\""));
            assert_eq!(asked[1..asked.len() - 1], commands);
            assert_eq!(asked[asked.len() - 1], "UNSELECT");
        }
    }

    #[tokio::test]
    async fn nothing_is_done_in_another_folder_under_the_name() {
        for action in [Action::Delete, Action::Move(name("Bin"))] {
            let (outcome, asked) = done("INBOX", 8, action, listed).await;
            assert_eq!(outcome, Err(Refusal::FolderChanged));
            assert_eq!(asked, ["SELECT \"INBOX\"", "UNSELECT"]);
        }
    }

    #[tokio::test]
    async fn without_a_trash_nothing_is_deleted() {
        let (outcome, asked) = done("INBOX", 9, Action::Delete, |_| "").await;
        assert_eq!(outcome, Err(Refusal::NoTrash));
        assert_eq!(asked, ["SELECT \"INBOX\"", LIST_ROLES, "UNSELECT"]);
    }

    #[tokio::test]
    async fn a_move_is_repeated_when_a_letter_went_and_refused_without_its_folder() {
        for (answer, refusal, count) in [
            (
                "TAG NO [EXPUNGEISSUED] Some are gone.\r\n",
                Refusal::unavailable("letters went while they were moved"),
                4,
            ),
            (
                "TAG NO [TRYCREATE] No such folder.\r\n",
                Refusal::NoFolder,
                3,
            ),
        ] {
            let action = Action::Move(name("Old"));
            let (outcome, asked) = done("INBOX", 9, action, move |command| {
                match command.starts_with("UID MOVE") {
                    true => answer,
                    false => "",
                }
            })
            .await;
            assert_eq!(outcome, Err(refusal));
            assert_eq!(asked.len(), count);
        }
    }
}
