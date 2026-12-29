//! A repository to try Temsel on, and the program itself.
#![allow(dead_code)]

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Repo {
    _dir: tempfile::TempDir,
    pub root: PathBuf,
    pub home: PathBuf,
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

    /// Only the files and one commit.
    pub fn bare(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("repo");
        let home = dir.path().canonicalize().unwrap().join("home");
        std::fs::create_dir_all(&root).unwrap();
        let repo = Repo { _dir: dir, root, home };
        repo.git(&["init", "-q", "-b", "main"]);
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
        let out = Command::new(env!("CARGO_BIN_EXE_temsel"))
            .current_dir(dir)
            .args(args)
            .env("TEMSEL_HOME", &self.home)
            .env_remove("TEMSEL_KEY")
            .env_remove("TEMSEL_AS")
            .env_remove("TEMSEL_JSON")
            .env_remove("TEMSEL_FORK")
            .output()
            .unwrap();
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
