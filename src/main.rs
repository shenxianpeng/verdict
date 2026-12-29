mod config;
mod engine;
mod hub;
mod inputs;
mod mcp;
mod protocol;
mod queue;
mod remote;
mod report;
mod sandbox;
mod serve;
mod snapshot;
mod store;
#[cfg(all(any(target_arch = "x86_64", target_arch = "aarch64"), target_os = "linux"))]
mod trace;
mod workspace;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use config::{Check, Config};
use engine::{Answer, Engine, Verdict};
use hub::Order;
use protocol::Message;
use queue::{Claims, End, Incident, Queue, Reply, Submitted};
use remote::Remote;
use report::Finding;
use serde_json::Value;
use serve::Server;
use snapshot::{Manifest, Repo};
use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// Checks a change and answers in a few lines.
///
/// Exit code: 0 passed, 1 the change broke something, 2 wrong use,
/// 3 unknown, 4 the base revision is broken in the same way.
/// `submit`, `wait` and `watch`: 0 accepted or queued, 1 refused, 2 wrong use,
/// 3 unknown, 4 everything waits for you to repair it, 5 not now, try again later.
///
/// With TEMSEL_URL and TEMSEL_TOKEN set, `submit`, `wait`, `watch`, `status` and `log`
/// ask the service there.
#[derive(Parser)]
#[command(version)]
struct Arguments {
    /// Answer with one JSON object for agents, as docs/protocol says
    #[arg(long, global = true, env = "TEMSEL_PROTOCOL", value_name = "VERSION", value_parser = ["1"])]
    protocol: Option<String>,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Check the working tree, with files that are not committed yet
    Run {
        /// All of temsel.toml when none is named
        checks: Vec<String>,
        #[arg(long)]
        json: bool,
        /// Run again, from nothing, even if a result could be reused
        #[arg(long)]
        fresh: bool,
        /// Check a commit instead of the working tree
        #[arg(long)]
        rev: Option<String>,
    },
    /// Hand in the working tree as a change, to be checked and merged
    Submit {
        /// Who asks
        #[arg(long, env = "TEMSEL_AGENT")]
        agent: String,
        /// A newer change for the same topic replaces the older one [default: the branch]
        #[arg(long)]
        topic: Option<String>,
        /// Hand in a commit instead of the working tree
        #[arg(long)]
        rev: Option<String>,
        /// The incident that this change repairs, such as i-3
        #[arg(long)]
        repairs: Option<String>,
        /// The model that made the change; kept as evidence only
        #[arg(long, env = "TEMSEL_MODEL")]
        model: Option<String>,
        /// What the change is meant to do, in one sentence; kept as evidence only
        #[arg(long)]
        intent: Option<String>,
        /// Do not end before the answer is there, and print it too, as `watch` does
        #[arg(long)]
        watch: bool,
    },
    /// Wait for the answer to a change, such as c-12
    Wait {
        change: String,
        /// Seconds
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        #[arg(long)]
        json: bool,
    },
    /// Print each answer as soon as it is there, and end after the last one
    ///
    /// To be run in the background, so that the agent can go on with other work
    /// and is told. Ends early when the agent is asked to repair the base branch.
    Watch {
        /// Such as c-12
        #[arg(required = true)]
        changes: Vec<String>,
        /// Seconds
        #[arg(long, default_value_t = LONGEST_WATCH)]
        timeout: u64,
    },
    /// Say what waits, and whether something is broken
    Status,
    /// Check and merge what agents hand in
    Serve {
        /// Checks to run at the same time
        #[arg(long, default_value_t = 2)]
        jobs: usize,
        /// Stop when there is nothing to do
        #[arg(long)]
        until_idle: bool,
    },
    /// Take changes over HTTP and judge them, as docs/hub.md says. Merges nothing
    Hub {
        /// Only an address of this computer
        #[arg(long, default_value = "127.0.0.1:8787")]
        listen: String,
        /// Checks to run at the same time
        #[arg(long, default_value_t = 2)]
        jobs: usize,
    },
    /// Say who may hand in changes to the service of this clone
    #[command(subcommand)]
    Token(TokenAction),
    /// Say whether a check would run, and which files are the reason
    Explain { check: String },
    /// Print the full log of a run
    Log { id: String },
    /// Run checks whose results would be reused, and compare
    Audit { checks: Vec<String> },
    /// Answer agents over MCP, on standard input and output
    Mcp,
    #[command(name = "__sandbox", hide = true)]
    Sandbox,
}

#[derive(Subcommand)]
enum TokenAction {
    /// Make a token and print it. It is not shown again
    Add {
        name: String,
        /// How many changes may wait for it, of all its agents
        #[arg(long, default_value_t = 30)]
        most: usize,
        /// For one agent, called NAME: the service takes no other name with it
        #[arg(long)]
        one_agent: bool,
    },
    Remove {
        name: String,
    },
    List,
}

const WRONG_USE: u8 = 2;
const LONGEST_INTENT: usize = 200;
/// Seconds. Agents' own limits for work in the background begin at 30 minutes.
const LONGEST_WATCH: u64 = 1500;

fn main() -> ExitCode {
    let arguments = Arguments::try_parse().unwrap_or_else(|error| {
        // It is not known yet which form was asked for.
        let asked = std::env::args().any(|a| a == "--protocol" || a.starts_with("--protocol=")) || std::env::var_os("TEMSEL_PROTOCOL").is_some();
        if error.use_stderr() && asked {
            say(&Message::error(&error.to_string()));
            std::process::exit(WRONG_USE.into());
        }
        error.exit()
    });
    let protocol = arguments.protocol.is_some();
    match act(arguments.command, protocol) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            if protocol {
                say(&Message::error(&format!("{error:#}")));
            } else {
                eprintln!("temsel: {error:#}");
            }
            ExitCode::from(WRONG_USE)
        }
    }
}

fn say(message: &Message) {
    println!("{}", serde_json::to_string(message).expect("has only text and numbers"));
}

fn act(action: Action, protocol: bool) -> Result<u8> {
    if let Action::Sandbox = action {
        return sandbox::main().map(|()| 0);
    }
    if let Action::Mcp = action {
        return mcp::serve().map(|()| 0);
    }
    if let Action::Run { .. } | Action::Serve { .. } | Action::Hub { .. } | Action::Audit { .. } = action {
        sandbox::supported()?;
    }
    let repo = Repo::find(&std::env::current_dir()?)?;
    let engine = Engine::new(&repo)?;
    if let Some(remote) = Remote::find()?
        && let Action::Submit { .. } | Action::Wait { .. } | Action::Watch { .. } | Action::Status | Action::Log { .. } = action
    {
        return ask(&remote, &repo, action, protocol);
    }
    match action {
        Action::Run { checks, json, fresh, rev } => {
            let manifest = match &rev {
                Some(rev) => repo.revision(rev)?,
                None => repo.working_tree()?,
            };
            let config = config_of(&repo, &manifest)?;
            let base = repo.fork_point(rev.as_deref().unwrap_or("HEAD"), &config.base);
            let mut answers = vec![];
            for (name, check) in chosen(&config, &checks)? {
                let answer = engine.answer(name, check, &manifest, base.as_deref(), fresh)?;
                if !json && !protocol {
                    print(&answer);
                }
                answers.push(answer);
            }
            if protocol {
                say(&Message::run(&answers, rev.as_deref()));
            } else if json {
                println!("{}", serde_json::to_string(&answers)?);
            }
            Ok(exit_code(&answers))
        }
        Action::Explain { check: name } => {
            let manifest = repo.working_tree()?;
            let config = config_of(&repo, &manifest)?;
            let check = chosen(&config, std::slice::from_ref(&name))?[&name];
            let def = engine.def(check);
            if check.network {
                println!("{name} would run: it may use the network");
            } else if engine.store.find(&def, &manifest)?.is_some() {
                println!("{name} would be reused: nothing it read has changed");
            } else if let Some((inputs, changed)) = engine.store.changed(&def, &manifest)? {
                println!("{name} would run: {} of {inputs} inputs changed", changed.len());
                for path in changed.iter().take(10) {
                    println!("  {}", inputs::inside(path).unwrap_or(path));
                }
            } else {
                println!("{name} would run: no result for this definition yet");
            }
            Ok(0)
        }
        Action::Log { id } => {
            std::io::copy(&mut log_of(&repo, &id)?, &mut std::io::stdout())?;
            Ok(0)
        }
        Action::Audit { checks } => {
            let manifest = repo.working_tree()?;
            let config = config_of(&repo, &manifest)?;
            let mut wrong = 0;
            for (name, check) in chosen(&config, &checks)? {
                match engine.audit(name, check, &manifest)? {
                    None => println!("{name}: nothing to reuse"),
                    Some(true) => println!("{name}: the reused result holds"),
                    Some(false) => {
                        wrong += 1;
                        println!("{name}: a new run does not agree; its results are dropped");
                    }
                }
            }
            Ok(if wrong == 0 { 0 } else { 3 })
        }
        Action::Submit { agent, topic, rev, repairs, model, intent, watch } => {
            short(intent.as_deref())?;
            let repairs = repairs.map(|id| number(&id, "i-")).transpose()?;
            let mut queue = queue_of(&repo)?;
            if let Some(id) = repairs
                && queue.incident()?.is_none_or(|open| open.id != id)
            {
                bail!("i-{id} is not open");
            }
            let commit = handed_in(&repo, rev.as_deref())?;
            let topic = topic.or_else(|| repo.branch()).unwrap_or_default();
            let soon = |seconds: Option<f64>| seconds.map_or("no estimate yet".into(), |s| format!("about {:.0} s", s.max(1.0)));
            let submitted = queue.submit(&agent, &topic, &commit, repairs, &Claims { model, intent })?;
            if protocol {
                say(&Message::submitted(&submitted));
            }
            match submitted {
                Submitted::Queued { id, ahead, seconds } => {
                    if !protocol {
                        println!("c-{id}: queued, {ahead} ahead, {}", soon(seconds));
                        println!("  answer: temsel wait c-{id}");
                    }
                    if watch { follow(vec![id], LONGEST_WATCH, protocol, |ids, end| here(&queue, ids, end)) } else { Ok(0) }
                }
                Submitted::TooMany { open, seconds } => {
                    if !protocol {
                        let open: Vec<_> = open.iter().map(|id| format!("c-{id}")).collect();
                        println!("not queued: {} of your changes wait already ({}); try again in {}", open.len(), open.join(", "), soon(seconds));
                    }
                    Ok(TRY_LATER)
                }
            }
        }
        Action::Watch { changes, timeout } => {
            let queue = queue_of(&repo)?;
            follow(numbers(&changes)?, timeout, protocol, |ids, end| here(&queue, ids, end))
        }
        Action::Wait { change, timeout, json } => {
            let queue = queue_of(&repo)?;
            let id = number(&change, "c-")?;
            let end = Instant::now() + Duration::from_secs(timeout);
            loop {
                let (agent, reply) = queue.reply(id)?.with_context(|| format!("no change c-{id}"))?;
                if let Some(reply) = reply {
                    if protocol {
                        say(&Message::reply(id, &reply, serve::TIP));
                    } else {
                        print_reply(id, reply.clone(), json)?;
                    }
                    return Ok(if reply.end == End::Accepted { 0 } else { 1 });
                }
                let incident = queue.incident()?;
                // One agent is asked, and only until it handed in a repair.
                if let Some(incident) = incident.as_ref().filter(|open| open.agent == agent)
                    && !queue.in_hand(incident.id)?
                {
                    if protocol {
                        say(&Message::repair(id, incident, serve::TIP));
                    } else {
                        print_incident(incident, json)?;
                    }
                    return Ok(4);
                }
                if Instant::now() >= end {
                    if protocol {
                        say(&Message::waits(id, incident.as_ref()));
                    } else {
                        println!("c-{id}: no answer yet; ask again");
                    }
                    return Ok(TRY_LATER);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        Action::Status => {
            let queue = queue_of(&repo)?;
            println!("{} waiting, up to {} in the next batch", queue.waiting()?, queue.batch_size()?);
            if let Some(incident) = queue.incident()? {
                println!("i-{}: {} is broken in {}; {} was asked to repair it, everything else waits", incident.id, incident.check, serve::TIP, incident.agent);
            }
            Ok(0)
        }
        Action::Serve { jobs, until_idle } => {
            let mut server = Server::new(&repo, queue_of(&repo)?, jobs)?;
            server.serve(until_idle)?;
            println!("{} checks run, {} reused, {:.1} s of CPU", server.checker.runs.into_inner(), server.checker.reused.into_inner(), cpu_seconds());
            Ok(0)
        }
        Action::Hub { listen, jobs } => {
            drop(engine);
            hub::serve(repo, &listen, jobs).map(|()| 0)
        }
        Action::Token(what) => {
            let queue = queue_of(&repo)?;
            match what {
                TokenAction::Add { name, most, one_agent } => println!("{}", hub::add_token(&queue, &name, most, one_agent)?),
                TokenAction::Remove { name } => {
                    if !queue.remove_token(&name)? {
                        bail!("no token {name}");
                    }
                }
                TokenAction::List => {
                    for token in queue.tokens()? {
                        println!("{}: up to {} changes{}", token.name, token.most, if token.one_agent { ", one agent" } else { "" });
                    }
                }
            }
            Ok(0)
        }
        Action::Sandbox | Action::Mcp => unreachable!(),
    }
}

/// The same as in `act`, from a service.
fn ask(remote: &Remote, repo: &Repo, action: Action, protocol: bool) -> Result<u8> {
    use std::io::Write;
    let answer = match action {
        Action::Submit { agent, topic, rev, repairs, model, intent, watch } => {
            short(intent.as_deref())?;
            let commit = handed_in(repo, rev.as_deref())?;
            let topic = topic.or_else(|| repo.branch()).unwrap_or_default();
            let answer = remote.submit(repo, &Order { key: hub::random()?, agent, topic, commit, repairs, model, intent })?;
            if watch && answer["result"] == "queued" {
                show(&answer, protocol);
                let id = number(answer["change"].as_str().unwrap_or_default(), "c-")?;
                return follow(vec![id], LONGEST_WATCH, protocol, |ids, end| remote.answers(ids, end));
            }
            answer
        }
        Action::Watch { changes, timeout } => return follow(numbers(&changes)?, timeout, protocol, |ids, end| remote.answers(ids, end)),
        Action::Wait { json: true, .. } => bail!("--json is not there with TEMSEL_URL; use --protocol 1"),
        Action::Wait { change, timeout, .. } => remote.wait(number(&change, "c-")?, timeout)?,
        // A log of `run` is here, and one of the service is not.
        Action::Log { id } => {
            match log_of(repo, &id) {
                Ok(mut log) => std::io::copy(&mut log, &mut std::io::stdout()).map(|_| ())?,
                Err(_) => std::io::stdout().write_all(&remote.log(&id)?)?,
            }
            return Ok(0);
        }
        _ => {
            std::io::stdout().write_all(&remote.status()?)?;
            return Ok(0);
        }
    };
    show(&answer, protocol);
    Ok(remote::exit_code(&answer))
}

fn show(answer: &Value, protocol: bool) {
    if protocol { println!("{answer}") } else { remote::print(answer) }
}

/// Prints each answer when it comes. `ask` gives those that are there, and waits
/// for one until the time it is given.
fn follow(mut ids: Vec<i64>, seconds: u64, protocol: bool, ask: impl Fn(&[i64], Instant) -> Result<Vec<Value>>) -> Result<u8> {
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut code = 0;
    while !ids.is_empty() {
        let answers = ask(&ids, end)?;
        // They say that there is none, and nothing comes after them.
        let last = answers.is_empty() || answers.iter().any(|answer| answer["result"] == "repair" || answer["change"].is_null());
        let mut asked = false;
        for answer in &answers {
            // One repair is asked for, however many changes wait for it.
            if answer["result"] != "repair" || !std::mem::replace(&mut asked, true) {
                show(answer, protocol);
            }
            ids.retain(|id| answer["change"] != format!("c-{id}"));
            code = Some(remote::exit_code(answer)).filter(|code| *code != 0).unwrap_or(code);
        }
        if last {
            for id in answers.is_empty().then_some(&ids).into_iter().flatten() {
                show(&serde_json::to_value(Message::waits(*id, None))?, protocol);
                code = TRY_LATER;
            }
            return Ok(code);
        }
    }
    Ok(code)
}

/// What there is to tell about these changes. Waits for the first of it, until
/// `end`, and is empty if nothing came.
fn answers(queue: &Queue, ids: &[i64], onto: &str, end: Instant) -> Result<Vec<(i64, Message)>> {
    loop {
        let mut found = vec![];
        for id in ids {
            found.extend(now(queue, *id, onto)?.map(|message| (*id, message)));
        }
        let left = end.saturating_duration_since(Instant::now());
        if !found.is_empty() || left.is_zero() {
            return Ok(found);
        }
        std::thread::sleep(Duration::from_millis(500).min(left));
    }
}

/// The same for a queue in this clone.
fn here(queue: &Queue, ids: &[i64], end: Instant) -> Result<Vec<Value>> {
    answers(queue, ids, serve::TIP, end)?.iter().map(|(_, message)| Ok(serde_json::to_value(message)?)).collect()
}

/// What to tell an agent about its change, if there is something. `onto` is what
/// changes are merged with.
fn now(queue: &Queue, id: i64, onto: &str) -> Result<Option<Message>> {
    let (agent, reply) = queue.reply(id)?.with_context(|| format!("no change c-{id}"))?;
    if let Some(reply) = reply {
        return Ok(Some(Message::reply(id, &reply, onto)));
    }
    let incident = queue.incident()?.filter(|open| open.agent == agent);
    match incident {
        Some(incident) if !queue.in_hand(incident.id)? => Ok(Some(Message::repair(id, &incident, onto))),
        _ => Ok(None),
    }
}

fn short(intent: Option<&str>) -> Result<()> {
    if intent.is_some_and(|text| text.chars().count() > LONGEST_INTENT) {
        bail!("--intent is longer than {LONGEST_INTENT} characters");
    }
    Ok(())
}

/// The commit that is handed in, with a ref so that git keeps it.
fn handed_in(repo: &Repo, rev: Option<&str>) -> Result<String> {
    let commit = match rev {
        Some(rev) => repo.commit_id(rev)?,
        None => repo.commit_working_tree()?,
    };
    // A commit may come again, as after a conflict that is gone.
    let name = format!("refs/temsel/changes/{commit}");
    if repo.commit_id(&name).is_err() {
        repo.set_ref(&name, &commit, None)?;
    }
    Ok(commit)
}

fn log_of(repo: &Repo, id: &str) -> Result<std::fs::File> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("{id:?} is not the id of a log");
    }
    std::fs::File::open(engine::log_file(repo, id)).with_context(|| format!("no log {id}"))
}

/// Not now, but nothing is wrong.
const TRY_LATER: u8 = 5;

fn queue_of(repo: &Repo) -> Result<Queue> {
    let _lock = workspace::lock(&repo.state.join("locks/open"), true)?;
    Queue::open(&repo.state.join("queue.db"))
}

/// Of changes, each once.
fn numbers(ids: &[String]) -> Result<Vec<i64>> {
    let ids: BTreeSet<i64> = ids.iter().map(|id| number(id, "c-")).collect::<Result<_>>()?;
    Ok(ids.into_iter().collect())
}

fn number(id: &str, prefix: &str) -> Result<i64> {
    id.strip_prefix(prefix).unwrap_or(id).parse().ok().with_context(|| format!("{id:?} should look like {prefix}12"))
}

/// Of this process and all it waited for.
fn cpu_seconds() -> f64 {
    let of = |who| {
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(who, &mut usage) };
        let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        seconds(usage.ru_utime) + seconds(usage.ru_stime)
    };
    of(libc::RUSAGE_SELF) + of(libc::RUSAGE_CHILDREN)
}

fn print_reply(id: i64, mut reply: Reply, json: bool) -> Result<()> {
    if json {
        // shadow/shadow.py reads this form, which has them in the note only.
        reply.files.clear();
        println!("{}", serde_json::to_string(&reply)?);
        return Ok(());
    }
    let check = reply.check.as_deref().unwrap_or_default();
    match reply.end {
        End::Accepted => println!("c-{id}: accepted, merged into {}", serve::TIP),
        End::Refused => println!("c-{id}: REFUSED, it breaks {check}"),
        End::Conflict => println!("c-{id}: CONFLICT"),
        End::Replaced => println!("c-{id}: replaced by a newer change"),
        End::Passed => println!("c-{id}: passed"),
        End::NeedsApproval => println!("c-{id}: the checks passed, but a person has to agree"),
        End::Unknown => println!("c-{id}: UNKNOWN {check}"),
    }
    print_findings(&reply.findings, reply.note.as_deref());
    if let Some(log) = &reply.log {
        println!("  repeat: temsel run {check}   log: temsel log {log}");
    }
    Ok(())
}

fn print_incident(incident: &Incident, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(incident)?);
        return Ok(());
    }
    println!("i-{}: {} is broken in {}, and you are the one to repair it; all changes wait", incident.id, incident.check, serve::TIP);
    print_findings(&incident.findings, None);
    if let Some(log) = &incident.log {
        println!("  log: temsel log {log}");
    }
    println!("  start from {}, then: temsel submit --repairs i-{}", serve::TIP, incident.id);
    Ok(())
}

fn config_of(repo: &Repo, manifest: &Manifest) -> Result<Config> {
    let text = repo.read(manifest, config::FILE)?.with_context(|| format!("no {} at the root of the repository", config::FILE))?;
    Config::parse(&text)
}

fn chosen<'a>(config: &'a Config, names: &[String]) -> Result<BTreeMap<&'a String, &'a Check>> {
    if let Some(name) = names.iter().find(|name| !config.check.contains_key(*name)) {
        let known: Vec<_> = config.check.keys().map(String::as_str).collect();
        bail!("no check {name:?}; there are: {}", known.join(", "));
    }
    let chosen: BTreeMap<_, _> = config.check.iter().filter(|(name, _)| names.is_empty() || names.contains(name)).collect();
    if chosen.is_empty() {
        bail!("{} has no checks", config::FILE);
    }
    Ok(chosen)
}

fn exit_code(answers: &[Answer]) -> u8 {
    let any = |verdict| answers.iter().any(|a| a.verdict == verdict);
    if any(Verdict::Yours) {
        1
    } else if any(Verdict::Unknown) {
        3
    } else if any(Verdict::BaseBroken) {
        4
    } else {
        0
    }
}

fn print_findings(findings: &[Finding], note: Option<&str>) {
    const SHOWN: usize = 3;
    if let Some(note) = note {
        println!("  {note}");
    }
    for finding in findings.iter().take(SHOWN) {
        let separator = if finding.place.is_empty() || finding.message.is_empty() { "" } else { ": " };
        println!("  {}{separator}{}", finding.place, finding.message.replace('\n', "\n  "));
    }
    if findings.len() > SHOWN {
        println!("  and {} more", findings.len() - SHOWN);
    }
}

fn print(answer: &Answer) {
    let said = match answer.verdict {
        Verdict::Pass => "pass",
        Verdict::Flaky => "flaky",
        Verdict::Yours => "FAIL, caused by this change",
        Verdict::BaseBroken => "FAIL, but the base revision fails in the same way; do not fix it here",
        Verdict::Unknown => "UNKNOWN",
    };
    let time = answer.millis as f64 / 1000.0;
    let how = if answer.reused { format!("reused, saved {time:.1} s") } else { format!("{time:.1} s") };
    println!("{}: {said} ({how})", answer.check);
    print_findings(&answer.findings, answer.note.as_deref());
    if answer.verdict != Verdict::Pass
        && let Some(log) = &answer.log
    {
        println!("  repeat: temsel run {}   log: temsel log {log}", answer.check);
    }
}
