use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use keel_webmail::has_page;

const PROGRAM: &str = env!("CARGO_BIN_EXE_keel-webmail");

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

fn status(socket: &Path, path: &str) -> String {
    let mut stream = UnixStream::connect(socket).unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nhost: mail.example.org\r\nx-real-ip: 192.0.2.1\r\nconnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).unwrap();
    let line = answer.split(|byte| *byte == b'\r').next().unwrap();
    String::from_utf8(line.to_vec()).unwrap()
}

#[test]
fn a_program_without_the_page_says_so_and_answers_the_api() {
    let home = tempfile::tempdir().unwrap();
    let at = |name: &str| home.path().join(name);
    let config = format!(
        "socket: {}\nimap_socket: {}\nstate_dir: {}\nbase_path: /webmail\n",
        at("http").display(),
        at("imap").display(),
        at("state").display(),
    );
    std::fs::write(at("config.yaml"), config).unwrap();
    let mut running = Running(
        Command::new(PROGRAM)
            .args(["serve", "--config"])
            .arg(at("config.yaml"))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let journal = BufReader::new(running.0.stderr.take().unwrap());
    let mut lines = journal.lines().map(Result::unwrap);
    let before: Vec<_> = lines
        .by_ref()
        .take_while(|line| !line.contains("listening"))
        .collect();
    let told = before
        .iter()
        .filter(|line| line.contains("without the page"));
    assert_eq!(told.count(), usize::from(!has_page()), "{before:?}");
    let page = if has_page() { "200" } else { "404" };
    assert!(status(&at("http"), "/webmail/").contains(page));
    assert!(status(&at("http"), "/webmail/api/me").contains("401"));
}
