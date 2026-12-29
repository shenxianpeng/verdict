//! What an agent is told, in the form of docs/protocol: one object for every
//! request, with what to do next.

use crate::config;
use crate::engine::{self, Verdict};
use crate::inputs;
use crate::queue::{End, Incident, Reply, Submitted};
use crate::report::Finding;
use regex::Regex;
use serde::Serialize;
use std::sync::LazyLock;

/// More problems than this follow from the same cause.
const SHOWN: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Passed,
    Failed,
    BaseBroken,
    Unknown,
    Queued,
    Busy,
    Accepted,
    Refused,
    Conflict,
    Replaced,
    NeedsApproval,
    Repair,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Do {
    Done,
    Fix,
    Merge,
    Repair,
    Wait,
    Retry,
    Leave,
    Stop,
}

#[derive(Debug, Serialize)]
pub struct Next {
    action: Do,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    command: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after_seconds: Option<u64>,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    reference: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Message {
    protocol: &'static str,
    result: Outcome,
    /// The same request, with the same code, can get another answer.
    retryable: bool,
    next: Next,
    #[serde(skip_serializing_if = "Option::is_none")]
    change: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    incident: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    checks: Vec<Check>,
    #[serde(skip_serializing_if = "Option::is_none")]
    counts: Option<Counts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    queue: Option<Line>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    files: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reasons: Vec<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

#[derive(Debug, Serialize)]
struct Counts {
    passed: usize,
    reused: usize,
    total: usize,
}

#[derive(Debug, Serialize)]
struct Line {
    #[serde(skip_serializing_if = "Option::is_none")]
    ahead: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    open: Vec<String>,
}

/// Why a person has to agree.
#[derive(Debug, Serialize)]
struct Reason {
    code: &'static str,
    message: &'static str,
    file: String,
}

#[derive(Debug, Serialize)]
struct Check {
    name: String,
    result: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    problems: Vec<Problem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    more: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    log: Option<String>,
}

#[derive(Debug, Default, Serialize)]
struct Problem {
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    column: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    test: Option<String>,
    message: String,
    fingerprint: String,
    /// The fingerprint only stands for the check.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    coarse: bool,
}

impl Message {
    fn new(result: Outcome, action: Do, command: &[&str]) -> Self {
        let command = match command {
            [] => vec![],
            _ => std::iter::once("temsel").chain(command.iter().copied()).map(String::from).collect(),
        };
        Message {
            protocol: "temsel/1",
            result,
            retryable: matches!(action, Do::Wait | Do::Retry),
            next: Next { action, command, after_seconds: None, reference: None },
            change: None,
            incident: None,
            checks: vec![],
            counts: None,
            queue: None,
            files: vec![],
            reasons: vec![],
            note: None,
        }
    }

    pub fn run(answers: &[engine::Answer], rev: Option<&str>) -> Self {
        let of = |verdict| answers.iter().find(|a| a.verdict == verdict).map(|a| a.check.as_str());
        let mut message = if let Some(check) = of(Verdict::Yours) {
            // What is tried next is the repaired working tree, not the commit.
            Message::new(Outcome::Failed, Do::Fix, &run(check))
        } else if let Some(check) = of(Verdict::Unknown) {
            let mut message = Message::new(Outcome::Unknown, Do::Retry, &run(check));
            message.next.command.extend(rev.map(|rev| format!("--rev={rev}")));
            message
        } else if of(Verdict::BaseBroken).is_some() {
            Message::new(Outcome::BaseBroken, Do::Leave, &[])
        } else {
            Message::new(Outcome::Passed, Do::Done, &[])
        };
        for answer in answers {
            let result = match answer.verdict {
                Verdict::Pass => continue,
                Verdict::Flaky => "flaky",
                Verdict::Yours => "failed",
                Verdict::BaseBroken => "base_broken",
                Verdict::Unknown => "unknown",
            };
            message.checks.push(Check::new(&answer.check, result, &answer.findings, answer.note.as_deref(), answer.log.as_deref()));
        }
        message.counts = Some(Counts {
            passed: answers.iter().filter(|a| matches!(a.verdict, Verdict::Pass | Verdict::Flaky)).count(),
            reused: answers.iter().filter(|a| a.reused).count(),
            total: answers.len(),
        });
        message
    }

    pub fn submitted(submitted: &Submitted) -> Self {
        let whole = |seconds: Option<f64>| seconds.map(|s| s.max(1.0).round() as u64);
        match submitted {
            Submitted::Queued { id, ahead, seconds } => {
                let mut message = Message::waits(*id, None);
                message.next.after_seconds = whole(*seconds);
                message.queue = Some(Line { ahead: Some(*ahead), open: vec![] });
                message
            }
            Submitted::TooMany { open, seconds } => {
                let mut message = Message::new(Outcome::Busy, Do::Retry, &["submit"]);
                message.next.after_seconds = whole(*seconds);
                message.queue = Some(Line { ahead: None, open: open.iter().map(|id| change(*id)).collect() });
                message
            }
        }
    }

    /// No answer yet. While an incident is open, that is what it waits for.
    pub fn waits(id: i64, incident: Option<&Incident>) -> Self {
        let mut message = Message::new(Outcome::Queued, Do::Wait, &["wait", &change(id)]);
        message.change = Some(change(id));
        message.incident = incident.map(|open| format!("i-{}", open.id));
        message
    }

    /// `onto` is what to merge when it conflicts.
    pub fn reply(id: i64, reply: &Reply, onto: &str) -> Self {
        let check = reply.check.as_deref().unwrap_or_default();
        let mut message = match reply.end {
            End::Accepted => Message::new(Outcome::Accepted, Do::Done, &[]),
            End::Replaced => Message::new(Outcome::Replaced, Do::Done, &[]),
            End::Refused => Message::new(Outcome::Refused, Do::Fix, &run(check)),
            End::Conflict => Message::new(Outcome::Conflict, Do::Merge, &["submit"]),
            End::Passed => Message::new(Outcome::Passed, Do::Done, &[]),
            End::NeedsApproval => Message::new(Outcome::NeedsApproval, Do::Leave, &[]),
            End::Unknown => Message::new(Outcome::Unknown, Do::Retry, &["submit"]),
        };
        message.change = Some(change(id));
        match reply.end {
            End::Refused => message.checks.push(Check::new(check, "failed", &reply.findings, reply.note.as_deref(), reply.log.as_deref())),
            End::Conflict => {
                message.next.reference = Some(onto.into());
                message.files = reply.files.clone();
            }
            End::NeedsApproval => {
                let reason = |file: &String| Reason { code: "gate_changed", message: "changes what is checked", file: file.clone() };
                message.reasons = reply.files.iter().map(reason).collect();
            }
            End::Unknown => {
                if reply.check.is_some() {
                    message.checks.push(Check::new(check, "unknown", &[], reply.findings.first().map(|f| f.message.as_str()), reply.log.as_deref()));
                }
                message.note = reply.note.clone();
            }
            End::Accepted | End::Replaced | End::Passed => {}
        }
        message
    }

    pub fn repair(id: i64, incident: &Incident, onto: &str) -> Self {
        let name = format!("i-{}", incident.id);
        let mut message = Message::new(Outcome::Repair, Do::Repair, &["submit", "--repairs", &name]);
        message.next.reference = Some(onto.into());
        message.change = Some(change(id));
        message.incident = Some(name);
        message.checks.push(Check::new(&incident.check, "failed", &incident.findings, None, incident.log.as_deref()));
        message
    }

    /// No answer, because the service cannot be reached.
    pub fn unreachable(command: &[&str], text: &str) -> Self {
        let mut message = Message::new(Outcome::Unknown, Do::Retry, command);
        message.next.after_seconds = Some(30);
        message.note = Some(text.into());
        message
    }

    pub fn error(text: &str) -> Self {
        Message { note: Some(text.trim().into()), ..Message::new(Outcome::Error, Do::Stop, &[]) }
    }
}

impl Check {
    fn new(name: &str, result: &'static str, findings: &[Finding], note: Option<&str>, log: Option<&str>) -> Self {
        Check {
            name: name.into(),
            result,
            problems: findings.iter().take(SHOWN).map(|f| Problem::new(name, f)).collect(),
            more: findings.len().checked_sub(SHOWN).filter(|more| *more > 0),
            note: note.map(String::from),
            log: log.map(String::from),
        }
    }
}

impl Problem {
    fn new(check: &str, finding: &Finding) -> Self {
        static AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([^:]+?)(?::(\d+)(?::(\d+))?|\((\d+),(\d+)\))$").unwrap());
        let mut problem = Problem { message: finding.message.clone(), ..Problem::default() };
        let place = finding.place.strip_prefix("./").unwrap_or(&finding.place);
        let place = inputs::inside(place).unwrap_or(place);
        let number = |text: regex::Match| text.as_str().parse().ok().filter(|n| *n > 0);
        if let Some(at) = AT.captures(place) {
            problem.file = Some(at[1].into());
            problem.line = at.get(2).or(at.get(4)).and_then(number);
            problem.column = at.get(3).or(at.get(5)).and_then(number);
        } else if finding.certain || place.ends_with(".py") {
            // Only compilers and the like are certain, and they name files.
            problem.file = Some(place.into()).filter(|p: &String| !p.is_empty());
        } else if !place.is_empty() {
            problem.test = Some(place.into());
        }
        let place = problem.file.as_deref().or(problem.test.as_deref());
        problem.coarse = place.is_none();
        problem.fingerprint = fingerprint(check, place, &finding.message);
        problem
    }
}

/// The same for the same problem, whoever asks and wherever its line moved.
/// docs/protocol says how it is made; another way needs another `v`.
fn fingerprint(check: &str, place: Option<&str>, message: &str) -> String {
    // Tools make up new names for these each time.
    static MADE_UP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(^|[^\w./-])(?:/private)?(?:/var)?/tmp/[^\s:;,()\[\]<>'"`‘’“”]+|\b[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}\b"#).unwrap()
    });
    static PLACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(?[\w./-]*[./][\w./-]*:\d+(?::\d+)?\)?").unwrap());
    static WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").unwrap());
    static HOME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/(?:root|(?:home|Users)/[^/\s]+)/").unwrap());
    let text = match place {
        None => format!("check {check}"),
        Some(place) => {
            let place = MADE_UP.replace_all(place, "${1}#");
            let message = MADE_UP.replace_all(message, "${1}#");
            let message = PLACES.replace_all(&message, "");
            let message = WORDS.replace_all(&message, |word: &regex::Captures| match varies(&word[0]) {
                true => "#".to_string(),
                false => word[0].to_string(),
            });
            let text = format!("{place}\n{}", message.split_whitespace().collect::<Vec<_>>().join(" "));
            HOME.replace_all(&text, "~/").into_owned()
        }
    };
    format!("v1:{}", &inputs::hash(text.as_bytes())[..16])
}

/// Runs one check, or all when temsel.toml itself is what fails.
fn run(check: &str) -> Vec<&str> {
    if check == config::FILE { vec!["run"] } else { vec!["run", check] }
}

/// Whether a word is a number, or a hash or an id in hexadecimal.
fn varies(word: &str) -> bool {
    let digit = |c: char| c.is_ascii_digit();
    word.starts_with(digit) || (word.len() >= 8 && word.contains(digit) && word.chars().all(|c| c.is_ascii_hexdigit()))
}

fn change(id: i64) -> String {
    format!("c-{id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(place: &str, message: &str, certain: bool) -> Problem {
        Problem::new("unit", &Finding { place: place.into(), message: message.into(), certain })
    }

    #[test]
    fn places() {
        let p = problem("./src/a.c:3:20", "error: x", true);
        assert_eq!((p.file.as_deref(), p.line, p.column), (Some("src/a.c"), Some(3), Some(20)));
        let p = problem("/work/a.ts(4,5)", "error TS1: x", true);
        assert_eq!((p.file.as_deref(), p.line, p.column), (Some("a.ts"), Some(4), Some(5)));
        assert_eq!(problem("a.c", "undefined reference to `f'", true).file.as_deref(), Some("a.c"));
        for test in ["Suite.Case", "a::b", "tests/t.py::test_x", "Inst/Suite.Case/0"] {
            assert_eq!(problem(test, "", false).test.as_deref(), Some(test));
        }
        assert!(problem("", "the end", false).coarse);
    }

    #[test]
    fn a_fingerprint_follows_the_problem() {
        let print = |place, message| problem(place, message, true).fingerprint;
        let same = [
            (("a.c:1:2", "error: x"), ("a.c:9:4", "error: x")),
            (("a::b", "expected 1, got 2 (src/a.rs:9:5)"), ("a::b", "expected 1, got 3 (src/a.rs:11:5)")),
            (("a::b", "took 12ms at 0x7f"), ("a::b", "took 9ms at 0x80")),
            (("a::b", "no /var/tmp/.tmpDejSO1/x, log a78692c3b7"), ("a::b", "no /var/tmp/.tmpQ2b/x, log f00d1234ab")),
            (("a::b", "no '/tmp/tmpab_c/x'"), ("a::b", "no '/tmp/tmpzz_9/x'")),
            (("/tmp/ccAbCd.o", "undefined reference to `f'"), ("/tmp/ccXyZw.o", "undefined reference to `f'")),
            (("a::b", "id fa3b1c2d-a1b2-c3d4-e5f6-a1b2c3d4e5f6"), ("a::b", "id 0a3b1c2d-b1b2-d3d4-f5f6-b1b2c3d4e5f6")),
            (("/root/.cargo/x.rs:1", "error: x"), ("/home/me/.cargo/x.rs:1", "error: x")),
        ];
        for ((place, message), (other_place, other_message)) in same {
            assert_eq!(print(place, message), print(other_place, other_message), "{place} {message}");
        }
        let differ = [
            (("a.c:1:2", "error: x"), ("b.c:1:2", "error: x")),
            (("a.c:1:2", "error: x1"), ("a.c:1:2", "error: x2")),
            (("tests/tmp/a.c:1", "x"), ("tests/tmp/b.c:1", "x")),
            (("a.c:1", "no deadbeef"), ("a.c:1", "no feedface")),
            (("a.c:1", "no utf8_a1"), ("a.c:1", "no utf8_b1")),
            (("t::test_1", ""), ("t::test_2", "")),
            (("a.rs:1", "error[E0308]: x"), ("a.rs:1", "error[E0425]: x")),
        ];
        for ((place, message), (other_place, other_message)) in differ {
            assert_ne!(print(place, message), print(other_place, other_message), "{place} {message}");
        }
    }

    #[test]
    fn a_fingerprint_does_not_change_with_the_program() {
        // Agents and the gate keep them. If this fails, count up the `v`.
        assert_eq!(problem("src/a.c:3:20", "error: ‘x1’ undeclared", true).fingerprint, "v1:bb5a056e68a37e99");
    }
}
