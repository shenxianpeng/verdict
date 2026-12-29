//! Hands in changes to a service and asks it for answers: the other side of `hub`.

use crate::config;
use crate::hub::{self, Order};
use crate::protocol::Message;
use crate::snapshot::Repo;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::process::Stdio;
use std::time::{Duration, Instant};
use ureq::Agent;

/// How long to try, in seconds, while the service cannot be reached: it may be
/// starting again.
const PATIENCE: u64 = 60;

pub struct Remote {
    url: String,
    token: String,
    agent: Agent,
}

struct Response {
    status: u16,
    body: Vec<u8>,
}

impl Remote {
    /// None if TEMSEL_URL is not set.
    pub fn find() -> Result<Option<Self>> {
        let Ok(url) = std::env::var("TEMSEL_URL") else { return Ok(None) };
        if url.is_empty() {
            return Ok(None);
        }
        let url = url.trim_end_matches('/');
        let Some(address) = url.strip_prefix("http://") else { bail!("TEMSEL_URL should look like http://127.0.0.1:8787") };
        hub::loopback(address)?;
        let token = std::env::var("TEMSEL_TOKEN").context("TEMSEL_URL is set, but TEMSEL_TOKEN is not")?;
        // A proxy or another address must not get to see the token.
        let config = Agent::config_builder().proxy(None).max_redirects(0).http_status_as_error(false).build();
        Ok(Some(Remote { url: url.into(), token, agent: config.into() }))
    }

    /// Sends one request until something answers. None: nothing did in time.
    fn ask(&self, path: &str, body: Option<&[u8]>, wait: u64, until: Instant) -> Result<Option<Response>> {
        let url = format!("{}/v1/{path}", self.url);
        let authorization = format!("Bearer {}", self.token);
        let time = Some(Duration::from_secs(wait + 120));
        let mut pause = Duration::from_millis(200);
        loop {
            let response = match body {
                Some(body) => self.agent.post(&url).config().timeout_global(time).build().header("Authorization", &authorization).send(body),
                None => self.agent.get(&url).config().timeout_global(time).build().header("Authorization", &authorization).call(),
            };
            let response = response.and_then(|mut response| {
                let body = response.body_mut().with_config().limit(1 << 30).read_to_vec()?;
                Ok(Response { status: response.status().as_u16(), body })
            });
            match response {
                Ok(response) if response.status != 503 => return Ok(Some(response)),
                Err(ureq::Error::BadUri(text)) => bail!("{text}"),
                Err(ureq::Error::Http(error)) => bail!("TEMSEL_URL or TEMSEL_TOKEN: {error}"),
                _ if Instant::now() + pause >= until => return Ok(None),
                _ => std::thread::sleep(pause),
            }
            pause = (pause * 2).min(Duration::from_secs(5));
        }
    }

    fn silent(&self, command: &[&str]) -> Result<Value> {
        Ok(serde_json::to_value(Message::unreachable(command, &format!("the service at {} does not answer", self.url)))?)
    }

    pub fn submit(&self, repo: &Repo, order: &Order) -> Result<Value> {
        let name = hub::repository(repo).context("this clone has no origin, so the service cannot know which repository it is")?;
        let base = repo.working_tree().and_then(|tree| repo.read(&tree, config::FILE));
        let base = base.ok().flatten().and_then(|text| config::Config::parse(&text).ok()).map_or("main".into(), |config| config.base);
        let until = Instant::now() + Duration::from_secs(PATIENCE);
        let order_line = serde_json::to_string(order)? + "\n";
        // First without the history that the service should have, and then as it says.
        let mut without = repo.commit_id(&format!("refs/remotes/origin/{base}")).ok();
        for _ in 0..3 {
            let mut body = order_line.clone().into_bytes();
            body.extend(bundle(repo, &order.commit, without.as_deref())?);
            let Some(response) = self.ask(&format!("repos/{name}/changes"), Some(&body), 0, until)? else { return self.silent(&["submit"]) };
            let answer = said(&response)?;
            if response.status != 409 {
                return Ok(answer);
            }
            let have = answer["have"].as_str().context("an answer from something else than Temsel")?;
            let known = repo.commit_id(have).ok().filter(|have| without.as_ref() != Some(have));
            without = known;
        }
        bail!("the service does not take the change; try: git fetch origin");
    }

    /// Asks until there is an answer, or for this many seconds.
    pub fn wait(&self, id: i64, seconds: u64) -> Result<Value> {
        let end = Instant::now() + Duration::from_secs(seconds);
        loop {
            let left = end.saturating_duration_since(Instant::now()).as_secs().min(50);
            let change = format!("c-{id}");
            let Some(response) = self.ask(&format!("changes/{change}?wait={left}"), None, left, end)? else { return self.silent(&["wait", &change]) };
            let answer = said(&response)?;
            if answer["result"] != "queued" || Instant::now() + Duration::from_secs(1) >= end {
                return Ok(answer);
            }
        }
    }

    /// The answers that there are to these changes, or the first that comes until
    /// `end`. A service that is away is tried for all of that time.
    pub fn answers(&self, ids: &[i64], end: Instant) -> Result<Vec<Value>> {
        let ids: Vec<_> = ids.iter().map(|id| format!("c-{id}")).collect();
        loop {
            let left = end.saturating_duration_since(Instant::now()).as_secs().min(50);
            // As many as one request may ask about. The others get their turn.
            let asked = ids.chunks(hub::TOGETHER);
            let wait = if asked.len() == 1 { left } else { left.min(1) };
            let mut found = vec![];
            for some in asked {
                let Some(response) = self.ask(&format!("answers?of={}&wait={wait}", some.join(",")), None, wait, end)? else {
                    let command: Vec<_> = std::iter::once("watch").chain(ids.iter().map(String::as_str)).collect();
                    return Ok(vec![self.silent(&command)?]);
                };
                let mut answer = said(&response)?;
                let Value::Array(answers) = answer["answers"].take() else { bail!("an answer from something else than Temsel") };
                found.extend(answers);
            }
            if !found.is_empty() || Instant::now() + Duration::from_secs(1) >= end {
                return Ok(found);
            }
        }
    }

    pub fn log(&self, id: &str) -> Result<Vec<u8>> {
        self.fetch(&format!("logs/{id}"))
    }

    pub fn status(&self) -> Result<Vec<u8>> {
        self.fetch("status")
    }

    fn fetch(&self, path: &str) -> Result<Vec<u8>> {
        let response = self.ask(path, None, 0, Instant::now() + Duration::from_secs(5))?;
        let response = response.with_context(|| format!("the service at {} does not answer", self.url))?;
        if response.status != 200 {
            said(&response)?;
        }
        Ok(response.body)
    }
}

/// The answer in a response, or the error that it says.
fn said(response: &Response) -> Result<Value> {
    let answer: Value = serde_json::from_slice(&response.body).context("an answer from something else than Temsel")?;
    match answer["error"].as_str() {
        Some(error) => bail!("{error}"),
        None => Ok(answer),
    }
}

/// The commit with all of its history that `without` does not have. Empty if
/// that is nothing.
fn bundle(repo: &Repo, commit: &str, without: Option<&str>) -> Result<Vec<u8>> {
    if let Some(without) = without
        && repo.contains(without, commit)?
    {
        return Ok(vec![]);
    }
    let mut git = repo.git();
    git.args(["bundle", "create", "--quiet", "-", &format!("refs/temsel/changes/{commit}")]);
    if let Some(without) = without {
        git.arg(format!("^{without}"));
    }
    let out = git.stdin(Stdio::null()).output()?;
    if !out.status.success() {
        bail!("git bundle: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

/// The exit code that docs/protocol gives to an answer.
pub fn exit_code(answer: &Value) -> u8 {
    match (answer["result"].as_str().unwrap_or_default(), answer["queue"]["ahead"].is_u64()) {
        ("passed" | "accepted", _) | ("queued", true) => 0,
        ("queued" | "busy" | "needs_approval", _) => 5,
        ("repair" | "base_broken", _) => 4,
        ("unknown", _) => 3,
        ("stopped", _) => 6,
        ("error", _) => 2,
        _ => 1,
    }
}

/// The answer in a few lines.
pub fn print(answer: &Value) {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let id = text(&answer["change"]);
    let check = &answer["checks"][0];
    let (name, onto, incident) = (text(&check["name"]), text(&answer["next"]["ref"]), text(&answer["incident"]));
    let list = |value: &Value| value.as_array().into_iter().flatten().map(text).collect::<Vec<_>>().join(", ");
    match answer["result"].as_str().unwrap_or_default() {
        "queued" => match answer["queue"]["ahead"].as_u64() {
            Some(ahead) => println!("{id}: queued, {ahead} ahead\n  answer: temsel wait {id}"),
            None if incident.is_empty() => println!("{id}: no answer yet; ask again"),
            None => println!("{id}: no answer yet, main is broken ({incident}); ask again"),
        },
        "busy" => println!("not queued: too many changes wait already ({}); try again later", list(&answer["queue"]["open"])),
        "passed" => println!("{id}: passed; the service merges nothing yet"),
        "refused" => println!("{id}: REFUSED, it breaks {name}"),
        "conflict" => println!("{id}: CONFLICT in {}\n  merge {onto} into it and submit again", list(&answer["files"])),
        "replaced" => println!("{id}: replaced by a newer change"),
        "needs_approval" => println!("{id}: the checks passed, but a person has to agree"),
        "unknown" => println!("{}UNKNOWN; try again later", if id.is_empty() { String::new() } else { format!("{id}: ") }),
        "repair" => println!("{incident}: {name} is broken in {onto}, and you are the one to repair it; all changes wait"),
        other => println!("{id}: {other}"),
    }
    for reason in answer["reasons"].as_array().into_iter().flatten() {
        println!("  {}: {}", text(&reason["file"]), text(&reason["message"]));
    }
    for note in [&answer["note"], &check["note"]].into_iter().filter_map(Value::as_str) {
        println!("  {note}");
    }
    for problem in check["problems"].as_array().into_iter().flatten() {
        let place = if problem["file"].is_string() { &problem["file"] } else { &problem["test"] };
        let numbers = ["line", "column"].iter().filter_map(|name| problem[name].as_u64()).map(|n| format!(":{n}")).collect::<String>();
        let place = place.as_str().map(|place| format!("{place}{numbers}: ")).unwrap_or_default();
        println!("  {place}{}", text(&problem["message"]).replace('\n', "\n  "));
    }
    if let Some(log) = check["log"].as_str() {
        println!("  repeat: temsel run {name}   log: temsel log {log}");
    }
    if answer["result"] == "repair" {
        println!("  start from {onto}, then: temsel submit --repairs {incident}");
    }
}
