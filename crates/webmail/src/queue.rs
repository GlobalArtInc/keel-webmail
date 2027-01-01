use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;
use tokio::time::{Instant, sleep_until};

use crate::source::FolderName;

const MOST: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum News {
    Poll,
    Folder(String),
}

#[derive(Default)]
struct Pending {
    folders: BTreeSet<String>,
    poll: bool,
    is_unwatched: bool,
    is_over: bool,
}

impl Pending {
    fn lose(&mut self) {
        self.folders.clear();
        self.poll = true;
        self.is_unwatched = true;
    }

    fn resume(&mut self) {
        if std::mem::take(&mut self.is_unwatched) {
            self.folders.insert(FolderName::inbox().as_str().to_owned());
        }
    }
}

#[derive(Default)]
pub(crate) struct Queue {
    pending: Mutex<Pending>,
    bell: Notify,
}

impl Queue {
    pub(crate) fn tell(&self, folder: &FolderName) {
        self.change(|pending| {
            let is_known = pending.folders.contains(folder.as_str());
            if is_known {
                return;
            }
            if pending.folders.len() >= MOST {
                pending.lose();
                pending.resume();
            } else {
                pending.folders.insert(folder.as_str().to_owned());
            }
        });
    }

    pub(crate) fn lose(&self) {
        self.change(Pending::lose);
    }

    pub(crate) fn resume(&self) {
        self.change(Pending::resume);
    }

    pub(crate) fn end(&self) {
        self.change(|pending| pending.is_over = true);
    }

    pub(crate) async fn news(&self, not_before: Instant) -> Option<Vec<News>> {
        sleep_until(not_before).await;
        loop {
            {
                let mut pending = self.hold();
                if pending.is_over {
                    return None;
                }
                let poll = std::mem::take(&mut pending.poll).then_some(News::Poll);
                let folders = std::mem::take(&mut pending.folders).into_iter();
                let news: Vec<_> = poll.into_iter().chain(folders.map(News::Folder)).collect();
                if !news.is_empty() {
                    return Some(news);
                }
            }
            self.bell.notified().await;
        }
    }

    fn change(&self, change: impl FnOnce(&mut Pending)) {
        change(&mut self.hold());
        self.bell.notify_one();
    }

    fn hold(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::timeout;

    use super::*;

    fn folder(name: &str) -> FolderName {
        FolderName::parse(name).unwrap()
    }

    fn told(name: &str) -> News {
        News::Folder(name.to_owned())
    }

    #[tokio::test(start_paused = true)]
    async fn news_of_one_folder_become_one_and_wait_for_their_time() {
        let queue = Queue::default();
        for name in ["Work", "INBOX", "Work"] {
            queue.tell(&folder(name));
        }
        let start = Instant::now();
        let later = start + Duration::from_secs(1);
        let news = queue.news(later).await.unwrap();
        assert_eq!(news, [told("INBOX"), told("Work")]);
        assert_eq!(start.elapsed(), Duration::from_secs(1));
        let nothing = timeout(Duration::from_secs(60), queue.news(later)).await;
        assert!(nothing.is_err());
        queue.end();
        assert_eq!(queue.news(later).await, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_reader_that_is_too_slow_is_told_to_look_by_itself() {
        let queue = Queue::default();
        for number in 0..=MOST {
            queue.tell(&folder(&number.to_string()));
        }
        let news = queue.news(Instant::now()).await.unwrap();
        assert_eq!(news, [News::Poll, told("INBOX")]);
    }

    #[tokio::test(start_paused = true)]
    async fn who_was_told_to_look_by_itself_learns_when_that_is_over() {
        let queue = Queue::default();
        queue.resume();
        queue.lose();
        assert_eq!(queue.news(Instant::now()).await, Some(vec![News::Poll]));
        queue.resume();
        assert_eq!(queue.news(Instant::now()).await, Some(vec![told("INBOX")]));
    }
}
