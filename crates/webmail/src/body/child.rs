use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;
use tokio::try_join;

use super::clean::{self, Cleaned, Pictures};

const WITHIN: Duration = Duration::from_secs(2);
const ANSWER_MAX: usize = 4 * 1024 * 1024;
const CPU_SECONDS: u64 = 1;
#[cfg(target_os = "linux")]
const MEMORY: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cleaner {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Told {
    has_remote_pictures: bool,
    pictures: BTreeSet<String>,
}

pub fn clean_letter() -> ExitCode {
    match served() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("the letter was not cleaned: {error}");
            ExitCode::FAILURE
        }
    }
}

fn served() -> io::Result<()> {
    hold_back()?;
    let mut sent = Vec::new();
    io::stdin().lock().read_to_end(&mut sent)?;
    let answer = answered(&sent)?;
    drop(sent);
    let mut out = io::stdout().lock();
    out.write_all(&answer)?;
    out.flush()
}

#[cfg(target_os = "linux")]
fn hold_back() -> io::Result<()> {
    use rustix::process::{DumpableBehavior, set_dumpable_behavior};

    limit(Resource::Data, MEMORY)?;
    limit(Resource::Cpu, CPU_SECONDS)?;
    limit(Resource::Core, 0)?;
    if let Err(error) = std::fs::write("/proc/self/oom_score_adj", "1000") {
        eprintln!("the system would not end this process first: {error}");
    }
    set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn hold_back() -> io::Result<()> {
    limit(Resource::Cpu, CPU_SECONDS)?;
    limit(Resource::Core, 0)
}

fn limit(resource: Resource, most: u64) -> io::Result<()> {
    let most = getrlimit(resource)
        .maximum
        .map_or(most, |own| own.min(most));
    let both = Rlimit {
        current: Some(most),
        maximum: Some(most),
    };
    Ok(setrlimit(resource, both)?)
}

fn question(html: &str, pictures: &Pictures) -> io::Result<Vec<u8>> {
    let mut sent = serde_json::to_vec(pictures)?;
    sent.reserve_exact(html.len() + 1);
    sent.push(b'\n');
    sent.extend_from_slice(html.as_bytes());
    Ok(sent)
}

fn answered(sent: &[u8]) -> io::Result<Vec<u8>> {
    let (head, html) = parted(sent)?;
    let cleaned = clean::cleaned(html, read(head)?);
    let mut answer = serde_json::to_vec(&Told {
        has_remote_pictures: cleaned.has_remote_pictures,
        pictures: cleaned.pictures,
    })?;
    answer.push(b'\n');
    answer.extend_from_slice(cleaned.html.as_bytes());
    Ok(answer)
}

fn understood(answer: &[u8]) -> io::Result<Cleaned> {
    let (head, html) = parted(answer)?;
    let told: Told = read(head)?;
    Ok(Cleaned {
        html: html.to_owned(),
        has_remote_pictures: told.has_remote_pictures,
        pictures: told.pictures,
    })
}

fn parted(bytes: &[u8]) -> io::Result<(&[u8], &str)> {
    let end = bytes.iter().position(|byte| *byte == b'\n');
    let end = end.ok_or(io::ErrorKind::InvalidData)?;
    let html = str::from_utf8(&bytes[end + 1..]).map_err(io::Error::other)?;
    Ok((&bytes[..end], html))
}

fn read<T: DeserializeOwned>(head: &[u8]) -> io::Result<T> {
    serde_json::from_slice(head).map_err(|_| io::ErrorKind::InvalidData.into())
}

impl Cleaner {
    pub(crate) async fn works(&self) -> bool {
        let (letter, pictures) = ("<p>a</p><script>b</script>", Pictures::new());
        let cleaned = self.cleaned(letter, &pictures).await;
        cleaned.is_some_and(|cleaned| cleaned.html == "<p>a</p>")
    }

    pub(super) async fn cleaned(&self, html: &str, pictures: &Pictures) -> Option<Cleaned> {
        match self.asked(html, pictures).await {
            Ok(cleaned) => Some(cleaned),
            Err(reason) => {
                tracing::warn!(%reason, "a letter was not cleaned");
                None
            }
        }
    }

    async fn asked(&self, html: &str, pictures: &Pictures) -> io::Result<Cleaned> {
        let sent = question(html, pictures)?;
        #[cfg(test)]
        if *self == Self::inside() {
            return understood(&answered(&sent)?);
        }
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let reason = match timeout(WITHIN, talked(&mut child, &sent)).await {
            Ok(Ok(answer)) => return understood(&answer),
            Ok(Err(error)) => error,
            Err(_) => io::ErrorKind::TimedOut.into(),
        };
        if let Err(error) = child.start_kill() {
            tracing::error!(%error, "the process that cleans a letter was not killed");
        }
        let status = child.wait().await?;
        Err(io::Error::other(format!("{reason}, {status}")))
    }

    #[cfg(test)]
    pub(crate) fn inside() -> Self {
        Self {
            program: PathBuf::new(),
            args: Vec::new(),
        }
    }
}

async fn talked(child: &mut Child, sent: &[u8]) -> io::Result<Vec<u8>> {
    let ends = child.stdin.take().zip(child.stdout.take());
    let (input, output) = ends.ok_or(io::ErrorKind::NotConnected)?;
    let ((), answer) = try_join!(told(input, sent), heard(output))?;
    match child.wait().await?.success() {
        true => Ok(answer),
        false => Err(io::Error::other("its process failed")),
    }
}

async fn told(mut input: ChildStdin, sent: &[u8]) -> io::Result<()> {
    input.write_all(sent).await
}

async fn heard(output: ChildStdout) -> io::Result<Vec<u8>> {
    let mut answer = Vec::new();
    let mut output = output.take(ANSWER_MAX as u64 + 1);
    output.read_to_end(&mut answer).await?;
    match answer.len() > ANSWER_MAX {
        true => Err(io::ErrorKind::FileTooLarge.into()),
        false => Ok(answer),
    }
}

#[cfg(test)]
mod tests {
    use super::super::clean::Picture;
    use super::*;

    const GOOD: &str = r#"printf '{"has_remote_pictures":true,"pictures":["2"]}\n<p>a</p>'"#;

    fn pictures() -> Pictures {
        let picture = Picture {
            path: "2".to_owned(),
            address: "part?part=2".to_owned(),
        };
        Pictures::from([("a\nb".to_owned(), picture)])
    }

    #[test]
    fn a_letter_and_its_answer_are_a_line_and_the_rest() {
        let html = "<img src=cid:a%0Ab>\n<img src=https://evil.example><script>a</script>";
        let sent = question(html, &pictures()).unwrap();
        assert!(sent.ends_with(html.as_bytes()));
        let answer = answered(&sent).unwrap();
        let (head, rest) = parted(&answer).unwrap();
        assert_eq!(head, br#"{"has_remote_pictures":true,"pictures":["2"]}"#);
        assert_eq!(rest, "<img src=\"part?part=2\">\n<img>");
        let cleaned = understood(&answer).unwrap();
        assert!(cleaned.html == rest && cleaned.has_remote_pictures);
        assert_eq!(cleaned.pictures, BTreeSet::from(["2".to_owned()]));
        for wrong in [&b""[..], b"{}", b"a\nb", b"[]\nb", b"{}\n\xff"] {
            assert!(answered(wrong).is_err(), "{}", wrong.escape_ascii());
            assert!(understood(wrong).is_err(), "{}", wrong.escape_ascii());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_a_whole_answer_of_a_process_that_ended_well_is_taken() {
        let long = "head -c 5000000 /dev/zero";
        for (script, is_taken) in [
            (format!("cat >/dev/null; {GOOD}"), true),
            (format!("cat >/dev/null; {GOOD}; exit 1"), false),
            (format!("cat >/dev/null; {GOOD}; kill -9 $$"), false),
            (format!("{GOOD}; exit 0"), false),
            (format!("{GOOD}; {long}"), false),
            (format!("cat >/dev/null; {GOOD}; {long}"), false),
            (format!("{GOOD}; exec sleep 60"), false),
            ("cat >/dev/null; printf 'a\\nb'".to_owned(), false),
            ("cat >/dev/null; printf '{'".to_owned(), false),
            ("cat >/dev/null".to_owned(), false),
        ] {
            let cleaner = Cleaner {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.clone().into()],
            };
            let letter = "a".repeat(1024 * 1024);
            let cleaned = cleaner.cleaned(&letter, &pictures()).await;
            assert_eq!(cleaned.is_some(), is_taken, "{script}");
            if let Some(cleaned) = cleaned {
                assert_eq!(cleaned.html, "<p>a</p>");
            }
        }
    }
}
