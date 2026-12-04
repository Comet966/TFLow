use std::path::Path;
use std::time::Duration;

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::store::{KNOWN_MODEL, prepare_usage};
use crate::{Platform, UsageFilter, UsageStore};

const MIN_DURATION_MS: i64 = 500;
const MAX_DURATION_MS: i64 = 15 * 60 * 1000;
const MAX_INACTIVE_MS: i64 = 5 * 60 * 1000;
const RECENT_SESSION_MS: i64 = 10 * 60 * 1000;
const RECENT_PLATFORM_MS: i64 = 30 * 60 * 1000;
pub const LIVE_TPS_INTERVAL: Duration = Duration::from_millis(250);
pub const LIVE_TPS_WINDOW: Duration = Duration::from_secs(3);
const LIVE_CHART_STEP_MS: i64 = 500;
const SECOND_MS: i64 = 1000;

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

#[derive(Debug, Serialize)]
pub struct ActivitySnapshot {
    pub sessions: Vec<SessionActivity>,
    pub live: Vec<LiveSpeed>,
    pub series: Vec<SpeedPoint>,
}

const ACTIVITY_CTE: &str = "WITH latest AS (
    SELECT activity.platform, activity.session, activity.phase, activity.started_ms, activity.observed_ms,
        COALESCE(activity.model, label.model) AS model,
        row_number() OVER (PARTITION BY activity.platform, activity.session
            ORDER BY activity.observed_ms DESC, activity.started_ms IS NULL DESC, activity.path) AS rank
    FROM speed_activity AS activity
    LEFT JOIN antigravity_model_labels AS label
        ON activity.platform = 'antigravity' AND activity.model_id = label.model_id
    WHERE activity.observed_ms BETWEEN ?1 AND ?2 AND (?3 IS NULL OR activity.platform = ?3)
)";

const REQUEST_FROM: &str = "FROM (
    SELECT platform, session, key, model, at_ms, outcome, output_tokens, duration_ms,
            NULL AS failure_kind, input_tokens, cached_input_tokens, reasoning_output_tokens
    FROM canonical WHERE request = 1
    UNION ALL
    SELECT 'codex', session, 'terminal:' || session || ':' || turn_id, model, at_ms,
        outcome, NULL, NULL, failure_kind, NULL, NULL, NULL
    FROM known_terminals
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

#[derive(Debug, Default, Serialize)]
pub struct LiveTpsTotals {
    pub codex: Option<f64>,
    pub antigravity: Option<f64>,
}

impl LiveTpsTotals {
    pub fn for_platform(&self, platform: Platform) -> Option<f64> {
        match platform {
            Platform::Codex => self.codex,
            Platform::Antigravity => self.antigravity,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct LiveSpeedSummary {
    pub live: Vec<LiveSpeed>,
    pub totals: LiveTpsTotals,
}

struct SpeedContribution {
    platform: Platform,
    start_ms: i64,
    end_ms: i64,
    tps: f64,
    estimated: bool,
}

impl SpeedContribution {
    fn in_window(&self, start_ms: i64, end_ms: i64) -> Option<f64> {
        let overlap = self
            .end_ms
            .min(end_ms)
            .saturating_sub(self.start_ms.max(start_ms));
        (overlap > 0).then(|| self.tps * overlap as f64 / (end_ms - start_ms) as f64)
    }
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
            "SELECT platform, session, key, model, at_ms, outcome, output_tokens,
                    duration_ms, failure_kind, input_tokens, cached_input_tokens, reasoning_output_tokens,
                    first_token_ms, stream_ms
             {REQUEST_FROM} LEFT JOIN request_timings USING(platform, key)
             WHERE platform = ?3 AND key = ?4"))?;
        Ok(statement
            .query_row(params![i64::MIN, i64::MAX, platform.name(), key], |row| {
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
            })
            .optional()?)
    }

    pub fn session_activity(
        &self,
        at_ms: i64,
        filter: UsageFilter<'_>,
    ) -> Result<Vec<SessionActivity>> {
        let mut statement = self.connection.prepare(&format!(
            "{ACTIVITY_CTE}
            SELECT platform, session, model, phase, observed_ms
            FROM latest WHERE rank = 1 AND {KNOWN_MODEL} AND (?4 IS NULL OR model = ?4)
            ORDER BY observed_ms DESC, platform, session"
        ))?;
        let rows = statement.query_map(
            params![
                at_ms.saturating_sub(MAX_INACTIVE_MS),
                at_ms,
                filter.platform.map(Platform::name),
                filter.model,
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
        let snapshot = self.connection.unchecked_transaction()?;
        let (_, series) = self.query_speed_window(end_ms, seconds, SECOND_MS, SECOND_MS, filter)?;
        snapshot.commit()?;
        Ok(series)
    }

    /// Reads session phases and both speed views from a single import snapshot.
    pub fn activity_snapshot(
        &self,
        end_ms: i64,
        seconds: u32,
        filter: UsageFilter<'_>,
    ) -> Result<ActivitySnapshot> {
        self.activity_snapshot_with_bucket(end_ms, seconds, SECOND_MS, SECOND_MS, filter)
    }

    /// Samples a trailing throughput window at fixed half-second chart steps.
    pub fn live_activity_snapshot(
        &self,
        end_ms: i64,
        seconds: u32,
        filter: UsageFilter<'_>,
    ) -> Result<ActivitySnapshot> {
        self.activity_snapshot_with_bucket(
            end_ms,
            seconds,
            LIVE_CHART_STEP_MS,
            LIVE_TPS_WINDOW.as_millis() as i64,
            filter,
        )
    }

    fn activity_snapshot_with_bucket(
        &self,
        end_ms: i64,
        seconds: u32,
        bucket_ms: i64,
        window_ms: i64,
        filter: UsageFilter<'_>,
    ) -> Result<ActivitySnapshot> {
        let snapshot = self.connection.unchecked_transaction()?;
        let (live, series) =
            self.query_speed_window(end_ms, seconds, bucket_ms, window_ms, filter)?;
        let sessions = self.session_activity(end_ms, filter)?;
        snapshot.commit()?;
        Ok(ActivitySnapshot {
            sessions,
            live,
            series,
        })
    }

    fn query_speed_window(
        &self,
        end_ms: i64,
        seconds: u32,
        bucket_ms: i64,
        window_ms: i64,
        filter: UsageFilter<'_>,
    ) -> Result<(Vec<LiveSpeed>, Vec<SpeedPoint>)> {
        ensure!(
            (1..=300).contains(&seconds),
            "speed series must cover 1 to 300 seconds"
        );
        let span_ms = i64::from(seconds) * SECOND_MS;
        let start = end_ms
            .checked_sub(span_ms)
            .ok_or_else(|| anyhow::anyhow!("invalid speed range"))?;
        let earliest_sample = start.saturating_sub(window_ms - bucket_ms);
        let (live, contributions) = self.speed_contributions(earliest_sample, end_ms, filter)?;
        let series = (0..span_ms / bucket_ms)
            .map(|i| {
                let start_ms = start + i * bucket_ms;
                let end = start_ms + bucket_ms;
                let window_start = end.saturating_sub(window_ms);
                let mut completed_tps = None;
                let mut estimated_tps = None;
                for contribution in &contributions {
                    if let Some(rate) = contribution.in_window(window_start, end) {
                        let total = if contribution.estimated {
                            &mut estimated_tps
                        } else {
                            &mut completed_tps
                        };
                        *total.get_or_insert(0.0) += rate;
                    }
                }
                SpeedPoint {
                    start_ms,
                    end_ms: end,
                    completed_tps,
                    estimated_tps,
                }
            })
            .collect();
        Ok((live, series))
    }

    /// Combines completed work and the in-flight estimates within one short window.
    pub fn live_speed_summary(
        &self,
        at_ms: i64,
        filter: UsageFilter<'_>,
    ) -> Result<LiveSpeedSummary> {
        let start_ms = at_ms.saturating_sub(LIVE_TPS_WINDOW.as_millis() as i64);
        let snapshot = self.connection.unchecked_transaction()?;
        let (live, contributions) = self.speed_contributions(start_ms, at_ms, filter)?;
        snapshot.commit()?;
        let mut totals = LiveTpsTotals::default();
        for contribution in contributions {
            if let Some(rate) = contribution.in_window(start_ms, at_ms) {
                let total = match contribution.platform {
                    Platform::Codex => &mut totals.codex,
                    Platform::Antigravity => &mut totals.antigravity,
                };
                *total.get_or_insert(0.0) += rate;
            }
        }
        Ok(LiveSpeedSummary { live, totals })
    }

    fn speed_contributions(
        &self,
        start_ms: i64,
        at_ms: i64,
        filter: UsageFilter<'_>,
    ) -> Result<(Vec<LiveSpeed>, Vec<SpeedContribution>)> {
        let recent = responses(
            &self.connection,
            start_ms,
            at_ms.saturating_add(1),
            UsageFilter {
                model: None,
                ..filter
            },
            None,
            None,
        )?;
        let live = self.query_live_speeds(at_ms, filter)?;
        let mut contributions: Vec<_> = recent
            .iter()
            .filter(|row| filter.model.is_none_or(|model| row.model == model))
            .filter_map(|row| {
                let (tokens, duration_ms) = speed_sample(row)?;
                Some(SpeedContribution {
                    platform: row.platform,
                    start_ms: row.ended_ms.saturating_sub(duration_ms),
                    end_ms: row.ended_ms,
                    tps: rate(tokens, duration_ms),
                    estimated: false,
                })
            })
            .collect();
        contributions.extend(live.iter().filter_map(|active| {
            let tps = active.estimated_output_tps?;
            // Responses are ordered newest first. A finished interval replaces its own estimate.
            let start_ms = recent
                .iter()
                .find(|row| row.platform == active.platform && row.session == active.session)
                .map_or(active.started_ms, |row| active.started_ms.max(row.ended_ms));
            Some(SpeedContribution {
                platform: active.platform,
                start_ms,
                end_ms: at_ms,
                tps,
                estimated: true,
            })
        }));
        Ok((live, contributions))
    }

    /// Estimates current request throughput from recent completed samples.
    pub fn live_speeds(&self, at_ms: i64, filter: UsageFilter<'_>) -> Result<Vec<LiveSpeed>> {
        let snapshot = self.connection.unchecked_transaction()?;
        let live = self.query_live_speeds(at_ms, filter)?;
        snapshot.commit()?;
        Ok(live)
    }

    fn query_live_speeds(&self, at_ms: i64, filter: UsageFilter<'_>) -> Result<Vec<LiveSpeed>> {
        let mut statement = self.connection.prepare(&format!(
            "{ACTIVITY_CTE}
             SELECT platform, session, model, started_ms, observed_ms
             FROM latest WHERE rank = 1 AND {KNOWN_MODEL} AND phase != 'tools' AND started_ms BETWEEN ?4 AND ?2
                AND (?5 IS NULL OR model = ?5)
             ORDER BY started_ms DESC, platform, session",
        ))?;
        let rows = statement.query_map(
            params![
                at_ms.saturating_sub(MAX_INACTIVE_MS),
                at_ms,
                filter.platform.map(Platform::name),
                at_ms.saturating_sub(MAX_DURATION_MS),
                filter.model,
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
    model_id: Option<i64>,
    (started_ms, observed_ms, phase): (Option<i64>, i64, ActivityPhase),
) -> Result<()> {
    connection.execute(
        "INSERT INTO speed_activity (platform, path, session, model, started_ms, observed_ms, phase, model_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(platform, path) DO UPDATE SET session = excluded.session,
            model = excluded.model, started_ms = excluded.started_ms, observed_ms = excluded.observed_ms,
            phase = excluded.phase, model_id = excluded.model_id",
        params![
            platform.name(),
            path.as_os_str().as_encoded_bytes(),
            session,
            model,
            started_ms,
            observed_ms,
            phase.as_str(),
            model_id,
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
        &format!("SELECT platform, session, key, model, at_ms, outcome, output_tokens, duration_ms, failure_kind
         {REQUEST_FROM} WHERE (?3 IS NULL OR platform = ?3)
            AND (?4 IS NULL OR model = ?4)
            AND (?6 IS NULL OR at_ms < ?6 OR (at_ms = ?6 AND (platform, key) > (?7, ?8)))
         ORDER BY at_ms DESC, platform, key
         LIMIT ?5"),
    )?;
    let rows = statement.query_map(
        params![
            start_ms,
            end_ms,
            filter.platform.map(Platform::name),
            filter.model,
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
    // A model switch excludes earlier calls for a different model from the session baseline.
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
                        && response.model == active.model
                }
                SpeedReference::Model => response.model == active.model,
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn live_chart_samples_a_three_second_window_every_half_second() -> Result<()> {
        let store = UsageStore::open(Path::new(":memory:"))?;
        store.connection.execute_batch(
            "INSERT INTO usage_records
                (platform, key, session, model, at_ms, request, output_tokens, duration_ms, priority)
             VALUES ('codex', 'sample', 'active', 'gpt-test', 1250, 1, 100, 1000, 1);
             INSERT INTO speed_activity (platform, path, session, model, started_ms, observed_ms, phase)
             VALUES ('codex', x'01', 'active', 'gpt-test', 1750, 1999, 'generating');",
        )?;

        let filter = UsageFilter::default();
        let live = store.live_activity_snapshot(2000, 2, filter)?;
        let points: Vec<_> = live
            .series
            .iter()
            .map(|p| (p.start_ms, p.end_ms, p.completed_tps, p.estimated_tps))
            .collect();
        assert_eq!(
            points,
            [
                (0, 500, Some(100.0 / 12.0), None),
                (500, 1000, Some(25.0), None),
                (1000, 1500, Some(100.0 / 3.0), None),
                (1500, 2000, Some(100.0 / 3.0), Some(100.0 / 12.0)),
            ]
        );
        assert_eq!(live.live[0].estimated_output_tps, Some(100.0));

        let previous = store.speed_series(2000, 2, filter)?;
        assert_eq!(previous.len(), 2);
        assert_eq!(previous[0].completed_tps, Some(75.0));
        assert_eq!(previous[1].completed_tps, Some(25.0));
        Ok(())
    }

    #[test]
    fn live_totals_replace_finished_estimates_and_decay_during_tools() -> Result<()> {
        let store = UsageStore::open(Path::new(":memory:"))?;
        store.connection.execute_batch(
            "INSERT INTO usage_records
                (platform, key, session, model, at_ms, request, output_tokens, duration_ms, priority)
             VALUES ('antigravity', 'baseline', 'active', 'gemini-test', 6000, 1, 90, 1000, 1),
                    ('codex', 'other', 'active', 'gpt-test', 10000, 1, 150, 1000, 1);
             INSERT INTO speed_activity (platform, path, session, model, started_ms, observed_ms, phase)
             VALUES ('antigravity', x'01', 'active', 'gemini-test', 7000, 9500, 'generating'),
                    ('antigravity', x'02', 'parallel', 'gemini-test', 8500, 9500, 'generating');",
        )?;
        let filter = UsageFilter::default();
        let generating = store.live_speed_summary(10000, filter)?;
        assert_eq!(generating.totals.antigravity, Some(135.0));
        assert_eq!(generating.totals.codex, Some(50.0));

        // The completion has been imported but the first session still reports generating.
        store.connection.execute_batch(
            "INSERT INTO usage_records
                (platform, key, session, model, at_ms, request, output_tokens, duration_ms, priority)
             VALUES ('antigravity', 'final', 'active', 'gemini-test', 10000, 1, 270, 3000, 1);",
        )?;
        let finalized = store.live_speed_summary(10000, filter)?;
        assert_eq!(finalized.totals.antigravity, Some(135.0));
        let chart = store.live_activity_snapshot(10000, 1, filter)?;
        let last = chart.series.last().unwrap();
        assert_eq!(
            (last.completed_tps, last.estimated_tps),
            (Some(140.0), Some(45.0))
        );

        store.connection.execute_batch(
            "UPDATE speed_activity SET phase = 'tools', started_ms = NULL, observed_ms = 10000;",
        )?;
        let only_agy = UsageFilter {
            platform: Some(Platform::Antigravity),
            model: None,
        };
        let tools = store.live_speed_summary(11000, only_agy)?;
        assert!(tools.live.is_empty());
        assert_eq!(tools.totals.antigravity, Some(60.0));
        assert_eq!(tools.totals.codex, None);
        assert_eq!(
            store
                .live_speed_summary(12500, only_agy)?
                .totals
                .antigravity,
            Some(15.0)
        );
        assert_eq!(
            store
                .live_speed_summary(13000, only_agy)?
                .totals
                .antigravity,
            None
        );
        Ok(())
    }

    #[test]
    fn activity_discards_unattributed_requests_and_latest_sessions() -> Result<()> {
        let store = UsageStore::open(Path::new(":memory:"))?;
        store.connection.execute_batch(
            "INSERT INTO usage_records
                (platform, key, session, model, at_ms, request, output_tokens, duration_ms, priority)
             VALUES ('codex', 'sample', 'known', 'gpt-test', 1000, 1, 10, 1000, 1),
                    ('codex', 'unattributed', 'unknown', NULL, 2000, 1, 100, 1000, 1);
             INSERT INTO codex_request_terminals (session, turn_id, model, at_ms, outcome)
             VALUES ('known', 'failure', 'gpt-test', 2500, 'failed'),
                    ('unknown', 'failure', 'unknown', 3000, 'failed');
             INSERT INTO speed_activity (platform, path, session, model, started_ms, observed_ms, phase)
             VALUES ('codex', x'01', 'known', 'gpt-test', 3500, 4000, 'generating'),
                    ('codex', x'02', 'unknown', 'gpt-test', 2000, 3000, 'generating'),
                    ('codex', x'03', 'unknown', NULL, 3500, 4000, 'generating');",
        )?;

        let filter = UsageFilter::default();
        let requests = store.request_page(0, 5000, filter, 2, None)?;
        assert_eq!(requests.items.len(), 2);
        assert_eq!(requests.items[0].request_key, "terminal:known:failure");
        assert_eq!(requests.items[1].request_key, "sample");
        assert!(requests.next_cursor.is_none());
        assert!(
            store
                .request_detail(Platform::Codex, "unattributed")?
                .is_none()
        );
        assert!(
            store
                .request_detail(Platform::Codex, "terminal:unknown:failure")?
                .is_none()
        );

        let activity = store.activity_snapshot(5000, 4, filter)?;
        assert_eq!(activity.sessions.len(), 1);
        assert_eq!(activity.sessions[0].session, "known");
        assert_eq!(activity.live.len(), 1);
        assert_eq!(activity.live[0].estimated_output_tps, Some(10.0));
        assert!(
            activity
                .series
                .iter()
                .all(|point| point.completed_tps.is_none())
        );

        let health = store.model_health(5000, filter, 5)?;
        assert_eq!(health.models.len(), 1);
        assert_eq!(health.models[0].failures, 1);
        assert_eq!(health.models[0].unknown, 1);

        Ok(())
    }
}
