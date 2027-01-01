use std::collections::{HashMap, HashSet};

use async_imap::imap_proto::{MailboxDatum, NameAttribute, Response, StatusAttribute};

use super::quote::{named, plain};
use crate::source::{Folder, Role};

struct Listed {
    wire: String,
    separator: Option<String>,
    role: Option<Role>,
    can_open: bool,
}

#[derive(Default)]
struct Counts {
    total: Option<u32>,
    unread: Option<u32>,
}

#[derive(Default)]
pub(super) struct Listing {
    listed: Vec<Listed>,
    counts: HashMap<String, Counts>,
}

impl Listing {
    pub(super) fn take(&mut self, line: &[u8], response: &Response<'_>) {
        let text = |value: &str| -> String {
            String::from_utf8_lossy(&plain(line, value.as_bytes())).into_owned()
        };
        match response {
            Response::MailboxData(MailboxDatum::List(data)) => self.listed.push(Listed {
                wire: text(&data.name),
                separator: data.delimiter.as_deref().map(text),
                role: data.name_attributes.iter().find_map(role),
                can_open: !data.name_attributes.iter().any(is_closed),
            }),
            Response::MailboxData(MailboxDatum::Status { mailbox, status }) => {
                let counts = self.counts.entry(text(mailbox)).or_default();
                for attribute in status {
                    match attribute {
                        StatusAttribute::Messages(count) => counts.total = Some(*count),
                        StatusAttribute::Unseen(count) => counts.unread = Some(*count),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn folders(mut self) -> Vec<Folder> {
        let mut folders = Vec::with_capacity(self.listed.len());
        let mut skipped = 0;
        let mut known = HashSet::new();
        for listed in &self.listed {
            let Some(name) = named(&listed.wire) else {
                skipped += 1;
                continue;
            };
            if !known.insert(name.as_str().to_owned()) {
                continue;
            }
            let counts = self.counts.remove(&listed.wire).unwrap_or_default();
            let separator = listed.separator.as_deref();
            let role = match name.as_str() {
                "INBOX" => Some(Role::Inbox),
                _ => listed.role,
            };
            folders.push(Folder {
                role,
                can_open: listed.can_open,
                total: counts.total,
                unread: counts.unread,
                ..placed(name.as_str(), separator)
            });
        }
        if skipped > 0 {
            tracing::warn!(skipped, "folders with an unreadable name are not shown");
        }
        for listed in &self.listed {
            let Some(separator) = listed.separator.as_deref() else {
                continue;
            };
            let mut above = named(&listed.wire).and_then(|name| parent(name.as_str(), separator));
            while let Some(name) = above.filter(|name| known.insert(name.clone())) {
                folders.push(placed(&name, Some(separator)));
                above = parent(&name, separator);
            }
        }
        folders
    }
}

fn placed(name: &str, separator: Option<&str>) -> Folder {
    let parent = separator.and_then(|separator| parent(name, separator));
    let own = match (&parent, separator) {
        (Some(parent), Some(separator)) => &name[parent.len() + separator.len()..],
        _ => name,
    };
    Folder {
        folder: name.to_owned(),
        name: own.to_owned(),
        parent,
        role: None,
        can_open: false,
        total: None,
        unread: None,
    }
}

fn parent(name: &str, separator: &str) -> Option<String> {
    let (above, own) = name.rsplit_once(separator)?;
    let is_nested = !separator.is_empty() && !above.is_empty() && !own.is_empty();
    is_nested.then(|| above.to_owned())
}

fn role(attribute: &NameAttribute<'_>) -> Option<Role> {
    match attribute {
        NameAttribute::Drafts => Some(Role::Drafts),
        NameAttribute::Sent => Some(Role::Sent),
        NameAttribute::Junk => Some(Role::Junk),
        NameAttribute::Trash => Some(Role::Trash),
        NameAttribute::Archive => Some(Role::Archive),
        _ => None,
    }
}

fn is_closed(attribute: &NameAttribute<'_>) -> bool {
    match attribute {
        NameAttribute::NoSelect => true,
        NameAttribute::Extension(name) => name.eq_ignore_ascii_case("\\NonExistent"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders(lines: &[&str]) -> Vec<Folder> {
        let mut listing = Listing::default();
        for line in lines {
            let line = format!("{line}\r\n");
            let (_, response) = Response::parse(line.as_bytes()).unwrap();
            listing.take(line.as_bytes(), &response);
        }
        listing.folders()
    }

    fn named<'a>(folders: &'a [Folder], name: &str) -> &'a Folder {
        folders.iter().find(|one| one.folder == name).unwrap()
    }

    #[test]
    fn a_list_gives_roles_counts_and_nesting() {
        let all = folders(&[
            "* LIST (\\HasNoChildren) \"/\" INBOX",
            "* STATUS INBOX (MESSAGES 7 UNSEEN 2)",
            "* LIST (\\HasNoChildren \\Sent) \"/\" \"Sent\"",
            "* STATUS Sent (MESSAGES 0 UNSEEN 0)",
            "* LIST (\\HasNoChildren \\Junk \\Marked) \"/\" \"&BCEEPwQwBDw-\"",
            "* STATUS \"&BCEEPwQwBDw-\" (MESSAGES 3 UNSEEN 3)",
            "* LIST (\\Noselect \\HasChildren) \"/\" Work",
            "* LIST (\\HasNoChildren) \"/\" \"Work/a \\\"b\\\"\"",
            "* STATUS \"Work/a \\\"b\\\"\" (UNSEEN 1 MESSAGES 4)",
        ]);
        let inbox = named(&all, "INBOX");
        assert_eq!(inbox.role, Some(Role::Inbox));
        assert_eq!((inbox.total, inbox.unread), (Some(7), Some(2)));
        assert_eq!(named(&all, "Sent").role, Some(Role::Sent));
        let junk = named(&all, "Спам");
        assert_eq!((junk.role, junk.total), (Some(Role::Junk), Some(3)));
        let work = named(&all, "Work");
        assert_eq!((work.can_open, work.total), (false, None));
        let nested = named(&all, "Work/a \"b\"");
        assert_eq!(nested.name, "a \"b\"");
        assert_eq!(nested.parent.as_deref(), Some("Work"));
        assert_eq!((nested.can_open, nested.total), (true, Some(4)));
        assert_eq!(all.len(), 5);
    }

    #[test]
    fn a_parent_the_server_did_not_name_is_added_closed() {
        let all = folders(&[
            "* LIST () \"\\\\\" \"a\\\\b\\\\c\"",
            "* LIST () \"\\\\\" \"a\\\\b\\\\d\"",
        ]);
        let names: Vec<_> = all.iter().map(|one| one.folder.as_str()).collect();
        assert_eq!(names, ["a\\b\\c", "a\\b\\d", "a\\b", "a"]);
        assert_eq!(all[2].name, "b");
        assert!(all[0].can_open && !all[2].can_open && !all[3].can_open);
    }

    #[test]
    fn a_name_without_nesting_or_sense_does_no_harm() {
        let all = folders(&[
            "* LIST () NIL \"a/b\"",
            "* LIST () \"/\" \"/c\"",
            "* LIST () \"/\" {7}\r\nd\\\\\"/\"e",
            "* LIST () \"/\" \"broken &\"",
            "* LIST () \"/\" \"\"",
        ]);
        let names: Vec<_> = all.iter().map(|one| one.folder.as_str()).collect();
        assert_eq!(names, ["a/b", "/c", "d\\\\\"/\"e", "d\\\\\""]);
        assert!(all[0].parent.is_none() && all[1].parent.is_none());
    }
}
