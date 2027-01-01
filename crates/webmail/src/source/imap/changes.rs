use std::collections::{BTreeMap, BTreeSet};

use async_imap::imap_proto::{AttributeValue, Response};

use super::Open;
use super::letter::{known, uid};
use super::numbers::set;
use crate::source::{Detail, Difference, Flag, Flagged, FolderName, PAGE, Refusal, Since};

const MOST: usize = 1000;

#[derive(Default)]
struct Found {
    changed: BTreeMap<u32, Vec<Flag>>,
    vanished: BTreeSet<u32>,
    is_too_much: bool,
}

impl Found {
    fn take(&mut self, response: &Response<'_>, from: u32, to: u32) {
        match response {
            Response::Vanished {
                earlier: true,
                uids,
            } => {
                for run in uids {
                    let first = (*run.start()).max(from);
                    let last = (*run.end()).min(to);
                    if first > last {
                        continue;
                    }
                    if self.vanished.len() + (last - first) as usize >= MOST {
                        self.is_too_much = true;
                        return;
                    }
                    self.vanished.extend(first..=last);
                }
            }
            Response::Fetch(_, attributes) => {
                let flags = attributes.iter().find_map(|attribute| match attribute {
                    AttributeValue::Flags(flags) => Some(known(flags)),
                    _ => None,
                });
                let uid = uid(attributes).filter(|uid| (from..=to).contains(uid));
                let (Some(uid), Some(flags)) = (uid, flags) else {
                    return;
                };
                if self.changed.len() >= MOST && !self.changed.contains_key(&uid) {
                    self.is_too_much = true;
                    return;
                }
                self.changed.insert(uid, flags);
            }
            _ => {}
        }
    }
}

impl Open {
    pub(super) async fn difference(
        &mut self,
        folder: &FolderName,
        since: Since,
        detail: Detail,
    ) -> Result<Difference, Refusal> {
        let (uid_validity, highest_mod_seq, total) = self.examine(folder).await?;
        if uid_validity != since.uid_validity {
            return Err(Refusal::FolderChanged);
        }
        let mut difference = Difference {
            uid_validity,
            highest_mod_seq,
            total,
            ..Difference::default()
        };
        let reload = Difference {
            reload: true,
            ..difference.clone()
        };
        let highest = highest_mod_seq.unwrap_or(0);
        let mod_seq = since.mod_seq.filter(|known| (1..=highest).contains(known));
        let (Some(mod_seq), Some(true)) = (mod_seq, self.tells_vanished) else {
            return Ok(reload);
        };
        let last_shown = since.shown.map_or(0, |(_, to)| to);
        let newer = self.numbers_after(last_shown, total).await?;
        if newer.len() > PAGE as usize {
            return Ok(reload);
        }
        if let Some(first) = newer.first() {
            let letters = self.read(*first, total, detail).await?.into_values().rev();
            difference.added = letters.filter(|one| one.uid > last_shown).collect();
        }
        if let Some((from, to)) = since.shown {
            let mut found = Found::default();
            let fetch =
                format!("UID FETCH {from}:{to} (UID FLAGS) (CHANGEDSINCE {mod_seq} VANISHED)");
            let outcome = self.ask(&fetch, |_, response| found.take(response, from, to));
            match outcome.await {
                Ok(()) if !found.is_too_much => {}
                Ok(()) | Err(Refusal::Unreadable) => return Ok(reload),
                Err(refusal) => return Err(refusal),
            }
            let changed = found.changed.into_iter();
            difference.changed = changed.map(|(uid, flags)| Flagged { uid, flags }).collect();
            difference.vanished = found.vanished.into_iter().collect();
        }
        Ok(difference)
    }

    async fn numbers_after(&mut self, limit: u32, total: u32) -> Result<BTreeSet<u32>, Refusal> {
        let mut newer = BTreeSet::new();
        if total > 0 {
            let asked = total.saturating_sub(PAGE).max(1)..=total;
            let fetch = format!("FETCH {} (UID)", set(asked.clone()));
            self.ask(&fetch, |_, response| {
                if let Response::Fetch(number, attributes) = response
                    && asked.contains(number)
                    && uid(attributes).is_some_and(|uid| uid > limit)
                {
                    newer.insert(*number);
                }
            })
            .await?;
        }
        Ok(newer)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::tests::{inbox, mailbox, opened};
    use super::*;
    use crate::source::Mailbox;

    fn since(mod_seq: u64, shown: Option<(u32, u32)>) -> Since {
        Since {
            uid_validity: 9,
            mod_seq: Some(mod_seq),
            shown,
        }
    }

    async fn told(uids: Vec<u32>, since: Since, news: String) -> (Difference, Vec<String>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let mut open = opened(move |command| {
            log.lock().unwrap().push(command.to_owned());
            match command.starts_with("UID FETCH") {
                true => format!("{news}TAG OK done\r\n"),
                false => mailbox(uids.clone())(command),
            }
        })
        .await;
        let difference = open.changes(&inbox(), since, Detail::Whole).await.unwrap();
        let asked = asked.lock().unwrap().clone();
        (difference, asked)
    }

    #[tokio::test]
    async fn a_folder_tells_what_changed_went_and_came() {
        let news = "* VANISHED (EARLIER) 1:3,11,20:4294967295\r\n\
                    * 1 FETCH (UID 10 FLAGS (\\Seen) MODSEQ (70))\r\n\
                    * 2 FETCH (UID 30 FLAGS () MODSEQ (71))\r\n\
                    * 2 FETCH (FLAGS (\\Seen))\r\n";
        let (told, asked) = told(
            vec![10, 12, 30, 31],
            since(60, Some((10, 21))),
            news.to_owned(),
        )
        .await;
        assert_eq!((told.total, told.highest_mod_seq), (4, Some(77)));
        let changed = Flagged {
            uid: 10,
            flags: vec![Flag::Seen],
        };
        assert_eq!(told.changed, [changed]);
        assert_eq!(told.vanished, [11, 20, 21]);
        let added: Vec<_> = told.added.iter().map(|one| one.uid).collect();
        assert_eq!(added, [31, 30]);
        assert!(!told.reload);
        assert!(asked[2].starts_with("FETCH 3:4 (UID FLAGS"));
        assert_eq!(
            asked[3],
            "UID FETCH 10:21 (UID FLAGS) (CHANGEDSINCE 60 VANISHED)"
        );
    }

    #[tokio::test]
    async fn an_empty_folder_asks_only_for_what_came() {
        let (nothing, asked) = told(Vec::new(), since(60, None), String::new()).await;
        assert!(nothing.added.is_empty() && !nothing.reload);
        assert_eq!(asked, ["EXAMINE \"INBOX\""]);
        let (first, _) = told(vec![4], since(60, None), String::new()).await;
        assert_eq!(first.added[0].uid, 4);
    }

    #[tokio::test]
    async fn too_much_news_means_the_folder_is_read_again() {
        let shown = Some((1, 5000));
        let flags = |count: u32| -> String {
            let lines = (1..=count).map(|uid| format!("* {uid} FETCH (UID {uid} FLAGS ())\r\n"));
            lines.collect()
        };
        for (uids, since, news, is_reload) in [
            ((1..=50).collect(), since(60, None), String::new(), false),
            ((1..=51).collect(), since(60, None), String::new(), true),
            (vec![1], since(60, shown), flags(1000), false),
            (vec![1], since(60, shown), flags(1001), true),
            (
                vec![1],
                since(60, shown),
                "* VANISHED (EARLIER) 1:400,501:1100\r\n".to_owned(),
                false,
            ),
            (
                vec![1],
                since(60, shown),
                "* VANISHED (EARLIER) 1:400,501:1101\r\n".to_owned(),
                true,
            ),
            (vec![1], since(78, shown), String::new(), true),
            (vec![1], since(0, shown), String::new(), true),
        ] {
            let (told, _) = told(uids, since, news).await;
            assert_eq!(told.reload, is_reload, "{since:?}");
            if is_reload {
                assert!(told.added.is_empty() && told.changed.is_empty());
                assert!(told.vanished.is_empty());
                assert_eq!(told.highest_mod_seq, Some(77));
            }
        }
    }

    #[tokio::test]
    async fn another_folder_under_the_name_is_told_apart() {
        let mut open = opened(mailbox(vec![1])).await;
        let former = Since {
            uid_validity: 8,
            ..since(60, None)
        };
        let refused = open.changes(&inbox(), former, Detail::Whole).await;
        assert_eq!(refused, Err(Refusal::FolderChanged));
    }

    #[tokio::test]
    async fn a_server_without_numbers_of_changes_means_reading_again() {
        let mut open = opened(|command| match command {
            "EXAMINE \"INBOX\"" => {
                "* 1 EXISTS\r\n* OK [UIDVALIDITY 9] valid\r\nTAG OK done\r\n".to_owned()
            }
            other => panic!("{other}"),
        })
        .await;
        let told = open.changes(&inbox(), since(1, None), Detail::Whole).await;
        assert!(told.unwrap().reload);
    }
}
