PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS projects (
    hash TEXT PRIMARY KEY,
    path TEXT NOT NULL,
    name TEXT,
    created_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,           -- "projhash:agent:convid"
    project_hash TEXT NOT NULL,
    agent TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,   -- unix millis
    last_turn_at INTEGER NOT NULL,
    last_model TEXT,
    last_provider TEXT,
    context_tokens INTEGER DEFAULT 0,
    turn_count INTEGER DEFAULT 0,
    total_cost_usd REAL DEFAULT 0,
    cold_miss_usd REAL DEFAULT 0,
    warm_model TEXT,
    warm_until_unix INTEGER,
    status TEXT DEFAULT 'active',
    FOREIGN KEY (project_hash) REFERENCES projects(hash)
);

CREATE TABLE IF NOT EXISTS turns (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    project_hash TEXT NOT NULL,
    agent TEXT NOT NULL,
    ts INTEGER NOT NULL,
    model_requested TEXT NOT NULL,
    model_used TEXT NOT NULL,
    provider TEXT NOT NULL,
    pause_seconds REAL,
    input_tokens INTEGER,
    cache_read_tokens INTEGER,
    cache_create_tokens INTEGER,
    output_tokens INTEGER,
    cost_usd REAL,
    cold_miss_usd REAL,
    route_decision TEXT,           -- 'stay' | 'switch' | 'pass_through'
    cache_prediction TEXT,         -- 'warm' | 'cold' | 'first_turn'
    compacted INTEGER DEFAULT 0,
    accounting_status TEXT NOT NULL DEFAULT 'legacy',
    FOREIGN KEY (session_id) REFERENCES sessions(id)
);

CREATE TABLE IF NOT EXISTS compactions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    ts INTEGER NOT NULL,
    tokens_before INTEGER,
    tokens_after INTEGER,
    cost_usd REAL,
    FOREIGN KEY (session_id) REFERENCES sessions(id)
);

CREATE TABLE IF NOT EXISTS keepalives (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    ts INTEGER NOT NULL,
    model TEXT,
    cost_usd REAL,
    hit INTEGER,                   -- 1 = cache hit, 0 = miss, -1 = error
    FOREIGN KEY (session_id) REFERENCES sessions(id)
);

CREATE INDEX IF NOT EXISTS idx_turns_session ON turns(session_id, ts);
CREATE INDEX IF NOT EXISTS idx_turns_project_ts ON turns(project_hash, ts);
CREATE INDEX IF NOT EXISTS idx_turns_model_ts ON turns(model_used, ts);
CREATE INDEX IF NOT EXISTS idx_sessions_project ON sessions(project_hash, last_turn_at);
CREATE INDEX IF NOT EXISTS idx_sessions_last_turn ON sessions(last_turn_at);
