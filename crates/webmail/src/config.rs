use std::io;
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub socket: PathBuf,
    pub imap_socket: PathBuf,
    pub smtp_socket: Option<PathBuf>,
    pub state_dir: PathBuf,
    #[serde(default)]
    pub base_path: BasePath,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub log: Log,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub failures_per_address: NonZeroU32,
    pub failures_per_mailbox: NonZeroU32,
    pub mail_connections: NonZeroUsize,
    pub http_connections: NonZeroUsize,
    pub recheck_seconds: NonZeroU32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            failures_per_address: const { NonZeroU32::new(20).unwrap() },
            failures_per_mailbox: const { NonZeroU32::new(10).unwrap() },
            mail_connections: const { NonZeroUsize::new(60).unwrap() },
            http_connections: const { NonZeroUsize::new(512).unwrap() },
            recheck_seconds: const { NonZeroU32::new(30).unwrap() },
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Log {
    pub level: Level,
    pub format: LogFormat,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    #[default]
    Json,
    Text,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(try_from = "String")]
pub struct BasePath(String);

impl BasePath {
    pub fn prefix(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }
}

impl TryFrom<String> for BasePath {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if text == "/" {
            return Ok(Self::default());
        }
        let is_plain = text.strip_prefix('/').is_some_and(|rest| {
            rest.split('/').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            })
        });
        if is_plain {
            Ok(Self(text))
        } else {
            Err(
                "base_path is / or a path such as /webmail, of letters, digits, - and _, without a slash at the end",
            )
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{path} is not valid configuration: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_yaml_ng::Error,
    },
    #[error("the value of \"{key}\" in {path} is unusable: {reason}")]
    Invalid {
        path: PathBuf,
        key: &'static str,
        reason: &'static str,
    },
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::parse(path, &text)
    }

    fn parse(path: &Path, text: &str) -> Result<Self, ConfigError> {
        let config: Self = serde_yaml_ng::from_str(text).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })?;
        for (key, value) in [
            ("socket", &config.socket),
            ("imap_socket", &config.imap_socket),
            ("state_dir", &config.state_dir),
        ]
        .into_iter()
        .chain(config.smtp_socket.iter().map(|own| ("smtp_socket", own)))
        {
            if !value.is_absolute() {
                return Err(ConfigError::Invalid {
                    path: path.to_owned(),
                    key,
                    reason: "it is not an absolute path",
                });
            }
        }
        if config.limits.mail_connections.get() < 2 {
            return Err(ConfigError::Invalid {
                path: path.to_owned(),
                key: "limits.mail_connections",
                reason: "sign-ins and sessions need at least one connection each",
            });
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: &str =
        "socket: /run/w/http.sock\nimap_socket: /run/m/imap.sock\nstate_dir: /var/lib/w\n";

    fn parse(more: &str) -> Result<Config, String> {
        Config::parse(Path::new("config.yaml"), &format!("{WHOLE}{more}"))
            .map_err(|error| error.to_string())
    }

    #[test]
    fn what_is_left_out_takes_its_default() {
        let config = parse("").unwrap();
        assert!(config.base_path.is_root());
        assert_eq!(config.smtp_socket, None);
        assert_eq!(config.limits.failures_per_address.get(), 20);
        assert_eq!(config.limits.failures_per_mailbox.get(), 10);
        assert_eq!(config.limits.mail_connections.get(), 60);
        assert_eq!(config.limits.http_connections.get(), 512);
        assert_eq!(config.limits.recheck_seconds.get(), 30);
        assert_eq!(config.log, Log::default());
    }

    #[test]
    fn a_wrong_file_is_refused_with_the_name_of_the_field() {
        for (more, field) in [
            (
                "limits:\n  failures_per_address: many\n",
                "limits.failures_per_address",
            ),
            (
                "limits:\n  mail_connections: 0\n",
                "limits.mail_connections",
            ),
            (
                "limits:\n  mail_connections: 1\n",
                "limits.mail_connections",
            ),
            ("log:\n  level: loud\n", "log.level"),
            ("base_path: webmail\n", "base_path"),
            ("smtp_socket: submit.sock\n", "smtp_socket"),
            ("colour: red\n", "colour"),
        ] {
            let error = parse(more).unwrap_err();
            assert!(error.contains(field), "{field}: {error}");
        }
        let missing = Config::parse(Path::new("config.yaml"), "socket: /a\n").unwrap_err();
        assert!(missing.to_string().contains("imap_socket"));
        let relative = WHOLE.replace("/var/lib/w", "lib");
        let error = Config::parse(Path::new("config.yaml"), &relative).unwrap_err();
        assert!(error.to_string().contains("state_dir"));
    }

    #[test]
    fn a_base_path_is_the_root_or_a_plain_path() {
        for (text, prefix) in [("/", ""), ("/webmail", "/webmail"), ("/a/b", "/a/b")] {
            let base = BasePath::try_from(text.to_owned()).unwrap();
            assert_eq!(base.prefix(), prefix);
        }
        for text in [
            "",
            "webmail",
            "/webmail/",
            "//",
            "/a/../b",
            "/a;b",
            "/{a}",
            "/a b",
        ] {
            assert!(BasePath::try_from(text.to_owned()).is_err(), "{text}");
        }
    }
}
