use std::fmt;
use std::net::Ipv6Addr;

use crate::secret::Digest;

const OWN_NAME: &str = "webmail.";
const LOCAL_MAX: usize = 64;
const DOMAIN_MAX: usize = 253;
const LABEL_MAX: usize = 63;
const LOCAL_MARKS: &[u8] = b".!#$&'+-/=?^_`{|}~";
const HTTPS: u16 = 443;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Host {
    name: String,
    port: u16,
}

impl Host {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let text = text.to_ascii_lowercase();
        let (name, port) = match text.rfind(':') {
            Some(at) if !text.ends_with(']') => (&text[..at], port_of(&text[at + 1..])?),
            _ => (text.as_str(), HTTPS),
        };
        (is_domain(name) || is_literal(name)).then(|| Self {
            name: name.to_owned(),
            port,
        })
    }

    pub(crate) fn origin(&self) -> String {
        match self.port {
            HTTPS => format!("https://{}", self.name),
            port => format!("https://{}:{port}", self.name),
        }
    }

    pub(crate) fn is_literal(&self) -> bool {
        is_literal(&self.name)
    }

    fn mail_domain(&self) -> Option<&str> {
        self.name.strip_prefix(OWN_NAME)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Address(String);

impl Address {
    pub(crate) fn complete(login: &str, host: &Host) -> Option<Self> {
        let login = login.trim();
        match login.contains('@') {
            true => Self::parse(login),
            false => Self::parse(&format!("{login}@{}", host.mail_domain()?)),
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        let text = text.to_ascii_lowercase();
        let (local, domain) = text.split_once('@')?;
        let is_local = (1..=LOCAL_MAX).contains(&local.len())
            && local
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || LOCAL_MARKS.contains(&byte));
        (is_local && is_domain(domain)).then_some(Self(text))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn digest(&self) -> Digest {
        Digest::of(self.0.as_bytes())
    }
}

impl fmt::Display for Address {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

fn port_of(text: &str) -> Option<u16> {
    let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    is_number.then(|| text.parse().ok()).flatten()
}

fn is_literal(name: &str) -> bool {
    name.strip_prefix('[')
        .and_then(|name| name.strip_suffix(']'))
        .is_some_and(|name| name.parse::<Ipv6Addr>().is_ok())
}

fn is_domain(name: &str) -> bool {
    (1..=DOMAIN_MAX).contains(&name.len())
        && name.split('.').all(|label| {
            (1..=LABEL_MAX).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete(login: &str, host: &str) -> Option<String> {
        Address::complete(login, &Host::parse(host).unwrap()).map(|address| address.to_string())
    }

    #[test]
    fn a_login_without_a_domain_takes_it_from_the_name_of_the_client() {
        for (login, host, whole) in [
            ("anna", "webmail.example.org", Some("anna@example.org")),
            (
                " Anna ",
                "webmail.example.org:8443",
                Some("anna@example.org"),
            ),
            (
                "Anna@Example.net",
                "webmail.example.org",
                Some("anna@example.net"),
            ),
            ("anna", "panel.example.org:1500", None),
            (
                "anna@example.org",
                "panel.example.org:1500",
                Some("anna@example.org"),
            ),
        ] {
            assert_eq!(complete(login, host).as_deref(), whole, "{login} at {host}");
        }
    }

    #[test]
    fn a_login_that_is_not_one_plain_address_is_refused() {
        for login in [
            "",
            "@example.org",
            "anna@",
            "a@b@example.org",
            "anna*master@example.org",
            "an na@example.org",
            "anna\r\n@example.org",
            "\"anna\"@example.org",
            "anna@-example.org",
            "anna@example..org",
        ] {
            assert_eq!(complete(login, "webmail.example.org"), None, "{login:?}");
        }
    }

    #[test]
    fn a_host_is_a_name_with_an_optional_port() {
        for (text, origin) in [
            ("Panel.example.org:1500", "https://panel.example.org:1500"),
            ("panel.example.org:443", "https://panel.example.org"),
            ("192.0.2.7", "https://192.0.2.7"),
            ("[2001:DB8::1]:1500", "https://[2001:db8::1]:1500"),
            ("[2001:db8::1]", "https://[2001:db8::1]"),
        ] {
            assert_eq!(Host::parse(text).unwrap().origin(), origin);
        }
        for text in [
            "",
            "a b",
            "a;b",
            "a.org:",
            "a.org:+1",
            "a.org:99999",
            "a.org/x",
            "::1",
            "[::1",
            "[::1]x",
            "[fe80::1%eth0]:1",
            "[192.0.2.7]:1",
        ] {
            assert!(Host::parse(text).is_none(), "{text}");
        }
    }
}
