use std::path::Path;

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::store::prepare_usage;
use crate::{Platform, UNKNOWN_MODEL, UsageFilter, UsageStore};

const MIN_DURATION_MS: i64 = 500;
const MAX_DURATION_MS: i64 = 15 * 60 * 1000;
const MAX_INACTIVE_MS: i64 = 5 * 60 * 1000;
const RECENT_SESSION_MS: i64 = 10 * 60 * 1000;
const RECENT_PLATFORM_MS: i64 = 30 * 60 * 1000;

#[derive(Debug, Serialize)]
pub struct RequestSpeed {
    pub platform: Platform,
    pub session: String,
    pub request_key: String,
    pub model: String,
    pub ended_ms: i64,
    pub outcome: Option<String>,
    pub output_tokens: Option<i64>,
    pub duration_ms: Option<i64>,
    pub output_tps: Option<f64>,
    pub failure_kind: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RequestCursor {
    pub ended_ms: i64,
    pub platform: Platform,
    pub request_key: String,
}

#[derive(Debug, Serialize)]
pub struct RequestPage {
    pub start_ms: i64,
    pub end_ms: i64,
    pub items: Vec<RequestSpeed>,
    pub next_cursor: Option<RequestCursor>,
}

#[derive(Debug, Serialize)]
pub struct RequestDetail {
    pub request: RequestSpeed,
    pub start_ms: Option<i64>,
    pub timing_basis: Option<&'static str>,
    pub input_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    pub reasoning_output_tokens: Option<i64>,
    pub first_token_ms: Option<i64>,
    pub stream_ms: Option<i64>,
    pub stream_output_tps: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityPhase {
    Generating,
    Tools,
    Idle,
    Unknown,
}

impl ActivityPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Generating => "generating",
            Self::Tools => "tools",
            Self::Idle => "idle",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct SessionActivity {
    pub platform: Platform,
    pub session: String,
    pub model: String,
    pub phase: ActivityPhase,
    pub observed_ms: i64,
}

#[derive(Debug, Serialize)]
pub struct SpeedPoint {
    pub start_ms: i64,
    pub end_ms: i64,
    pub completed_tps: Option<f64>,
    pub estimated_tps: Option<f64>,
}

const ACTIVITY_CTE: &str = "WITH latest AS (
    SELECT *, row_number() OVER (PARTITION BY platform, session
        ORDER BY observed_ms DESC, started_ms IS NULL DESC, path) AS rank
    FROM speed_activity WHERE observed_ms BETWEEN ?1 AND ?2 AND (?3 IS NULL OR platform = ?3)
)";

const REQUEST_FROM: &str = "FROM (
    SELECT platform, session, key, model, at_ms, outcome, output_tokens, duration_ms,
            NULL AS failure_kind, input_tokens, cached_input_tokens, reasoning_output_tokens
    FROM canonical WHERE request = 1
    UNION ALL
    SELECT 'codex', session, 'terminal:' || session || ':' || turn_id, model, at_ms,
        outcome, NULL, NULL, failure_kind, NULL, NULL, NULL
    FROM codex_request_terminals WHERE at_ms >= ?1 AND at_ms < ?2
)";

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeedReference {
    Session,
    Model,
    Platform,
}

#[derive(Debug, Serialize)]
pub struct LiveSpeed {
    pub platform: Platform,
    pub session: String,
    pub model: String,
    pub started_ms: i64,
    pub observed_ms: i64,
    pub estimated_output_tps: Option<f64>,
    pub reference: Option<SpeedReference>,
    pub reference_samples: usize,
}

impl UsageStore {
    /// Recent finalized calls, including calls without a usable timing or output count.
    pub fn request_speeds(
        &self,
        start_ms: i64,
        end_ms: i64,
        filter: UsageFilter<'_>,
        limit: usize,
    ) -> Result<Vec<RequestSpeed>> {
        ensure!(start_ms < end_ms, "speed report start must precede its end");
        ensure!((1..=1000).contains(&limit), "speed limit must be 1 to 1000");
        responses(
            &self.connection,
            start_ms,
            end_ms,
            filter,
            Some(limit),
            None,
        )
    }

    pub fn request_page(
        &self,
        start_ms: i64,
        end_ms: i64,
        filter: UsageFilter<'_>,
        limit: usize,
        cursor: Option<&RequestCursor>,
    ) -> Result<RequestPage> {
        ensure!(start_ms < end_ms, "request page start must precede its end");
        ensure!(
            (1..=1000).contains(&limit),
            "request page limit must be 1 to 1000"
        );
        let mut items = responses(
            &self.connection,
            start_ms,
            end_ms,
            filter,
            Some(limit + 1),
            cursor,
        )?;
        let next_cursor = if items.len() > limit {
            items.pop();
            items.last().map(|last| RequestCursor {
                ended_ms: last.ended_ms,
                platform: last.platform,
                request_key: last.request_key.clone(),
            })
        } else {
            None
        };
        Ok(RequestPage {
            start_ms,
            end_ms,
            items,
            next_cursor,
        })
    }

    pub fn request_detail(&self, platform: Platform, key: &str) -> Result<Option<RequestDetail>> {
        let mut statement = prepare_usage(&self.connection, &format!(
            "SELECT platform, session, key, coalesce(model, ?5), at_ms, outcome, output_tokens,
                    duration_ms, failure_kind, input_tokens, cached_input_tokens, reasoning_output_tokens,
                    first_token_ms, stream_ms
             {REQUEST_FROM} LEFT JOIN request_timings USING(platform, key)
             WHERE platform = ?3 AND key = ?4"))?;
        Ok(statement
            .query_row(
                params![i64::MIN, i64::MAX, platform.name(), key, UNKNOWN_MODEL],
                |row| {
                    let request = read_request(row)?;
                    let start_ms = valid_duration(request.duration_ms)
                        .and_then(|ms| request.ended_ms.checked_sub(ms));
                    let first_token_ms = row.get(12)?;
                    let stream_ms = row.get(13)?;
                    let stream_output_tps = request.output_tps.and_then(|_| {
                        valid_duration(stream_ms)
                            .map(|duration| rate(request.output_tokens.unwrap_or(0), duration))
                    });
                    let timing_basis = start_ms.map(|_| match platform {
                        Platform::Codex => "request_events",
                        Platform::Antigravity if stream_ms.is_some() => "generation_metadata",
                        Platform::Antigravity => "step_timestamps",
                    });
                    Ok(RequestDetail {
                        request,
                        start_ms,
                        timing_basis,
                        input_tokens: row.get(9)?,
                        cached_input_tokens: row.get(10)?,
                        reasoning_output_tokens: row.get(11)?,
                        first_token_ms,
                        stream_ms,
                        stream_output_tps,
                    })
                },
            )
            .optional()?)
    }

    pub fn session_activity(
        &self,
        at_ms: i64,
        filter: UsageFilter<'_>,
    ) -> Result<Vec<SessionActivity>> {
        let mut statement = self.connection.prepare(&format!(
            "{ACTIVITY_CTE}
            SELECT platform, session, coalesce(model, ?5), phase, observed_ms
            FROM latest WHERE rank = 1 AND (?4 IS NULL OR coalesce(model, ?5) = ?4)
            ORDER BY observed_ms DESC, platform, session"
        ))?;
        let rows = statement.query_map(
            params![
                at_ms.saturating_sub(MAX_INACTIVE_MS),
                at_ms,
                filter.platform.map(Platform::name),
                filter.model,
                UNKNOWN_MODEL
            ],
            |row| {
                let phase = match row.get_ref(3)?.as_str()? {
                    "generating" => ActivityPhase::Generating,
                    "tools" => ActivityPhase::Tools,
                    "idle" => ActivityPhase::Idle,
                    _ => ActivityPhase::Unknown,
                };
                Ok(SessionActivity {
                    platform: read_platform(row)?,
                    session: row.get(1)?,
                    model: row.get(2)?,
                    phase,
                    observed_ms: row.get(4)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn speed_series(
        &self,
        end_ms: i64,
        seconds: u32,
        filter: UsageFilter<'_>,
    ) -> Result<Vec<SpeedPoint>> {
        ensure!(
            (1..=300).contains(&seconds),
            "speed series must cover 1 to 300 seconds"
        );
        let start = end_ms
            .checked_sub(i64::from(seconds) * 1000)
            .ok_or_else(|| anyhow::anyhow!("invalid speed range"))?;
        let recent = responses(&self.connection, start, end_ms, filter, None, None)?;
        let live = self.live_speeds(end_ms, filter)?;
        Ok((0..seconds)
            .map(|i| {
                let start_ms = start + i64::from(i) * 1000;
                let end = start_ms + 1000;
                let mut completed_tps = None;
                for row in &recent {
                    if let Some((tokens, duration)) = speed_sample(row) {
                        let overlap = row
                            .ended_ms
                            .min(end)
                            .saturating_sub(row.ended_ms.saturating_sub(duration).max(start_ms));
                        if overlap > 0 {
                            *completed_tps.get_or_insert(0.0) +=
                                (tokens as f64) * (overlap as f64) / (duration as f64);
                        }
                    }
                }
                let mut estimated_tps = None;
                for active in &live {
                    let overlap = (end - start_ms.max(active.started_ms)).max(0);
                    if overlap > 0
                        && let Some(rate) = active.estimated_output_tps
                    {
                        *estimated_tps.get_or_insert(0.0) += rate * overlap as f64 / 1000.0;
                    }
                }
                SpeedPoint {
                    start_ms,
                    end_ms: end,
                    completed_tps,
                    estimated_tps,
                }
            })
            .collect())
    }

    /// Estimates current request throughput from recent completed samples.
    pub fn live_speeds(&self, at_ms: i64, filter: UsageFilter<'_>) -> Result<Vec<LiveSpeed>> {
        let mut statement = self.connection.prepare(&format!(
            "{ACTIVITY_CTE}
             SELECT platform, session, coalesce(model, ?6), started_ms, observed_ms
             FROM latest WHERE rank = 1 AND phase != 'tools' AND started_ms BETWEEN ?4 AND ?2
                AND (?5 IS NULL OR coalesce(model, ?6) = ?5)
             ORDER BY started_ms DESC, platform, session",
        ))?;
        let rows = statement.query_map(
            params![
                at_ms.saturating_sub(MAX_INACTIVE_MS),
                at_ms,
                filter.platform.map(Platform::name),
                at_ms.saturating_sub(MAX_DURATION_MS),
                filter.model,
                UNKNOWN_MODEL,
            ],
            |row| {
                Ok(LiveSpeed {
                    platform: read_platform(row)?,
                    session: row.get(1)?,
                    model: row.get(2)?,
                    started_ms: row.get(3)?,
                    observed_ms: row.get(4)?,
                    estimated_output_tps: None,
                    reference: None,
                    reference_samples: 0,
                })
            },
        )?;
        let mut live: Vec<_> = rows.collect::<rusqlite::Result<_>>()?;
        if live.is_empty() {
            return Ok(live);
        }
        let recent = responses(
            &self.connection,
            at_ms.saturating_sub(RECENT_PLATFORM_MS),
            at_ms,
            UsageFilter {
                platform: filter.platform,
                model: None,
            },
            None,
            None,
        )?;
        for active in &mut live {
            if let Some((reference, count, speed)) = estimate(active, &recent, at_ms) {
                active.estimated_output_tps = Some(speed);
                active.reference = Some(reference);
                active.reference_samples = count;
            }
        }
        Ok(live)
    }
}

pub(crate) fn save_request_timing(
    connection: &Connection,
    platform: Platform,
    key: &str,
    first_token_ms: i64,
    stream_ms: i64,
) -> Result<()> {
    connection.prepare_cached(
        "INSERT INTO request_timings (platform, key, first_token_ms, stream_ms) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(platform, key) DO UPDATE SET first_token_ms=excluded.first_token_ms, stream_ms=excluded.stream_ms
         WHERE first_token_ms IS NOT excluded.first_token_ms OR stream_ms IS NOT excluded.stream_ms",
    )?.execute(params![platform.name(), key, first_token_ms, stream_ms])?;
    Ok(())
}

pub(crate) fn save_activity(
    connection: &Connection,
    platform: Platform,
    path: &Path,
    session: &str,
    model: Option<&str>,
    (started_ms, observed_ms, phase): (Option<i64>, i64, ActivityPhase),
) -> Result<()> {
    connection.execute(
        "INSERT INTO speed_activity (platform, path, session, model, started_ms, observed_ms, phase)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(platform, path) DO UPDATE SET session = excluded.session,
            model = excluded.model, started_ms = excluded.started_ms, observed_ms = excluded.observed_ms,
            phase = excluded.phase",
        params![
            platform.name(),
            path.as_os_str().as_encoded_bytes(),
            session,
            model,
            started_ms,
            observed_ms,
            phase.as_str(),
        ],
    )?;
    Ok(())
}

fn responses(
    connection: &Connection,
    start_ms: i64,
    end_ms: i64,
    filter: UsageFilter<'_>,
    limit: Option<usize>,
    cursor: Option<&RequestCursor>,
) -> Result<Vec<RequestSpeed>> {
    let mut statement = prepare_usage(
        connection,
        &format!("SELECT platform, session, key, coalesce(model, ?5), at_ms, outcome, output_tokens, duration_ms, failure_kind
         {REQUEST_FROM} WHERE (?3 IS NULL OR platform = ?3)
            AND (?4 IS NULL OR coalesce(model, ?5) = ?4)
            AND (?7 IS NULL OR at_ms < ?7 OR (at_ms = ?7 AND (platform, key) > (?8, ?9)))
         ORDER BY at_ms DESC, platform, key
         LIMIT ?6"),
    )?;
    let rows = statement.query_map(
        params![
            start_ms,
            end_ms,
            filter.platform.map(Platform::name),
            filter.model,
            UNKNOWN_MODEL,
            limit.map_or(-1, |max| max as i64),
            cursor.map(|cursor| cursor.ended_ms),
            cursor.map(|cursor| cursor.platform.name()),
            cursor.map(|cursor| &cursor.request_key),
        ],
        read_request,
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn read_request(row: &rusqlite::Row<'_>) -> rusqlite::Result<RequestSpeed> {
    let mut response = RequestSpeed {
        platform: read_platform(row)?,
        session: row.get(1)?,
        request_key: row.get(2)?,
        model: row.get(3)?,
        ended_ms: row.get(4)?,
        outcome: row.get(5)?,
        output_tokens: row.get(6)?,
        duration_ms: row.get(7)?,
        output_tps: None,
        failure_kind: row.get(8)?,
    };
    if let Some((tokens, duration)) = speed_sample(&response) {
        response.output_tps = Some(rate(tokens, duration));
    }
    Ok(response)
}

pub(crate) fn read_platform(row: &rusqlite::Row<'_>) -> rusqlite::Result<Platform> {
    match row.get::<_, String>(0)?.as_str() {
        "codex" => Ok(Platform::Codex),
        "antigravity" => Ok(Platform::Antigravity),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

fn speed_sample(response: &RequestSpeed) -> Option<(i64, i64)> {
    if matches!(response.outcome.as_deref(), Some("failed" | "canceled")) {
        return None;
    }
    output_sample(response.output_tokens, response.duration_ms)
}

pub(crate) fn valid_duration(duration_ms: Option<i64>) -> Option<i64> {
    duration_ms.filter(|value| (1..=MAX_DURATION_MS).contains(value))
}

pub(crate) fn output_sample(
    output_tokens: Option<i64>,
    duration_ms: Option<i64>,
) -> Option<(i64, i64)> {
    let tokens = output_tokens.filter(|value| *value >= 0)?;
    let duration = valid_duration(duration_ms)?;
    Some((tokens, duration.max(MIN_DURATION_MS)))
}

fn rate(tokens: i64, duration_ms: i64) -> f64 {
    tokens as f64 * 1000.0 / duration_ms as f64
}

fn estimate(
    active: &LiveSpeed,
    recent: &[RequestSpeed],
    at_ms: i64,
) -> Option<(SpeedReference, usize, f64)> {
    // A model switch excludes earlier calls for a different known model from the session baseline.
    for (scope, limit) in [
        (SpeedReference::Session, 3),
        (SpeedReference::Model, 10),
        (SpeedReference::Platform, 10),
    ] {
        let mut samples = 0;
        let mut tokens = 0.0;
        let mut duration = 0.0;
        for (output, ms) in recent
            .iter()
            .filter(|response| {
                response.platform == active.platform && response.ended_ms <= active.started_ms
            })
            .filter(|response| match scope {
                SpeedReference::Session => {
                    response.session == active.session
                        && response.ended_ms >= at_ms.saturating_sub(RECENT_SESSION_MS)
                        && (active.model == UNKNOWN_MODEL || response.model == active.model)
                }
                SpeedReference::Model => {
                    active.model != UNKNOWN_MODEL && response.model == active.model
                }
                SpeedReference::Platform => true,
            })
            .filter_map(speed_sample)
            .filter(|(output, _)| *output > 0)
            .take(limit)
        {
            samples += 1;
            tokens += output as f64;
            duration += ms as f64;
        }
        if samples > 0 {
            return Some((scope, samples, tokens * 1000.0 / duration));
        }
    }
    None
}
