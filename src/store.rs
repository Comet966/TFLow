use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Statement, params};
use serde::{Serialize, de::DeserializeOwned};

use crate::{Platform, Record, UNKNOWN_MODEL};

const APPLICATION_ID: i32 = 0x4155_5347;

// Choose the winning observation before applying platform or model filters.
// The duplicate may be outside the reporting window or have a different label.
const CANONICAL_USAGE: &str = "WITH canonical AS (
    SELECT record.* FROM usage_records AS record
    WHERE record.at_ms >= ?1 AND record.at_ms < ?2 AND NOT record.suppressed
    AND (record.dedup_key IS NULL OR NOT EXISTS (
        SELECT 1 FROM usage_records AS other
        WHERE other.platform = record.platform AND other.dedup_key = record.dedup_key
        AND NOT other.suppressed
        AND (-other.priority, other.model IS NULL, other.at_ms, other.key)
            < (-record.priority, record.model IS NULL, record.at_ms, record.key)
    ))
)";

pub(crate) fn prepare_usage<'a>(
    connection: &'a Connection,
    select: &str,
) -> rusqlite::Result<Statement<'a>> {
    connection.prepare(&format!("{CANONICAL_USAGE} {select}"))
}

pub struct UsageStore {
    pub(crate) connection: Connection,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ModelUsage {
    pub platform: String,
    pub model: String,
    pub calls: i64,
    pub usage_only_records: i64,
    pub input_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    pub cache_write_input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub reasoning_output_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
}

impl UsageStore {
    /// Reopens an initialized database without running migrations or acquiring a write lock.
    pub fn open_existing(path: &Path) -> Result<Self> {
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .with_context(|| format!("cannot open usage database {}", path.display()))?;
        connection.busy_timeout(Duration::from_secs(10))?;
        let application_id: i32 =
            connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
        ensure!(
            application_id == APPLICATION_ID,
            "the database is not an initialized usage store"
        );
        Ok(Self { connection })
    }

    pub fn open(path: &Path) -> Result<Self> {
        let mut connection = Connection::open(path)
            .with_context(|| format!("cannot open usage database {}", path.display()))?;
        connection.busy_timeout(Duration::from_secs(10))?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let application_id: i32 =
            tx.pragma_query_value(None, "application_id", |row| row.get(0))?;
        if application_id != APPLICATION_ID {
            let tables: i64 = tx.query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )?;
            ensure!(
                application_id == 0 && tables == 0,
                "the database is already used by another application"
            );
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS usage_records (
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
                PRIMARY KEY (platform, path)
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
            CREATE INDEX IF NOT EXISTS codex_terminal_by_time ON codex_request_terminals(at_ms);",
        )?;
        let activity_has_phase: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('speed_activity') WHERE name='phase')",
            [],
            |row| row.get(0),
        )?;
        if !activity_has_phase {
            tx.execute_batch(
                "ALTER TABLE speed_activity ADD COLUMN phase TEXT NOT NULL DEFAULT 'unknown';",
            )?;
        }
        tx.commit()?;
        Ok(Self { connection })
    }

    pub fn model_usage(&self, start_ms: i64, end_ms: i64) -> Result<Vec<ModelUsage>> {
        ensure!(start_ms < end_ms, "usage report start must precede its end");
        let mut statement = prepare_usage(
            &self.connection,
            "SELECT platform, COALESCE(model, ?3) AS label,
                    sum(request), sum(1 - request),
                    sum(input_tokens), sum(cached_input_tokens), sum(cache_write_input_tokens),
                    sum(output_tokens), sum(reasoning_output_tokens), sum(total_tokens)
             FROM canonical
             GROUP BY platform, label
             ORDER BY platform, sum(total_tokens) DESC, label",
        )?;
        let rows = statement.query_map(params![start_ms, end_ms, UNKNOWN_MODEL], |row| {
            Ok(ModelUsage {
                platform: row.get(0)?,
                model: row.get(1)?,
                calls: row.get(2)?,
                usage_only_records: row.get(3)?,
                input_tokens: row.get(4)?,
                cached_input_tokens: row.get(5)?,
                cache_write_input_tokens: row.get(6)?,
                output_tokens: row.get(7)?,
                reasoning_output_tokens: row.get(8)?,
                total_tokens: row.get(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

pub(crate) fn load_state<T: DeserializeOwned>(
    connection: &Connection,
    platform: Platform,
    path: &Path,
) -> Result<Option<T>> {
    let state: Option<String> = connection
        .query_row(
            "SELECT state FROM source_state WHERE platform = ? AND path = ?",
            params![platform.name(), path.as_os_str().as_encoded_bytes()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(state.as_deref().map(serde_json::from_str).transpose()?)
}

pub(crate) fn save_state(
    connection: &Connection,
    platform: Platform,
    path: &Path,
    state: &impl Serialize,
) -> Result<()> {
    connection.execute(
        "INSERT INTO source_state (platform, path, state) VALUES (?1, ?2, ?3)
         ON CONFLICT(platform, path) DO UPDATE SET state = excluded.state",
        params![
            platform.name(),
            path.as_os_str().as_encoded_bytes(),
            serde_json::to_string(state)?
        ],
    )?;
    Ok(())
}

pub(crate) fn record_usage(
    connection: &Connection,
    platform: Platform,
    record: &Record,
) -> Result<usize> {
    let counts = record.tokens.unwrap_or_default();
    let changed = connection
        .prepare_cached(
            "INSERT INTO usage_records (
                platform, key, dedup_key, session, model, at_ms, request, outcome, input_tokens,
                cached_input_tokens, cache_write_input_tokens, output_tokens,
                reasoning_output_tokens, total_tokens, duration_ms, priority
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
             ON CONFLICT(platform, key) DO UPDATE SET
                dedup_key = coalesce(excluded.dedup_key, usage_records.dedup_key),
                model = coalesce(excluded.model, usage_records.model),
                at_ms = excluded.at_ms, request = excluded.request,
                outcome = coalesce(excluded.outcome, usage_records.outcome),
                input_tokens = coalesce(excluded.input_tokens, usage_records.input_tokens),
                cached_input_tokens = coalesce(excluded.cached_input_tokens, usage_records.cached_input_tokens),
                cache_write_input_tokens = coalesce(excluded.cache_write_input_tokens, usage_records.cache_write_input_tokens),
                output_tokens = coalesce(excluded.output_tokens, usage_records.output_tokens),
                reasoning_output_tokens = coalesce(excluded.reasoning_output_tokens, usage_records.reasoning_output_tokens),
                total_tokens = coalesce(excluded.total_tokens, usage_records.total_tokens),
                duration_ms = coalesce(excluded.duration_ms, usage_records.duration_ms),
                priority = excluded.priority
             WHERE excluded.priority >= usage_records.priority AND (
                (excluded.at_ms, excluded.request, excluded.priority) IS NOT
                    (usage_records.at_ms, usage_records.request, usage_records.priority)
                OR (excluded.dedup_key IS NOT NULL AND excluded.dedup_key IS NOT usage_records.dedup_key)
                OR (excluded.model IS NOT NULL AND excluded.model IS NOT usage_records.model)
                OR (excluded.outcome IS NOT NULL AND excluded.outcome IS NOT usage_records.outcome)
                OR (excluded.input_tokens IS NOT NULL AND excluded.input_tokens IS NOT usage_records.input_tokens)
                OR (excluded.cached_input_tokens IS NOT NULL AND excluded.cached_input_tokens IS NOT usage_records.cached_input_tokens)
                OR (excluded.cache_write_input_tokens IS NOT NULL AND excluded.cache_write_input_tokens IS NOT usage_records.cache_write_input_tokens)
                OR (excluded.output_tokens IS NOT NULL AND excluded.output_tokens IS NOT usage_records.output_tokens)
                OR (excluded.reasoning_output_tokens IS NOT NULL AND excluded.reasoning_output_tokens IS NOT usage_records.reasoning_output_tokens)
                OR (excluded.total_tokens IS NOT NULL AND excluded.total_tokens IS NOT usage_records.total_tokens)
                OR (excluded.duration_ms IS NOT NULL AND excluded.duration_ms IS NOT usage_records.duration_ms)
             )",
        )?
        .execute(params![
            platform.name(),
            record.key,
            record.dedup_key,
            record.session,
            record.model,
            record.at_ms,
            record.request,
            record.outcome.map( crate::Outcome::name),
            counts.input,
            counts.cache_read,
            counts.cache_write,
            counts.output,
            counts.reasoning,
            counts.total,
            record.duration_ms,
            record.priority,
        ])?;
    Ok(changed)
}

pub(crate) fn suppress_usage(
    connection: &Connection,
    platform: Platform,
    key: &str,
) -> Result<usize> {
    Ok(connection
        .prepare_cached(
            "UPDATE usage_records SET suppressed = 1 WHERE platform = ? AND key = ? AND NOT suppressed",
        )?
        .execute(params![platform.name(), key])?)
}
