//! From one system to another. A verifier runs the oracle where it is. For
//! the other systems that a change must be shown on, it writes down what is
//! to be asked, with the code that is needed (`temsel pack`); someone on that
//! system runs the oracle on it and signs what it showed (`temsel witness`);
//! and the answers come back to the verifier (`temsel verify --with`).
//!
//! Both are plain files, so anything carries them: a shared disk, `scp`, the
//! artifacts of a CI job. Nothing in them has to be believed for where it came
//! from: a question only names trees, and an answer counts by its signature.

use crate::config::Config;
use crate::exam::{self, Found};
use crate::fork;
use crate::identity::{self, Identity};
use crate::object::{self, Body, Object, short};
use crate::snapshot::{self, Baseline};
use crate::store::Store;
use crate::verify::{self, Session};
use crate::{Answer, sys};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD as B64;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};

/// The format of both files. A reader refuses what is newer than it knows.
const FORMAT: u32 = 1;

/// The first line of a file of questions. The rest of the file is a git
/// bundle with the trees it names.
#[derive(Serialize, Deserialize)]
struct Questions {
    temsel_pack: u32,
    kind: String,
    /// The claims this is about, for people. Nothing is taken from them.
    #[serde(default)]
    claims: Vec<String>,
    /// The known-good tree, which also holds the oracle, and a commit of it in the bundle.
    baseline: String,
    commit: String,
    /// The trees to run the oracle on.
    trees: Vec<String>,
}

fn split(bytes: &[u8]) -> Result<(&[u8], &[u8])> {
    let end = bytes.iter().position(|b| *b == b'\n').ok_or_else(|| anyhow!("not a file Temsel wrote"))?;
    Ok((&bytes[..end], &bytes[end + 1..]))
}

/// Writes what another system must be asked about these claims.
pub fn pack(store: &Store, dir: &Path, ids: &[String], out: Option<&Path>) -> Result<Answer> {
    let baseline = Baseline::read(store)?;
    let config = baseline.config(&store.git)?;
    let mut claims = Vec::new();
    let mut trees: Vec<String> = Vec::new();
    let mut as_one = false;
    for id in ids {
        let (id, claim, author) = verify::claim(store, id)?;
        // Claims that were judged as one are asked about as one: the tree with all of them.
        let together = verify::standing(store, &id, &author, &baseline, &config)
            .ok()
            .filter(|(_, verdict)| !verdict.together.is_empty())
            .map(|(_, verdict)| vec![verdict.tree]);
        as_one |= together.is_some();
        let asked = match together {
            Some(trees) => trees,
            None => verify::asked_of(store, &baseline, &config, &claim)?
                .into_iter()
                .map(|(tree, _)| tree)
                .collect(),
        };
        for tree in asked {
            if !trees.contains(&tree) {
                trees.push(tree);
            }
        }
        claims.push(id);
    }
    // A bundle holds what its refs reach: one commit for each tree, with no history.
    let space = format!("refs/temsel/pack-{}", std::process::id());
    let commit = store.git.commit_tree(&baseline.tree, &[], "baseline")?;
    let mut refs = vec![(format!("{space}/baseline"), commit.clone())];
    for (i, tree) in trees.iter().enumerate() {
        refs.push((format!("{space}/{i}"), store.git.commit_tree(tree, &[], "asked")?));
    }
    let bundle = store.tmp().join(format!("pack-{}.bundle", std::process::id()));
    let made = (|| {
        for (name, commit) in &refs {
            store.git.run(["update-ref", name, commit])?;
        }
        let mut args =
            vec!["bundle".into(), "create".into(), "--quiet".into(), bundle.clone().into_os_string()];
        args.extend(refs.iter().map(|(name, _)| std::ffi::OsString::from(name)));
        store.git.run(args)?;
        Ok(std::fs::read(&bundle)?)
    })();
    for (name, _) in &refs {
        let _ = store.git.run(["update-ref", "-d", name]);
    }
    let _ = std::fs::remove_file(&bundle);
    let bundle: Vec<u8> = made.map_err(|error: anyhow::Error| error.context("packing the trees"))?;

    let head = Questions {
        temsel_pack: FORMAT,
        kind: "questions".to_string(),
        claims: claims.clone(),
        baseline: baseline.tree.clone(),
        commit,
        trees: trees.clone(),
    };
    let mut bytes = serde_json::to_vec(&head)?;
    bytes.push(b'\n');
    bytes.extend_from_slice(&bundle);
    let file = match out {
        Some(out) => dir.join(out),
        None => dir.join(format!("temsel-{}.questions", short(&claims[0]))),
    };
    std::fs::write(&file, &bytes).with_context(|| format!("writing {}", file.display()))?;
    let elsewhere: Vec<&str> =
        config.platforms.required.iter().filter(|os| **os != sys::os()).map(|os| os.as_str()).collect();
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let shorts: Vec<&str> = claims.iter().map(|id| short(id)).collect();
    let mut text =
        format!("{}: {} trees to run the oracle on, {} bytes\n", file.display(), trees.len(), bytes.len());
    text.push_str(&format!(
        "next, on each other system{}: temsel witness {name}\n",
        if elsewhere.is_empty() { String::new() } else { format!(" ({})", elsewhere.join(", ")) }
    ));
    // Claims that were judged as one are ruled on as one again; others each for itself.
    text.push_str(&if as_one || claims.len() == 1 {
        format!("then here: temsel verify {} --with ANSWERS …", shorts.join(" "))
    } else {
        format!("then here, for each of {}: temsel verify CLAIM --with ANSWERS …", shorts.join(", "))
    });
    Ok(Answer::new(
        json!({"file": file, "claims": claims, "baseline": baseline.tree, "trees": trees, "bytes": bytes.len(), "required": config.platforms.required}),
        text,
    ))
}

/// Runs the oracle on this system on what a file of questions asks, and
/// writes down what it showed, signed. A witness compares nothing and rules on
/// nothing: it says what happened here.
pub fn witness(
    dir: &Path,
    file: &Path,
    key: Option<&str>,
    out: Option<&Path>,
    fresh: bool,
) -> Result<Answer> {
    let bytes = std::fs::read(dir.join(file)).with_context(|| format!("reading {}", file.display()))?;
    let (head, bundle) = split(&bytes)?;
    let head: Questions = serde_json::from_slice(head).context("not a file of questions")?;
    if head.kind != "questions" {
        bail!("{} holds {}, not questions", file.display(), head.kind);
    }
    if head.temsel_pack > FORMAT {
        bail!("{} is of format {}, and this temsel reads up to {FORMAT}", file.display(), head.temsel_pack);
    }
    // Any repository will do to keep the code and the answers in: a clone of the project, or an empty one.
    let store = Store::init(dir)?;
    let kept = store.tmp().join(format!("asked-{}.bundle", std::process::id()));
    std::fs::write(&kept, bundle)?;
    let unpacked =
        store.git.run([std::ffi::OsStr::new("bundle"), std::ffi::OsStr::new("unbundle"), kept.as_os_str()]);
    let _ = std::fs::remove_file(&kept);
    unpacked.context("the code in the file cannot be read")?;

    // The oracle is the baseline's, here as everywhere.
    let config = Config::of_tree(&store.git, &head.baseline)?;
    let signer = Identity::choose(key, "witness")?;
    let os = sys::os();
    let trusted = config.trust.for_evidence_on(&os);
    if !trusted.contains(&signer.public()) {
        bail!(
            "the key {name} is neither a verifier nor a witness for {os} in the baseline's {file}, so nothing it signs would count. An owner adds it:\n\n[trust.witnesses]\n{os} = [\"{key}\"]",
            name = signer.name,
            file = crate::config::FILE,
            key = signer.public()
        );
    }
    let about = snapshot::environment(&store, &config)?;
    let env = object::hash(&serde_json::to_vec(&about)?);
    let (snapshot, _) = snapshot::make(&store, &head.baseline, about)?;
    let baseline =
        Baseline { snapshot, commit: head.commit.clone(), tree: head.baseline.clone(), env: env.clone() };
    let mut session = Session::new(&store, &config, &baseline, &signer, env.clone(), fresh);
    session.examiner.trusted = Some(trusted);

    // The baseline first: an answer about a change says little without the baseline's from the same machine.
    let mut all: Vec<Found> = verify::baseline_evidence(&mut session)?;
    session.done();
    for tree in &head.trees {
        let name = format!("w-{}-{}", short(tree), std::process::id());
        let fork = verify::scratch(&store, &baseline, &name, tree, &signer.name)?;
        let ran = (|| {
            let mut found = Vec::new();
            for check in config.checks.iter().filter(|check| check.runs_on(&os)) {
                found.push(session.examiner.check(check, &fork.path, tree, &env)?);
            }
            Ok::<_, anyhow::Error>(found)
        })();
        let _ = fork::drop(&store, &name);
        all.extend(ran?);
    }

    // The answers, and what each run printed, in one file.
    let watched = !all.is_empty() && all.iter().all(|found| found.evidence.watched);
    let mut lines = vec![serde_json::to_vec(
        &json!({"temsel_pack": FORMAT, "kind": "answers", "os": os, "by": signer.public(), "env": env, "watched": watched}),
    )?];
    let mut logs = std::collections::BTreeSet::new();
    for found in &all {
        lines.push(store.raw(&found.id)?);
        if !found.evidence.log.is_empty() && logs.insert(found.evidence.log.clone()) {
            if let Ok(log) = store.log(&found.evidence.log) {
                lines
                    .push(serde_json::to_vec(&json!({"log": found.evidence.log, "bytes": B64.encode(log)}))?);
            }
        }
    }
    let file = match out {
        Some(out) => dir.join(out),
        None => dir.join(format!("temsel-{os}.answers")),
    };
    std::fs::write(&file, lines.join(&b'\n')).with_context(|| format!("writing {}", file.display()))?;

    let mut text = format!(
        "witness on {os} ({}), signed by {}\n",
        if watched { "watched" } else { "not watched: weaker evidence" },
        signer.name
    );
    let mut answers = Vec::new();
    for found in &all {
        let evidence = &found.evidence;
        let on = if evidence.tree == head.baseline { "baseline" } else { "change  " };
        let tests = evidence.tests.len().max(evidence.count as usize);
        let failed: Vec<&str> = evidence.failures.iter().map(|failure| failure.test.as_str()).collect();
        text.push_str(&format!(
            "  {on} {}  {}  {}  {tests} tests, {} ms{}\n",
            short(&evidence.tree),
            evidence.property,
            if evidence.passed { "pass" } else { "FAIL" },
            evidence.ms,
            if failed.is_empty() { String::new() } else { format!(": {}", failed.join(", ")) }
        ));
        answers.push(json!({
            "tree": evidence.tree, "baseline": evidence.tree == head.baseline, "property": evidence.property,
            "passed": evidence.passed, "tests": tests, "failures": evidence.failures, "ms": evidence.ms,
            "watched": evidence.watched, "evidence": found.id, "reused": found.reused,
        }));
    }
    text.push_str(&format!(
        "{}: take it to the verifier, who runs `temsel verify CLAIM --with {}`",
        file.display(),
        file.file_name().unwrap_or_default().to_string_lossy()
    ));
    Ok(Answer::new(
        json!({"file": file, "os": os, "arch": std::env::consts::ARCH, "by": signer.public(), "env": env, "watched": watched, "claims": head.claims, "answers": answers}),
        text,
    ))
}

/// Takes the answers of another system into this store. Only evidence with a
/// right signature is taken, and taking it gives it no weight: whether it
/// counts is decided when a verdict looks for it, by who signed it.
pub fn take(store: &Store, dir: &Path, file: &Path) -> Result<usize> {
    let bytes = std::fs::read(dir.join(file)).with_context(|| format!("reading {}", file.display()))?;
    let (head, rest) = split(&bytes).unwrap_or((&bytes, &[]));
    let head: serde_json::Value = serde_json::from_slice(head).context("not a file of answers")?;
    if head["kind"] != "answers" {
        bail!(
            "{} does not hold answers: it is what `temsel witness` writes that is taken here",
            file.display()
        );
    }
    if head["temsel_pack"].as_u64().unwrap_or(0) > FORMAT as u64 {
        bail!("{} is of a newer format than this temsel reads", file.display());
    }
    let mut taken = 0;
    for line in rest.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
        let value: serde_json::Value =
            serde_json::from_slice(line).with_context(|| format!("{} is damaged", file.display()))?;
        if let (Some(log), Some(bytes)) = (value["log"].as_str(), value["bytes"].as_str()) {
            // Kept under the hash of what it is, so a wrong name does no harm.
            let bytes = B64.decode(bytes).with_context(|| format!("the log {log} in {}", file.display()))?;
            store.put_log(&bytes)?;
            continue;
        }
        let object = Object::parse(line)?;
        let Body::Evidence(evidence) = &object.body else {
            bail!("{} holds a {}, and only evidence is taken", file.display(), object.body.kind());
        };
        if identity::signer(&object).is_none() {
            bail!("{} holds evidence whose signature is wrong", file.display());
        }
        let id = store.put(&object)?;
        exam::file(store, &id, evidence)?;
        taken += 1;
    }
    Ok(taken)
}

/// For `temsel verify --with`: every file, before anything is ruled on.
pub fn take_all(store: &Store, dir: &Path, files: &[PathBuf]) -> Result<()> {
    for file in files {
        take(store, dir, file)?;
    }
    Ok(())
}
