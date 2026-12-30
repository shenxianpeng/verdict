//! What an assertion compared, taken out of what a test runner printed: the
//! line that failed and the two values, so that an agent need not read a log.
//!
//! Runners differ in what they know. Some say which value was expected and
//! which was found; then these are `expected` and `actual`. pytest and Rust
//! only know the two sides of a comparison; then these are `left` and `right`,
//! and nothing here guesses which of them the author meant as the expected one.

use crate::object::Failure;
use serde::Serialize;

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Detail {
    /// The line of the test that failed, as it is written.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub assertion: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub expected: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub actual: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub left: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub right: String,
    /// How the two sides were compared: `==`, `in`, …
    #[serde(skip_serializing_if = "String::is_empty")]
    pub op: String,
}

/// `log` is everything the run printed.
pub fn detail(failure: &Failure, log: &str) -> Detail {
    let mut detail = Detail::default();
    let section = pytest_section(&failure.test, log);
    if let Some(section) = &section {
        pytest(section, &mut detail);
    }
    if detail.left.is_empty() && detail.expected.is_empty() {
        sides(&failure.message, &mut detail);
    }
    if detail.left.is_empty() && detail.expected.is_empty() {
        named(&failure.message, &mut detail);
        if let (true, Some(section)) = (detail.expected.is_empty(), &section) {
            let said: Vec<&str> = section.iter().filter_map(|line| line.strip_prefix("E ")).collect();
            named(&said.join("\n"), &mut detail);
        }
    }
    if detail.left.is_empty() && detail.expected.is_empty() {
        // unittest: "AssertionError: 1350 != 1800".
        let first = failure.message.lines().next().unwrap_or("");
        if let Some(rest) = first.strip_prefix("AssertionError: ") {
            compared(rest.strip_prefix("assert ").unwrap_or(rest), &mut detail);
        }
    }
    for value in
        [&mut detail.assertion, &mut detail.expected, &mut detail.actual, &mut detail.left, &mut detail.right]
    {
        *value = shorten(value);
    }
    detail
}

fn shorten(text: &str) -> String {
    let text = text.trim();
    if text.len() <= 400 {
        return text.to_string();
    }
    let mut end = 400;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// The lines pytest printed about one failed test.
fn pytest_section<'a>(test: &str, log: &'a str) -> Option<Vec<&'a str>> {
    let dotted = test.split("::").skip(1).collect::<Vec<_>>().join(".");
    if dotted.is_empty() {
        return None;
    }
    let plain = dotted.split('[').next().unwrap_or("");
    let mut lines = log.lines();
    let mut found = None;
    for line in lines.by_ref() {
        if line.starts_with("___") && line.ends_with("___") {
            let title = line.trim_matches('_').trim();
            if title == dotted || title == plain {
                found = Some(Vec::new());
                break;
            }
        }
    }
    let mut section = found?;
    for line in lines {
        if (line.starts_with("___") && line.ends_with("___")) || line.starts_with("===") {
            break;
        }
        section.push(line);
    }
    Some(section)
}

/// The last frame of a pytest failure: the line marked `>` and the lines marked `E` under it.
fn pytest(section: &[&str], detail: &mut Detail) {
    let mut source = "";
    let mut said: Vec<&str> = Vec::new();
    let mut pending = "";
    // How far the lines marked `E` are indented; what is indented more explains the line above.
    let mut indent = 0;
    for line in section {
        if let Some(rest) = line.strip_prefix('>') {
            pending = rest.trim();
        } else if let Some(rest) = line.strip_prefix("E ") {
            let deep = rest.len() - rest.trim_start().len();
            if !pending.is_empty() {
                source = pending;
                pending = "";
                said.clear();
                indent = deep;
            }
            if deep <= indent {
                said.push(rest.trim());
            }
        }
    }
    detail.assertion = source.to_string();
    // "assert 1350 == 1800", with or without the name of the error in front.
    let bare = |line: &str| line.strip_prefix("AssertionError: ").unwrap_or(line).to_string();
    let chosen = said
        .iter()
        .find(|line| bare(line).starts_with("assert "))
        .or_else(|| said.iter().find(|line| line.starts_with("AssertionError: ")));
    if let Some(line) = chosen {
        let line = bare(line);
        compared(line.strip_prefix("assert ").unwrap_or(&line), detail);
    }
}

/// "1350 == 1800": two sides and what is between them, where that can be told.
fn compared(text: &str, detail: &mut Detail) {
    const OPS: [&str; 10] =
        [" == ", " != ", " <= ", " >= ", " < ", " > ", " not in ", " in ", " is not ", " is "];
    let bytes = text.as_bytes();
    let (mut depth, mut quote) = (0i32, 0u8);
    let mut at = 0;
    while at < bytes.len() {
        let c = bytes[at];
        if quote != 0 {
            if c == b'\\' {
                at += 1;
            } else if c == quote {
                quote = 0;
            }
        } else if c == b'\'' || c == b'"' {
            quote = c;
        } else if matches!(c, b'(' | b'[' | b'{') {
            depth += 1;
        } else if matches!(c, b')' | b']' | b'}') {
            depth -= 1;
        } else if c == b' ' && depth == 0 {
            if let Some(op) = OPS.iter().find(|op| text[at..].starts_with(**op)) {
                detail.left = text[..at].trim().to_string();
                detail.right = text[at + op.len()..].trim().to_string();
                detail.op = op.trim().to_string();
                return;
            }
        }
        at += 1;
    }
}

/// Rust's `assert_eq!`: lines that start with `left:` and `right:`.
fn sides(message: &str, detail: &mut Detail) {
    let (mut left, mut right) = (None, None);
    for line in message.lines() {
        let line = line.trim();
        let value = |rest: &str| rest.trim().trim_end_matches(',').trim_matches('`').to_string();
        if let Some(rest) = line.strip_prefix("left:") {
            left = Some(value(rest));
        } else if let Some(rest) = line.strip_prefix("right:") {
            right = Some(value(rest));
        }
        if detail.assertion.is_empty() && line.starts_with("assertion ") {
            detail.assertion = line.to_string();
            for op in ["==", "!="] {
                if line.contains(&format!("left {op} right")) {
                    detail.op = op.to_string();
                }
            }
        }
    }
    if let (Some(left), Some(right)) = (left, right) {
        (detail.left, detail.right) = (left, right);
    }
}

/// Runners that say which is which: "expected: … actual: …", "Expected … Received …",
/// "got …, want …", "expected:<…> but was:<…>".
fn named(message: &str, detail: &mut Detail) {
    let (mut expected, mut actual) = (None, None);
    for line in message.lines() {
        let line = line.trim().trim_start_matches('#').trim();
        let lower = line.to_ascii_lowercase();
        // JUnit, on one line.
        if let (Some(a), Some(b)) = (lower.find("expected:<"), lower.find("> but was:<")) {
            if a < b {
                expected = Some(line[a + 10..b].to_string());
                actual = Some(line[b + 11..].trim_end_matches('>').to_string());
                continue;
            }
        }
        // Go, by habit: "got 3, want 4".
        if let Some(got) = lower.find("got ") {
            if let Some(want) = lower[got..].find(", want ").map(|at| at + got) {
                actual = Some(line[got + 4..want].to_string());
                let rest = &line[want + 7..];
                let rest = match rest.rfind(" (") {
                    Some(at) if rest.ends_with(')') => &rest[..at],
                    _ => rest,
                };
                expected = Some(rest.to_string());
                continue;
            }
        }
        let after = |words: &[&str]| -> Option<String> {
            words.iter().find_map(|word| {
                let rest = lower.strip_prefix(word)?.trim_start();
                let rest = rest.strip_prefix(':')?;
                Some(line[line.len() - rest.len()..].trim().to_string())
            })
        };
        if let Some(value) = after(&["expected", "want", "wanted"]) {
            expected.get_or_insert(value);
        } else if let Some(value) = after(&["actual", "received", "got", "but was", "found"]) {
            actual.get_or_insert(value);
        }
    }
    if let (Some(expected), Some(actual)) = (expected, actual) {
        (detail.expected, detail.actual) = (expected, actual);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(test: &str, message: &str) -> Failure {
        Failure { test: test.to_string(), message: message.to_string(), ..Default::default() }
    }

    #[test]
    fn pytest_says_two_sides() {
        let log = "\
=================================== FAILURES ===================================
__________________________ test_total_counts_quantity __________________________

    def test_total_counts_quantity():
        cart = Cart()
>       assert total(cart) == 1800
E       assert 1350 == 1800
E        +  where 1350 = total(<shop.cart.Cart object at 0x7f>)

tests/test_cart.py:12: AssertionError
_______________________________ test_names[a-b] ________________________________

>       assert name in names, 'missing'
E       AssertionError: missing
E       assert 'a, b' in ['x == y', 'c']

tests/test_cart.py:20: AssertionError
_________________________________ test_newer ___________________________________

>       assert total(cart) == 1800
E       AssertionError: assert 1350 == 1800
E        +  where 1350 = total([])

tests/test_cart.py:20: AssertionError
=========================== short test summary info ============================
FAILED tests/test_cart.py::test_total_counts_quantity - assert 1350 == 1800
";
        let found = detail(&failure("tests/test_cart.py::test_total_counts_quantity", ""), log);
        assert_eq!(found.assertion, "assert total(cart) == 1800");
        assert_eq!((found.left.as_str(), found.op.as_str(), found.right.as_str()), ("1350", "==", "1800"));
        assert!(found.expected.is_empty(), "pytest does not say which side was expected");
        let found = detail(&failure("tests/test_cart.py::test_newer", ""), log);
        assert_eq!((found.left.as_str(), found.op.as_str(), found.right.as_str()), ("1350", "==", "1800"));
        let found = detail(&failure("tests/test_cart.py::test_names[a-b]", ""), log);
        assert_eq!(found.assertion, "assert name in names, 'missing'");
        assert_eq!(
            (found.left.as_str(), found.op.as_str(), found.right.as_str()),
            ("'a, b'", "in", "['x == y', 'c']")
        );
    }

    #[test]
    fn the_innermost_frame_counts() {
        let log = "\
_________________________________ test_helper __________________________________

    def test_helper():
>       check(3)

tests/test_a.py:9:
_ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ _

n = 3

    def check(n):
>       assert n * 2 == 7
E       assert (3 * 2) == 7

tests/helpers.py:4: AssertionError
";
        let found = detail(&failure("tests/test_a.py::test_helper", ""), log);
        assert_eq!(found.assertion, "assert n * 2 == 7");
        assert_eq!((found.left.as_str(), found.right.as_str()), ("(3 * 2)", "7"));
    }

    #[test]
    fn rust_says_left_and_right() {
        let new = "assertion `left == right` failed: totals\n  left: 1350\n right: 1800";
        let found = detail(&failure("cart::total", new), "");
        assert_eq!((found.left.as_str(), found.op.as_str(), found.right.as_str()), ("1350", "==", "1800"));
        assert_eq!(found.assertion, "assertion `left == right` failed: totals");
        let old = "assertion failed: `(left != right)`\n  left: `\"a\"`,\n right: `\"a\"`";
        let found = detail(&failure("cart::name", old), "");
        assert_eq!((found.left.as_str(), found.op.as_str(), found.right.as_str()), ("\"a\"", "!=", "\"a\""));
    }

    #[test]
    fn some_runners_say_which_was_expected() {
        let testify = "Error Trace: cart_test.go:14\nError: Not equal:\nexpected: 1800\nactual  : 1350";
        let found = detail(&failure("shop::TestTotal", testify), "");
        assert_eq!((found.expected.as_str(), found.actual.as_str()), ("1800", "1350"));
        let jest = "expect(received).toBe(expected)\n\nExpected: 1800\nReceived: 1350";
        let found = detail(&failure("total", jest), "");
        assert_eq!((found.expected.as_str(), found.actual.as_str()), ("1800", "1350"));
        let found = detail(&failure("adds", "got 4, want 3 (tests/run.sh:11)"), "");
        assert_eq!((found.expected.as_str(), found.actual.as_str()), ("3", "4"));
        let junit = "org.opentest4j.AssertionFailedError: expected:<1800> but was:<1350>";
        let found = detail(&failure("total", junit), "");
        assert_eq!((found.expected.as_str(), found.actual.as_str()), ("1800", "1350"));
        let unittest = "AssertionError: 1350 != 1800";
        let found = detail(&failure("tests/test_cart.py::CartTest::test_total", unittest), "");
        assert_eq!((found.left.as_str(), found.op.as_str(), found.right.as_str()), ("1350", "!=", "1800"));
    }

    #[test]
    fn nothing_is_made_up() {
        let found = detail(&failure("tests/test_a.py::test_x", "KeyError: 'a'"), "no sections here");
        assert_eq!(found, Detail::default());
    }
}
