//! From a long log to what went wrong.

use crate::inputs;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// `file:line`, or the name of a test, where the log gives one.
    pub place: String,
    pub message: String,
    /// The same input gives the same error, so running again cannot help.
    pub certain: bool,
}

impl Finding {
    /// The same for the same problem in another revision, where lines moved.
    pub fn key(&self) -> String {
        static NUMBERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"0x[0-9a-fA-F]+|\d+").unwrap());
        NUMBERS.replace_all(&format!("{} {}", self.place, self.message), "#").into_owned()
    }
}

struct Rule {
    pattern: Regex,
    /// Where the message is, if not on the same line.
    message: Next,
    certain: bool,
}

#[derive(Clone, Copy)]
enum Next {
    Same,
    /// The next line; the pattern has no message.
    Message,
    /// ` --> file:line` below an error of rustc.
    Place,
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |pattern: &str, message, certain| Rule { pattern: Regex::new(pattern).unwrap(), message, certain };
    vec![
        // gcc, clang, and others that write the same way
        rule(r"^(?P<place>[^\s:][^:]*:\d+(?::\d+)?): (?P<text>(?:fatal )?error: .+)$", Next::Same, true),
        rule(r"^(?P<place>\S+\(\d+,\d+\)): (?P<text>error TS\d+: .+)$", Next::Same, true),
        rule(
            r"^(?:.*/)?(?:ld|ld\.\w+|mold): (?:(?P<place>\S+?):)?.*?(?P<text>undefined (?:reference|symbol).+|multiple definition.+|duplicate symbol.+)$",
            Next::Same,
            true,
        ),
        rule(r"^(?P<place>\S+?):.*?(?P<text>undefined reference to .+)$", Next::Same, true),
        rule(r"^CMake Error at (?P<place>\S+:\d+).*$", Next::Message, true),
        // rustc; its last lines only count what came before
        rule(r"^(?P<text>error(?:\[E\d+\])?: .+)$", Next::Place, true),
        rule(r"^SUMMARY: (?P<text>\w+Sanitizer: .+)$", Next::Same, false),
        // tests
        rule(r"^thread '(?P<place>[^']+)'.* panicked at (?P<at>\S+?):?$", Next::Message, false),
        rule(r"^(?P<place>\S+:\d+): Failure$", Next::Message, false),
        rule(r"^\[  FAILED  \] (?P<place>[\w/]+\.[\w/]+)(?:, where .*)?(?: \(\d+ ms\))?$", Next::Same, false),
        rule(r"^(?:FAILED|ERROR) (?P<place>\S+::\S+|\S+\.py)(?: - (?P<text>.+))?$", Next::Same, false),
        rule(r"^--- FAIL: (?P<place>\S+)", Next::Same, false),
        rule(r"^test (?P<place>\S+) \.\.\. FAILED$", Next::Same, false),
        rule(r"^\d+ - (?P<place>\S+) \((?P<text>Failed|SEGFAULT|Timeout|Subprocess aborted|Not Run|ILLEGAL|Child aborted)\)", Next::Same, false),
        rule(r"^FAIL \[\s*[\d.]+s\] \(\s*\d+/\d+\) (?P<place>\S+ \S+)$", Next::Same, false),
        rule(r"^● (?P<place>.+ › .+)$", Next::Same, false),
        rule(r"^(?P<text>(?:\w+\.)*\w*(?:Error|Exception): .+)$", Next::Same, false),
    ]
});

/// What the log says went wrong, first things first, each once.
pub fn findings(log: &[u8]) -> Vec<Finding> {
    static COLOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[a-zA-Z]").unwrap());
    static SUM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^error: (aborting due to|could not compile|test failed|\d+ targets? failed|could not find `|process didn't exit)").unwrap()
    });
    let text = String::from_utf8_lossy(log);
    let text = COLOR.replace_all(&text, "");
    let lines: Vec<&str> = text.lines().collect();
    let mut found: Vec<Finding> = vec![];
    for (number, line) in lines.iter().enumerate() {
        if SUM.is_match(line) {
            continue;
        }
        let Some((rule, groups)) = RULES.iter().find_map(|rule| Some((rule, rule.pattern.captures(line.trim())?))) else { continue };
        let group = |name| groups.name(name).map_or("", |m| m.as_str()).to_string();
        let (mut place, mut message) = (group("place"), group("text"));
        if let Some(inside) = inputs::inside(&place) {
            place = inside.to_string();
        }
        let below = || lines[number + 1..].iter().take(6);
        match rule.message {
            Next::Same => {}
            Next::Message => {
                message = below()
                    .skip_while(|l| l.trim().is_empty())
                    .take(3)
                    .take_while(|l| !l.trim().is_empty() && !l.trim().starts_with("note: "))
                    .map(|l| l.trim())
                    .collect::<Vec<_>>()
                    .join("; ");
                if !group("at").is_empty() {
                    message = format!("{} ({})", message, group("at"));
                }
            }
            Next::Place => {
                if let Some(at) = below().find_map(|l| l.trim_start().strip_prefix("--> ")) {
                    place = at.trim().to_string();
                }
            }
        }
        message = shorten(&message);
        // The same failure is often told twice, in full and then in a list.
        let known = found.iter().any(|f| match message.is_empty() {
            true => place == f.place || place.ends_with(&format!(" {}", f.place)),
            false => f.place == place && f.message == message,
        });
        if !known {
            found.retain(|f| f.place != place || !f.message.is_empty());
            // An error that names no place is often the end of a run of tests.
            let certain = rule.certain && !place.is_empty();
            found.push(Finding { place, message, certain });
        }
    }
    found.sort_by_key(|f| (f.place.is_empty(), !f.certain, f.message.is_empty()));
    if found.is_empty() {
        let last: Vec<&str> = lines.iter().rev().filter(|l| !l.trim().is_empty()).take(5).copied().collect();
        let message = last.into_iter().rev().map(|l| shorten(l.trim())).collect::<Vec<_>>().join("\n");
        found.push(Finding { place: String::new(), message, certain: false });
    }
    found
}

fn shorten(line: &str) -> String {
    const LONGEST: usize = 240;
    match line.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn short(log: &str) -> Vec<(String, String)> {
        findings(log.as_bytes()).into_iter().map(|f| (f.place, f.message)).collect()
    }

    fn pair(a: &str, b: &str) -> (String, String) {
        (a.into(), b.into())
    }

    #[test]
    fn compilers() {
        let log = "In file included from a.h:1:\n\x1b[1mfmt/base.h:12:3: \x1b[31merror: \x1b[0mno type named 'x'\n  12 | x\n./b.c:3:1: error: again\nninja: build stopped";
        assert_eq!(short(log), [pair("fmt/base.h:12:3", "error: no type named 'x'"), pair("./b.c:3:1", "error: again")]);
        let log =
            "   Compiling a\nerror[E0308]: mismatched types\n --> src/lib.rs:4:5\n  |\nerror: aborting due to 1 previous error\nerror: could not compile `a`";
        assert_eq!(short(log), [pair("src/lib.rs:4:5", "error[E0308]: mismatched types")]);
        assert_eq!(short("/usr/bin/ld: a.o: in function `main':\na.c:(.text+0x5): undefined reference to `f'"), [pair("a.c", "undefined reference to `f'")]);
    }

    #[test]
    fn tests_once_each() {
        let log = "test a::b ... FAILED\n\n---- a::b stdout ----\n\nthread 'a::b' (77) panicked at src/a.rs:9:5:\nassertion failed: x\nnote: run with\n\nfailures:\n    a::b\n";
        let found = short(log);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].1.starts_with("assertion failed: x"));
        let log = "/work/t.cc:7: Failure\nExpected equality of these values:\n  1\n  2\n\n[  FAILED  ] a.b (0 ms)\n[  FAILED  ] a.b\n";
        assert_eq!(short(log), [pair("t.cc:7", "Expected equality of these values:; 1; 2"), pair("a.b", "")]);
        assert_eq!(short("FAILED tests/t.py::test_x - assert 1 == 2"), [pair("tests/t.py::test_x", "assert 1 == 2")]);
    }

    #[test]
    fn indented_by_nextest() {
        let log = "        FAIL [   0.1s] (1/2) krate a::b\n  stderr ───\n\n    thread 'a::b' (7) panicked at src/a.rs:9:5:\n    boom\n\n        FAIL [   0.1s] (2/2) krate a::c\n     Summary [ 1s]\n        FAIL [   0.1s] (1/2) krate a::b\nerror: test run failed\n";
        let found = findings(log.as_bytes());
        assert!(found.iter().all(|f| !f.certain));
        let places: Vec<_> = found.iter().map(|f| f.place.as_str()).collect();
        assert_eq!(places, ["a::b", "krate a::b", "krate a::c", ""]);
    }

    #[test]
    fn sanitizers() {
        assert_eq!(short("  #1 0x5 in main\nSUMMARY: AddressSanitizer: 7 byte(s) leaked"), [pair("", "AddressSanitizer: 7 byte(s) leaked")]);
    }

    #[test]
    fn nothing_known_gives_the_end() {
        assert_eq!(short("a\n\nb\n"), [pair("", "a\nb")]);
        assert_eq!(short(""), [pair("", "")]);
    }

    #[test]
    fn a_moved_line_is_the_same_problem() {
        let f = |place: &str| Finding { place: place.into(), message: "error: x".into(), certain: true }.key();
        assert_eq!(f("a.c:1:2"), f("a.c:9:2"));
        assert_ne!(f("a.c:1:2"), f("b.c:1:2"));
    }
}
