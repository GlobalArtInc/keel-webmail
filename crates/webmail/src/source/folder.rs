const LONGEST: usize = 1000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FolderName(String);

impl FolderName {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let is_name = (1..=LONGEST).contains(&text.len()) && !text.contains(['\0', '\r', '\n']);
        is_name.then(|| Self(text.to_owned()))
    }

    pub(crate) fn inbox() -> Self {
        Self("INBOX".to_owned())
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}
