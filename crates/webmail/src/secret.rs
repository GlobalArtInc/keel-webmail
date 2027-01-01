use std::fmt;
use std::io;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Deserializer};
use zeroize::Zeroizing;

#[derive(Clone)]
pub(crate) struct Secret(Zeroizing<String>);

impl Secret {
    pub(crate) fn new(text: String) -> Self {
        Self(Zeroizing::new(text))
    }

    pub(crate) fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("[hidden]")
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        String::deserialize(input).map(Self::new)
    }
}

pub(crate) struct Token<const N: usize>(Zeroizing<[u8; N]>);

impl<const N: usize> Token<N> {
    pub(crate) fn fresh() -> io::Result<Self> {
        let mut bytes = Zeroizing::new([0; N]);
        SystemRandom::new()
            .fill(&mut bytes[..])
            .map_err(|_| io::Error::other("the system gave no random bytes"))?;
        Ok(Self(bytes))
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        if text.len() != (N * 4).div_ceil(3) {
            return None;
        }
        let bytes = Zeroizing::new(URL_SAFE_NO_PAD.decode(text).ok()?);
        Some(Self(Zeroizing::new(bytes.as_slice().try_into().ok()?)))
    }

    pub(crate) fn text(&self) -> Zeroizing<String> {
        Zeroizing::new(URL_SAFE_NO_PAD.encode(&self.0[..]))
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0[..]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Digest([u8; 32]);

impl Digest {
    pub(crate) fn of(bytes: &[u8]) -> Self {
        let mut out = [0; 32];
        out.copy_from_slice(digest(&SHA256, bytes).as_ref());
        Self(out)
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(out, "{byte:02x}"))
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::sync::LazyLock;

    use super::Token;

    pub(crate) static RIGHT: LazyLock<String> = LazyLock::new(random);
    pub(crate) static WRONG: LazyLock<String> = LazyLock::new(random);
    pub(crate) static NEW: LazyLock<String> = LazyLock::new(random);

    fn random() -> String {
        Token::<16>::fresh().unwrap().text().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_never_printed() {
        let secret = Secret::new("hunter2".to_owned());
        assert_eq!(format!("{secret:?}"), "[hidden]");
    }

    #[test]
    fn a_token_is_read_back_only_whole() {
        let token = Token::<16>::fresh().unwrap();
        let text = token.text();
        assert_eq!(Token::<16>::parse(&text).unwrap().bytes(), token.bytes());
        assert!(Token::<16>::parse(&text[1..]).is_none());
        assert!(Token::<16>::parse(&text.replace(&text[..1], "!")).is_none());
        assert!(Token::<32>::parse(&text).is_none());
    }

    #[test]
    fn a_digest_is_hexadecimal() {
        assert!(Digest::of(b"").to_string().starts_with("e3b0c44298fc1c14"));
    }
}
