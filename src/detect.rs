//! How a repository's tests are run, found by looking at it. Nothing is asked
//! of a person first. What was found, and from which file, is always said, so
//! that a wrong guess is seen and put right with `--run` or a `temsel.toml`.

use crate::config::{self, Check, Config};
use std::path::Path;

pub struct Found {
    pub checks: Vec<Check>,
    /// What told how to run them: a file name, or `--run`.
    pub from: String,
    /// Where tests and what they compare against are kept, as patterns.
    pub tests: Vec<String>,
    /// Put before a command that is run in a copy of the directory, so that it
    /// tests the copy and not what is installed from the original.
    pub moved: String,
}

/// Where tests are kept, by the customs of many languages.
pub const TESTS: [&str; 21] = [
    "tests",
    "test",
    "spec",
    "**/tests/**",
    "**/test/**",
    "**/__tests__/**",
    "**/__snapshots__/**",
    "**/testdata/**",
    "**/fixtures/**",
    "**/snapshots/**",
    "**/test_*.py",
    "**/*_test.py",
    "**/conftest.py",
    "**/*_test.go",
    "**/*.test.*",
    "**/*.spec.*",
    "**/*_test.rs",
    "**/*_spec.rb",
    "**/*Test.java",
    "**/*Tests.cs",
    "**/*_test.cc",
];

/// Files that are code, by how they end: a changed one that no test reads is worth a look.
const CODE: [&str; 32] = [
    "rs", "py", "go", "js", "jsx", "ts", "tsx", "mjs", "cjs", "c", "h", "cc", "cpp", "cxx", "hpp", "hh",
    "java", "kt", "kts", "scala", "rb", "php", "cs", "swift", "m", "mm", "lua", "ex", "exs", "dart", "vue",
    "svelte",
];

pub fn is_code(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(_, end)| CODE.contains(&end))
}

fn check(name: &str, run: &str, format: &str) -> Check {
    Check {
        name: name.to_string(),
        run: run.to_string(),
        format: format.to_string(),
        // Long enough for a large suite; a run that hangs still ends.
        timeout: 3600,
        ..Default::default()
    }
}

fn tests() -> Vec<String> {
    TESTS.iter().map(|pattern| pattern.to_string()).collect()
}

/// Whether a program can be started by this name.
fn on_path(program: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else { return false };
    std::env::split_paths(&paths).any(|dir| {
        let file = dir.join(program);
        file.is_file() || (cfg!(windows) && dir.join(format!("{program}.exe")).is_file())
    })
}

/// The directories pytest is told to look in: `testpaths = ["tests"]`, or `testpaths = tests more`.
fn test_paths(settings: &str) -> Vec<String> {
    let mut lines = settings.lines().skip_while(|line| !line.trim_start().starts_with("testpaths"));
    let Some(first) = lines.next() else { return Vec::new() };
    let mut value = first.split_once('=').map_or("", |(_, value)| value).to_string();
    // A list that goes on over several lines, or an indented one in an ini file.
    if value.contains('[') {
        while !value.contains(']') {
            let Some(line) = lines.next() else { break };
            value.push_str(line);
        }
    } else {
        for line in lines.take_while(|line| line.starts_with([' ', '\t']) && !line.trim().is_empty()) {
            value.push(' ');
            value.push_str(line);
        }
    }
    value
        .split(|c: char| c.is_whitespace() || matches!(c, '[' | ']' | ',' | '"' | '\''))
        .map(|dir| dir.trim_end_matches('/'))
        .filter(|dir| !dir.is_empty() && !dir.starts_with('#') && *dir != ".")
        .map(str::to_string)
        .collect()
}

pub fn detect(root: &Path, run: Option<&str>) -> anyhow::Result<Option<Found>> {
    if let Some(run) = run {
        return Ok(Some(Found {
            checks: vec![check("test", run, "")],
            from: "--run".to_string(),
            tests: tests(),
            moved: String::new(),
        }));
    }
    let has = |name: &str| root.join(name).exists();
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap_or_default();

    // What the repository itself says comes first. Nobody needs to be trusted
    // for it to be used here: this is the author's own look at the change.
    if has(config::FILE) {
        let config = Config::parse(&read(config::FILE))?;
        if !config.checks.is_empty() {
            let sealed = config.oracle.sealed.clone();
            return Ok(Some(Found {
                checks: config.checks,
                from: config::FILE.to_string(),
                tests: if sealed.is_empty() { tests() } else { sealed },
                moved: String::new(),
            }));
        }
    }

    if has("Cargo.toml") {
        let workspace = read("Cargo.toml").lines().any(|line| line.trim() == "[workspace]");
        let all = if workspace { " --workspace" } else { "" };
        // A repository that is set up for nextest often cannot run under plain `cargo test`.
        let nextest = has(".config/nextest.toml") && on_path("cargo-nextest");
        let (run, format) = if nextest {
            (format!("cargo nextest run{all} --no-fail-fast"), "nextest")
        } else {
            (format!("cargo test{all} --no-fail-fast"), "cargo")
        };
        let from = if nextest { ".config/nextest.toml" } else { "Cargo.toml" };
        return Ok(Some(Found {
            checks: vec![check("test", &run, format)],
            from: from.to_string(),
            tests: tests(),
            moved: String::new(),
        }));
    }

    if has("go.mod") {
        return Ok(Some(Found {
            checks: vec![check("test", "go test -json ./...", "go")],
            from: "go.mod".to_string(),
            tests: tests(),
            moved: String::new(),
        }));
    }

    let python = ["pyproject.toml", "setup.py", "setup.cfg", "pytest.ini", "tox.ini", "conftest.py"]
        .into_iter()
        .find(|name| has(name));
    let python_tests = has("tests") || has("test") || has("pytest.ini") || has("conftest.py");
    if let (Some(from), true) = (python, python_tests) {
        // The environment the project already has, in the order people set them up.
        let runner = if let Some(venv) =
            [".venv/bin/python", "venv/bin/python", ".venv/Scripts/python.exe"].into_iter().find(|p| has(p))
        {
            format!("{venv} -m pytest")
        } else if has("uv.lock") && on_path("uv") {
            "uv run pytest".to_string()
        } else if has("poetry.lock") && on_path("poetry") {
            "poetry run pytest".to_string()
        } else if has("pdm.lock") && on_path("pdm") {
            "pdm run pytest".to_string()
        } else if on_path("python3") {
            "python3 -m pytest".to_string()
        } else {
            "python -m pytest".to_string()
        };
        // -rA: every test is named with its result, also those that pass.
        let mut check = check("test", &format!("{runner} -q -rA"), "pytest");
        // pytest runs a file of tests alone when given its path. Then the files run side by
        // side, and after a change only those that read something the change touched.
        let settings: String =
            ["pyproject.toml", "pytest.ini", "setup.cfg", "tox.ini"].into_iter().map(read).collect();
        // A project that says for itself which files hold tests is run whole: nothing is guessed about it.
        if !settings.contains("python_files") {
            let dirs = test_paths(&settings);
            check.parts = if dirs.is_empty() {
                vec!["**/test_*.py".to_string(), "**/*_test.py".to_string()]
            } else {
                dirs.iter()
                    .flat_map(|dir| [format!("{dir}/**/test_*.py"), format!("{dir}/**/*_test.py")])
                    .collect()
            };
            check.some = format!("{runner} -q -rA {{}}");
        }
        return Ok(Some(Found {
            checks: vec![check],
            from: from.to_string(),
            tests: tests(),
            // What is installed "editable" points at the original directory. These come before it.
            moved: "PYTHONPATH=\"$PWD/src:$PWD${PYTHONPATH:+:$PYTHONPATH}\" ".to_string(),
        }));
    }

    if has("package.json") {
        let package: serde_json::Value = serde_json::from_str(&read("package.json")).unwrap_or_default();
        let script = package["scripts"]["test"].as_str().unwrap_or("");
        if !script.is_empty() && !script.contains("no test specified") {
            let manager = if has("pnpm-lock.yaml") && on_path("pnpm") {
                "pnpm"
            } else if has("yarn.lock") && on_path("yarn") {
                "yarn"
            } else if (has("bun.lockb") || has("bun.lock")) && on_path("bun") {
                "bun run"
            } else {
                "npm"
            };
            return Ok(Some(Found {
                checks: vec![check("test", &format!("{manager} test"), "")],
                from: "package.json".to_string(),
                tests: tests(),
                moved: String::new(),
            }));
        }
    }

    for name in ["Makefile", "makefile", "GNUmakefile"] {
        if read(name).lines().any(|line| line.starts_with("test:") || line.starts_with("test ")) {
            return Ok(Some(Found {
                checks: vec![check("test", "make test", "")],
                from: name.to_string(),
                tests: tests(),
                moved: String::new(),
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(files: &[(&str, &str)]) -> Option<(String, String)> {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        detect(dir.path(), None).unwrap().map(|found| (found.checks[0].run.clone(), found.from))
    }

    #[test]
    fn the_test_command_is_read_off_the_repository() {
        let (run, from) = found(&[("Cargo.toml", "[package]\nname = \"a\"\n")]).unwrap();
        assert_eq!((run.as_str(), from.as_str()), ("cargo test --no-fail-fast", "Cargo.toml"));
        let (run, _) = found(&[("Cargo.toml", "[workspace]\nmembers = []\n")]).unwrap();
        assert_eq!(run, "cargo test --workspace --no-fail-fast");
        let (run, from) = found(&[("go.mod", "module a\n")]).unwrap();
        assert_eq!((run.as_str(), from.as_str()), ("go test -json ./...", "go.mod"));
        let (run, _) =
            found(&[("pyproject.toml", ""), ("tests/test_a.py", ""), (".venv/bin/python", "")]).unwrap();
        assert_eq!(run, ".venv/bin/python -m pytest -q -rA");
        let (run, from) =
            found(&[("package.json", r#"{"scripts": {"test": "vitest run"}}"#), ("pnpm-lock.yaml", "")])
                .unwrap();
        assert!(run.ends_with(" test"), "{run}");
        assert_eq!(from, "package.json");
        let (run, from) = found(&[("Makefile", "all:\n\ttrue\ntest: all\n\ttrue\n")]).unwrap();
        assert_eq!((run.as_str(), from.as_str()), ("make test", "Makefile"));
    }

    #[test]
    fn pytest_is_run_a_file_at_a_time_where_the_project_leaves_that_open() {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            std::fs::create_dir_all(dir.path().join(path).parent().unwrap()).unwrap();
            std::fs::write(dir.path().join(path), text).unwrap();
        };
        write("tests/test_a.py", "");
        write("pyproject.toml", "[tool.pytest.ini_options]\ntestpaths = [\"tests\", \"more/\"]\n");
        let check = detect(dir.path(), None).unwrap().unwrap().checks.remove(0);
        assert_eq!(
            check.parts,
            ["tests/**/test_*.py", "tests/**/*_test.py", "more/**/test_*.py", "more/**/*_test.py"]
        );
        assert!(check.some.ends_with("-m pytest -q -rA {}"), "{}", check.some);
        write("pyproject.toml", "[tool.pytest.ini_options]\npython_files = [\"check_*.py\"]\n");
        let check = detect(dir.path(), None).unwrap().unwrap().checks.remove(0);
        assert!(check.parts.is_empty() && check.some.is_empty());
        assert_eq!(
            test_paths("[pytest]\ntestpaths =\n    tests\n    integration\naddopts = -q\n"),
            ["tests", "integration"]
        );
        assert!(test_paths("[tool.pytest.ini_options]\naddopts = \"-q\"\n").is_empty());
    }

    #[test]
    fn nothing_is_made_up_where_nothing_says_how() {
        assert!(found(&[("README.md", "hello\n")]).is_none());
        // A placeholder that npm writes is not a test.
        let placeholder = r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#;
        assert!(found(&[("package.json", placeholder)]).is_none());
        // Python without tests has nothing to run.
        assert!(found(&[("pyproject.toml", "")]).is_none());
    }

    #[test]
    fn what_the_repository_says_itself_comes_first() {
        let oracle = "[oracle]\nsealed = [\"exam\"]\n[[check]]\nname = \"unit\"\nrun = \"sh exam/run.sh\"\n";
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("temsel.toml"), oracle).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\n").unwrap();
        let found = detect(dir.path(), None).unwrap().unwrap();
        assert_eq!(found.checks[0].run, "sh exam/run.sh");
        assert_eq!(found.tests, ["exam"]);
        let found = detect(dir.path(), Some("make check")).unwrap().unwrap();
        assert_eq!((found.checks[0].run.as_str(), found.from.as_str()), ("make check", "--run"));
    }

    #[test]
    fn code_is_told_from_the_rest_by_its_ending() {
        for path in ["src/a.rs", "pkg/mod.py", "web/App.tsx", "x.go"] {
            assert!(is_code(path), "{path}");
        }
        for path in ["README.md", "docs/a.rst", "Cargo.lock", "Makefile", "a/b/.gitignore", "data.json"] {
            assert!(!is_code(path), "{path}");
        }
    }
}
