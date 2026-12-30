//! A repository to try Temsel on, and the program itself.
#![allow(dead_code)]

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Repo {
    _dir: tempfile::TempDir,
    pub root: PathBuf,
    pub home: PathBuf,
    /// The home directory of whoever runs Temsel, where a test needs its own.
    pub user_home: std::cell::RefCell<Option<PathBuf>>,
}

pub struct Out {
    pub code: i32,
    pub json: Value,
    pub raw: String,
}

impl Repo {
    /// A repository with these files committed, Temsel started, and that commit as the baseline.
    pub fn new(files: &[(&str, &str)]) -> Self {
        let repo = Self::bare(files);
        repo.ok(&["init"]);
        repo.commit("the oracle");
        repo.ok(&["baseline", "HEAD"]);
        repo
    }

    /// As `new`, with this oracle; whom to trust is added.
    pub fn oracle(files: &[(&str, &str)], oracle: &str) -> Self {
        Self::oracle_on(Self::bare(files), oracle)
    }

    pub fn oracle_on(repo: Self, oracle: &str) -> Self {
        let owner = repo.ok(&["id", "new", "owner"])["key"].as_str().unwrap().to_string();
        // These tests are about other things than watching, which only Linux can do.
        let policy = if oracle.contains("[policy]") { "" } else { "[policy]\nallow_unwatched = true\n" };
        repo.write(
            "temsel.toml",
            &format!("{oracle}\n{policy}[trust]\nowners = [\"{owner}\"]\nverifiers = [\"{owner}\"]\n"),
        );
        repo.ok(&["init"]);
        repo.commit("the oracle");
        repo.ok(&["baseline", "HEAD", "--even-if-broken"]);
        repo
    }

    /// A small project with two tests that print TAP. `tests/` is sealed.
    pub fn calc() -> Self {
        Self::oracle(&CALC, CALC_ORACLE)
    }

    /// Only the files and one commit.
    pub fn bare(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = real(dir.path()).join("repo");
        let home = real(dir.path()).join("home");
        std::fs::create_dir_all(&root).unwrap();
        let repo = Repo { _dir: dir, root, home, user_home: Default::default() };
        repo.git(&["init", "-q", "-b", "main"]);
        // The files of these tests are shell scripts: on Windows git must not give them other line ends.
        repo.git(&["config", "core.autocrlf", "false"]);
        for (path, text) in files {
            repo.write(path, text);
        }
        repo.commit("start");
        repo
    }

    pub fn write(&self, path: &str, text: &str) {
        write(&self.root, path, text);
    }

    pub fn git(&self, args: &[&str]) -> String {
        git(&self.root, args)
    }

    pub fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    pub fn temsel_in(&self, dir: &Path, args: &[&str]) -> Out {
        self.temsel_with(dir, &[], args)
    }

    /// With these variables besides: `TEMSEL_TEST_OS` makes one machine stand for another system.
    pub fn temsel_with(&self, dir: &Path, more: &[(&str, &str)], args: &[&str]) -> Out {
        let mut command = Command::new(env!("CARGO_BIN_EXE_temsel"));
        command.env_remove("TEMSEL_TEST_OS").envs(more.iter().copied());
        if let Some(home) = &*self.user_home.borrow() {
            command.env("HOME", home);
        }
        command
            .current_dir(dir)
            .args(args)
            .env("TEMSEL_HOME", &self.home)
            .env_remove("TEMSEL_KEY")
            .env_remove("TEMSEL_AS")
            .env_remove("TEMSEL_JSON")
            .env_remove("TEMSEL_FORK");
        // TEMSEL_UNWATCHED=1 cargo test: as on a machine that can neither watch a command nor place it.
        let out = command.output().unwrap();
        let raw = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let json = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        Out { code: out.status.code().unwrap_or(-1), json, raw }
    }

    pub fn temsel(&self, args: &[&str]) -> Out {
        self.temsel_in(&self.root, args)
    }

    /// Must succeed.
    pub fn ok(&self, args: &[&str]) -> Value {
        self.ok_in(&self.root, args)
    }

    pub fn ok_in(&self, dir: &Path, args: &[&str]) -> Value {
        let out = self.temsel_in(dir, args);
        assert_eq!(out.code, 0, "temsel {args:?}: {}", out.raw);
        out.json
    }

    /// A fork, by its path.
    pub fn fork(&self, name: &str) -> PathBuf {
        PathBuf::from(self.ok(&["fork", name])["path"].as_str().unwrap())
    }
}

/// The directory with links followed, in the form that git and the shell read on every system.
pub fn real(path: &Path) -> PathBuf {
    let whole = path.canonicalize().unwrap();
    let text = whole.to_string_lossy().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if cfg!(windows) => PathBuf::from(rest),
        _ => whole,
    }
}

/// A path as a shell script can name it: with `/` on every system.
pub fn sh_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}"))
}

pub const CALC_ORACLE: &str = r#"[oracle]
sealed = ["tests"]
forbidden = ["deploy"]

[[check]]
name = "test"
run = "sh tests/run.sh"
one = "sh tests/run.sh {}"
"#;

pub const CALC: [(&str, &str); 4] = [
    ("lib.sh", "add() { echo $(($1 + $2)); }\nsub() { echo $(($1 - $2)); }\n"),
    (
        "tests/run.sh",
        r##". ./lib.sh
n=0
fail=0
t() {
  [ -n "$only" ] && [ "$only" != "$1" ] && return
  n=$((n + 1))
  if [ "$2" = "$3" ]; then echo "ok $n - $1"; else echo "not ok $n - $1"; echo "# got $2, want $3 (tests/run.sh:$4)"; fail=1; fi
}
only=$1
t adds "$(add 1 2)" 3 11
t subtracts "$(sub 5 2)" 3 12
echo "1..$n"
exit $fail
"##,
    ),
    ("deploy/prod.env", "REGION=eu\n"),
    (".gitignore", "/out\n/.flake\n"),
];
