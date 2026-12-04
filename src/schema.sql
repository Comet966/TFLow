CREATE TABLE IF NOT EXISTS usage_records (
    platform TEXT NOT NULL,
    key TEXT NOT NULL,
    dedup_key TEXT,
    session TEXT NOT NULL,
    model TEXT,
    at_ms INTEGER NOT NULL,
    request INTEGER NOT NULL,
    outcome TEXT,
    input_tokens INTEGER,
    cached_input_tokens INTEGER,
    cache_write_input_tokens INTEGER,
    output_tokens INTEGER,
    reasoning_output_tokens INTEGER,
    total_tokens INTEGER,
    duration_ms INTEGER,
    priority INTEGER NOT NULL,
    suppressed INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (platform, key)
);
CREATE INDEX IF NOT EXISTS usage_by_time ON usage_records(at_ms);
CREATE INDEX IF NOT EXISTS usage_by_platform_time
    ON usage_records(platform, at_ms) WHERE NOT suppressed;
CREATE INDEX IF NOT EXISTS usage_by_identity
    ON usage_records(platform, dedup_key) WHERE dedup_key IS NOT NULL;
CREATE TABLE IF NOT EXISTS source_state (
    platform TEXT NOT NULL,
    path BLOB NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (platform, path)
);
CREATE TABLE IF NOT EXISTS source_sync_runs (
    platform TEXT PRIMARY KEY,
    last_run TEXT NOT NULL,
    finished_ms INTEGER NOT NULL,
    last_success_ms INTEGER
);
CREATE TABLE IF NOT EXISTS appearance_preferences (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS quota_snapshots (
    platform TEXT PRIMARY KEY,
    started_ms INTEGER NOT NULL,
    finished_ms INTEGER,
    updated_ms INTEGER,
    buckets TEXT,
    error TEXT
);
CREATE TABLE IF NOT EXISTS speed_activity (
    platform TEXT NOT NULL,
    path BLOB NOT NULL,
    session TEXT NOT NULL,
    model TEXT,
    started_ms INTEGER,
    observed_ms INTEGER NOT NULL,
    phase TEXT NOT NULL DEFAULT 'unknown',
    model_id INTEGER,
    PRIMARY KEY (platform, path)
);
CREATE TABLE IF NOT EXISTS antigravity_model_labels (
    model_id INTEGER PRIMARY KEY,
    model TEXT NOT NULL,
    observed_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS request_timings (
    platform TEXT NOT NULL,
    key TEXT NOT NULL,
    first_token_ms INTEGER NOT NULL,
    stream_ms INTEGER NOT NULL,
    PRIMARY KEY (platform, key)
);
CREATE TABLE IF NOT EXISTS codex_request_terminals (
    session TEXT NOT NULL,
    turn_id TEXT NOT NULL,
    model TEXT,
    at_ms INTEGER NOT NULL,
    outcome TEXT NOT NULL,
    failure_kind TEXT,
    PRIMARY KEY (session, turn_id)
);
CREATE INDEX IF NOT EXISTS codex_terminal_by_time ON codex_request_terminals(at_ms);
