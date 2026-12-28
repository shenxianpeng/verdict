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
        Ok(Queue(db))
    }

    pub fn submit(&mut self, agent: &str, topic: &str, commit: &str, repairs: Option<i64>, claims: &Claims) -> Result<Submitted> {
        let seconds = self.batch_seconds()?;
        let size = self.batch_size()?;
        // At once, so that two submissions of one agent cannot both take the last place.
        let db = self.0.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        db.execute(
            "UPDATE changes SET reply = ?1, finished = ?2 WHERE agent = ?3 AND topic = ?4 AND reply IS NULL AND repairs IS ?5",
            params![serde_json::to_string(&Reply::new(End::Replaced))?, now(), agent, topic, repairs],
        )?;
        let open: Vec<i64> = db
            .prepare("SELECT id FROM changes WHERE agent = ?1 AND reply IS NULL AND repairs IS NULL ORDER BY id")?
            .query_map([agent], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        if repairs.is_none() && open.len() >= PER_AGENT {
            return Ok(Submitted::TooMany { open, seconds });
        }
        db.execute(
            "INSERT INTO changes (agent, topic, commit_id, repairs, submitted, claims) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![agent, topic, commit, repairs, now(), serde_json::to_string(claims)?],
        )?;
        let id = db.last_insert_rowid();
        let ahead: i64 = db.query_row("SELECT count(*) FROM changes WHERE reply IS NULL AND repairs IS NULL AND id < ?1", [id], |row| row.get(0))?;
        db.commit()?;
        let rounds = ahead as usize / size + 1;
        Ok(Submitted::Queued { id, ahead: ahead as usize, seconds: seconds.map(|s| s * rounds as f64) })
    }

    /// The oldest changes that wait.
    pub fn next(&self, count: usize) -> Result<Vec<Change>> {
        self.list("SELECT id, agent, commit_id FROM changes WHERE reply IS NULL AND repairs IS NULL ORDER BY id LIMIT ?1", count as i64)
    }

    pub fn repairs(&self, incident: i64) -> Result<Vec<Change>> {
        self.list("SELECT id, agent, commit_id FROM changes WHERE reply IS NULL AND repairs = ?1 ORDER BY id", incident)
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

    /// Does nothing if the change was replaced meanwhile.
    pub fn finish(&self, id: i64, reply: &Reply) -> Result<()> {
        let refused = match reply.end {
            End::Accepted => Some(false),
            End::Refused => Some(true),
            End::Conflict | End::Replaced => None,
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
        q.0.execute_batch("ALTER TABLE changes DROP COLUMN claims; INSERT INTO changes (agent, topic, commit_id, submitted, reply) VALUES ('a', 't', 'x', 0, '{\"end\":\"conflict\",\"findings\":[]}')").unwrap();
        let mut q = Queue::open(&dir.path().join("q.db")).unwrap();
        assert_eq!(q.reply(1).unwrap().unwrap().1.unwrap().end, End::Conflict);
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
