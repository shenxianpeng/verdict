//! The four objects, and the ruling over them.
//!
//! An object is canonical JSON, and its id is the BLAKE3 hash of those bytes,
//! as a blob's id in git is the hash of its content. An object never changes.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The object format. A reader refuses what is newer than it knows.
///
/// 2: evidence names the system it was run on, a ruling the system it is about,
/// an intent the systems it needs, a verdict each system apart.
pub const FORMAT: u32 = 2;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Object {
    pub temsel: u32,
    #[serde(flatten)]
    pub body: Body,
    /// Who vouches for it: `ed25519:` and a public key. A snapshot has none: it is only content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Body {
    Intent(Intent),
    Snapshot(Snapshot),
    Claim(Claim),
    Evidence(Evidence),
    Verdict(Verdict),
}

impl Body {
    pub fn kind(&self) -> &'static str {
        match self {
            Body::Intent(_) => "intent",
            Body::Snapshot(_) => "snapshot",
            Body::Claim(_) => "claim",
            Body::Evidence(_) => "evidence",
            Body::Verdict(_) => "verdict",
        }
    }
}

/// What a change is for, what it must not break, and when it is done. Sealed
/// before the work starts, so that the author cannot move the goal.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Intent {
    pub goal: String,
    /// The snapshot the work starts from.
    pub base: String,
    /// The oracle as it was when this was sealed: a hash over the checks,
    /// contracts, budgets and every sealed file of the base.
    pub seal: String,
    /// Files that say when the work is done, by path, with the id of their
    /// content. The verifier puts them into the tree before it runs the oracle.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub accept: BTreeMap<String, String>,
    /// Paths the change may touch. Empty: any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub touch: Vec<String>,
    /// Contracts that this change is meant to change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub may_change: Vec<String>,
    /// Systems the oracle must have been run on for this change, besides those
    /// the baseline's `temsel.toml` names: `linux`, `macos`, `windows`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<String>,
    pub at: u64,
}

/// A tree of code and the environment it is run in, both by content.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Snapshot {
    /// A git tree.
    pub tree: String,
    /// The hash of `about`.
    pub env: String,
    /// What the environment hash was made of, to read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub about: BTreeMap<String, String>,
}

/// "This snapshot has this property." Anyone may claim; a claim proves nothing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Claim {
    pub snapshot: String,
    /// What it is compared with: the snapshot the work started from.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    /// `satisfies` for a whole change; `check:NAME`, `contract:NAME`,
    /// `budget:NAME`, `oracle`, `scope`, `egress`, `secrets` for its parts;
    /// `approved` for an owner's word on a verdict; `drift:NAME` after a merge.
    pub property: String,
    /// The claims that a larger one is made of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    /// What an `approved` claim is about: a verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    pub at: u64,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Pass,
    Fail,
    /// Not run: ignored, skipped, filtered out.
    Skip,
}

/// One thing that failed, with what an agent needs to repair it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Failure {
    /// The test, or the check when its output names no tests.
    pub test: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub line: u32,
    /// The shortest command that shows it again.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repro: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// What happened when a command was run on a snapshot: enough to run it again,
/// and what it showed. It supports a claim or refutes it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Evidence {
    /// The question, by content: tree (or the part of it the command reads),
    /// environment and command. The same key is the same question.
    pub key: String,
    pub property: String,
    pub tree: String,
    pub env: String,
    /// The system it was run on: `linux`, `macos`, `windows`. It is the
    /// signer's word, as everything here is.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub os: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arch: String,
    /// The question without the machine: the same on every system, so that the
    /// answers of several systems to one question can be put side by side.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub question: String,
    pub run: String,
    /// `None` when it was killed or timed out.
    pub exit: Option<i32>,
    pub ms: u64,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tests: BTreeMap<String, Outcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<Failure>,
    /// How many tests passed by the runner's own count, when it names none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub count: u32,
    /// Tests that failed, and passed when run again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flaky: Vec<String>,
    /// A contract's text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A budget's measurements.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<f64>,
    /// Whether attempts to connect were noted.
    #[serde(default)]
    pub watched: bool,
    /// Whether every file that was opened was looked at, for secrets.
    #[serde(default, skip_serializing_if = "is_false")]
    pub opens: bool,
    /// Whether the places where secrets are kept were out of the run's reach.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    /// Where it tried to connect to, outside this machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub egress: Vec<String>,
    /// Secrets it read: files, and variables it was given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
    /// The id of the whole output, kept beside the objects.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub log: String,
    pub at: u64,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "UPPERCASE")]
pub enum Decision {
    Allow,
    Review,
    Block,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Nobody could refute it.
    Holds,
    Refuted,
    /// Not enough to say either.
    Unknown,
}

/// What the verifier found on one property.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Ruling {
    pub property: String,
    /// The system this was found on. Empty: it is true of the change wherever it runs.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub platform: String,
    pub status: Status,
    /// A short fixed word for the reason, for programs.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<Failure>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
}

/// One system in a verdict: whether the oracle was run there, by whom, and
/// how much of the run could be seen.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Platform {
    pub os: String,
    /// Whether the baseline or the intent asks for this system.
    pub required: bool,
    /// The worst of the rulings about it. `unknown` also when nothing was run there.
    pub status: Status,
    /// Whether anything was run there at all.
    pub ran: bool,
    /// Whether every run there was watched: where it connects to, and its
    /// reach for secrets. Evidence without that is weaker, and says so here.
    pub watched: bool,
    /// Who ran it: the verifier itself, or the signers of the evidence it took.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by: Vec<String>,
    /// The environment of those runs.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub env: String,
}

/// How much a change can break.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Radius {
    pub files: u32,
    pub lines: u32,
    /// Changed paths, at most 50 of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// `small`: the policy lets it in without a person. `large`: it does not.
    pub class: String,
}

/// The ruling over the claims of one change. Signed by someone other than
/// the author of the claim.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Verdict {
    pub claim: String,
    /// The known-good snapshot it was judged against.
    pub baseline: String,
    /// The tree that would land: the change merged with the baseline.
    pub tree: String,
    pub decision: Decision,
    pub radius: Radius,
    pub rulings: Vec<Ruling>,
    /// Each system the verdict speaks about, one line for each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<Platform>,
    /// The claims that were judged as one, in the order they land, this one
    /// among them. The verdict then holds for all of them at once and for no
    /// one of them alone: `tree` is what the baseline becomes with all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub together: Vec<String>,
    /// What the author should do now, most useful first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next: Vec<String>,
    pub at: u64,
}

impl Object {
    pub fn new(body: Body) -> Self {
        Object { temsel: FORMAT, body, by: None, sig: None }
    }

    /// The bytes that are hashed, and stored. Keys are sorted, and there is no space.
    pub fn bytes(&self) -> Vec<u8> {
        canonical(&serde_json::to_value(self).expect("an object is always JSON"))
    }

    /// The bytes that are signed: the object without its signature.
    pub fn unsigned_bytes(&self) -> Vec<u8> {
        let mut plain = self.clone();
        plain.sig = None;
        plain.bytes()
    }

    #[cfg(test)]
    pub fn id(&self) -> String {
        blake3::hash(&self.bytes()).to_hex().to_string()
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value: serde_json::Value = serde_json::from_slice(bytes).context("not JSON")?;
        let format = value.get("temsel").and_then(|v| v.as_u64()).unwrap_or(0);
        if format == 0 || format > FORMAT as u64 {
            bail!("object format {format}, and this temsel reads up to {FORMAT}");
        }
        Ok(serde_json::from_value(value)?)
    }
}

/// serde_json keeps the keys of a map sorted, so writing a value is canonical.
pub fn canonical(value: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("a JSON value can be written")
}

pub fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The first 12 characters, for people.
pub fn short(id: &str) -> &str {
    &id[..id.len().min(12)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_content_has_the_same_id() {
        let about = BTreeMap::from([("os".to_string(), "linux".to_string())]);
        let one =
            Object::new(Body::Snapshot(Snapshot { tree: "t".into(), env: "e".into(), about: about.clone() }));
        let two = Object::new(Body::Snapshot(Snapshot { tree: "t".into(), env: "e".into(), about }));
        assert_eq!(one.id(), two.id());
        let other =
            Object::new(Body::Snapshot(Snapshot { tree: "u".into(), env: "e".into(), ..Default::default() }));
        assert_ne!(one.id(), other.id());
    }

    #[test]
    fn an_object_reads_back_as_it_was_written() {
        let object = Object::new(Body::Claim(Claim {
            snapshot: "s".into(),
            property: "check:test".into(),
            at: 7,
            ..Default::default()
        }));
        let bytes = object.bytes();
        assert_eq!(
            String::from_utf8_lossy(&bytes),
            r#"{"at":7,"kind":"claim","property":"check:test","snapshot":"s","temsel":2}"#
        );
        assert_eq!(Object::parse(&bytes).unwrap(), object);
    }

    #[test]
    fn a_newer_format_is_refused() {
        assert!(Object::parse(br#"{"temsel":99,"kind":"snapshot","tree":"t","env":"e"}"#).is_err());
        assert!(Object::parse(br#"{"kind":"snapshot","tree":"t","env":"e"}"#).is_err());
        // What an older Temsel wrote is still read.
        assert!(Object::parse(br#"{"temsel":1,"kind":"snapshot","tree":"t","env":"e"}"#).is_ok());
    }
}
