//! From the output of a test runner to what an agent needs: each test with
//! its result, and each failure with its message, its place and the shortest
//! command that shows it again. Logs are for eyes; this is for programs.

use crate::object::{Failure, Outcome};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub tests: BTreeMap<String, Outcome>,
    pub failures: Vec<Failure>,
    /// How many tests passed by the runner's own count, when it names none.
    pub count: u32,
}

impl Parsed {
    fn set(&mut self, name: &str, outcome: Outcome) {
        // Two tests with one name: a failure of either is a failure.
        let known = self.tests.entry(name.to_string()).or_insert(outcome);
        if outcome == Outcome::Fail || (*known == Outcome::Skip && outcome == Outcome::Pass) {
            *known = outcome;
        }
    }

    fn failure(&mut self, test: &str) -> &mut Failure {
        if let Some(at) = self.failures.iter().position(|f| f.test == test) {
            return &mut self.failures[at];
        }
        self.failures.push(Failure { test: test.to_string(), ..Default::default() });
        self.failures.last_mut().unwrap()
    }
}

/// `format` is what `temsel.toml` says; empty or `auto` means: look at the output.
pub fn parse(format: &str, run: &str, output: &str, root: &Path) -> Parsed {
    let mut parsed = match format {
        "cargo" => cargo(run, output),
        "pytest" => pytest(run, output),
        "go" => go(output),
        "nextest" => nextest(output),
        "tap" => tap(output),
        "exit" => Parsed::default(),
        _ if format.starts_with("junit:") => junit_files(&format[6..], root),
        _ => {
            if output.contains("\ntest result: ") || output.contains("\nrunning 0 tests") {
                cargo(run, output)
            } else if output.contains("short test summary info")
                || output.contains(" passed in ")
                || output.contains(" failed in ")
                || output.contains("::") && output.contains(" PASSED")
            {
                pytest(run, output)
            } else if output.contains("--- PASS: ")
                || output.contains("--- FAIL: ")
                || output.contains("{\"Time\":")
                || output.contains("{\"Action\":")
            {
                go(output)
            } else if output.lines().any(|l| {
                l.starts_with("1..")
                    || l.starts_with("TAP version")
                    || l.starts_with("not ok ")
                    || l.starts_with("ok 1")
            }) {
                tap(output)
            } else {
                Parsed::default()
            }
        }
    };
    for failure in &mut parsed.failures {
        failure.message = shorten(&failure.message, 600);
    }
    parsed
}

/// What to say when a command failed and its output names no test.
pub fn unnamed_failure(name: &str, run: &str, output: &str) -> Failure {
    let lines: Vec<&str> = output.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    // A compiler says `error`, and where; otherwise the end of the output is the best guess.
    let at =
        lines.iter().position(|l| l.starts_with("error") || l.contains(": error") || l.contains("Error:"));
    let message = match at {
        Some(at) => lines[at..].iter().take(4).copied().collect::<Vec<_>>().join("\n"),
        None => lines.iter().rev().take(4).rev().copied().collect::<Vec<_>>().join("\n"),
    };
    let (file, line) = lines[at.unwrap_or(0)..].iter().find_map(|l| place(l)).unwrap_or_default();
    Failure { test: name.to_string(), message: shorten(&message, 600), file, line, repro: run.to_string() }
}

fn shorten(text: &str, most: usize) -> String {
    let text = text.trim();
    if text.len() <= most {
        return text.to_string();
    }
    let mut end = most;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// The first `path:line` in a line of text.
fn place(text: &str) -> Option<(String, u32)> {
    for word in
        text.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '"' | '\'' | ',' | '[' | ']'))
    {
        let word = word.trim_start_matches("-->").trim_end_matches(':');
        let mut parts = word.split(':');
        let (Some(file), Some(line)) = (parts.next(), parts.next()) else { continue };
        let looks_like_a_file = file.contains('.')
            && !file.starts_with("http")
            && file.chars().all(|c| c.is_alphanumeric() || "._-/\\+@".contains(c));
        if let (true, Ok(line)) = (looks_like_a_file && !file.ends_with('.'), line.parse::<u32>()) {
            return Some((file.to_string(), line));
        }
    }
    None
}

fn quote(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "_-./:=@".contains(c)) {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// `cargo nextest run`: one line for each test, `STATUS [ time] (n/m) binary test`, and
/// under a failure what the test wrote.
fn nextest(output: &str) -> Parsed {
    let mut parsed = Parsed::default();
    let mut detail: Option<String> = None;
    let mut reading = false;
    for line in output.lines() {
        let trimmed = line.trim_start();
        let status = trimmed.split(' ').next().unwrap_or("");
        let named = trimmed[status.len()..].trim_start().strip_prefix('[').and_then(|rest| {
            let rest = rest.split_once(']')?.1.trim_start();
            let rest = match rest.strip_prefix('(') {
                Some(counted) => counted.split_once(')')?.1.trim_start(),
                None => rest,
            };
            let (binary, test) = rest.split_once(' ')?;
            Some((binary, test.trim()))
        });
        let outcome = match status {
            "PASS" | "LEAK" | "FLAKY" => Some(Outcome::Pass),
            "FAIL" | "TIMEOUT" | "ABORT" | "LEAK-FAIL" => Some(Outcome::Fail),
            "SKIP" => Some(Outcome::Skip),
            _ if status.starts_with("SIG") => Some(Outcome::Fail),
            _ => None,
        };
        if let (Some(outcome), Some((binary, test))) = (outcome, named) {
            let full = format!("{binary} {test}");
            parsed.set(&full, outcome);
            (detail, reading) = (None, false);
            if outcome == Outcome::Fail {
                let failure = parsed.failure(&full);
                failure.repro = format!(
                    "cargo nextest run -E {}",
                    quote(&format!("binary_id({binary}) & test(={test})"))
                );
                // The same line comes again in the summary, with nothing under it.
                if failure.message.is_empty() {
                    detail = Some(full);
                }
            }
            continue;
        }
        if trimmed.starts_with("stderr ") || trimmed.starts_with("stdout ") || trimmed.starts_with("output ")
        {
            reading = detail.is_some() && !trimmed.starts_with("stdout ");
            continue;
        }
        if !line.starts_with("    ") && !line.trim().is_empty() {
            (detail, reading) = (None, false);
            continue;
        }
        let (Some(test), true) = (&detail, reading) else { continue };
        let failure = parsed.failure(test);
        if let Some(at) = trimmed.find("panicked at ") {
            if let Some((file, line_number)) = place(&trimmed[at + 12..]) {
                (failure.file, failure.line) = (file, line_number);
            }
        } else if !trimmed.starts_with("note: run with")
            && !trimmed.starts_with("stack backtrace")
            && !trimmed.is_empty()
        {
            if !failure.message.is_empty() {
                failure.message.push('\n');
            }
            failure.message.push_str(line.strip_prefix("    ").unwrap_or(line));
        }
    }
    for failure in &mut parsed.failures {
        failure.message = shorten(&failure.message, 600);
    }
    parsed
}

fn cargo(run: &str, output: &str) -> Parsed {
    let mut parsed = Parsed::default();
    // `cargo test` and its options, without what is passed on to the tests.
    let head = run.split(" -- ").next().unwrap_or(run).trim();
    let head =
        if head.starts_with("cargo") && !head.contains("&&") && !head.contains(';') && !head.contains('|') {
            head
        } else {
            "cargo test"
        };
    // (how a test is named here, the option that selects its binary, its own name)
    let mut target = (String::new(), String::new());
    let mut raw: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut detail: Option<String> = None;
    let mut built = true;
    for line in output.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("Running ") {
            let path = rest.split(" (").next().unwrap_or("").trim();
            let path = path.strip_prefix("unittests ").unwrap_or(path);
            let stem =
                Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            target = if path.starts_with("tests/") || path.contains("/tests/") {
                (format!("{stem}::"), format!("--test {stem}"))
            } else if path.ends_with("lib.rs") {
                (String::new(), "--lib".to_string())
            } else {
                (String::new(), "--bins".to_string())
            };
            detail = None;
            continue;
        }
        if trimmed.starts_with("Doc-tests ") {
            target = (String::new(), "--doc".to_string());
            detail = None;
            continue;
        }
        if let Some(rest) = line.strip_prefix("test ") {
            if let Some((name, result)) = rest.rsplit_once(" ... ") {
                let name = name.split(" - should panic").next().unwrap_or(name).trim();
                let outcome = match result.split_whitespace().next().unwrap_or("") {
                    "ok" => Outcome::Pass,
                    "FAILED" => Outcome::Fail,
                    "ignored" | "ignored," => Outcome::Skip,
                    _ => continue,
                };
                // A doc test is named by its line, which moves when anything above it changes.
                let shown = match name.split_once(" (line ") {
                    Some((before, _)) => before.to_string(),
                    None => name.to_string(),
                };
                let full = format!("{}{shown}", target.0);
                parsed.set(&full, outcome);
                raw.insert(full.clone(), (target.1.clone(), name.to_string()));
                if outcome == Outcome::Fail {
                    parsed.failure(&full);
                }
                continue;
            }
        }
        if let Some(name) = line.strip_prefix("---- ").and_then(|l| l.strip_suffix(" stdout ----")) {
            let shown = name.split(" (line ").next().unwrap_or(name);
            detail = Some(format!("{}{shown}", target.0));
            continue;
        }
        if line == "failures:" || line.starts_with("test result: ") {
            detail = None;
        }
        if line.starts_with("error")
            && (line.contains("could not compile")
                || line.starts_with("error[")
                || line.starts_with("error: "))
            && !line.contains("test failed")
            && parsed.tests.is_empty()
        {
            built = false;
        }
        if let Some(test) = &detail {
            let failure = parsed.failure(test);
            if let Some(at) = line.find("panicked at ") {
                let rest = &line[at + 12..];
                if let Some((file, line_number)) = place(rest) {
                    (failure.file, failure.line) = (file, line_number);
                }
            } else if !line.starts_with("note: run with")
                && !line.starts_with("stack backtrace")
                && !line.trim().is_empty()
            {
                if !failure.message.is_empty() {
                    failure.message.push('\n');
                }
                failure.message.push_str(line);
            }
        }
    }
    for failure in &mut parsed.failures {
        if let Some((option, name)) = raw.get(&failure.test) {
            failure.repro = if option == "--doc" {
                format!("{head} --doc -- {}", quote(name))
            } else {
                format!("{head} {option} -- --exact {}", quote(name))
            };
        }
    }
    let _ = built;
    parsed
}

fn pytest(run: &str, output: &str) -> Parsed {
    let mut parsed = Parsed::default();
    // Up to and with the word `pytest`: `python3 -m pytest`, `uv run pytest`.
    let head = match run.find("pytest") {
        Some(at) if !run[..at].contains("&&") && !run[..at].contains(';') => &run[..at + 6],
        _ => "python3 -m pytest",
    };
    let mut section = String::new();
    let mut places: Vec<(String, String, u32)> = Vec::new();
    // What went wrong, by section: the last line that pytest marks with `E`.
    let mut errors: BTreeMap<String, String> = BTreeMap::new();
    for line in output.lines() {
        let underlined = line.starts_with("___") && line.ends_with("___");
        if underlined {
            section = line.trim_matches('_').trim().to_string();
            continue;
        }
        if line.starts_with("===") {
            section.clear();
            // "1 failed, 2 passed, 1 skipped in 0.02s"
            let words: Vec<&str> = line.trim_matches('=').split_whitespace().collect();
            if let Some(at) = words.iter().position(|w| w.trim_end_matches(',') == "passed") {
                parsed.count = at.checked_sub(1).and_then(|n| words[n].parse().ok()).unwrap_or(parsed.count);
            }
            continue;
        }
        if !line.starts_with(' ')
            && line.split_whitespace().count() >= 3
            && line.contains(" passed")
            && line.contains(" in ")
        {
            let words: Vec<&str> = line.split_whitespace().collect();
            if let Some(at) = words.iter().position(|w| w.trim_end_matches(',') == "passed") {
                parsed.count = at.checked_sub(1).and_then(|n| words[n].parse().ok()).unwrap_or(parsed.count);
            }
        }
        // The short summary of `-rA`.
        let mut summary = false;
        for (word, outcome) in [
            ("PASSED ", Outcome::Pass),
            ("FAILED ", Outcome::Fail),
            ("ERROR ", Outcome::Fail),
            ("XPASS ", Outcome::Pass),
            ("XFAIL ", Outcome::Skip),
        ] {
            if let Some(rest) = line.strip_prefix(word) {
                let (id, message) = rest.split_once(" - ").unwrap_or((rest, ""));
                let id = id.trim();
                if id.is_empty() || id.contains(' ') && !id.contains("::") {
                    continue;
                }
                parsed.set(id, outcome);
                if outcome == Outcome::Fail {
                    let failure = parsed.failure(id);
                    failure.message = message.trim().to_string();
                }
                summary = true;
            }
        }
        if summary {
            continue;
        }
        if let Some(rest) = line.strip_prefix("SKIPPED ") {
            // "[1] tests/test_calc.py:10: reason": the test's name is not given.
            let rest = rest.split_once("] ").map_or(rest, |(_, r)| r);
            if let Some((file, line_number)) = place(rest) {
                parsed.set(&format!("{file}:{line_number} (skipped)"), Outcome::Skip);
            }
            continue;
        }
        // The lines of `-v`: "tests/test_calc.py::test_add PASSED   [ 25%]".
        if let Some((id, rest)) = line.split_once(' ') {
            if id.contains("::") && !id.starts_with('[') {
                let outcome = match rest.split_whitespace().next().unwrap_or("") {
                    "PASSED" | "XPASS" => Some(Outcome::Pass),
                    "FAILED" | "ERROR" => Some(Outcome::Fail),
                    "SKIPPED" | "XFAIL" => Some(Outcome::Skip),
                    _ => None,
                };
                if let Some(outcome) = outcome {
                    parsed.set(id, outcome);
                    if outcome == Outcome::Fail {
                        parsed.failure(id);
                    }
                    continue;
                }
            }
        }
        if !section.is_empty() {
            if let Some(said) = line.strip_prefix("E   ") {
                if !said.starts_with(' ') {
                    errors.insert(section.clone(), said.trim().to_string());
                }
            }
        }
        // In a failure's section: "tests/test_calc.py:8: AssertionError".
        if !section.is_empty() && !line.starts_with(' ') && !line.starts_with('E') && !line.starts_with('>') {
            if let Some((file, line_number)) = place(line) {
                if line.starts_with(&file) {
                    places.push((section.clone(), file, line_number));
                }
            }
        }
    }
    for failure in &mut parsed.failures {
        let dotted = failure.test.split("::").skip(1).collect::<Vec<_>>().join(".");
        let plain = dotted.split('[').next().unwrap_or("").to_string();
        let file = failure.test.split("::").next().unwrap_or("");
        // The last place in the test's own file is the assertion; before it come the helpers it called.
        let found = places
            .iter()
            .rev()
            .find(|(section, at, _)| (section == &dotted || section == &plain) && at == file);
        let found = found
            .or_else(|| places.iter().rev().find(|(section, _, _)| section == &dotted || section == &plain))
            .or_else(|| {
                places.iter().rev().find(|(section, at, _)| {
                    section.strip_prefix("ERROR collecting ") == Some(failure.test.as_str()) && at == file
                })
            });
        if let Some((_, file, line)) = found {
            (failure.file, failure.line) = (file.clone(), *line);
        } else if failure.test.contains(".py") {
            failure.file = file.to_string();
        }
        if failure.message.is_empty() {
            // A file that cannot even be read as tests, or a test whose setup fails.
            let said = errors.iter().find(|(section, _)| {
                section.strip_prefix("ERROR collecting ").is_some_and(|file| file == failure.test)
                    || section
                        .strip_prefix("ERROR at setup of ")
                        .is_some_and(|test| test == dotted || test == plain)
                    || *section == &dotted
            });
            if let Some((_, said)) = said {
                failure.message = said.clone();
            }
        }
        failure.repro = format!("{head} -q {}", quote(&failure.test));
    }
    parsed
}

fn go(output: &str) -> Parsed {
    let mut parsed = Parsed::default();
    if output.lines().any(|l| l.starts_with("{\"Time\":") || l.starts_with("{\"Action\":")) {
        let mut said: BTreeMap<String, String> = BTreeMap::new();
        for line in output.lines() {
            let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let (Some(action), Some(test)) = (event["Action"].as_str(), event["Test"].as_str()) else {
                continue;
            };
            let package = event["Package"].as_str().unwrap_or("");
            let name = format!("{package}::{test}");
            match action {
                "output" => said.entry(name).or_default().push_str(event["Output"].as_str().unwrap_or("")),
                "pass" => parsed.set(&name, Outcome::Pass),
                "skip" => parsed.set(&name, Outcome::Skip),
                "fail" => {
                    parsed.set(&name, Outcome::Fail);
                    let text = said.get(&name).cloned().unwrap_or_default();
                    let failure = parsed.failure(&name);
                    go_failure(failure, package, test, &text);
                }
                _ => {}
            }
        }
        return parsed;
    }
    // Text: the package of a test is only known when its line comes, after the tests.
    let mut waiting: Vec<(String, Outcome, String)> = Vec::new();
    let mut current: Option<usize> = None;
    let mut running = String::new();
    let mut early: BTreeMap<String, String> = BTreeMap::new();
    let flush = |waiting: &mut Vec<(String, Outcome, String)>, package: &str, parsed: &mut Parsed| {
        for (test, outcome, text) in waiting.drain(..) {
            let name = if package.is_empty() { test.clone() } else { format!("{package}::{test}") };
            parsed.set(&name, outcome);
            if outcome == Outcome::Fail {
                go_failure(parsed.failure(&name), package, &test, &text);
            }
        }
    };
    for line in output.lines() {
        let trimmed = line.trim_start();
        if let Some(name) = trimmed.strip_prefix("=== RUN") {
            running = name.trim().to_string();
            current = None;
            continue;
        }
        let mut result = None;
        for (word, outcome) in
            [("--- PASS: ", Outcome::Pass), ("--- FAIL: ", Outcome::Fail), ("--- SKIP: ", Outcome::Skip)]
        {
            if let Some(rest) = trimmed.strip_prefix(word) {
                result = Some((rest.split(" (").next().unwrap_or(rest).trim().to_string(), outcome));
            }
        }
        if let Some((name, outcome)) = result {
            let before = early.remove(&name).unwrap_or_default();
            waiting.push((name, outcome, before));
            current = Some(waiting.len() - 1);
            continue;
        }
        let package = line
            .strip_prefix("ok  \t")
            .or_else(|| line.strip_prefix("FAIL\t"))
            .or_else(|| line.strip_prefix("ok\t"));
        if let Some(rest) = package {
            let package = rest.split('\t').next().unwrap_or("").trim().to_string();
            flush(&mut waiting, &package, &mut parsed);
            current = None;
            continue;
        }
        if line.starts_with("    ") {
            match current {
                Some(at) => waiting[at].2.push_str(&format!("{line}\n")),
                None if !running.is_empty() => {
                    early.entry(running.clone()).or_default().push_str(&format!("{line}\n"))
                }
                None => {}
            }
        }
    }
    flush(&mut waiting, "", &mut parsed);
    parsed
}

fn go_failure(failure: &mut Failure, package: &str, test: &str, text: &str) {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("--- ") && !l.starts_with("=== "))
        .collect();
    failure.message = lines.join("\n");
    if let Some((file, line)) = lines.iter().find_map(|l| place(l)) {
        (failure.file, failure.line) = (file, line);
    }
    let top = test.split('/').next().unwrap_or(test);
    failure.repro = format!(
        "go test {} -run {}",
        if package.is_empty() { "./..." } else { package },
        quote(&format!("^{top}$"))
    );
}

fn tap(output: &str) -> Parsed {
    let mut parsed = Parsed::default();
    let mut failed: Option<String> = None;
    for line in output.lines() {
        let (ok, rest) = match (line.strip_prefix("ok "), line.strip_prefix("not ok ")) {
            (Some(rest), _) => (true, rest),
            (_, Some(rest)) => (false, rest),
            _ => {
                // What is said under a failure is about it.
                if let (Some(test), Some(said)) = (&failed, line.trim_start().strip_prefix('#')) {
                    let failure = parsed.failure(test);
                    if failure.file.is_empty() {
                        if let Some((file, line_number)) = place(said) {
                            (failure.file, failure.line) = (file, line_number);
                        }
                    }
                    if !failure.message.is_empty() {
                        failure.message.push('\n');
                    }
                    failure.message.push_str(said.trim());
                }
                continue;
            }
        };
        failed = None;
        let rest =
            rest.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start().trim_start_matches("- ");
        let (name, directive) = rest.split_once(" # ").unwrap_or((rest, ""));
        let directive = directive.to_ascii_uppercase();
        let name = name.trim();
        if directive.starts_with("SKIP") || directive.starts_with("TODO") {
            parsed.set(name, Outcome::Skip);
        } else if ok {
            parsed.set(name, Outcome::Pass);
        } else {
            parsed.set(name, Outcome::Fail);
            parsed.failure(name);
            failed = Some(name.to_string());
        }
    }
    parsed
}

/// JUnit XML, which nearly every runner can write: one file, or all in a directory.
fn junit_files(path: &str, root: &Path) -> Parsed {
    let mut parsed = Parsed::default();
    let path = root.join(path);
    let mut files = Vec::new();
    if path.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&path) {
            files.extend(
                entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "xml")),
            );
        }
        files.sort();
    } else {
        files.push(path);
    }
    for file in files {
        if let Ok(text) = std::fs::read_to_string(&file) {
            junit(&text, &mut parsed);
        }
    }
    parsed
}

fn junit(text: &str, parsed: &mut Parsed) {
    let Ok(document) = roxmltree::Document::parse(text) else { return };
    for case in document.descendants().filter(|n| n.has_tag_name("testcase")) {
        let name = case.attribute("name").unwrap_or("");
        let class = case.attribute("classname").unwrap_or("");
        let full = if class.is_empty() { name.to_string() } else { format!("{class}::{name}") };
        let problem = case.children().find(|n| n.has_tag_name("failure") || n.has_tag_name("error"));
        if let Some(problem) = problem {
            parsed.set(&full, Outcome::Fail);
            let message = problem.attribute("message").map(str::to_string).filter(|m| !m.is_empty());
            let body = problem.text().unwrap_or("").trim().to_string();
            let failure = parsed.failure(&full);
            failure.message = message.unwrap_or_else(|| body.clone());
            failure.file = case.attribute("file").unwrap_or("").to_string();
            failure.line = case.attribute("line").and_then(|l| l.parse().ok()).unwrap_or(0);
            if failure.file.is_empty() {
                if let Some((file, line)) = body.lines().rev().find_map(place) {
                    (failure.file, failure.line) = (file, line);
                }
            }
        } else if case.children().any(|n| n.has_tag_name("skipped")) {
            parsed.set(&full, Outcome::Skip);
        } else {
            parsed.set(&full, Outcome::Pass);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto(run: &str, output: &str) -> Parsed {
        parse("", run, output, Path::new("."))
    }

    #[test]
    fn cargo_test() {
        let output = "   Compiling x v0.1.0 (/w)
     Running unittests src/lib.rs (target/debug/deps/x-1a2b)

running 3 tests
test tests::adds ... ok
test tests::later ... ignored
test tests::subtracts ... FAILED

failures:

---- tests::subtracts stdout ----

thread 'tests::subtracts' (4242) panicked at src/lib.rs:14:9:
assertion `left == right` failed
  left: 1
 right: 2
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace


failures:
    tests::subtracts

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running tests/api.rs (target/debug/deps/api-9f)

running 1 test
test adds ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests x

running 1 test
test src/lib.rs - add (line 3) ... ok

test result: ok. 1 passed
";
        let parsed = auto("cargo test --workspace", output);
        assert_eq!(parsed.tests["tests::adds"], Outcome::Pass);
        assert_eq!(parsed.tests["tests::later"], Outcome::Skip);
        assert_eq!(parsed.tests["tests::subtracts"], Outcome::Fail);
        assert_eq!(parsed.tests["api::adds"], Outcome::Pass);
        assert_eq!(parsed.tests["src/lib.rs - add"], Outcome::Pass);
        assert_eq!(parsed.failures.len(), 1);
        let failure = &parsed.failures[0];
        assert_eq!((failure.file.as_str(), failure.line), ("src/lib.rs", 14));
        assert_eq!(failure.message, "assertion `left == right` failed\n  left: 1\n right: 2");
        assert_eq!(failure.repro, "cargo test --workspace --lib -- --exact tests::subtracts");
    }

    #[test]
    fn pytest_with_the_summary_of_all() {
        let output = ".F.s                                                                     [100%]
=================================== FAILURES ===================================
___________________________________ test_sub ___________________________________

    def test_sub():
>       assert sub(2, 1) == 2
E       assert 1 == 2
E        +  where 1 = sub(2, 1)

tests/test_calc.py:8: AssertionError
==================================== PASSES ====================================
=========================== short test summary info ============================
PASSED tests/test_calc.py::test_add
PASSED tests/test_calc.py::TestMore::test_mul[2-3]
SKIPPED [1] tests/test_calc.py:10: not now
FAILED tests/test_calc.py::test_sub - assert 1 == 2
1 failed, 2 passed, 1 skipped in 0.02s
";
        let parsed = auto("python3 -m pytest -q -rA", output);
        assert_eq!(parsed.tests["tests/test_calc.py::test_add"], Outcome::Pass);
        assert_eq!(parsed.tests["tests/test_calc.py::TestMore::test_mul[2-3]"], Outcome::Pass);
        assert_eq!(parsed.tests["tests/test_calc.py:10 (skipped)"], Outcome::Skip);
        assert_eq!(parsed.count, 2);
        let failure = &parsed.failures[0];
        assert_eq!(
            (failure.test.as_str(), failure.file.as_str(), failure.line),
            ("tests/test_calc.py::test_sub", "tests/test_calc.py", 8)
        );
        assert_eq!(failure.message, "assert 1 == 2");
        assert_eq!(failure.repro, "python3 -m pytest -q tests/test_calc.py::test_sub");
    }

    #[test]
    fn pytest_that_cannot_read_a_file_of_tests() {
        let output = "==================================== ERRORS ====================================
____________________ ERROR collecting tests/test_double.py _____________________
ImportError while importing test module '/repo/tests/test_double.py'.
Traceback:
tests/test_double.py:1: in <module>
    from more_itertools.more import double
E   ImportError: cannot import name 'double' from 'more_itertools.more' (/repo/more_itertools/more.py)
=========================== short test summary info ============================
ERROR tests/test_double.py
!!!!!!!!!!!!!!!!!!!! Interrupted: 1 error during collection !!!!!!!!!!!!!!!!!!!!
1 error in 0.18s
";
        let parsed = auto("python3 -m pytest -q -rA", output);
        let failure = &parsed.failures[0];
        assert_eq!(
            (failure.test.as_str(), failure.file.as_str(), failure.line),
            ("tests/test_double.py", "tests/test_double.py", 1)
        );
        assert!(
            failure.message.starts_with("ImportError: cannot import name 'double'"),
            "{}",
            failure.message
        );
    }

    #[test]
    fn pytest_that_names_no_passing_test_is_still_counted() {
        let parsed = auto(
            "pytest",
            "...                                                                      [100%]\n3 passed in 0.01s\n",
        );
        assert!(parsed.tests.is_empty());
        assert_eq!(parsed.count, 3);
        let parsed = auto(
            "pytest -v",
            "tests/test_a.py::test_one PASSED                 [ 50%]\ntests/test_a.py::test_two FAILED                 [100%]\n\n============ 1 failed, 1 passed in 0.01s ============\n",
        );
        assert_eq!(parsed.tests.len(), 2);
        assert_eq!(parsed.failures[0].repro, "pytest -q tests/test_a.py::test_two");
    }

    #[test]
    fn go_test_as_text_and_as_json() {
        let text = "=== RUN   TestAdd
--- PASS: TestAdd (0.00s)
=== RUN   TestSub
    calc_test.go:12: got 1, want 2
--- FAIL: TestSub (0.00s)
FAIL
FAIL\texample.com/calc\t0.002s
--- FAIL: TestOther (0.00s)
    other_test.go:7: no
FAIL\texample.com/other\t0.001s
";
        let parsed = auto("go test ./...", text);
        assert_eq!(parsed.tests["example.com/calc::TestAdd"], Outcome::Pass);
        assert_eq!(parsed.tests["example.com/calc::TestSub"], Outcome::Fail);
        let failure = &parsed.failures[0];
        assert_eq!(
            (failure.file.as_str(), failure.line, failure.message.as_str()),
            ("calc_test.go", 12, "calc_test.go:12: got 1, want 2")
        );
        assert_eq!(failure.repro, "go test example.com/calc -run '^TestSub$'");
        assert_eq!(parsed.failures[1].file, "other_test.go");

        let json = r#"{"Time":"2026-01-01T00:00:00Z","Action":"run","Package":"p","Test":"TestSub"}
{"Time":"2026-01-01T00:00:00Z","Action":"output","Package":"p","Test":"TestSub","Output":"    calc_test.go:12: got 1, want 2\n"}
{"Time":"2026-01-01T00:00:00Z","Action":"fail","Package":"p","Test":"TestSub","Elapsed":0}
{"Time":"2026-01-01T00:00:00Z","Action":"pass","Package":"p","Test":"TestAdd","Elapsed":0}
"#;
        let parsed = auto("go test -json ./...", json);
        assert_eq!(parsed.tests["p::TestAdd"], Outcome::Pass);
        assert_eq!(parsed.failures[0].line, 12);
    }

    #[test]
    fn tap_and_junit() {
        let parsed = auto("prove", "1..3\nok 1 - adds\nnot ok 2 - subtracts\nok 3 - later # SKIP not now\n");
        assert_eq!(parsed.tests["adds"], Outcome::Pass);
        assert_eq!(parsed.tests["subtracts"], Outcome::Fail);
        assert_eq!(parsed.tests["later"], Outcome::Skip);

        let mut parsed = Parsed::default();
        junit(
            r#"<testsuites><testsuite name="s">
<testcase classname="calc" name="adds" time="0.1"/>
<testcase classname="calc" name="subtracts" file="test/calc.js" line="9"><failure message="expected 2">at test/calc.js:9</failure></testcase>
<testcase classname="calc" name="later"><skipped/></testcase>
</testsuite></testsuites>"#,
            &mut parsed,
        );
        assert_eq!(parsed.tests["calc::adds"], Outcome::Pass);
        assert_eq!(parsed.tests["calc::later"], Outcome::Skip);
        assert_eq!((parsed.failures[0].message.as_str(), parsed.failures[0].line), ("expected 2", 9));
    }

    #[test]
    fn a_failure_that_names_no_test_still_says_where() {
        let output =
            "   Compiling x v0.1.0\nerror[E0308]: mismatched types\n --> src/lib.rs:4:5\n  |\n4 |     1u8\n";
        let failure = unnamed_failure("test", "cargo test", output);
        assert_eq!((failure.file.as_str(), failure.line), ("src/lib.rs", 4));
        assert!(failure.message.starts_with("error[E0308]: mismatched types"));
        assert_eq!(auto("cargo test", output), Parsed::default());
    }

    #[test]
    fn nextest_names_each_test_by_its_binary() {
        let output = "\
    Starting 4 tests across 2 binaries (1 test skipped)
        PASS [   0.005s] (1/4) toy::outer from_outside
        FAIL [   0.005s] (2/4) toy tests::wrong
  stdout ───

    running 1 test
    test tests::wrong ... FAILED

  stderr ───

    thread 'tests::wrong' (9292) panicked at src/lib.rs:6:26:
    assertion `left == right` failed
      left: 3
     right: 4
    note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

        PASS [   0.006s] ( 3/4) toy tests::adds
────────────
     Summary [   0.006s] 4 tests run: 3 passed, 1 failed, 1 skipped
        FAIL [   0.005s] (2/4) toy tests::wrong
error: test run failed
";
        let parsed = parse("nextest", "cargo nextest run", output, Path::new("."));
        assert_eq!(parsed.tests.len(), 3);
        assert_eq!(parsed.tests["toy tests::wrong"], Outcome::Fail);
        assert_eq!(parsed.tests["toy tests::adds"], Outcome::Pass);
        assert_eq!(parsed.tests["toy::outer from_outside"], Outcome::Pass);
        let failure = &parsed.failures[0];
        assert_eq!((failure.file.as_str(), failure.line), ("src/lib.rs", 6));
        assert_eq!(failure.message, "assertion `left == right` failed\n  left: 3\n right: 4");
        assert_eq!(failure.repro, "cargo nextest run -E 'binary_id(toy) & test(=tests::wrong)'");
    }
}
