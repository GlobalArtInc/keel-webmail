use async_imap::imap_proto::{AttributeValue, RequestId, Response};
use tokio::io::AsyncWriteExt;

use super::letter::{WHOLE_FIELD_BYTES, uid};
use super::meter::ANSWER_MAX;
use super::quote::{plain, quoted};
use super::{Open, Reply, arrived, broken, not_understood, refusal, reply};
use crate::letter::Composed;
use crate::source::{Refusal, Role, Which};

impl Open {
    pub(super) async fn fields_of_thread(&mut self, which: &Which) -> Result<Vec<u8>, Refusal> {
        self.examine_same(which).await?;
        let mut found = None;
        let fetch = format!(
            "UID FETCH {} (UID BODY.PEEK[HEADER.FIELDS (MESSAGE-ID REFERENCES IN-REPLY-TO)]\
             <0.{WHOLE_FIELD_BYTES}>)",
            which.uid
        );
        self.ask(&fetch, |line, response| {
            let Response::Fetch(_, attributes) = response else {
                return;
            };
            if uid(attributes) != Some(which.uid) {
                return;
            }
            for attribute in attributes {
                if let AttributeValue::BodySection { data, .. } = attribute {
                    let data = data.as_ref();
                    found = Some(data.map_or_else(Vec::new, |data| plain(line, data).into_owned()));
                }
            }
        })
        .await?;
        found.ok_or(Refusal::NoLetter)
    }

    pub(super) async fn keep_copy(
        &mut self,
        hidden: &[u8],
        letter: &Composed,
        is_begun: &mut bool,
    ) -> Result<(), Refusal> {
        let folders = self.folders_for(Role::Sent).await?;
        let sent = folders.into_iter().next().ok_or(Refusal::NoFolder)?;
        let length = hidden.len() as u64 + letter.length();
        self.session.get_mut().refill(ANSWER_MAX);
        let append = format!("APPEND {} (\\Seen) {{{length}}}", quoted(&sent));
        let tag = self.session.run_command(append).await;
        let tag = tag.map_err(|error| refusal(&error))?;
        match self.heard(&tag).await? {
            None => {}
            Some(Reply::No(refusal)) => return Err(refusal),
            Some(_) => return Err(not_understood()),
        }
        *is_begun = true;
        self.write(hidden).await?;
        let mut at = 0;
        while at < letter.length() {
            let piece = letter.piece(at).await.map_err(|error| {
                Refusal::unavailable(format!("the letter could not be read: {}", error.kind()))
            })?;
            self.write(&piece).await?;
            at += piece.len() as u64;
        }
        self.write(b"\r\n").await?;
        self.session.get_mut().refill(ANSWER_MAX);
        match self.heard(&tag).await? {
            Some(Reply::Done | Reply::Expunged) => Ok(()),
            Some(Reply::No(refusal)) => Err(refusal),
            Some(Reply::Bad) | None => Err(not_understood()),
        }
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<(), Refusal> {
        let stream = self.session.get_mut();
        stream
            .write_all(bytes)
            .await
            .map_err(|error| broken(&error))
    }

    async fn heard(&mut self, tag: &RequestId) -> Result<Option<Reply>, Refusal> {
        loop {
            let answer = arrived(self.session.read_response().await)?;
            match answer.parsed() {
                Response::Continue(_) => return Ok(None),
                Response::Done {
                    tag: own,
                    status,
                    outcome,
                } if own == tag => return Ok(Some(reply(status, outcome))),
                response => {
                    if let Some(examined) = &mut self.examined {
                        examined.follow(response);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::act::LIST_ROLES;
    use super::super::tests::opened;
    use super::*;
    use crate::letter::testing::composed;
    use crate::source::FolderName;

    const LISTED: &str =
        "* LIST () \"/\" INBOX\r\n* LIST (\\Sent) \"/\" \"&BCcENQ-\"\r\nTAG OK done\r\n";

    async fn kept(
        listed: &'static str,
        first: &'static str,
        last: &'static str,
    ) -> (Result<(), Refusal>, bool, Vec<String>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let mut open = opened(move |command| {
            log.lock().unwrap().push(command.to_owned());
            let answer = match command.split(' ').next() {
                Some("LIST") => listed,
                Some("APPEND") => first,
                _ => last,
            };
            answer.to_owned()
        })
        .await;
        let mut is_begun = false;
        let letter = composed(b"Subject: a\r\n\r\nb\r\n");
        let outcome = open.keep_copy(b"Bcc: c\r\n", &letter, &mut is_begun);
        let outcome = outcome.await;
        let asked = asked.lock().unwrap().clone();
        (outcome, is_begun, asked)
    }

    #[tokio::test]
    async fn a_copy_goes_to_the_folder_of_sent_letters_with_its_hidden_recipients() {
        let (outcome, _, asked) = kept(LISTED, "+ go\r\n", "* 3 EXISTS\r\nTAG OK done\r\n").await;
        assert_eq!(outcome, Ok(()));
        let append = "APPEND \"&BCcENQ-\" (\\Seen) {25}";
        let letter = "Bcc: c\r\nSubject: a\r\n\r\nb\r\n\r\n";
        assert_eq!(asked, [LIST_ROLES, append, letter]);
    }

    #[tokio::test]
    async fn a_refused_copy_tells_whether_a_byte_of_it_was_sent() {
        let quota = "TAG NO [OVERQUOTA] Quota exceeded.\r\n";
        let full = Refusal::unavailable("refused with [OVERQUOTA]");
        for (listed, first, last, refusal, begun) in [
            ("TAG OK done\r\n", "", "", Refusal::NoFolder, false),
            (LISTED, quota, "", full.clone(), false),
            (LISTED, "+ go\r\n", quota, full, true),
        ] {
            let (outcome, is_begun, _) = kept(listed, first, last).await;
            assert_eq!((outcome, is_begun), (Err(refusal), begun));
        }
    }

    #[tokio::test]
    async fn the_fields_of_a_thread_are_read_from_one_letter() {
        let mut open = opened(|command| {
            let answer = match command.split(' ').next() {
                Some("EXAMINE") => "* OK [UIDVALIDITY 9] valid\r\nTAG OK done\r\n",
                Some("UID") if command.starts_with("UID FETCH 7 ") => {
                    "* 1 FETCH (UID 7 BODY[HEADER.FIELDS (MESSAGE-ID REFERENCES IN-REPLY-TO)]<0> \
                     {21}\r\nMessage-ID: <1@a>\r\n\r\n)\r\nTAG OK done\r\n"
                }
                _ => "TAG OK done\r\n",
            };
            answer.to_owned()
        })
        .await;
        let which = |uid| Which {
            folder: FolderName::inbox(),
            uid_validity: 9,
            uid,
        };
        let fields = open.fields_of_thread(&which(7)).await;
        assert_eq!(fields.unwrap(), b"Message-ID: <1@a>\r\n\r\n");
        let gone = open.fields_of_thread(&which(8)).await;
        assert_eq!(gone, Err(Refusal::NoLetter));
    }
}
