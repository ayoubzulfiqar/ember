use crate::session::state::{
    AccountingStatus, CompactionRecord, KeepaliveRecord, ProjectRecord, SessionSnapshot, TurnRecord,
};
use crate::session::write_behind::StoreWrite;
use anyhow::{Context, Result};
use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;

const MIGRATION_001: &str = include_str!("../../migrations/001_init.sql");
const MIGRATION_002: &str = include_str!("../../migrations/002_v1_1_0.sql");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PauseBucketRow {
    pub bucket: String,
    pub model_used: String,
    pub turns: i64,
    pub total_usd: f64,
    pub cold_miss_usd: f64,
    pub miss_count: i64,
    pub miss_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelAttributionRow {
    pub model_used: String,
    pub turns: i64,
    pub total_usd: f64,
    pub cold_miss_usd: f64,
    pub miss_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionAttributionRow {
    pub session_id: String,
    pub agent: String,
    pub turns: i64,
    pub total_usd: f64,
    pub cold_miss_usd: f64,
    pub last_turn_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCostBreakdown {
    pub session_id: String,
    pub turn_count: i64,
    pub unaccounted_turns: i64,
    pub total_usd: f64,
    pub cold_miss_usd: f64,
    pub cold_miss_pct: f64,
    pub compaction_cost_usd: f64,
    pub keepalive_cost_usd: f64,
    pub input_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_create_tokens: i64,
    pub output_tokens: i64,
    pub breakdown: CostBreakdownDetail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostBreakdownDetail {
    pub fresh: i64,
    pub cache_read: i64,
    pub cache_create: i64,
    pub output: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TtlBucketStat {
    pub model_used: String,
    pub bucket_label: String,
    pub upper_bound_secs: u64,
    pub turns: i64,
    pub miss_count: i64,
    pub miss_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrafficSummary {
    pub sessions: i64,
    pub turns: i64,
    pub total_usd: f64,
    pub cold_miss_usd: f64,
    pub cold_miss_pct: f64,
    pub fragile_derivation_turns: i64,
    pub by_agent: Vec<(String, i64)>,
    pub last_turn_ts: Option<i64>,
    pub last_turn_agent: Option<String>,
}

#[derive(Clone)]
pub struct SqliteStore {
    pool: Pool<SqliteConnectionManager>,
}

impl SqliteStore {
    pub fn new(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create storage directory {}", parent.display())
                })?;
            }
        }
        let manager = SqliteConnectionManager::file(path).with_init(|conn| {
            conn.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON;")
        });
        let pool = Pool::builder()
            .max_size(4)
            .min_idle(Some(1))
            .build(manager)
            .with_context(|| format!("failed to open SQLite pool at {}", path.display()))?;
        let store = Self { pool };
        store.migrate()?;
        Ok(store)
    }

    pub fn in_memory() -> Result<Self> {
        let manager = SqliteConnectionManager::memory()
            .with_init(|conn| conn.execute_batch("PRAGMA foreign_keys = ON;"));
        let pool = Pool::builder()
            .max_size(1)
            .build(manager)
            .context("failed to open in-memory SQLite pool")?;
        let store = Self { pool };
        store.migrate()?;
        Ok(store)
    }

    pub fn pool(&self) -> &Pool<SqliteConnectionManager> {
        &self.pool
    }

    fn migrate(&self) -> Result<()> {
        let mut conn = self
            .pool
            .get()
            .context("failed to acquire SQLite connection")?;
        conn.execute_batch(MIGRATION_001)
            .context("failed to run migration 001_init.sql")?;
        conn.execute_batch(MIGRATION_002)
            .context("failed to run migration 002_v1_1_0.sql")?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let turn_columns = tx
            .prepare("PRAGMA table_info(turns)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (name, migration) in [
            (
                "derived_from_body",
                "ALTER TABLE turns ADD COLUMN derived_from_body INTEGER DEFAULT 0;",
            ),
            (
                "accounting_status",
                "ALTER TABLE turns ADD COLUMN accounting_status TEXT NOT NULL DEFAULT 'legacy';",
            ),
            (
                "response_cache_hit",
                "ALTER TABLE turns ADD COLUMN response_cache_hit INTEGER NOT NULL DEFAULT 0;",
            ),
            (
                "latency_ms",
                "ALTER TABLE turns ADD COLUMN latency_ms INTEGER;",
            ),
        ] {
            if !turn_columns.iter().any(|column| column == name) {
                tx.execute_batch(migration)?;
            }
        }
        let session_columns = tx
            .prepare("PRAGMA table_info(sessions)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (name, migration) in [
            (
                "parent_session_id",
                "ALTER TABLE sessions ADD COLUMN parent_session_id TEXT;",
            ),
            (
                "is_subagent",
                "ALTER TABLE sessions ADD COLUMN is_subagent INTEGER NOT NULL DEFAULT 0;",
            ),
            (
                "subagent_depth",
                "ALTER TABLE sessions ADD COLUMN subagent_depth INTEGER NOT NULL DEFAULT 0;",
            ),
        ] {
            if !session_columns.iter().any(|column| column == name) {
                tx.execute_batch(migration)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Apply a batch of write-behind items in a single SQLite transaction.
    pub fn apply_writes_batch(&self, items: &[StoreWrite]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        for item in items {
            match item {
                StoreWrite::UpsertProject {
                    hash,
                    path,
                    name,
                    ts_ms,
                } => {
                    tx.execute(
                        "INSERT INTO projects (hash, path, name, created_at, last_seen_at)
                         VALUES (?1, ?2, ?3, ?4, ?4)
                         ON CONFLICT(hash) DO UPDATE SET
                           last_seen_at = MAX(projects.last_seen_at, excluded.last_seen_at),
                           name = COALESCE(excluded.name, projects.name)",
                        params![hash, path.to_string_lossy(), name, ts_ms],
                    )?;
                }
                StoreWrite::UpsertSession(s) => {
                    tx.execute(
                        "INSERT INTO sessions (
                            id, project_hash, agent, conversation_id, created_at, last_turn_at,
                            last_model, last_provider, context_tokens, turn_count,
                            total_cost_usd, cold_miss_usd, warm_model, warm_until_unix, status
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                         ON CONFLICT(id) DO UPDATE SET
                            last_turn_at = excluded.last_turn_at,
                            last_model = excluded.last_model,
                            last_provider = excluded.last_provider,
                            context_tokens = excluded.context_tokens,
                            turn_count = excluded.turn_count,
                            total_cost_usd = excluded.total_cost_usd,
                            cold_miss_usd = excluded.cold_miss_usd,
                            warm_model = excluded.warm_model,
                            warm_until_unix = excluded.warm_until_unix,
                            status = excluded.status
                         WHERE excluded.last_turn_at >= sessions.last_turn_at
                           AND excluded.turn_count >= sessions.turn_count",
                        params![
                            s.id,
                            s.project_hash,
                            s.agent,
                            s.conversation_id,
                            s.created_at,
                            s.last_turn_at,
                            s.last_model,
                            s.last_provider,
                            s.context_tokens,
                            s.turn_count,
                            s.total_cost_usd,
                            s.cold_miss_usd,
                            s.warm_model,
                            s.warm_until_unix,
                            s.status,
                        ],
                    )?;
                }
                StoreWrite::InsertTurn(t) => {
                    tx.execute(
                        "INSERT INTO turns (
                            session_id, project_hash, agent, ts, model_requested, model_used,
                            provider, pause_seconds, input_tokens, cache_read_tokens,
                            cache_create_tokens, output_tokens, cost_usd, cold_miss_usd,
                            route_decision, cache_prediction, compacted, derived_from_body,
                            accounting_status, response_cache_hit, latency_ms
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
                        params![
                            t.session_id,
                            t.project_hash,
                            t.agent,
                            t.ts,
                            t.model_requested,
                            t.model_used,
                            t.provider,
                            t.pause_seconds,
                            t.input_tokens,
                            t.cache_read_tokens,
                            t.cache_create_tokens,
                            t.output_tokens,
                            t.cost_usd,
                            t.cold_miss_usd,
                            t.route_decision,
                            t.cache_prediction,
                            if t.compacted { 1i64 } else { 0i64 },
                            if t.derived_from_body { 1i64 } else { 0i64 },
                            t.accounting_status.as_str(),
                            if t.response_cache_hit { 1i64 } else { 0i64 },
                            t.latency_ms,
                        ],
                    )?;
                }
                StoreWrite::InsertCompaction(c) => {
                    tx.execute(
                        "INSERT INTO compactions (session_id, ts, tokens_before, tokens_after, cost_usd)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![c.session_id, c.ts, c.tokens_before, c.tokens_after, c.cost_usd],
                    )?;
                }
                StoreWrite::InsertKeepalive(k) => {
                    tx.execute(
                        "INSERT INTO keepalives (session_id, ts, model, cost_usd, hit)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![k.session_id, k.ts, k.model, k.cost_usd, k.hit],
                    )?;
                }
                StoreWrite::UpsertPrefixWarmth(entry) => {
                    tx.execute(
                        "INSERT INTO prefixes (id, project_hash, tokens, created_at, last_used_at, use_count)
                         VALUES (?1, ?2, ?3, ?4, ?4, 1)
                         ON CONFLICT(id) DO UPDATE SET
                           tokens = CASE WHEN excluded.tokens > prefixes.tokens THEN excluded.tokens ELSE prefixes.tokens END,
                           last_used_at = MAX(prefixes.last_used_at, excluded.last_used_at),
                           use_count = prefixes.use_count + 1",
                        params![
                            entry.prefix_id,
                            entry.project_hash,
                            entry.tokens as i64,
                            entry.last_warmed_ms
                        ],
                    )?;
                    tx.execute(
                        "INSERT INTO prefix_warmth (prefix_id, provider, model, warm_until, last_warmed_at, source)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                         ON CONFLICT(prefix_id, provider, model) DO UPDATE SET
                           warm_until = MAX(prefix_warmth.warm_until, excluded.warm_until),
                           last_warmed_at = excluded.last_warmed_at,
                           source = excluded.source",
                        params![
                            entry.prefix_id,
                            entry.provider,
                            entry.model,
                            entry.warm_until_ms,
                            entry.last_warmed_ms,
                            entry.source
                        ],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn upsert_project(
        &self,
        hash: &str,
        path: &Path,
        name: Option<&str>,
        ts_ms: i64,
    ) -> Result<()> {
        self.apply_writes_batch(&[StoreWrite::UpsertProject {
            hash: hash.to_string(),
            path: path.to_path_buf(),
            name: name.map(String::from),
            ts_ms,
        }])
    }

    pub fn insert_session(&self, s: &SessionSnapshot) -> Result<()> {
        self.apply_writes_batch(&[StoreWrite::UpsertSession(s.clone())])
    }

    pub fn update_session(&self, s: &SessionSnapshot) -> Result<()> {
        self.apply_writes_batch(&[StoreWrite::UpsertSession(s.clone())])
    }

    pub fn insert_turns_batch(&self, turns: Vec<TurnRecord>) -> Result<()> {
        let writes: Vec<StoreWrite> = turns.into_iter().map(StoreWrite::InsertTurn).collect();
        self.apply_writes_batch(&writes)
    }

    pub fn insert_compaction(&self, c: &CompactionRecord) -> Result<()> {
        self.apply_writes_batch(&[StoreWrite::InsertCompaction(c.clone())])
    }

    pub fn insert_keepalive(&self, k: &KeepaliveRecord) -> Result<()> {
        self.apply_writes_batch(&[StoreWrite::InsertKeepalive(k.clone())])
    }

    pub fn load_session(&self, id: &str) -> Result<Option<SessionSnapshot>> {
        let conn = self.pool.get()?;
        let row = conn
            .query_row(
                "SELECT id, project_hash, agent, conversation_id, created_at, last_turn_at,
                        last_model, last_provider, context_tokens, turn_count,
                        total_cost_usd, cold_miss_usd, warm_model, warm_until_unix, status
                 FROM sessions WHERE id = ?1",
                params![id],
                row_to_session,
            )
            .optional()?;
        Ok(row)
    }

    pub fn load_recent_sessions(
        &self,
        since_ms: i64,
        limit: usize,
    ) -> Result<Vec<SessionSnapshot>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_hash, agent, conversation_id, created_at, last_turn_at,
                    last_model, last_provider, context_tokens, turn_count,
                    total_cost_usd, cold_miss_usd, warm_model, warm_until_unix, status
             FROM sessions
             WHERE last_turn_at >= ?1
             ORDER BY last_turn_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![since_ms, limit as i64], row_to_session)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn delete_session(&self, id: &str) -> Result<bool> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM turns WHERE session_id = ?1", params![id])?;
        tx.execute("DELETE FROM compactions WHERE session_id = ?1", params![id])?;
        tx.execute("DELETE FROM keepalives WHERE session_id = ?1", params![id])?;
        let deleted = tx.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        tx.commit()?;
        Ok(deleted > 0)
    }

    pub fn query_projects(&self) -> Result<Vec<ProjectRecord>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT p.hash, p.path, p.name, p.created_at, p.last_seen_at,
                    COUNT(s.id) AS session_count,
                    COALESCE(SUM(s.total_cost_usd), 0.0) AS total_usd
             FROM projects p
             LEFT JOIN sessions s ON s.project_hash = p.hash
             GROUP BY p.hash
             ORDER BY p.last_seen_at DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ProjectRecord {
                    hash: r.get(0)?,
                    path: r.get(1)?,
                    name: r.get(2)?,
                    created_at: r.get(3)?,
                    last_seen_at: r.get(4)?,
                    session_count: r.get(5)?,
                    total_usd: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn query_project(&self, hash: &str) -> Result<Option<ProjectRecord>> {
        let conn = self.pool.get()?;
        let row = conn
            .query_row(
                "SELECT p.hash, p.path, p.name, p.created_at, p.last_seen_at,
                        COUNT(s.id) AS session_count,
                        COALESCE(SUM(s.total_cost_usd), 0.0) AS total_usd
                 FROM projects p
                 LEFT JOIN sessions s ON s.project_hash = p.hash
                 WHERE p.hash = ?1
                 GROUP BY p.hash",
                params![hash],
                |r| {
                    Ok(ProjectRecord {
                        hash: r.get(0)?,
                        path: r.get(1)?,
                        name: r.get(2)?,
                        created_at: r.get(3)?,
                        last_seen_at: r.get(4)?,
                        session_count: r.get(5)?,
                        total_usd: r.get(6)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn query_sessions(
        &self,
        project_hash: Option<&str>,
        agent: Option<&str>,
        since_ms: Option<i64>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<SessionSnapshot>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_hash, agent, conversation_id, created_at, last_turn_at,
                    last_model, last_provider, context_tokens, turn_count,
                    total_cost_usd, cold_miss_usd, warm_model, warm_until_unix, status
             FROM sessions
             WHERE (?1 IS NULL OR project_hash = ?1)
               AND (?2 IS NULL OR agent = ?2)
               AND (?3 IS NULL OR last_turn_at >= ?3)
             ORDER BY last_turn_at DESC
             LIMIT ?4 OFFSET ?5",
        )?;
        let rows = stmt
            .query_map(
                params![project_hash, agent, since_ms, limit, offset],
                row_to_session,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn query_session_turns(&self, session_id: &str, limit: i64) -> Result<Vec<TurnRecord>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT session_id, project_hash, agent, ts, model_requested, model_used,
                    provider, pause_seconds, input_tokens, cache_read_tokens,
                    cache_create_tokens, output_tokens, cost_usd, cold_miss_usd,
                    route_decision, cache_prediction, compacted, COALESCE(derived_from_body, 0),
                    accounting_status, COALESCE(response_cache_hit, 0), latency_ms
             FROM turns
             WHERE session_id = ?1
             ORDER BY ts DESC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![session_id, limit], |r| {
                Ok(TurnRecord {
                    session_id: r.get(0)?,
                    project_hash: r.get(1)?,
                    agent: r.get(2)?,
                    ts: r.get(3)?,
                    model_requested: r.get(4)?,
                    model_used: r.get(5)?,
                    provider: r.get(6)?,
                    pause_seconds: r.get(7)?,
                    input_tokens: r.get(8)?,
                    cache_read_tokens: r.get(9)?,
                    cache_create_tokens: r.get(10)?,
                    output_tokens: r.get(11)?,
                    cost_usd: r.get(12)?,
                    cold_miss_usd: r.get(13)?,
                    route_decision: r.get(14)?,
                    cache_prediction: r.get(15)?,
                    compacted: r.get::<_, i64>(16)? != 0,
                    derived_from_body: r.get::<_, i64>(17)? != 0,
                    accounting_status: AccountingStatus::from_str(&r.get::<_, String>(18)?),
                    response_cache_hit: r.get::<_, i64>(19)? != 0,
                    latency_ms: r.get(20)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn query_session_compactions(&self, session_id: &str) -> Result<Vec<CompactionRecord>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT session_id, ts, tokens_before, tokens_after, cost_usd
             FROM compactions
             WHERE session_id = ?1
             ORDER BY ts ASC",
        )?;
        let rows = stmt
            .query_map(params![session_id], |r| {
                Ok(CompactionRecord {
                    session_id: r.get(0)?,
                    ts: r.get(1)?,
                    tokens_before: r.get(2)?,
                    tokens_after: r.get(3)?,
                    cost_usd: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn query_session_keepalives(&self, session_id: &str) -> Result<Vec<KeepaliveRecord>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT session_id, ts, model, cost_usd, hit
             FROM keepalives
             WHERE session_id = ?1
             ORDER BY ts DESC",
        )?;
        let rows = stmt
            .query_map(params![session_id], |r| {
                Ok(KeepaliveRecord {
                    session_id: r.get(0)?,
                    ts: r.get(1)?,
                    model: r.get(2)?,
                    cost_usd: r.get(3)?,
                    hit: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn query_session_cost(&self, session_id: &str) -> Result<Option<SessionCostBreakdown>> {
        let conn = self.pool.get()?;
        let exists: Option<String> = conn
            .query_row(
                "SELECT id FROM sessions WHERE id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Ok(None);
        }

        let (turn_count, total_usd, cold_miss_usd, input_t, cr_t, cc_t, out_t, unaccounted_turns): (
            i64,
            f64,
            f64,
            i64,
            i64,
            i64,
            i64,
            i64,
        ) = conn.query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(cost_usd), 0.0),
                    COALESCE(SUM(cold_miss_usd), 0.0),
                    COALESCE(SUM(input_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0),
                    COALESCE(SUM(cache_create_tokens), 0),
                    COALESCE(SUM(output_tokens), 0),
                    COUNT(CASE WHEN accounting_status != 'measured' THEN 1 END)
             FROM turns WHERE session_id = ?1",
            params![session_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )?;

        let compaction_cost_usd: f64 = conn.query_row(
            "SELECT COALESCE(SUM(cost_usd), 0.0) FROM compactions WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )?;

        let keepalive_cost_usd: f64 = conn.query_row(
            "SELECT COALESCE(SUM(cost_usd), 0.0) FROM keepalives WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )?;

        let grand_total = total_usd + compaction_cost_usd + keepalive_cost_usd;
        let cold_miss_pct = if grand_total > 0.0 {
            (cold_miss_usd / grand_total) * 100.0
        } else {
            0.0
        };

        Ok(Some(SessionCostBreakdown {
            session_id: session_id.to_string(),
            turn_count,
            unaccounted_turns,
            total_usd: grand_total,
            cold_miss_usd,
            cold_miss_pct,
            compaction_cost_usd,
            keepalive_cost_usd,
            input_tokens: input_t,
            cache_read_tokens: cr_t,
            cache_create_tokens: cc_t,
            output_tokens: out_t,
            breakdown: CostBreakdownDetail {
                fresh: input_t,
                cache_read: cr_t,
                cache_create: cc_t,
                output: out_t,
            },
        }))
    }

    pub fn query_attribution_pause_bucket(
        &self,
        project_hash: &str,
        since_ms: i64,
    ) -> Result<Vec<PauseBucketRow>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT
                CASE
                    WHEN COALESCE(pause_seconds, 0) < 60 THEN '0-60s'
                    WHEN pause_seconds < 120 THEN '60-120s'
                    WHEN pause_seconds < 180 THEN '120-180s'
                    WHEN pause_seconds < 300 THEN '180-300s'
                    WHEN pause_seconds < 600 THEN '300-600s'
                    ELSE '600s+'
                END AS bucket,
                model_used,
                COUNT(*) AS turns,
                COALESCE(SUM(cost_usd), 0.0) AS total_usd,
                COALESCE(SUM(cold_miss_usd), 0.0) AS cold_miss_usd,
                SUM(CASE WHEN cache_read_tokens = 0 AND input_tokens > 1000 THEN 1 ELSE 0 END) AS miss_count
            FROM turns
            WHERE project_hash = ?1 AND ts >= ?2
            GROUP BY bucket, model_used
            ORDER BY
                CASE bucket
                    WHEN '0-60s' THEN 1
                    WHEN '60-120s' THEN 2
                    WHEN '120-180s' THEN 3
                    WHEN '180-300s' THEN 4
                    WHEN '300-600s' THEN 5
                    ELSE 6
                END,
                model_used",
        )?;
        let rows = stmt
            .query_map(params![project_hash, since_ms], |r| {
                let turns: i64 = r.get(2)?;
                let miss_count: i64 = r.get(5)?;
                let miss_pct = if turns > 0 {
                    (miss_count as f64 / turns as f64) * 100.0
                } else {
                    0.0
                };
                Ok(PauseBucketRow {
                    bucket: r.get(0)?,
                    model_used: r.get(1)?,
                    turns,
                    total_usd: r.get(3)?,
                    cold_miss_usd: r.get(4)?,
                    miss_count,
                    miss_pct,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn query_attribution_by_model(
        &self,
        project_hash: &str,
        since_ms: i64,
    ) -> Result<Vec<ModelAttributionRow>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT
                model_used,
                COUNT(*) AS turns,
                COALESCE(SUM(cost_usd), 0.0) AS total_usd,
                COALESCE(SUM(cold_miss_usd), 0.0) AS cold_miss_usd,
                SUM(CASE WHEN cache_read_tokens = 0 AND input_tokens > 1000 THEN 1 ELSE 0 END) AS miss_count
            FROM turns
            WHERE project_hash = ?1 AND ts >= ?2
            GROUP BY model_used
            ORDER BY total_usd DESC",
        )?;
        let rows = stmt
            .query_map(params![project_hash, since_ms], |r| {
                let turns: i64 = r.get(1)?;
                let miss_count: i64 = r.get(4)?;
                let miss_pct = if turns > 0 {
                    (miss_count as f64 / turns as f64) * 100.0
                } else {
                    0.0
                };
                Ok(ModelAttributionRow {
                    model_used: r.get(0)?,
                    turns,
                    total_usd: r.get(2)?,
                    cold_miss_usd: r.get(3)?,
                    miss_pct,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn query_attribution_by_session(
        &self,
        project_hash: &str,
        since_ms: i64,
    ) -> Result<Vec<SessionAttributionRow>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT
                session_id,
                agent,
                COUNT(*) AS turns,
                COALESCE(SUM(cost_usd), 0.0) AS total_usd,
                COALESCE(SUM(cold_miss_usd), 0.0) AS cold_miss_usd,
                MAX(ts) AS last_turn_at
            FROM turns
            WHERE project_hash = ?1 AND ts >= ?2
            GROUP BY session_id, agent
            ORDER BY total_usd DESC
            LIMIT 50",
        )?;
        let rows = stmt
            .query_map(params![project_hash, since_ms], |r| {
                Ok(SessionAttributionRow {
                    session_id: r.get(0)?,
                    agent: r.get(1)?,
                    turns: r.get(2)?,
                    total_usd: r.get(3)?,
                    cold_miss_usd: r.get(4)?,
                    last_turn_at: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn query_ttl_stats(&self, project_hash: &str, since_ms: i64) -> Result<Vec<TtlBucketStat>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT
                model_used,
                CASE
                    WHEN pause_seconds < 30 THEN '0-30s'
                    WHEN pause_seconds < 60 THEN '30-60s'
                    WHEN pause_seconds < 90 THEN '60-90s'
                    WHEN pause_seconds < 120 THEN '90-120s'
                    WHEN pause_seconds < 180 THEN '120-180s'
                    WHEN pause_seconds < 300 THEN '180-300s'
                    WHEN pause_seconds < 600 THEN '300-600s'
                    ELSE '600s+'
                END AS bucket_label,
                CASE
                    WHEN pause_seconds < 30 THEN 30
                    WHEN pause_seconds < 60 THEN 60
                    WHEN pause_seconds < 90 THEN 90
                    WHEN pause_seconds < 120 THEN 120
                    WHEN pause_seconds < 180 THEN 180
                    WHEN pause_seconds < 300 THEN 300
                    WHEN pause_seconds < 600 THEN 600
                    ELSE 900
                END AS upper_bound,
                COUNT(*) AS turns,
                SUM(CASE WHEN cache_read_tokens = 0 AND input_tokens > 1000 THEN 1 ELSE 0 END) AS miss_count
            FROM turns
            WHERE project_hash = ?1 AND ts >= ?2 AND pause_seconds IS NOT NULL
            GROUP BY model_used, bucket_label, upper_bound
            ORDER BY model_used, upper_bound",
        )?;
        let rows = stmt
            .query_map(params![project_hash, since_ms], |r| {
                let turns: i64 = r.get(3)?;
                let miss_count: i64 = r.get(4)?;
                let miss_pct = if turns > 0 {
                    (miss_count as f64 / turns as f64) * 100.0
                } else {
                    0.0
                };
                Ok(TtlBucketStat {
                    model_used: r.get(0)?,
                    bucket_label: r.get(1)?,
                    upper_bound_secs: r.get::<_, i64>(2)? as u64,
                    turns,
                    miss_count,
                    miss_pct,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn query_traffic_summary(&self, since_ms: i64) -> Result<TrafficSummary> {
        let conn = self.pool.get()?;
        let (sessions, turns, total_usd, cold_miss_usd, fragile): (i64, i64, f64, f64, i64) = conn
            .query_row(
                "SELECT COUNT(DISTINCT session_id),
                        COUNT(*),
                        COALESCE(SUM(cost_usd), 0.0),
                        COALESCE(SUM(cold_miss_usd), 0.0),
                        COALESCE(SUM(CASE WHEN COALESCE(derived_from_body, 0) != 0 THEN 1 ELSE 0 END), 0)
                 FROM turns
                 WHERE ts >= ?1",
                params![since_ms],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        let mut stmt = conn.prepare(
            "SELECT agent, COUNT(DISTINCT session_id)
             FROM turns
             WHERE ts >= ?1
             GROUP BY agent
             ORDER BY COUNT(DISTINCT session_id) DESC",
        )?;
        let by_agent = stmt
            .query_map(params![since_ms], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let last: Option<(i64, String)> = conn
            .query_row(
                "SELECT ts, agent FROM turns ORDER BY ts DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let cold_miss_pct = if total_usd > 0.0 {
            (cold_miss_usd / total_usd) * 100.0
        } else {
            0.0
        };
        Ok(TrafficSummary {
            sessions,
            turns,
            total_usd,
            cold_miss_usd,
            cold_miss_pct,
            fragile_derivation_turns: fragile,
            by_agent,
            last_turn_ts: last.as_ref().map(|(ts, _)| *ts),
            last_turn_agent: last.map(|(_, a)| a),
        })
    }

    pub fn query_last_seen_by_agent(&self, agent: &str) -> Result<Option<i64>> {
        let conn = self.pool.get()?;
        let ts = conn
            .query_row(
                "SELECT MAX(ts) FROM turns WHERE agent = ?1",
                params![agent],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(ts)
    }

    /// Aggregate token and cost totals per provider since `since_ms` (for cost cross-checks).
    pub fn query_provider_totals(
        &self,
        since_ms: i64,
        provider: Option<&str>,
    ) -> Result<Vec<ProviderTotals>> {
        let conn = self.pool.get()?;
        query_provider_window(&conn, since_ms, i64::MAX, None, provider)
    }

    /// Aggregate routing decision counts since `since_ms` (for savings report).
    pub fn query_route_counts(
        &self,
        project_hash: Option<&str>,
        since_ms: i64,
    ) -> Result<RouteCounts> {
        let conn = self.pool.get()?;
        let (pass_through, stay, switch_count, stay_cold_miss_usd): (i64, i64, i64, f64) = conn
            .query_row(
                "SELECT
                    COALESCE(SUM(CASE WHEN route_decision = 'pass_through' THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN route_decision = 'stay' THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN route_decision = 'switch' THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN route_decision = 'stay' THEN cold_miss_usd ELSE 0.0 END), 0.0)
                 FROM turns
                 WHERE ts >= ?1 AND (?2 IS NULL OR project_hash = ?2)",
                params![since_ms, project_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        Ok(RouteCounts {
            pass_through,
            stay,
            switch_count,
            stay_cold_miss_usd,
        })
    }

    /// Read all savings fields from the same SQLite snapshot and time window.
    pub(crate) fn query_savings_window(
        &self,
        project: Option<&str>,
        from: i64,
        to: i64,
    ) -> Result<SavingsWindow> {
        const WINDOW: &str = "ts >= ?1 AND ts <= ?2 AND (?3 IS NULL OR project_hash = ?3)";
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;

        let mut window = tx.query_row(&format!(
            "SELECT COUNT(DISTINCT session_id), COUNT(*), COALESCE(SUM(cost_usd), 0.0),
                    COALESCE(SUM(cold_miss_usd), 0.0),
                    COUNT(CASE WHEN accounting_status != 'measured' THEN 1 END),
                    COUNT(CASE WHEN route_decision = 'pass_through' THEN 1 END),
                    COUNT(CASE WHEN route_decision = 'stay' THEN 1 END),
                    COUNT(CASE WHEN route_decision = 'switch' THEN 1 END),
                    COALESCE(SUM(CASE WHEN route_decision = 'stay' THEN cold_miss_usd ELSE 0.0 END), 0.0)
             FROM turns WHERE {WINDOW}"
        ), params![from, to, project], |row| Ok(SavingsWindow {
            sessions: row.get(0)?, turns: row.get(1)?, main_cost_usd: row.get(2)?,
            cold_miss_usd: row.get(3)?, unaccounted_turns: row.get(4)?,
            routes: RouteCounts {
                pass_through: row.get(5)?, stay: row.get(6)?, switch_count: row.get(7)?, stay_cold_miss_usd: row.get(8)?,
            },
            ..Default::default()
        }))?;

        window.by_agent = tx
            .prepare(&format!(
                "SELECT agent, COUNT(DISTINCT session_id) FROM turns WHERE {WINDOW}
             GROUP BY agent ORDER BY COUNT(DISTINCT session_id) DESC, agent"
            ))?
            .query_map(params![from, to, project], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        window.by_model = tx
            .prepare(&format!(
                "SELECT model_used, COUNT(*), COALESCE(SUM(cost_usd), 0.0),
                    COALESCE(SUM(cold_miss_usd), 0.0),
                    COUNT(CASE WHEN cache_read_tokens = 0 AND input_tokens > 1000 THEN 1 END)
             FROM turns WHERE {WINDOW} GROUP BY model_used ORDER BY SUM(cost_usd) DESC, model_used"
            ))?
            .query_map(params![from, to, project], |row| {
                let turns: i64 = row.get(1)?;
                let misses: i64 = row.get(4)?;
                Ok(ModelAttributionRow {
                    model_used: row.get(0)?,
                    turns,
                    total_usd: row.get(2)?,
                    cold_miss_usd: row.get(3)?,
                    miss_pct: 100.0 * misses as f64 / turns as f64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        window.by_provider = query_provider_window(&tx, from, to, project, None)?;
        for (table, total) in [
            ("compactions", &mut window.compaction_usd),
            ("keepalives", &mut window.keepalive_usd),
        ] {
            *total = tx.query_row(
                &format!(
                    "SELECT COALESCE(SUM(a.cost_usd), 0.0) FROM {table} AS a
                 JOIN sessions AS s ON s.id = a.session_id
                 WHERE a.ts >= ?1 AND a.ts <= ?2 AND (?3 IS NULL OR s.project_hash = ?3)"
                ),
                params![from, to, project],
                |row| row.get(0),
            )?;
        }
        tx.commit()?;
        Ok(window)
    }

    /// Aggregate window totals across a project (or all projects if `None`).
    pub fn query_window_totals(
        &self,
        project_hash: Option<&str>,
        since_ms: i64,
    ) -> Result<TrafficSummary> {
        let conn = self.pool.get()?;
        let (sessions, turns, total_usd, cold_miss_usd, fragile): (i64, i64, f64, f64, i64) = conn
            .query_row(
                "SELECT COUNT(DISTINCT session_id),
                        COUNT(*),
                        COALESCE(SUM(cost_usd), 0.0),
                        COALESCE(SUM(cold_miss_usd), 0.0),
                        COALESCE(SUM(CASE WHEN COALESCE(derived_from_body, 0) != 0 THEN 1 ELSE 0 END), 0)
                 FROM turns
                 WHERE ts >= ?1 AND (?2 IS NULL OR project_hash = ?2)",
                params![since_ms, project_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        let cold_miss_pct = if total_usd > 0.0 {
            (cold_miss_usd / total_usd) * 100.0
        } else {
            0.0
        };
        Ok(TrafficSummary {
            sessions,
            turns,
            total_usd,
            cold_miss_usd,
            cold_miss_pct,
            fragile_derivation_turns: fragile,
            by_agent: Vec::new(),
            last_turn_ts: None,
            last_turn_agent: None,
        })
    }

    // ---- v1.1.0 Response Cache & Prefix Warmth helpers ----

    pub fn query_response_cache_stats(
        &self,
        project_hash: Option<&str>,
        now_ms: i64,
    ) -> Result<ResponseCacheStats> {
        let conn = self.pool.get()?;
        let (entries, total_bytes, total_hits): (i64, i64, i64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(response_bytes), 0), COALESCE(SUM(hit_count), 0)
             FROM response_cache
             WHERE (?1 IS NULL OR project_hash = ?1) AND expires_at > ?2",
            params![project_hash, now_ms],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let miss_turns: i64 = conn.query_row(
            "SELECT COUNT(*) FROM turns
             WHERE (?1 IS NULL OR project_hash = ?1) AND COALESCE(response_cache_hit, 0) = 0",
            params![project_hash],
            |r| r.get(0),
        )?;
        let hit_turns: i64 = conn.query_row(
            "SELECT COUNT(*) FROM turns
             WHERE (?1 IS NULL OR project_hash = ?1) AND COALESCE(response_cache_hit, 0) = 1",
            params![project_hash],
            |r| r.get(0),
        )?;
        let hit_rate = if hit_turns + miss_turns > 0 {
            hit_turns as f64 / (hit_turns + miss_turns) as f64
        } else {
            0.0
        };
        Ok(ResponseCacheStats {
            entries,
            total_bytes,
            total_hits,
            hit_rate,
        })
    }

    pub fn list_response_cache_entries(
        &self,
        project_hash: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<ResponseCacheEntryMeta>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_hash, prompt_hash, provider, model, response_bytes,
                    streaming_collapsed, created_at, expires_at, last_hit_at, hit_count
             FROM response_cache
             WHERE project_hash = ?1
             ORDER BY COALESCE(last_hit_at, created_at) DESC
             LIMIT ?2 OFFSET ?3",
        )?;
        let rows = stmt
            .query_map(params![project_hash, limit, offset], |r| {
                Ok(ResponseCacheEntryMeta {
                    id: r.get(0)?,
                    project_hash: r.get(1)?,
                    prompt_hash: r.get(2)?,
                    provider: r.get(3)?,
                    model: r.get(4)?,
                    response_bytes: r.get(5)?,
                    streaming_collapsed: r.get::<_, i64>(6)? != 0,
                    created_at: r.get(7)?,
                    expires_at: r.get(8)?,
                    last_hit_at: r.get(9)?,
                    hit_count: r.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn clear_response_cache(&self, project_hash: &str) -> Result<usize> {
        let conn = self.pool.get()?;
        let deleted = conn.execute(
            "DELETE FROM response_cache WHERE project_hash = ?1",
            params![project_hash],
        )?;
        Ok(deleted)
    }

    pub fn delete_response_cache_entry(&self, project_hash: &str, id: i64) -> Result<bool> {
        let conn = self.pool.get()?;
        let deleted = conn.execute(
            "DELETE FROM response_cache WHERE project_hash = ?1 AND id = ?2",
            params![project_hash, id],
        )?;
        Ok(deleted > 0)
    }

    pub fn clear_prefix_warmth(&self, project_hash: &str) -> Result<usize> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        let deleted = tx.execute(
            "DELETE FROM prefix_warmth WHERE prefix_id IN (SELECT id FROM prefixes WHERE project_hash = ?1)",
            params![project_hash],
        )?;
        tx.execute(
            "DELETE FROM prefixes WHERE project_hash = ?1",
            params![project_hash],
        )?;
        tx.commit()?;
        Ok(deleted)
    }

    pub fn query_prefix_warmth_summary(
        &self,
        project_hash: Option<&str>,
        now_ms: i64,
    ) -> Result<Vec<PrefixWarmthSummaryRow>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT w.provider, w.model,
                    SUM(CASE WHEN w.warm_until > ?2 THEN 1 ELSE 0 END) AS warm_count,
                    COUNT(*) AS total_count
             FROM prefix_warmth w
             JOIN prefixes p ON p.id = w.prefix_id
             WHERE (?1 IS NULL OR p.project_hash = ?1)
             GROUP BY w.provider, w.model
             ORDER BY warm_count DESC, w.provider, w.model",
        )?;
        let rows = stmt
            .query_map(params![project_hash, now_ms], |r| {
                Ok(PrefixWarmthSummaryRow {
                    provider: r.get(0)?,
                    model: r.get(1)?,
                    warm_count: r.get(2)?,
                    total_count: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn query_project_prefix_warmth(
        &self,
        project_hash: &str,
        now_ms: i64,
    ) -> Result<Vec<PrefixWarmthRow>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT w.prefix_id, p.project_hash, p.tokens, p.use_count,
                    w.provider, w.model, w.warm_until, w.last_warmed_at, w.source
             FROM prefix_warmth w
             JOIN prefixes p ON p.id = w.prefix_id
             WHERE p.project_hash = ?1 AND w.warm_until > ?2
             ORDER BY w.warm_until DESC",
        )?;
        let rows = stmt
            .query_map(params![project_hash, now_ms], |r| {
                Ok(PrefixWarmthRow {
                    prefix_id: r.get(0)?,
                    project_hash: r.get(1)?,
                    tokens: r.get(2)?,
                    use_count: r.get(3)?,
                    provider: r.get(4)?,
                    model: r.get(5)?,
                    warm_until: r.get(6)?,
                    last_warmed_at: r.get(7)?,
                    source: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn query_keepalive_cost_since(&self, session_id: &str, since_ms: i64) -> Result<f64> {
        let conn = self.pool.get()?;
        let total: f64 = conn.query_row(
            "SELECT COALESCE(SUM(cost_usd), 0.0) FROM keepalives WHERE session_id = ?1 AND ts >= ?2",
            params![session_id, since_ms],
            |r| r.get(0),
        )?;
        Ok(total)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResponseCacheStats {
    pub entries: i64,
    pub total_bytes: i64,
    pub total_hits: i64,
    pub hit_rate: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResponseCacheEntryMeta {
    pub id: i64,
    pub project_hash: String,
    pub prompt_hash: String,
    pub provider: String,
    pub model: String,
    pub response_bytes: i64,
    pub streaming_collapsed: bool,
    pub created_at: i64,
    pub expires_at: i64,
    pub last_hit_at: Option<i64>,
    pub hit_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrefixWarmthSummaryRow {
    pub provider: String,
    pub model: String,
    pub warm_count: i64,
    pub total_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrefixWarmthRow {
    pub prefix_id: String,
    pub project_hash: String,
    pub tokens: i64,
    pub use_count: i64,
    pub provider: String,
    pub model: String,
    pub warm_until: i64,
    pub last_warmed_at: i64,
    pub source: String,
}

fn query_provider_window(
    conn: &rusqlite::Connection,
    from: i64,
    to: i64,
    project: Option<&str>,
    provider: Option<&str>,
) -> Result<Vec<ProviderTotals>> {
    let mut stmt = conn.prepare(
        "SELECT provider,
                    COUNT(*),
                    COALESCE(SUM(input_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0),
                    COALESCE(SUM(cache_create_tokens), 0),
                    COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(cost_usd), 0.0),
                    COALESCE(SUM(cold_miss_usd), 0.0),
                    COUNT(CASE WHEN accounting_status != 'measured' THEN 1 END)
             FROM turns
             WHERE ts >= ?1 AND ts <= ?2 AND (?3 IS NULL OR project_hash = ?3)
               AND (?4 IS NULL OR provider = ?4)
             GROUP BY provider
             ORDER BY provider",
    )?;
    let rows = stmt
        .query_map(params![from, to, project, provider], |r| {
            Ok(ProviderTotals {
                provider: r.get(0)?,
                turns: r.get(1)?,
                input_tokens: r.get(2)?,
                cache_read_tokens: r.get(3)?,
                cache_create_tokens: r.get(4)?,
                output_tokens: r.get(5)?,
                total_usd: r.get(6)?,
                cold_miss_usd: r.get(7)?,
                unaccounted_turns: r.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[derive(Default)]
pub(crate) struct SavingsWindow {
    pub sessions: i64,
    pub turns: i64,
    pub main_cost_usd: f64,
    pub cold_miss_usd: f64,
    pub compaction_usd: f64,
    pub keepalive_usd: f64,
    pub unaccounted_turns: i64,
    pub by_agent: Vec<(String, i64)>,
    pub by_model: Vec<ModelAttributionRow>,
    pub by_provider: Vec<ProviderTotals>,
    pub routes: RouteCounts,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderTotals {
    pub provider: String,
    pub turns: i64,
    #[serde(default)]
    pub unaccounted_turns: i64,
    pub input_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_create_tokens: i64,
    pub output_tokens: i64,
    pub total_usd: f64,
    pub cold_miss_usd: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RouteCounts {
    pub pass_through: i64,
    pub stay: i64,
    pub switch_count: i64,
    pub stay_cold_miss_usd: f64,
}

fn row_to_session(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionSnapshot> {
    Ok(SessionSnapshot {
        id: r.get(0)?,
        project_hash: r.get(1)?,
        agent: r.get(2)?,
        conversation_id: r.get(3)?,
        created_at: r.get(4)?,
        last_turn_at: r.get(5)?,
        last_model: r.get(6)?,
        last_provider: r.get(7)?,
        context_tokens: r.get(8)?,
        turn_count: r.get(9)?,
        total_cost_usd: r.get(10)?,
        cold_miss_usd: r.get(11)?,
        warm_model: r.get(12)?,
        warm_until_unix: r.get(13)?,
        status: r.get(14)?,
    })
}
