#![cfg(target_os = "linux")]

use std::fs::read_to_string;
use std::io::Write;
use std::process::{Child, Command, Output, Stdio};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_keel-webmail");
const LETTER: usize = 1024 * 1024;

fn started() -> Child {
    Command::new(PROGRAM)
        .arg("clean-letter")
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn cleaned(html: &str) -> (Output, Duration) {
    let start = Instant::now();
    let mut child = started();
    let mut input = child.stdin.take().unwrap();
    let sent = format!("{{}}\n{html}");
    let sender = spawn(move || input.write_all(sent.as_bytes()).is_ok());
    let output = child.wait_with_output().unwrap();
    let took = start.elapsed();
    sender.join().unwrap();
    (output, took)
}

#[test]
fn a_letter_that_unfolds_ends_its_own_process_soon() {
    let fonts: String = (0..150).map(|at| format!("<font a{at}>")).collect();
    let formula = "<math><annotation-xml encoding=\"text/html\"><section>";
    let attributes: String = (0..75_000).map(|at| format!("<html a{at}>")).collect();
    for (name, html) in [
        (
            "formatting inside a formula",
            format!(
                "{formula}{fonts}</section>{}",
                "<nav>x</nav>".repeat(19_000)
            ),
        ),
        (
            "a mark of order before a comment",
            format!("{}<\u{feff}!--{}", "a".repeat(255), "<div>".repeat(200_000)),
        ),
        ("repeated attributes", attributes),
        ("nesting", "<div>".repeat(200_000)),
    ] {
        assert!(html.len() <= LETTER + 300, "{name}");
        let (output, took) = cleaned(&html);
        assert!(!output.status.success(), "{name}: {}", output.status);
        assert!(took < Duration::from_millis(2500), "{name}: {took:?}");
        println!("{name}: {} after {took:?}", output.status);
    }
}

#[test]
fn a_large_table_is_cleaned() {
    let row = "<tr><td style=\"padding:4px;color:#102030\">A line of a long report</td>\
               <td align=\"right\"><a href=\"https://example.org/\">1 024,00</a></td></tr>";
    let rows = row.repeat(LETTER / row.len() - 1);
    let (output, took) = cleaned(&format!("<table>{rows}</table>"));
    println!("{} after {took:?}", output.status);
    assert!(output.status.success(), "{}", output.status);
    let answer = String::from_utf8(output.stdout).unwrap();
    let (head, html) = answer.split_once('\n').unwrap();
    assert_eq!(head, "{\"has_remote_pictures\":false,\"pictures\":[]}");
    assert_eq!(
        html.matches("<tr>").count(),
        rows.matches("<tr>").count(),
        "every row is there"
    );
}

#[test]
fn what_is_not_a_letter_is_refused() {
    let mut child = started();
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success() && output.stdout.is_empty());
}

#[test]
fn the_limits_stand_before_a_letter_is_read() {
    let mut child = started();
    let about = |what: &str| read_to_string(format!("/proc/{}/{what}", child.id())).unwrap();
    let limit = |name: &str| {
        let limits = about("limits");
        let line = limits.lines().find_map(|line| line.strip_prefix(name));
        let values = line.unwrap().split_whitespace().take(2);
        values.map(str::to_owned).collect::<Vec<_>>()
    };
    let since = Instant::now();
    while limit("Max core file size") != ["0", "0"] || about("oom_score_adj") != "1000\n" {
        assert!(since.elapsed() < Duration::from_secs(10));
        sleep(Duration::from_millis(10));
    }
    assert_eq!(limit("Max data size"), ["67108864", "67108864"]);
    assert_eq!(limit("Max cpu time"), ["1", "1"]);
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn the_command_is_not_offered() {
    let output = Command::new(PROGRAM).arg("--help").output().unwrap();
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(
        help.contains("serve") && !help.contains("clean-letter"),
        "{help}"
    );
}
