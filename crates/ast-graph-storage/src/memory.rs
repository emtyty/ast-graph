//! Long-term memory store for AI coding sessions.
//!
//! Unlike the code graph (per-project, rebuilt on every scan), memories live in
//! a single **global** SQLite database — `~/.ast-graph/memory.db` — scoped by a
//! `project` column. One store serves every repo on the machine, so context
//! survives re-scans, `--clean`, and repo switches, and recall can be filtered
//! per-project or searched across all projects at once.
//!
//! Memories are anchored to code by *name* (symbol names / file paths stored as
//! JSON text), never by NodeId foreign keys: NodeIds are line-sensitive hashes
//! that churn on every incremental re-scan. Anchors are re-resolved against the
//! live graph at recall time instead.

use anyhow::{anyhow, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tracing::info;

/// Memory schema version, independent of the graph schema.
pub const MEMORY_SCHEMA_VERSION: i64 = 1;

/// A new memory to persist.
#[derive(Debug, Clone, Default)]
pub struct NewMemory {
    /// Canonical project root path ("" for global / cross-project notes).
    pub project: String,
    /// note | decision | insight | task | session
    pub kind: String,
    pub title: String,
    pub content: String,
    /// Symbol names or file paths this memory is about.
    pub anchors: Vec<String>,
    /// Space-separated free-form tags.
    pub tags: String,
    /// Groups memories written in one session.
    pub session_id: Option<String>,
}

pub struct MemoryStore {
    conn: Connection,
}

/// Default global memory database: `~/.ast-graph/memory.db`.
pub fn default_memory_db_path() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or_else(|| anyhow!("cannot locate home directory (HOME/USERPROFILE unset)"))?;
    let dir = PathBuf::from(home).join(".ast-graph");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join("memory.db"))
}

/// Canonical project key for a repo root. Strips Windows `\\?\` verbatim
/// prefixes so keys are stable and human-readable across CLI and MCP callers.
pub fn project_key(root: &Path) -> String {
    let canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let s = canon.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

impl MemoryStore {
    /// Open (creating if needed) the global memory store.
    pub fn open_default() -> Result<Self> {
        Self::open(&default_memory_db_path()?)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
        let store = Self { conn };
        store.create_schema()?;
        Ok(store)
    }

    /// In-memory store (testing).
    pub fn open_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.create_schema()?;
        Ok(store)
    }

    fn create_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS memory_schema_version (
                version INTEGER PRIMARY KEY
            );

            CREATE TABLE IF NOT EXISTS memories (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                project     TEXT NOT NULL DEFAULT '',
                kind        TEXT NOT NULL DEFAULT 'note',
                title       TEXT NOT NULL,
                content     TEXT NOT NULL,
                anchors     TEXT NOT NULL DEFAULT '[]',
                tags        TEXT NOT NULL DEFAULT '',
                session_id  TEXT,
                created_at  TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at  TEXT NOT NULL DEFAULT (datetime('now')),
                archived    INTEGER NOT NULL DEFAULT 0
            );

            CREATE INDEX IF NOT EXISTS idx_mem_project      ON memories(project);
            CREATE INDEX IF NOT EXISTS idx_mem_project_kind ON memories(project, kind);
            CREATE INDEX IF NOT EXISTS idx_mem_session      ON memories(session_id);

            -- External-content FTS5 over title/content/tags/anchors,
            -- kept in sync with `memories` via triggers.
            CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
                title, content, tags, anchors,
                content='memories', content_rowid='id',
                tokenize='unicode61'
            );

            CREATE TRIGGER IF NOT EXISTS memories_fts_ai AFTER INSERT ON memories BEGIN
                INSERT INTO memory_fts(rowid, title, content, tags, anchors)
                VALUES (new.id, new.title, new.content, new.tags, new.anchors);
            END;
            CREATE TRIGGER IF NOT EXISTS memories_fts_ad AFTER DELETE ON memories BEGIN
                INSERT INTO memory_fts(memory_fts, rowid, title, content, tags, anchors)
                VALUES ('delete', old.id, old.title, old.content, old.tags, old.anchors);
            END;
            CREATE TRIGGER IF NOT EXISTS memories_fts_au AFTER UPDATE ON memories BEGIN
                INSERT INTO memory_fts(memory_fts, rowid, title, content, tags, anchors)
                VALUES ('delete', old.id, old.title, old.content, old.tags, old.anchors);
                INSERT INTO memory_fts(rowid, title, content, tags, anchors)
                VALUES (new.id, new.title, new.content, new.tags, new.anchors);
            END;
            ",
        )?;
        self.conn.execute(
            "INSERT OR REPLACE INTO memory_schema_version VALUES (?1)",
            [MEMORY_SCHEMA_VERSION],
        )?;
        info!("memory store schema ready");
        Ok(())
    }

    /// Persist a memory. Returns its id.
    pub fn save(&self, m: &NewMemory) -> Result<i64> {
        let kind = if m.kind.is_empty() { "note" } else { &m.kind };
        let anchors_json = serde_json::to_string(&m.anchors)?;
        self.conn.execute(
            "INSERT INTO memories (project, kind, title, content, anchors, tags, session_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![m.project, kind, m.title, m.content, anchors_json, m.tags, m.session_id],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// BM25-ranked full-text search. `project = None` searches every project.
    pub fn search(&self, query: &str, project: Option<&str>, limit: usize) -> Result<Vec<Value>> {
        let fts_query = build_fts_query(query);
        if fts_query.is_empty() {
            return Ok(vec![]);
        }
        let sql = format!(
            "SELECT m.id, m.project, m.kind, m.title, m.content, m.anchors, m.tags,
                    m.session_id, m.created_at, m.updated_at, bm25(memory_fts) AS score
             FROM memory_fts f
             JOIN memories m ON m.id = f.rowid
             WHERE memory_fts MATCH ?1 AND m.archived = 0 {}
             ORDER BY score LIMIT ?{}",
            if project.is_some() { "AND m.project = ?2" } else { "" },
            if project.is_some() { 3 } else { 2 },
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let map = |row: &rusqlite::Row| row_to_json(row, true);
        let rows: Vec<Value> = match project {
            Some(p) => stmt
                .query_map(params![fts_query, p, limit as i64], map)?
                .collect::<rusqlite::Result<_>>()?,
            None => stmt
                .query_map(params![fts_query, limit as i64], map)?
                .collect::<rusqlite::Result<_>>()?,
        };
        Ok(rows)
    }

    /// Most recent memories, newest first. Filter by project and/or kind.
    pub fn list(
        &self,
        project: Option<&str>,
        kind: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Value>> {
        let mut sql = String::from(
            "SELECT id, project, kind, title, content, anchors, tags,
                    session_id, created_at, updated_at
             FROM memories WHERE archived = 0",
        );
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(p) = project {
            args.push(Box::new(p.to_string()));
            sql.push_str(&format!(" AND project = ?{}", args.len()));
        }
        if let Some(k) = kind {
            args.push(Box::new(k.to_string()));
            sql.push_str(&format!(" AND kind = ?{}", args.len()));
        }
        args.push(Box::new(limit as i64));
        sql.push_str(&format!(" ORDER BY id DESC LIMIT ?{}", args.len()));

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(
                rusqlite::params_from_iter(args.iter().map(|a| a.as_ref())),
                |row| row_to_json(row, false),
            )?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Fetch one memory by id.
    pub fn get(&self, id: i64) -> Result<Option<Value>> {
        self.conn
            .query_row(
                "SELECT id, project, kind, title, content, anchors, tags,
                        session_id, created_at, updated_at
                 FROM memories WHERE id = ?1",
                [id],
                |row| row_to_json(row, false),
            )
            .optional()
            .map_err(Into::into)
    }

    /// Soft-delete a memory (kept in the DB, hidden from search/list).
    pub fn archive(&self, id: i64) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE memories SET archived = 1, updated_at = datetime('now') WHERE id = ?1",
            [id],
        )?;
        Ok(n > 0)
    }

    /// "Where did we leave off?" — the latest session summary for a project
    /// plus its most recent memories. The one-call session bootstrap.
    pub fn resume(&self, project: &str, recent_limit: usize) -> Result<Value> {
        let last_session = self
            .list(Some(project), Some("session"), 1)?
            .into_iter()
            .next();
        let recent: Vec<Value> = self
            .list(Some(project), None, recent_limit)?
            .into_iter()
            .filter(|m| m.get("kind").and_then(|k| k.as_str()) != Some("session"))
            .collect();
        Ok(json!({
            "project": project,
            "last_session": last_session,
            "recent_memories": recent,
        }))
    }

    /// Distinct projects with memory counts and last activity, most recent first.
    pub fn projects(&self) -> Result<Vec<Value>> {
        let mut stmt = self.conn.prepare(
            "SELECT project, COUNT(*) AS memories, MAX(updated_at) AS last_activity
             FROM memories WHERE archived = 0
             GROUP BY project ORDER BY last_activity DESC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(json!({
                    "project": row.get::<_, String>(0)?,
                    "memories": row.get::<_, i64>(1)?,
                    "last_activity": row.get::<_, String>(2)?,
                }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
}

/// Sanitize a user query into an FTS5 MATCH expression: bare terms, each with
/// a suffix wildcard, ANDed implicitly. Mirrors `search_symbols` behaviour.
fn build_fts_query(query: &str) -> String {
    query
        .split_whitespace()
        .map(|t| {
            let clean: String = t
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            clean
        })
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{}\"*", t))
        .collect::<Vec<_>>()
        .join(" ")
}

fn row_to_json(row: &rusqlite::Row, with_score: bool) -> rusqlite::Result<Value> {
    let anchors_raw: String = row.get(5)?;
    let anchors: Value = serde_json::from_str(&anchors_raw).unwrap_or(json!([]));
    let mut v = json!({
        "id": row.get::<_, i64>(0)?,
        "project": row.get::<_, String>(1)?,
        "kind": row.get::<_, String>(2)?,
        "title": row.get::<_, String>(3)?,
        "content": row.get::<_, String>(4)?,
        "anchors": anchors,
        "tags": row.get::<_, String>(6)?,
        "session_id": row.get::<_, Option<String>>(7)?,
        "created_at": row.get::<_, String>(8)?,
        "updated_at": row.get::<_, String>(9)?,
    });
    if with_score {
        v["score"] = json!(row.get::<_, f64>(10)?);
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem(store: &MemoryStore, project: &str, kind: &str, title: &str, content: &str) -> i64 {
        store
            .save(&NewMemory {
                project: project.into(),
                kind: kind.into(),
                title: title.into(),
                content: content.into(),
                anchors: vec!["AuthService.login".into()],
                tags: "auth".into(),
                session_id: Some("s1".into()),
            })
            .unwrap()
    }

    #[test]
    fn save_search_list_roundtrip() {
        let store = MemoryStore::open_memory().unwrap();
        mem(&store, "/repo/a", "decision", "Keep confidence tiers", "We decided to keep tiered confidence on edges.");
        mem(&store, "/repo/b", "note", "Token refresh quirk", "Refresh tokens rotate on every call.");

        // Project-scoped search only hits its own project.
        let hits = store.search("confidence", Some("/repo/a"), 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["kind"], "decision");

        // Cross-project search sees everything; prefix match works.
        let hits = store.search("token", None, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["project"], "/repo/b");

        // Anchors round-trip as JSON arrays.
        assert_eq!(hits[0]["anchors"][0], "AuthService.login");

        let all = store.list(None, None, 10).unwrap();
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn archive_hides_from_search_and_list() {
        let store = MemoryStore::open_memory().unwrap();
        let id = mem(&store, "/repo/a", "note", "Old fact", "obsolete detail");
        assert!(store.archive(id).unwrap());
        assert!(store.search("obsolete", None, 10).unwrap().is_empty());
        assert!(store.list(Some("/repo/a"), None, 10).unwrap().is_empty());
        // Still retrievable by id.
        assert!(store.get(id).unwrap().is_some());
    }

    #[test]
    fn resume_returns_last_session_and_recent() {
        let store = MemoryStore::open_memory().unwrap();
        mem(&store, "/repo/a", "insight", "Hotspot", "SocketHelper.Send is the busiest method.");
        mem(&store, "/repo/a", "session", "Session 2026-07-20", "Refactored token validation; TODO falkor backend.");
        let r = store.resume("/repo/a", 5).unwrap();
        assert_eq!(r["last_session"]["kind"], "session");
        assert_eq!(r["recent_memories"].as_array().unwrap().len(), 1);
        assert_eq!(r["recent_memories"][0]["kind"], "insight");
    }

    #[test]
    fn fts_query_sanitizes_punctuation() {
        assert_eq!(build_fts_query("auth-token login()"), "\"authtoken\"* \"login\"*");
        assert_eq!(build_fts_query("!!!"), "");
    }
}
