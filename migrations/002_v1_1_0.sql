-- ember v1.1.0 schema additions (idempotent)

CREATE TABLE IF NOT EXISTS response_cache (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_hash TEXT NOT NULL,
    prompt_hash TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    response_blob BLOB NOT NULL,
    response_bytes INTEGER NOT NULL,
    streaming_collapsed INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    last_hit_at INTEGER,
    hit_count INTEGER NOT NULL DEFAULT 0,
    UNIQUE(project_hash, prompt_hash)
);

CREATE INDEX IF NOT EXISTS idx_response_cache_project_expiry
    ON response_cache(project_hash, expires_at);
CREATE INDEX IF NOT EXISTS idx_response_cache_project_model
    ON response_cache(project_hash, model);

CREATE TABLE IF NOT EXISTS prefixes (
    id TEXT PRIMARY KEY,
    project_hash TEXT NOT NULL,
    tokens INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER NOT NULL,
    use_count INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS prefix_warmth (
    prefix_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    warm_until INTEGER NOT NULL,
    last_warmed_at INTEGER NOT NULL,
    source TEXT NOT NULL,
    FOREIGN KEY (prefix_id) REFERENCES prefixes(id) ON DELETE CASCADE,
    PRIMARY KEY (prefix_id, provider, model)
);

CREATE INDEX IF NOT EXISTS idx_prefix_warmth_project
    ON prefixes(project_hash);
CREATE INDEX IF NOT EXISTS idx_prefix_warmth_expiry
    ON prefix_warmth(warm_until);

CREATE TABLE IF NOT EXISTS learned_ttls (
    project_hash TEXT NOT NULL,
    model TEXT NOT NULL,
    learned_ttl_seconds INTEGER NOT NULL,
    sample_count INTEGER NOT NULL,
    confidence REAL NOT NULL,
    hit_rate_at_ttl REAL NOT NULL,
    hit_rate_above_ttl REAL NOT NULL,
    first_learned_at INTEGER NOT NULL,
    last_updated_at INTEGER NOT NULL,
    PRIMARY KEY (project_hash, model)
);

CREATE TABLE IF NOT EXISTS ttl_samples (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_hash TEXT NOT NULL,
    model TEXT NOT NULL,
    pause_seconds REAL NOT NULL,
    cache_hit INTEGER NOT NULL,
    ts INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_ttl_samples_project_model_ts
    ON ttl_samples(project_hash, model, ts);

CREATE TABLE IF NOT EXISTS pause_predictions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    project_hash TEXT NOT NULL,
    agent TEXT NOT NULL,
    predicted_seconds REAL NOT NULL,
    actual_seconds REAL,
    confidence REAL NOT NULL,
    ts INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_pause_predictions_session_ts
    ON pause_predictions(session_id, ts);

CREATE TABLE IF NOT EXISTS anomalies (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts INTEGER NOT NULL,
    project_hash TEXT NOT NULL,
    provider TEXT,
    model TEXT,
    agent TEXT,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL,
    metric TEXT NOT NULL,
    expected REAL NOT NULL,
    actual REAL NOT NULL,
    details TEXT NOT NULL,
    acknowledged INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_anomalies_project_ts
    ON anomalies(project_hash, ts);

CREATE TABLE IF NOT EXISTS prewarm_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    project_hash TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    ts INTEGER NOT NULL,
    cost_usd REAL NOT NULL,
    useful INTEGER
);

CREATE INDEX IF NOT EXISTS idx_prewarm_events_session_ts
    ON prewarm_events(session_id, ts);
