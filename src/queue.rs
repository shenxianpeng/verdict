//! Changes that wait, and the answers to them. Kept in SQLite, so that agents
//! and the one process that serves them need not be there at the same time.

use crate::report::Finding;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How many changes of one agent may wait at a time.
pub const PER_AGENT: usize = 3;
/// How long an agent has to repair the tip before another one is asked.
pub const REPAIR_SECONDS: f64 = 1800.0;
/// Over the network, an agent that did not ask for this long may be gone.
const GONE_SECONDS: f64 = 300.0;

pub struct Queue(Connection);

#[derive(Debug, Clone)]
pub struct Change {
    pub id: i64,
    pub agent: String,
    pub commit: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Accepted,
    /// The change breaks a check.
    Refused,
    /// It does not merge with what was accepted before.
    Conflict,
    /// The same agent sent a newer one.
    Replaced,
    /// Good, but nothing is merged here.
    Passed,
    /// Good, but it changes `files` that decide what is good.
    NeedsApproval,
    /// A check gave no result.
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reply {
    pub end: End,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    pub findings: Vec<Finding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    /// Where it conflicts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

impl Reply {
    pub fn new(end: End) -> Self {
        Reply { end, check: None, findings: vec![], note: None, log: None, files: vec![] }
    }
}

/// The tip is broken, and one agent is asked to repair it.
#[derive(Debug, Clone, Serialize)]
pub struct Incident {
    pub id: i64,
    pub check: String,
    pub findings: Vec<Finding>,
    pub log: Option<String>,
    pub tip: String,
    pub agent: String,
    #[serde(skip)]
    asked: f64,
}

/// Who may hand in changes to the service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub name: String,
    /// How many changes may wait for it.
    pub most: usize,
    /// It is for one agent, which has the name of the token.
    pub one_agent: bool,
}

fn token(row: &Row) -> rusqlite::Result<Token> {
    Ok(Token { name: row.get(0)?, most: row.get::<_, i64>(1)? as usize, one_agent: row.get(2)? })
}

/// What an agent says of its change. Kept, and never used to decide.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Claims {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
}

pub enum Submitted {
    Queued { id: i64, ahead: usize, seconds: Option<f64> },
    TooMany { open: Vec<i64>, seconds: Option<f64> },
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn change(row: &Row) -> rusqlite::Result<Change> {
    Ok(Change { id: row.get(0)?, agent: row.get(1)?, commit: row.get(2)? })
}

fn by_key(db: &Connection, agent: &str, key: &str) -> Result<Option<i64>> {
    Ok(db.query_row("SELECT id FROM changes WHERE agent = ?1 AND key = ?2", [agent, key], |row| row.get(0)).optional()?)
}

impl Queue {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(60))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS changes (
               id INTEGER PRIMARY KEY, agent TEXT NOT NULL, topic TEXT NOT NULL, commit_id TEXT NOT NULL,
               repairs INTEGER, submitted REAL NOT NULL, finished REAL, reply TEXT, refused INTEGER);
             CREATE INDEX IF NOT EXISTS waiting ON changes (id) WHERE reply IS NULL;
             CREATE TABLE IF NOT EXISTS incidents (
               id INTEGER PRIMARY KEY, check_name TEXT NOT NULL, findings TEXT NOT NULL, log TEXT, tip TEXT NOT NULL,
               agent TEXT NOT NULL, opened REAL NOT NULL, asked REAL NOT NULL, closed REAL);
             CREATE TABLE IF NOT EXISTS batches (id INTEGER PRIMARY KEY, size INTEGER NOT NULL, seconds REAL NOT NULL);",
        )?;
        // One that an older version made.
        if db.prepare("SELECT claims FROM changes").is_err() {
            db.execute_batch("ALTER TABLE changes ADD COLUMN claims TEXT")?;
        }
        if db.prepare("SELECT key FROM changes").is_err() {
            db.execute_batch("ALTER TABLE changes ADD COLUMN key TEXT")?;
        }
        if db.prepare("SELECT verified FROM changes").is_err() {
            db.execute_batch("ALTER TABLE changes ADD COLUMN verified INTEGER NOT NULL DEFAULT 0")?;
        }
        db.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS keys ON changes (agent, key) WHERE key IS NOT NULL;
             CREATE TABLE IF NOT EXISTS seen (agent TEXT PRIMARY KEY, at REAL NOT NULL);
             CREATE TABLE IF NOT EXISTS tokens (name TEXT PRIMARY KEY, hash TEXT NOT NULL UNIQUE, most INTEGER NOT NULL, added REAL NOT NULL);",
        )?;
        if db.prepare("SELECT one_agent FROM tokens").is_err() {
            db.execute_batch("ALTER TABLE tokens ADD COLUMN one_agent INTEGER NOT NULL DEFAULT 0")?;
        }
        Ok(Queue(db))
    }

    pub fn submit(&mut self, agent: &str, topic: &str, commit: &str, repairs: Option<i64>, claims: &Claims) -> Result<Submitted> {
        self.submit_once(None, None, agent, false, topic, commit, repairs, claims)
    }

    /// With a `key`, a request that comes again gives the change it made the first
    /// time. `most` limits all agents whose names begin like this one, up to `/`.
    /// `verified` says that a token proved which agent it is. It is only kept.
    #[allow(clippy::too_many_arguments)]
    pub fn submit_once(
        &mut self,
        key: Option<&str>,
        most: Option<usize>,
        agent: &str,
        verified: bool,
        topic: &str,
        commit: &str,
        repairs: Option<i64>,
        claims: &Claims,
    ) -> Result<Submitted> {
        let seconds = self.batch_seconds()?;
        let size = self.batch_size()?;
        // At once, so that two submissions of one agent cannot both take the last place.
        let db = self.0.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let ahead = |id: i64| -> Result<(usize, Option<f64>)> {
            let ahead: i64 = db.query_row("SELECT count(*) FROM changes WHERE reply IS NULL AND repairs IS NULL AND id < ?1", [id], |row| row.get(0))?;
            Ok((ahead as usize, seconds.map(|s| s * (ahead as usize / size + 1) as f64)))
        };
        if let Some(key) = key
            && let Some(id) = by_key(&db, agent, key)?
        {
            let (ahead, seconds) = ahead(id)?;
            return Ok(Submitted::Queued { id, ahead, seconds });
        }
        db.execute(
            "UPDATE changes SET reply = ?1, finished = ?2 WHERE agent = ?3 AND topic = ?4 AND reply IS NULL AND repairs IS ?5",
            params![serde_json::to_string(&Reply::new(End::Replaced))?, now(), agent, topic, repairs],
        )?;
        let open: Vec<i64> = db
            .prepare("SELECT id FROM changes WHERE agent = ?1 AND reply IS NULL AND (repairs IS NULL) = (?2 IS NULL) ORDER BY id")?
            .query_map(params![agent, repairs], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        let full = match (most, agent.split_once('/')) {
            (Some(most), Some((group, _))) => {
                let all: i64 = db.query_row(
                    "SELECT count(*) FROM changes WHERE reply IS NULL AND (repairs IS NULL) = (?2 IS NULL) AND substr(agent, 1, length(?1)) = ?1",
                    params![format!("{group}/"), repairs],
                    |row| row.get(0),
                )?;
                // Repairs have places of their own, so that one is never kept out by other changes.
                all as usize >= if repairs.is_some() { PER_AGENT } else { most }
            }
            _ => false,
        };
        if full || repairs.is_none() && open.len() >= PER_AGENT {
            return Ok(Submitted::TooMany { open, seconds });
        }
        db.execute(
            "INSERT INTO changes (agent, topic, commit_id, repairs, submitted, claims, key, verified) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![agent, topic, commit, repairs, now(), serde_json::to_string(claims)?, key, verified],
        )?;
        let id = db.last_insert_rowid();
        let (ahead, seconds) = ahead(id)?;
        db.commit()?;
        Ok(Submitted::Queued { id, ahead, seconds })
    }

    /// The change that this request made before.
    pub fn known(&self, agent: &str, key: &str) -> Result<Option<i64>> {
        by_key(&self.0, agent, key)
    }

    /// The oldest changes that wait.
    pub fn next(&self, count: usize) -> Result<Vec<Change>> {
        self.list("SELECT id, agent, commit_id FROM changes WHERE reply IS NULL AND repairs IS NULL ORDER BY id LIMIT ?1", count as i64)
    }

    pub fn repairs(&self, incident: i64) -> Result<Vec<Change>> {
        self.list("SELECT id, agent, commit_id FROM changes WHERE reply IS NULL AND repairs = ?1 ORDER BY id", incident)
    }

    /// Whether a repair waits, or passed and is not in main yet.
    pub fn in_hand(&self, incident: i64) -> Result<bool> {
        let sql =
            "SELECT EXISTS (SELECT 1 FROM changes WHERE repairs = ?1 AND (reply IS NULL OR json_extract(reply, '$.end') IN ('passed', 'needs_approval')))";
        Ok(self.0.prepare_cached(sql)?.query_row([incident], |row| row.get(0))?)
    }

    fn list(&self, sql: &str, number: i64) -> Result<Vec<Change>> {
        Ok(self.0.prepare_cached(sql)?.query_map([number], change)?.collect::<Result<_, _>>()?)
    }

    pub fn waits(&self, id: i64) -> Result<bool> {
        Ok(self.reply(id)?.is_some_and(|(_, reply)| reply.is_none()))
    }

    /// The agent and the reply, if there is one yet. None for an unknown change.
    pub fn reply(&self, id: i64) -> Result<Option<(String, Option<Reply>)>> {
        let row: Option<(String, Option<String>)> =
            self.0.prepare_cached("SELECT agent, reply FROM changes WHERE id = ?1")?.query_row([id], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
        let Some((agent, reply)) = row else { return Ok(None) };
        Ok(Some((agent, reply.map(|text| serde_json::from_str(&text)).transpose()?)))
    }

    /// The agent that handed in a change, and whether its token proved that.
    pub fn submitter(&self, id: i64) -> Result<Option<(String, bool)>> {
        let mut one = self.0.prepare_cached("SELECT agent, verified FROM changes WHERE id = ?1")?;
        Ok(one.query_row([id], |row| Ok((row.get(0)?, row.get(1)?))).optional()?)
    }

    /// Does nothing if the change was replaced meanwhile.
    pub fn finish(&self, id: i64, reply: &Reply) -> Result<()> {
        let refused = match reply.end {
            End::Accepted | End::Passed | End::NeedsApproval => Some(false),
            End::Refused => Some(true),
            End::Conflict | End::Replaced | End::Unknown => None,
        };
        self.0.execute(
            "UPDATE changes SET reply = ?1, finished = ?2, refused = ?3 WHERE id = ?4 AND reply IS NULL",
            params![serde_json::to_string(reply)?, now(), refused, id],
        )?;
        Ok(())
    }

    pub fn waiting(&self) -> Result<usize> {
        let count: i64 = self.0.query_row("SELECT count(*) FROM changes WHERE reply IS NULL", [], |row| row.get(0))?;
        Ok(count as usize)
    }

    /// Smaller when many changes are refused, since each one costs a search, but
    /// a search runs one check and a batch runs all.
    pub fn batch_size(&self) -> Result<usize> {
        const EXPECT_REFUSED: f64 = 4.0;
        let (all, refused): (i64, i64) = self.0.query_row(
            "SELECT count(*), coalesce(sum(refused), 0) FROM (SELECT refused FROM changes WHERE refused IS NOT NULL ORDER BY finished DESC LIMIT 50)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        // As if 1 of 10 had been refused before the first one came.
        let share = (refused as f64 + 1.0) / (all as f64 + 10.0);
        Ok((EXPECT_REFUSED / share).round().clamp(8.0, 32.0) as usize)
    }

    pub fn batch_done(&self, size: usize, seconds: f64) -> Result<()> {
        self.0.execute("INSERT INTO batches (size, seconds) VALUES (?1, ?2)", params![size as i64, seconds])?;
        Ok(())
    }

    /// How long a batch takes of late.
    fn batch_seconds(&self) -> Result<Option<f64>> {
        Ok(self.0.query_row("SELECT avg(seconds) FROM (SELECT seconds FROM batches ORDER BY id DESC LIMIT 5)", [], |row| row.get(0))?)
    }

    pub fn incident(&self) -> Result<Option<Incident>> {
        let row = self
            .0
            .prepare_cached("SELECT id, check_name, findings, log, tip, agent, asked FROM incidents WHERE closed IS NULL")?
            .query_row([], |row| {
                let findings: String = row.get(2)?;
                Ok((
                    findings,
                    Incident {
                        id: row.get(0)?,
                        check: row.get(1)?,
                        findings: vec![],
                        log: row.get(3)?,
                        tip: row.get(4)?,
                        agent: row.get(5)?,
                        asked: row.get(6)?,
                    },
                ))
            })
            .optional()?;
        let Some((findings, incident)) = row else { return Ok(None) };
        Ok(Some(Incident { findings: serde_json::from_str(&findings)?, ..incident }))
    }

    /// Asks the agent that waits longest. There must not be an open one.
    pub fn open_incident(&self, check: &str, findings: &[Finding], log: Option<&str>, tip: &str) -> Result<()> {
        let agent = self.next(1)?.first().map(|c| c.agent.clone()).unwrap_or_default();
        self.0.execute(
            "INSERT INTO incidents (check_name, findings, log, tip, agent, opened, asked) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![check, serde_json::to_string(findings)?, log, tip, agent, now()],
        )?;
        Ok(())
    }

    /// The tip moved, and it is still broken.
    pub fn still_broken(&self, incident: i64, tip: &str) -> Result<()> {
        self.0.execute("UPDATE incidents SET tip = ?1 WHERE id = ?2", params![tip, incident])?;
        Ok(())
    }

    pub fn close_incident(&self, incident: i64) -> Result<()> {
        self.0.execute("UPDATE incidents SET closed = ?1 WHERE id = ?2", params![now(), incident])?;
        Ok(())
    }

    /// This agent asked for an answer just now.
    pub fn saw(&self, agent: &str) -> Result<()> {
        self.0.prepare_cached("INSERT INTO seen VALUES (?1, ?2) ON CONFLICT DO UPDATE SET at = excluded.at")?.execute(params![agent, now()])?;
        Ok(())
    }

    /// Asks an agent that is there: the one asked before, or else the one that
    /// waits longest. Nobody, if a repair is in hand.
    pub fn ask_one_present(&self, incident: &Incident) -> Result<()> {
        if self.in_hand(incident.id)? {
            return Ok(());
        }
        let since = now() - GONE_SECONDS;
        let there = |agent: &str| -> Result<bool> {
            Ok(self.0.prepare_cached("SELECT EXISTS (SELECT 1 FROM seen WHERE agent = ?1 AND at > ?2)")?.query_row(params![agent, since], |row| row.get(0))?)
        };
        let late = now() - incident.asked >= REPAIR_SECONDS;
        if !late && there(&incident.agent)? {
            return Ok(());
        }
        for change in self.next(PER_AGENT * 100)? {
            if change.agent != incident.agent && there(&change.agent)? {
                self.0.execute("UPDATE incidents SET agent = ?1, asked = ?2 WHERE id = ?3", params![change.agent, now(), incident.id])?;
                return Ok(());
            }
        }
        Ok(())
    }

    /// Everything that is written is on the disk before the call returns.
    pub fn durable(self) -> Result<Self> {
        self.0.pragma_update(None, "synchronous", "FULL")?;
        Ok(self)
    }

    /// False if there is one of this name.
    pub fn add_token(&self, hash: &str, token: &Token) -> Result<bool> {
        Ok(self.0.execute(
            "INSERT OR IGNORE INTO tokens (name, hash, most, added, one_agent) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![token.name, hash, token.most as i64, now(), token.one_agent],
        )? == 1)
    }

    /// False if there was none.
    pub fn remove_token(&self, name: &str) -> Result<bool> {
        Ok(self.0.execute("DELETE FROM tokens WHERE name = ?1", [name])? == 1)
    }

    pub fn tokens(&self) -> Result<Vec<Token>> {
        let mut all = self.0.prepare("SELECT name, most, one_agent FROM tokens ORDER BY name")?;
        Ok(all.query_map([], token)?.collect::<Result<_, _>>()?)
    }

    pub fn token(&self, hash: &str) -> Result<Option<Token>> {
        let mut one = self.0.prepare_cached("SELECT name, most, one_agent FROM tokens WHERE hash = ?1")?;
        Ok(one.query_row([hash], token).optional()?)
    }

    /// Asks the next agent in line if the first one took too long.
    pub fn ask_another(&self, incident: &Incident) -> Result<()> {
        if now() - incident.asked < REPAIR_SECONDS {
            return Ok(());
        }
        let waiting = self.next(PER_AGENT * 100)?;
        let at = waiting.iter().rposition(|c| c.agent == incident.agent).map_or(0, |at| at + 1);
        let Some(next) = waiting[at..].iter().chain(&waiting).next() else { return Ok(()) };
        self.0.execute("UPDATE incidents SET agent = ?1, asked = ?2 WHERE id = ?3", params![next.agent, now(), incident.id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue() -> (tempfile::TempDir, Queue) {
        let dir = tempfile::tempdir().unwrap();
        let queue = Queue::open(&dir.path().join("q.db")).unwrap();
        (dir, queue)
    }

    fn id(submitted: Submitted) -> i64 {
        match submitted {
            Submitted::Queued { id, .. } => id,
            Submitted::TooMany { .. } => panic!("too many"),
        }
    }

    #[test]
    fn an_agent_has_three_places_and_newer_replaces_older() {
        let (_dir, mut q) = queue();
        let first = id(q.submit("a", "1", "x", None, &Claims::default()).unwrap());
        for topic in ["2", "3"] {
            id(q.submit("a", topic, "x", None, &Claims::default()).unwrap());
        }
        assert!(matches!(q.submit("a", "4", "x", None, &Claims::default()).unwrap(), Submitted::TooMany { open, .. } if open.len() == 3));
        let newer = id(q.submit("a", "1", "y", None, &Claims::default()).unwrap());
        assert!(!q.waits(first).unwrap() && q.waits(newer).unwrap());
        id(q.submit("b", "4", "x", None, &Claims::default()).unwrap());
        // A repair always has a place.
        id(q.submit("a", "4", "x", Some(1), &Claims::default()).unwrap());
        assert_eq!(q.next(9).unwrap().len(), 4);
    }

    #[test]
    fn a_request_that_comes_again_makes_no_second_change() {
        let (_dir, mut q) = queue();
        let mut ask = |key: &str, agent: &str, topic: &str| q.submit_once(Some(key), Some(2), agent, false, topic, "x", None, &Claims::default()).unwrap();
        let first = id(ask("k", "lab/a", "1"));
        assert_eq!(id(ask("k", "lab/a", "1")), first);
        // The same key of someone else is another one.
        assert_ne!(id(ask("k", "lab/b", "1")), first);
        assert!(matches!(ask("l", "lab/c", "1"), Submitted::TooMany { open, .. } if open.is_empty()));
        // A name that only begins like the token counts for itself.
        assert_ne!(id(ask("k", "lab2/a", "1")), first);
        q.finish(first, &Reply::new(End::Passed)).unwrap();
        let again = q.submit_once(Some("k"), Some(2), "lab/a", false, "1", "x", None, &Claims::default()).unwrap();
        assert_eq!((id(again), q.waiting().unwrap()), (first, 2));
    }

    #[test]
    fn a_token_has_few_places_for_repairs() {
        let (_dir, mut q) = queue();
        let mut ask = |topic: &str, repairs| q.submit_once(None, Some(1), "lab/a", false, topic, "x", repairs, &Claims::default()).unwrap();
        id(ask("1", None));
        // Other changes that wait do not keep a repair out.
        let repairs: Vec<_> = ["1", "2", "3"].iter().map(|topic| id(ask(topic, Some(1)))).collect();
        assert!(matches!(ask("4", Some(1)), Submitted::TooMany { open, .. } if open == repairs));
        // A newer one takes the place of the older one.
        id(ask("3", Some(1)));
    }

    #[test]
    fn only_an_agent_that_is_there_is_asked() {
        let (_dir, mut q) = queue();
        for agent in ["t/a", "t/b", "t/c"] {
            q.submit(agent, "1", "x", None, &Claims::default()).unwrap();
        }
        q.open_incident("check", &[], None, "tip").unwrap();
        let asked = |there: &str| {
            q.saw(there).unwrap();
            q.ask_one_present(&q.incident().unwrap().unwrap()).unwrap();
            q.incident().unwrap().unwrap()
        };
        assert_eq!(asked("t/b").agent, "t/b");
        // It was asked first, and it is still there.
        let incident = asked("t/a");
        assert_eq!(incident.agent, "t/b");
        let repair = id(q.submit("t/b", "2", "x", Some(incident.id), &Claims::default()).unwrap());
        assert!(q.in_hand(incident.id).unwrap());
        q.finish(repair, &Reply::new(End::Refused)).unwrap();
        assert!(!q.in_hand(incident.id).unwrap());
    }

    #[test]
    fn a_batch_follows_the_share_of_refused() {
        let (_dir, mut q) = queue();
        assert_eq!(q.batch_size().unwrap(), 32);
        for (end, size) in [(End::Accepted, 32), (End::Refused, 8)] {
            for n in 0..50 {
                let id = id(q.submit(&format!("{n}"), "t", "x", None, &Claims::default()).unwrap());
                q.finish(id, &Reply::new(end)).unwrap();
            }
            assert_eq!(q.batch_size().unwrap(), size);
        }
    }

    #[test]
    fn an_older_queue_can_still_be_read() {
        let (dir, q) = queue();
        q.0.execute_batch("ALTER TABLE changes DROP COLUMN claims; ALTER TABLE changes DROP COLUMN verified; ALTER TABLE tokens DROP COLUMN one_agent; INSERT INTO tokens VALUES ('lab', 'h', 30, 0); INSERT INTO changes (agent, topic, commit_id, submitted, reply) VALUES ('a', 't', 'x', 0, '{\"end\":\"conflict\",\"findings\":[]}')").unwrap();
        let mut q = Queue::open(&dir.path().join("q.db")).unwrap();
        assert_eq!(q.reply(1).unwrap().unwrap().1.unwrap().end, End::Conflict);
        assert_eq!(q.submitter(1).unwrap(), Some(("a".into(), false)));
        assert_eq!(q.token("h").unwrap(), Some(Token { name: "lab".into(), most: 30, one_agent: false }));
        let claims = Claims { model: Some("m".into()), intent: None };
        let id = id(q.submit("a", "t", "x", None, &claims).unwrap());
        let kept: String = q.0.query_row("SELECT claims FROM changes WHERE id = ?1", [id], |row| row.get(0)).unwrap();
        assert_eq!(kept, r#"{"model":"m"}"#);
    }

    #[test]
    fn a_slow_repair_goes_to_the_next_agent() {
        let (_dir, mut q) = queue();
        for agent in ["a", "b"] {
            id(q.submit(agent, "t", "x", None, &Claims::default()).unwrap());
        }
        q.open_incident("c", &[], None, "tip").unwrap();
        let mut incident = q.incident().unwrap().unwrap();
        q.ask_another(&incident).unwrap();
        assert_eq!(q.incident().unwrap().unwrap().agent, "a");
        for next in ["b", "a"] {
            incident.asked = 0.0;
            q.ask_another(&incident).unwrap();
            incident = q.incident().unwrap().unwrap();
            assert_eq!(incident.agent, next);
        }
    }
}
