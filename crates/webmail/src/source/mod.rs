mod imap;

use async_trait::async_trait;

use crate::address::Address;
use crate::secret::Secret;

pub(crate) use imap::Imap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    SignIn,
    Session,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Denied,
    Unavailable(String),
}

impl Refusal {
    pub(crate) fn unavailable(reason: impl Into<String>) -> Self {
        Self::Unavailable(reason.into())
    }
}

#[async_trait]
pub(crate) trait Source: Send + Sync {
    async fn sign_in(
        &self,
        address: &Address,
        password: &Secret,
        purpose: Purpose,
    ) -> Result<Box<dyn Mailbox>, Refusal>;
}

#[async_trait]
pub(crate) trait Mailbox: Send {
    async fn sign_out(self: Box<Self>);
}
