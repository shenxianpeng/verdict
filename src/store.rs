//! Results, kept in SQLite and shared by every process on the clone.

use crate::inputs::{self, Paths};
use crate::report::Finding;
use crate::snapshot::Manifest;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// A check has few sets of paths. A run that keeps making new ones, by names
/// made at random, must not make every lookup slow.
const SETS: u32 = 50;

pub struct Store(Connection);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kept {
    pub passed: bool,
    pub findings: Vec<Finding>,
    pub millis: u64,
    pub tree: String,
    pub log: String,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(60))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS sets (id TEXT PRIMARY KEY, paths TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS results (
               n INTEGER PRIMARY KEY, def TEXT NOT NULL, paths TEXT NOT NULL,
               fingerprint TEXT NOT NULL, states TEXT NOT NULL, kept TEXT NOT NULL,
               UNIQUE (def, paths, fingerprint));
             CREATE TABLE IF NOT EXISTS host (path TEXT PRIMARY KEY, look TEXT NOT NULL, content TEXT NOT NULL);",
        )?;
        Ok(Store(db))
    }

    /// A result whose every input is as it was.
    pub fn find(&self, def: &str, manifest: &Manifest) -> Result<Option<Kept>> {
        let mut sets = self.0.prepare_cached(
            "SELECT s.id, s.paths FROM sets s JOIN (SELECT paths, max(n) AS n FROM results WHERE def = ?1 GROUP BY paths) r
             ON r.paths = s.id ORDER BY r.n DESC LIMIT ?2",
        )?;
        let sets: Vec<(String, String)> = sets.query_map(params![def, SETS], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?;
        for (id, paths) in sets {
            let now = inputs::fingerprint(&inputs::states(&Paths::parse(&paths), manifest, self)?);
            let kept: Option<String> = self
                .0
                .query_row("SELECT kept FROM results WHERE def = ?1 AND paths = ?2 AND fingerprint = ?3", params![def, id, now], |row| row.get(0))
                .optional()?;
            if let Some(kept) = kept {
                return Ok(Some(serde_json::from_str(&kept)?));
            }
        }
        Ok(None)
    }

    pub fn keep(&self, def: &str, paths: &Paths, states: &[String], kept: &Kept) -> Result<()> {
        let text = paths.text();
        let id = inputs::hash(text.as_bytes());
        self.0.execute("INSERT OR IGNORE INTO sets VALUES (?1, ?2)", params![id, text])?;
        self.0.execute(
            "INSERT OR REPLACE INTO results (def, paths, fingerprint, states, kept) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![def, id, inputs::fingerprint(states), states.concat(), serde_json::to_string(kept)?],
        )?;
        Ok(())
    }

    pub fn forget(&self, def: &str) -> Result<()> {
        self.0.execute("DELETE FROM results WHERE def = ?1", params![def])?;
        Ok(())
    }

    /// How many inputs the newest result has, and which of them differ now.
    pub fn changed(&self, def: &str, manifest: &Manifest) -> Result<Option<(usize, Vec<String>)>> {
        let row: Option<(String, String)> = self
            .0
            .query_row(
                "SELECT s.paths, r.states FROM results r JOIN sets s ON s.id = r.paths WHERE r.def = ?1 ORDER BY r.n DESC LIMIT 1",
                params![def],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((paths, then)) = row else { return Ok(None) };
        let paths = Paths::parse(&paths);
        let now = inputs::states(&paths, manifest, self)?;
        let differ = paths
            .0
            .iter()
            .zip(&now)
            .enumerate()
            .filter(|(i, (_, now))| then[i * 16..(i + 1) * 16] != ***now)
            .map(|(_, (path, _))| path[1..].to_string())
            .collect();
        Ok(Some((paths.0.len(), differ)))
    }

    pub fn host_hash(&self, path: &str, look: &str) -> Result<Option<String>> {
        let mut known = self.0.prepare_cached("SELECT content FROM host WHERE path = ?1 AND look = ?2")?;
        Ok(known.query_row(params![path, look], |row| row.get(0)).optional()?)
    }

    pub fn keep_host_hash(&self, path: &str, look: &str, content: &str) -> Result<()> {
        self.0.execute("INSERT OR REPLACE INTO host VALUES (?1, ?2, ?3)", params![path, look, content])?;
        Ok(())
    }
}
