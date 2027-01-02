use std::io;
use std::num::NonZeroU32;
use std::time::Duration;

use axum::Json;
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::body::Body;
use crate::secret::Secret;
use crate::source::{
    Action, Difference, Flagged, Folder, FolderName, Letter, Mark, Opened, Order, Page, Person,
};

const LETTERS_MAX: usize = 500;

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SignIn {
    pub(crate) login: String,
    #[schemars(with = "String")]
    pub(crate) password: Secret,
    #[serde(default)]
    pub(crate) remember: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Me {
    pub(crate) address: String,
    #[serde(rename = "box")]
    pub(crate) number: String,
    #[serde(default)]
    pub(crate) can_send: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Folders {
    pub(crate) folders: Vec<Folder>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Letters {
    uid_validity: u32,
    highest_mod_seq: Option<String>,
    total: u32,
    next: Option<String>,
    letters: Vec<Letter>,
}

impl From<Page> for Letters {
    fn from(page: Page) -> Self {
        Self {
            uid_validity: page.uid_validity,
            highest_mod_seq: page.highest_mod_seq.map(|number| number.to_string()),
            total: page.total,
            next: page.next.map(|next| next.to_string()),
            letters: page.letters,
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Changes {
    uid_validity: u32,
    highest_mod_seq: Option<String>,
    total: u32,
    changed: Vec<Flagged>,
    vanished: Vec<u32>,
    added: Vec<Letter>,
    reload: bool,
}

impl From<Difference> for Changes {
    fn from(difference: Difference) -> Self {
        Self {
            uid_validity: difference.uid_validity,
            highest_mod_seq: difference.highest_mod_seq.map(|number| number.to_string()),
            total: difference.total,
            changed: difference.changed,
            vanished: difference.vanished,
            added: difference.added,
            reload: difference.reload,
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Attachment {
    part: String,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    size: u32,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Contents {
    uid: u32,
    from: Option<Person>,
    to: Vec<Person>,
    cc: Vec<Person>,
    reply_to: Vec<Person>,
    has_more_people: bool,
    subject: String,
    sent: Option<String>,
    size: u32,
    attachments: Vec<Attachment>,
    has_remote_pictures: bool,
    is_reduced: bool,
}

impl Contents {
    pub(crate) fn new(opened: Opened, body: &Body) -> Self {
        let parts = opened.parts.into_iter();
        let listed = parts.filter(|part| !body.pictures.contains(&part.path));
        Self {
            uid: opened.uid,
            from: opened.from,
            to: opened.to,
            cc: opened.cc,
            reply_to: opened.reply_to,
            has_more_people: opened.has_more_people,
            subject: opened.subject,
            sent: opened.sent,
            size: opened.size,
            attachments: listed
                .map(|part| Attachment {
                    part: part.path,
                    name: part.name,
                    kind: part.kind,
                    size: part.size,
                })
                .collect(),
            has_remote_pictures: body.has_remote_pictures,
            is_reduced: body.is_reduced,
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(untagged)]
pub(crate) enum Event {
    Folder {
        #[serde(rename = "box")]
        number: String,
        folder: String,
    },
    Poll {
        #[serde(rename = "box")]
        number: String,
        poll: bool,
    },
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Act {
    folder: String,
    uid_validity: u32,
    #[schemars(length(min = 1, max = 500))]
    uids: Vec<NonZeroU32>,
    action: Deed,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Deed {
    Flags(Marks),
    Move(Target),
    Delete,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Marks {
    #[serde(default)]
    add: Vec<Mark>,
    #[serde(default)]
    remove: Vec<Mark>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Target {
    to: String,
}

impl Act {
    pub(crate) fn order(self) -> Option<Order> {
        let folder = FolderName::parse(&self.folder)?;
        let action = match self.action {
            Deed::Flags(Marks { add, remove }) => {
                let is_something = !add.is_empty() || !remove.is_empty();
                let is_clear = !add.iter().any(|mark| remove.contains(mark));
                (is_something && is_clear).then_some(Action::Mark { add, remove })?
            }
            Deed::Move(Target { to }) => {
                Action::Move(FolderName::parse(&to).filter(|to| *to != folder)?)
            }
            Deed::Delete => Action::Delete,
        };
        (1..=LETTERS_MAX).contains(&self.uids.len()).then(|| Order {
            folder,
            uid_validity: self.uid_validity,
            uids: self.uids.into_iter().map(NonZeroU32::get).collect(),
            action,
        })
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Quote {
    pub(crate) text: String,
    pub(crate) is_cut: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Send {
    number: String,
    #[schemars(length(max = 100))]
    to: Vec<Recipient>,
    #[serde(default)]
    #[schemars(length(max = 100))]
    cc: Vec<Recipient>,
    #[serde(default)]
    #[schemars(length(max = 100))]
    bcc: Vec<Recipient>,
    #[schemars(length(max = 1000))]
    subject: String,
    text: String,
    #[serde(default)]
    #[schemars(length(max = 20))]
    uploads: Vec<String>,
    answers: Option<Answers>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Recipient {
    #[serde(default)]
    #[schemars(length(max = 1000))]
    name: String,
    address: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Answers {
    kind: AnswerKind,
    folder: String,
    uid_validity: u32,
    uid: NonZeroU32,
    #[serde(default)]
    #[schemars(length(max = 20))]
    parts: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AnswerKind {
    Reply,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SentState {
    Sending,
    Sent,
    SentWithoutCopy,
    Unknown,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Sent {
    pub(crate) state: SentState,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[expect(dead_code, reason = "files are not taken yet")]
pub(crate) struct NewUpload {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    size: u32,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[expect(dead_code, reason = "files are not taken yet")]
pub(crate) struct Upload {
    upload: String,
    received: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Code {
    BadRequest,
    WrongOrigin,
    NotFound,
    WrongMethod,
    SignInFailed,
    TooManyAttempts,
    MailUnavailable,
    TooSlow,
    SignedOut,
    NoFolder,
    NoTrash,
    FolderChanged,
    TooManyStreams,
    NoSending,
    RecipientsRefused,
    LetterRefused,
    LetterTooLarge,
    TryLater,
    NoRoom,
    UploadGone,
    OriginalGone,
    Internal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Failure {
    code: Code,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_after: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recipients: Option<Vec<String>>,
}

impl Failure {
    pub(crate) fn too_many(wait: Duration) -> Self {
        Self {
            retry_after: Some(wait.as_secs() + 1),
            ..Self::from(Code::TooManyAttempts)
        }
    }

    pub(crate) fn of_recipients(addresses: Vec<String>) -> Self {
        Self {
            recipients: Some(addresses),
            ..Self::from(Code::RecipientsRefused)
        }
    }

    pub(crate) fn code(&self) -> Code {
        self.code
    }

    fn status(&self) -> StatusCode {
        match self.code {
            Code::BadRequest => StatusCode::BAD_REQUEST,
            Code::WrongOrigin => StatusCode::FORBIDDEN,
            Code::NotFound | Code::NoFolder => StatusCode::NOT_FOUND,
            Code::FolderChanged | Code::NoTrash | Code::NoSending | Code::OriginalGone => {
                StatusCode::CONFLICT
            }
            Code::UploadGone => StatusCode::GONE,
            Code::LetterTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Code::RecipientsRefused | Code::LetterRefused => StatusCode::UNPROCESSABLE_ENTITY,
            Code::WrongMethod => StatusCode::METHOD_NOT_ALLOWED,
            Code::SignInFailed | Code::SignedOut => StatusCode::UNAUTHORIZED,
            Code::TooManyAttempts | Code::TooManyStreams => StatusCode::TOO_MANY_REQUESTS,
            Code::MailUnavailable | Code::TooSlow | Code::TryLater => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            Code::NoRoom => StatusCode::INSUFFICIENT_STORAGE,
            Code::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl From<Code> for Failure {
    fn from(code: Code) -> Self {
        Self {
            code,
            retry_after: None,
            recipients: None,
        }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        tracing::error!(%error, "the state directory could not be used");
        Code::Internal.into()
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let wait = self.retry_after.map(HeaderValue::from);
        let mut response = (self.status(), Json(self)).into_response();
        if let Some(wait) = wait {
            response.headers_mut().insert(RETRY_AFTER, wait);
        }
        response
    }
}
