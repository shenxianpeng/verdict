//! The service: takes changes over HTTP, judges them against the base branch of
//! `origin`, and keeps the answers. It merges nothing. docs/hub.md says how to
//! run it.

use crate::protocol::Message;
use crate::queue::{Claims, Queue, Submitted, Token};
use crate::serve::{self, Server};
use crate::snapshot::{Repo, output};
use crate::{LONGEST_INTENT, inputs, number, queue_of, workspace};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};
use tiny_http::{Method, Request, Response};

/// Bytes of one change. Its commits that main does not have are far smaller.
const LARGEST: u64 = 32 << 20;
/// Seconds that one request may wait for an answer.
const LONGEST_WAIT: u64 = 50;
/// Changes that one request may ask about.
pub const TOGETHER: usize = 100;
/// Requests at the same time, most of which only wait.
const REQUESTS: usize = 512;
/// Letters of a name.
const LONGEST_NAME: usize = 200;

/// The first line of a request to hand in a change. A git bundle follows, unless
/// the service has the commit already.
#[derive(Debug, Serialize, Deserialize)]
pub struct Order {
    /// Made up for each change. The same key again is the same request.
    pub key: String,
    pub agent: String,
    pub topic: String,
    pub commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repairs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
}

struct Hub {
    repo: Repo,
    /// Such as `temsel/temsel`.
    name: String,
    base: String,
    open: AtomicUsize,
    bundles: AtomicU64,
}

/// What a request gets: a status and a body.
enum Said {
    Json(u16, Value),
    Text(String),
    File(File),
}

/// The caller did something wrong. Everything else that fails is the fault of the service.
fn wrong(status: u16, text: impl std::fmt::Display) -> Result<Said> {
    Ok(Said::Json(status, json!({ "error": text.to_string() })))
}

pub fn serve(repo: Repo, listen: &str, jobs: usize) -> Result<()> {
    let address = loopback(listen)?;
    let Some(_lock) = workspace::lock(&repo.state.join("locks/serve"), false)? else { bail!("another process serves this repository") };
    let name = repository(&repo).context("this must be a clone that has an origin")?;
    let base = serve::config_at(&repo, "HEAD")?.base;
    clean(&repo)?;
    let hub = Hub { repo, name, base, open: AtomicUsize::new(0), bundles: AtomicU64::new(0) };
    if let Err(error) = hub.fetch() {
        eprintln!("temsel: {error:#}");
    }
    hub.main().with_context(|| format!("no origin/{}", hub.base))?;
    let queue = queue_of(&hub.repo)?.durable()?;
    if queue.tokens()?.is_empty() {
        eprintln!("temsel: nobody can hand in a change yet; make a token with: temsel token add NAME");
    }
    let hub = Arc::new(hub);
    let server = tiny_http::Server::http(address).map_err(|error| anyhow::anyhow!("{address}: {error}"))?;
    println!("{} on http://{}, merging nothing", hub.name, server.server_addr().to_ip().context("no address")?);
    std::thread::spawn({
        let hub = hub.clone();
        move || hub.follow()
    });
    std::thread::spawn({
        let hub = hub.clone();
        move || hub.listen(&server)
    });
    // In this thread, so that the process ends if it does.
    Server::observer(&hub.repo, queue, hub.base.clone(), jobs).observe()
}

/// The token goes over the network as it is, so only programs on this computer
/// may ask. Others come through a tunnel.
pub fn loopback(address: &str) -> Result<SocketAddr> {
    let found = address.to_socket_addrs().with_context(|| format!("{address:?} should look like 127.0.0.1:8787"))?.next();
    found.filter(|a| a.ip().is_loopback()).with_context(|| format!("{address} is not on this computer; use 127.0.0.1, and a tunnel such as ssh -L"))
}

/// The last two parts of where the clone came from, the same for https and ssh.
pub fn repository(repo: &Repo) -> Option<String> {
    let url = output(repo.git().args(["config", "--get", "remote.origin.url"])).ok()?;
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url).trim_end_matches('/');
    let mut parts = url.rsplit(['/', ':']).filter(|part| !part.is_empty());
    let (name, owner) = (parts.next()?, parts.next()?);
    Some(format!("{owner}/{name}"))
}

/// What a process that was killed left. None of it is needed: a change is
/// answered to the agent only once it is in the queue.
fn clean(repo: &Repo) -> Result<()> {
    fn locks(dir: &Path) -> Result<()> {
        for entry in fs::read_dir(dir).into_iter().flatten() {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                locks(&entry.path())?;
            } else if entry.path().extension().is_some_and(|end| end == "lock") {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
    let common = repo.state.parent().context("no .git")?;
    locks(&common.join("refs"))?;
    let _ = fs::remove_file(common.join("packed-refs.lock"));
    let _ = fs::remove_dir_all(repo.state.join("bundles"));
    Ok(fs::create_dir_all(repo.state.join("bundles"))?)
}

/// Fit to stand in an answer and in a commit message.
fn plain(name: &str) -> bool {
    name.chars().count() <= LONGEST_NAME && !name.chars().any(char::is_control)
}

impl Hub {
    /// Git, with nothing in the background, and with all it writes on the disk
    /// before it says so.
    fn git(&self) -> Command {
        let mut git = self.repo.git();
        git.args(["-c", "gc.auto=0", "-c", "maintenance.auto=false", "-c", "core.fsync=committed,loose-object,reference"]);
        git.env("GIT_TERMINAL_PROMPT", "0");
        git
    }

    fn main(&self) -> Result<String> {
        self.repo.commit_id(&format!("refs/remotes/origin/{}", self.base))
    }

    fn fetch(&self) -> Result<()> {
        let refs = format!("+refs/heads/{0}:refs/remotes/origin/{0}", self.base);
        output(self.git().args(["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "origin", &refs])).context("git fetch origin")?;
        Ok(())
    }

    /// Main moves while others merge.
    fn follow(&self) {
        let mut told = false;
        loop {
            std::thread::sleep(Duration::from_secs(30));
            match self.fetch() {
                Ok(()) => told = false,
                // The network of a laptop comes and goes.
                Err(error) if !told => {
                    eprintln!("temsel: {error:#}");
                    told = true;
                }
                Err(_) => {}
            }
        }
    }

    fn listen(self: Arc<Self>, server: &tiny_http::Server) {
        loop {
            let request = match server.recv() {
                Ok(request) => request,
                Err(error) => {
                    eprintln!("temsel: {error}");
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
            };
            if self.open.fetch_add(1, Relaxed) >= REQUESTS {
                self.open.fetch_sub(1, Relaxed);
                let _ = request.respond(Response::empty(503));
                continue;
            }
            let hub = self.clone();
            std::thread::spawn(move || {
                hub.answer(request);
                hub.open.fetch_sub(1, Relaxed);
            });
        }
    }

    fn answer(&self, mut request: Request) {
        let said = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.handle(&mut request))).unwrap_or_else(|_| bail!("panic"));
        let said = said.unwrap_or_else(|error| {
            eprintln!("temsel: {} {}: {error:#}", request.method(), request.url());
            Said::Json(500, json!({ "error": "the service failed; its log says why" }))
        });
        // Whoever asked may be gone.
        let _ = match said {
            Said::Json(status, body) => request.respond(Response::new(status.into(), vec![], Cursor::new(body.to_string()), None, None)),
            Said::Text(text) => request.respond(Response::from_string(text)),
            Said::File(file) => request.respond(Response::from_file(file)),
        };
    }

    fn handle(&self, request: &mut Request) -> Result<Said> {
        let queue = queue_of(&self.repo)?.durable()?;
        let given = request.headers().iter().find(|h| h.field.equiv("Authorization")).and_then(|h| h.value.as_str().strip_prefix("Bearer "));
        let Some(token) = given.map(|token| queue.token(&inputs::hash(token.as_bytes()))).transpose()?.flatten() else {
            return wrong(401, "the service does not know this token");
        };
        let url = request.url().to_string();
        let (path, query) = url.split_once('?').unwrap_or((&url, ""));
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let given = |name: &str| query.split('&').find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='));
        let wait = || Duration::from_secs(LONGEST_WAIT.min(given("wait").and_then(|seconds| seconds.parse().ok()).unwrap_or(0)));
        match (request.method(), parts.as_slice()) {
            (Method::Post, ["v1", "repos", owner, name, "changes"]) => {
                if format!("{owner}/{name}") != self.name {
                    return wrong(404, format!("this service is for {}, not for {owner}/{name}", self.name));
                }
                self.submit(queue, request, &token)
            }
            (Method::Get, ["v1", "changes", id]) => self.wait(&queue, id, &token.name, wait()),
            (Method::Get, ["v1", "answers"]) => self.answers(&queue, given("of").unwrap_or_default(), &token.name, wait()),
            (Method::Get, ["v1", "logs", id]) => match crate::log_of(&self.repo, id) {
                Ok(file) => Ok(Said::File(file)),
                Err(error) => wrong(404, error),
            },
            (Method::Get, ["v1", "status"]) => {
                let mut text = format!("{} waiting, up to {} in the next batch\n", queue.waiting()?, queue.batch_size()?);
                if let Some(incident) = queue.incident()? {
                    text += &format!("i-{}: {} is broken in origin/{}; everything else waits\n", incident.id, incident.check, self.base);
                }
                Ok(Said::Text(text))
            }
            _ => wrong(404, "no such request"),
        }
    }

    fn submit(&self, mut queue: Queue, request: &mut Request, token: &Token) -> Result<Said> {
        let mut body = vec![];
        if request.as_reader().take(LARGEST + 1).read_to_end(&mut body).is_err() {
            return wrong(400, "the request ended early");
        }
        if body.len() as u64 > LARGEST {
            return wrong(413, format!("the change is larger than {} MB", LARGEST >> 20));
        }
        let line = body.iter().position(|byte| *byte == b'\n').unwrap_or(body.len());
        let order: Order = match serde_json::from_slice(&body[..line]) {
            Ok(order) => order,
            Err(error) => return wrong(400, format!("the first line is not a request: {error}")),
        };
        let bundle = body.get(line + 1..).unwrap_or_default();
        if order.key.is_empty() || order.agent.is_empty() || ![&order.key, &order.agent, &order.topic].iter().all(|name| plain(name)) {
            return wrong(400, format!("key and agent are needed, and names have at most {LONGEST_NAME} letters, in one line"));
        }
        if !matches!(order.commit.len(), 40 | 64) || !order.commit.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
            return wrong(400, "commit must be a full id");
        }
        if order.intent.as_ref().is_some_and(|text| text.chars().count() > LONGEST_INTENT) || !order.model.as_deref().is_none_or(plain) {
            return wrong(400, format!("intent is longer than {LONGEST_INTENT} letters, or model than {LONGEST_NAME}"));
        }
        let repairs = match order.repairs.as_ref().map(|id| number(id, "i-")).transpose() {
            Ok(repairs) => repairs,
            Err(error) => return wrong(400, error),
        };
        if token.one_agent && order.agent != token.name {
            return wrong(403, format!("this token is for the agent {}, not for {}", token.name, order.agent));
        }
        // Two agents that share a name are two when their tokens differ.
        let agent = format!("{}/{}", token.name, order.agent);
        if queue.known(&agent, &order.key)?.is_none() {
            if let Some(id) = repairs
                && queue.incident()?.is_none_or(|open| open.id != id)
            {
                return wrong(400, format!("i-{id} is not open"));
            }
            if let Some(refusal) = self.take(&order.commit, bundle)? {
                return Ok(refusal);
            }
        }
        queue.saw(&agent)?;
        let claims = Claims { model: order.model, intent: order.intent };
        let submitted = queue.submit_once(Some(&order.key), Some(token.most), &agent, token.one_agent, &order.topic, &order.commit, repairs, &claims)?;
        let message = Message::submitted(&submitted);
        match submitted {
            Submitted::Queued { id, .. } => Ok(Said::Json(200, about(&queue, id, &message)?)),
            Submitted::TooMany { .. } => Ok(Said::Json(429, serde_json::to_value(message)?)),
        }
    }

    /// Makes git have the commit and keep it. What it says is the refusal.
    fn take(&self, commit: &str, bundle: &[u8]) -> Result<Option<Said>> {
        let name = format!("refs/temsel/changes/{commit}");
        if self.repo.commit_id(&name).is_ok() {
            return Ok(None);
        }
        // One that is here for another reason, such as the tip of main.
        if self.repo.commit_id(commit).is_err() {
            let have = || Ok(Some(Said::Json(409, json!({ "have": self.main()? }))));
            if bundle.is_empty() {
                return have();
            }
            let file = self.repo.state.join("bundles").join(self.bundles.fetch_add(1, Relaxed).to_string());
            fs::write(&file, bundle)?;
            let fetched = self.unpack(commit, &file);
            fs::remove_file(&file)?;
            if let Err(error) = fetched {
                let text = format!("{error:#}");
                // Its first commit follows one that is not here.
                return if text.contains("prerequisite") { have() } else { wrong(400, format!("the bundle cannot be used: {text}")).map(Some) };
            }
        }
        if output(self.repo.git().args(["merge-base", &self.main()?, commit])).is_err() {
            return wrong(400, format!("{commit} has no history in common with {}", self.base)).map(Some);
        }
        // The same commit may come twice at the same time.
        let kept = output(self.git().args(["update-ref", &name, commit]));
        if self.repo.commit_id(&name).is_err() {
            kept?;
        }
        Ok(None)
    }

    fn unpack(&self, commit: &str, file: &Path) -> Result<()> {
        let heads = output(self.git().args(["bundle", "list-heads"]).arg(file))?;
        let head = heads.lines().find_map(|line| line.strip_prefix(commit)?.strip_prefix(' ')).with_context(|| format!("it does not name {commit}"))?;
        // Objects as git would refuse them from anyone else.
        let mut git = self.git();
        git.env("LC_ALL", "C").args(["-c", "transfer.fsckObjects=true", "fetch", "--quiet", "--no-tags", "--no-write-fetch-head"]);
        output(git.arg(file).arg(head))?;
        self.repo.commit_id(commit).map(|_| ())
    }

    /// A change that this token may ask about, and its agent. Or the refusal.
    fn owned(&self, queue: &Queue, id: &str, token: &str) -> Result<std::result::Result<(i64, String), Said>> {
        let id = match number(id, "c-") {
            Ok(id) => id,
            Err(error) => return wrong(400, error).map(Err),
        };
        // Whose it is, is not said either.
        let Some((agent, _)) = queue.reply(id)?.filter(|(agent, _)| agent.split_once('/').is_some_and(|(owner, _)| owner == token)) else {
            return wrong(404, format!("no change c-{id}")).map(Err);
        };
        Ok(Ok((id, agent)))
    }

    /// The answers that there are to these changes, or the first that comes.
    fn answers(&self, queue: &Queue, of: &str, token: &str, wait: Duration) -> Result<Said> {
        let (mut ids, mut agents) = (vec![], BTreeSet::new());
        for id in of.split(',') {
            if ids.len() == TOGETHER {
                return wrong(400, format!("more than {TOGETHER} changes"));
            }
            match self.owned(queue, id, token)? {
                Ok((id, agent)) => {
                    ids.push(id);
                    agents.insert(agent);
                }
                Err(refusal) => return Ok(refusal),
            }
        }
        // Each time that is a write to the disk.
        agents.iter().try_for_each(|agent| queue.saw(agent))?;
        let answers = crate::answers(queue, &ids, &format!("origin/{}", self.base), Instant::now() + wait)?;
        let answers = answers.iter().map(|(id, message)| about(queue, *id, message)).collect::<Result<Vec<_>>>()?;
        Ok(Said::Json(200, json!({ "answers": answers })))
    }

    fn wait(&self, queue: &Queue, id: &str, token: &str, wait: Duration) -> Result<Said> {
        let (id, agent) = match self.owned(queue, id, token)? {
            Ok(owned) => owned,
            Err(refusal) => return Ok(refusal),
        };
        queue.saw(&agent)?;
        let onto = format!("origin/{}", self.base);
        let end = Instant::now() + wait;
        loop {
            let message = match crate::now(queue, id, &onto)? {
                Some(message) => message,
                None if Instant::now() >= end => Message::waits(id, queue.incident()?.as_ref()),
                None => {
                    std::thread::sleep(Duration::from_millis(500).min(end.saturating_duration_since(Instant::now())));
                    continue;
                }
            };
            return Ok(Said::Json(200, about(queue, id, &message)?));
        }
    }
}

/// An answer about a change, with who handed it in. That is for whoever reads
/// it: no answer depends on it.
fn about(queue: &Queue, id: i64, message: &Message) -> Result<Value> {
    let mut answer = serde_json::to_value(message)?;
    let (who, verified) = queue.submitter(id)?.context("the change is gone")?;
    let (token, agent) = who.split_once('/').context("a change that no token handed in")?;
    answer["submitter"] = json!({ "token": token, "agent": agent, "verified": verified });
    Ok(answer)
}

/// Makes a token, which is shown once. Only its hash is kept.
pub fn add_token(queue: &Queue, name: &str, most: usize, one_agent: bool) -> Result<String> {
    let fits = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if name.is_empty() || name.len() > 50 || !name.chars().all(fits) {
        bail!("a token's name has letters, digits, - and _");
    }
    let token = format!("temsel_{}", random()?);
    if !queue.add_token(&inputs::hash(token.as_bytes()), &Token { name: name.into(), most, one_agent })? {
        bail!("there is a token {name} already; remove it first");
    }
    Ok(token)
}

/// 256 bits, in hexadecimal.
pub fn random() -> Result<String> {
    let mut bytes = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_has_one_name() {
        let dir = tempfile::tempdir().unwrap();
        output(Command::new("git").args(["init", "-q"]).arg(dir.path())).unwrap();
        let repo = Repo::find(dir.path()).unwrap();
        assert_eq!(repository(&repo), None);
        for url in ["https://github.com/a/b", "https://github.com/a/b.git", "git@github.com:a/b.git", "ssh://git@github.com/a/b/", "/srv/a/b"] {
            output(repo.git().args(["config", "remote.origin.url", url])).unwrap();
            assert_eq!(repository(&repo).as_deref(), Some("a/b"), "{url}");
        }
    }

    #[test]
    fn only_this_computer() {
        assert!(loopback("127.0.0.1:1").is_ok() && loopback("[::1]:1").is_ok());
        assert!(loopback("0.0.0.0:1").is_err() && loopback("8.8.8.8:1").is_err() && loopback("127.0.0.1").is_err());
    }
}
