//! `verdict.toml`: the checks of a repository.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const FILE: &str = "verdict.toml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The branch a failure is compared with.
    #[serde(default = "main_branch")]
    pub base: String,
    #[serde(default)]
    pub check: BTreeMap<String, Check>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    /// Run by `sh -c`, at the root of the repository.
    pub run: String,
    /// Directories kept from one run to the next, such as `target`.
    #[serde(default)]
    pub outputs: Vec<String>,
    /// What the check may read of `$HOME`, such as `.cargo`.
    #[serde(default)]
    pub home: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Seconds.
    #[serde(default = "ten_minutes")]
    pub timeout: u64,
    /// The check asks for the size and times of a file only to see whether it
    /// changed, as build tools do. A file it does not read then does not count.
    #[serde(default)]
    pub trust_stat: bool,
    /// Gives the check `$VERDICT_CACHE`, a directory that all checks with this
    /// share, for a tool such as ccache that makes sure itself that what it
    /// finds there still fits. It does not count as something the check read.
    #[serde(default)]
    pub cache: bool,
    /// A check that may use the network is run each time.
    #[serde(default)]
    pub network: bool,
}

fn main_branch() -> String {
    "main".into()
}

fn ten_minutes() -> u64 {
    600
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let config: Config = toml::from_str(text).context(FILE)?;
        for (name, check) in &config.check {
            let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            if name.is_empty() || name.starts_with('-') || !name.chars().all(plain) {
                bail!("{FILE}: check name {name:?} may hold only letters, digits, - and _, and not begin with -");
            }
            for dir in check.outputs.iter().chain(&check.home) {
                let inside = !dir.is_empty() && dir.split('/').all(|part| !matches!(part, "" | "." | ".."));
                if !inside {
                    bail!("{FILE}: check {name}: {dir:?} must be a relative path without . or ..");
                }
            }
            if check.timeout == 0 {
                bail!("{FILE}: check {name}: timeout must be at least 1 second");
            }
        }
        Ok(config)
    }
}

impl Check {
    /// Names the definition: two checks with the same one can share results.
    /// `host` is what the check gets from the machine and does not read as a file.
    pub fn id(&self, host: &[&str]) -> String {
        let mut same = self.clone();
        // How long a check may take does not change what it says.
        same.timeout = 0;
        same.outputs.sort();
        same.home.sort();
        let text = serde_json::to_string(&(std::env::consts::ARCH, host, same)).unwrap();
        crate::inputs::hash(text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_what_it_does_not_know() {
        assert!(Config::parse("[check.a]\nrun='x'\nimage='rust:1'").is_err());
        assert!(Config::parse("[check.a]\nrun='x'\noutputs=['../b']").is_err());
        assert!(Config::parse("[check.a]\nrun='x'\noutputs=['/b']").is_err());
        assert!(Config::parse("[check.a]\nrun='x'\ntimeout=0").is_err());
    }

    #[test]
    fn id_follows_what_matters() {
        let id = |s: &str| Config::parse(s).unwrap().check["a"].id(&[]);
        assert_eq!(id("[check.a]\nrun='x'"), id("[check.a]\nrun='x'\ntimeout=5"));
        assert_ne!(id("[check.a]\nrun='x'"), id("[check.a]\nrun='y'"));
        assert_ne!(id("[check.a]\nrun='x'"), id("[check.a]\nrun='x'\nenv={A='1'}"));
    }
}
