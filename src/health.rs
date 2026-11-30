use anyhow::{Context, Result, ensure};
use rusqlite::params;
use serde::Serialize;

use crate::speed::{output_sample, read_platform, valid_duration};
use crate::store::prepare_usage;
use crate::{DAY_MS, Platform, UNKNOWN_MODEL, UsageFilter, UsageStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStatus {
    Success,
    Failed,
    Canceled,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CallSource {
    Response,
    CodexTurnTerminal,
}

#[derive(Debug, Serialize)]
pub struct CallObservation {
    pub request_key: String,
    pub at_ms: i64,
    pub status: CallStatus,
    pub source: CallSource,
    pub failure_kind: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ModelHealth {
    pub platform: Platform,
    pub model: String,
    pub calls: u64,
    pub successes: u64,
    pub failures: u64,
    pub canceled: u64,
    pub unknown: u64,
    pub success_rate: Option<f64>,
    pub avg_latency_ms: Option<f64>,
    pub latency_samples: u64,
    pub avg_output_tps: Option<f64>,
    pub speed_samples: u64,
    pub recent: Vec<CallObservation>,
    pub hourly: Vec<HealthHour>,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct HealthHour {
    pub start_ms: i64,
    pub end_ms: i64,
    pub successes: u64,
    pub failures: u64,
    pub canceled: u64,
    pub unknown: u64,
    pub failure_kinds: std::collections::BTreeMap<String, u64>,
}

#[derive(Debug, Serialize)]
pub struct HealthReport {
    pub start_ms: i64,
    pub end_ms: i64,
    pub models: Vec<ModelHealth>,
}

impl UsageStore {
    /// Local request health over the 24 hours preceding end_ms.
    pub fn model_health(
        &self,
        end_ms: i64,
        filter: UsageFilter<'_>,
        recent_limit: usize,
    ) -> Result<HealthReport> {
        self.model_health_in_timezone(end_ms, crate::Tz::UTC, filter, recent_limit)
    }

    pub fn model_health_in_timezone(
        &self,
        end_ms: i64,
        timezone: crate::Tz,
        filter: UsageFilter<'_>,
        recent_limit: usize,
    ) -> Result<HealthReport> {
        ensure!(
            (1..=100).contains(&recent_limit),
            "health recent limit must be 1 to 100"
        );
        let start_ms = end_ms.checked_sub(DAY_MS).context("invalid health range")?;
        let hours: Vec<_> = crate::statistics::hour_buckets(start_ms, end_ms, timezone)?
            .into_iter()
            .map(|bucket| HealthHour {
                start_ms: bucket.start_ms,
                end_ms: bucket.end_ms,
                ..Default::default()
            })
            .collect();
        let mut statement = prepare_usage(
            &self.connection,
            "SELECT platform, coalesce(model, ?5) AS label, request_key, source,
                    at_ms, outcome, duration_ms, output_tokens, failure_kind
             FROM (
                 SELECT platform, model, key AS request_key, 0 AS source, at_ms,
                        outcome, duration_ms, output_tokens, NULL AS failure_kind
                 FROM canonical WHERE request = 1
                 UNION ALL
                 SELECT 'codex', model, 'terminal:' || session || ':' || turn_id, 1,
                        at_ms, outcome, NULL, NULL, failure_kind
                 FROM codex_request_terminals WHERE at_ms >= ?1 AND at_ms < ?2
             )
             WHERE (?3 IS NULL OR platform = ?3) AND (?4 IS NULL OR label = ?4)
             ORDER BY platform, label, at_ms DESC, request_key",
        )?;
        let mut rows = statement.query(params![
            start_ms,
            end_ms,
            filter.platform.map(Platform::name),
            filter.model,
            UNKNOWN_MODEL,
        ])?;

        let mut groups: Vec<HealthAccumulator> = Vec::new();
        while let Some(row) = rows.next()? {
            let platform = read_platform(row)?;
            let model: String = row.get(1)?;
            if groups
                .last()
                .is_none_or(|group| group.model.platform != platform || group.model.model != model)
            {
                groups.push(HealthAccumulator::new(platform, model, hours.clone()));
            }
            let group = groups.last_mut().expect("model group was initialized");
            let status = match row.get::<_, Option<String>>(5)?.as_deref() {
                Some("success") => CallStatus::Success,
                Some("failed") => CallStatus::Failed,
                Some("canceled") => CallStatus::Canceled,
                _ => CallStatus::Unknown,
            };
            group.add(status, row.get(6)?, row.get(7)?);
            let at_ms = row.get(4)?;
            let failure_kind: Option<String> = row.get(8)?;
            let hour = group
                .model
                .hourly
                .partition_point(|hour| hour.end_ms <= at_ms);
            let bucket = &mut group.model.hourly[hour];
            match status {
                CallStatus::Success => bucket.successes += 1,
                CallStatus::Failed => {
                    bucket.failures += 1;
                    if let Some(kind) = &failure_kind {
                        *bucket.failure_kinds.entry(kind.clone()).or_default() += 1;
                    }
                }
                CallStatus::Canceled => bucket.canceled += 1,
                CallStatus::Unknown => bucket.unknown += 1,
            }
            if group.model.recent.len() < recent_limit {
                group.model.recent.push(CallObservation {
                    request_key: row.get(2)?,
                    source: if row.get::<_, bool>(3)? {
                        CallSource::CodexTurnTerminal
                    } else {
                        CallSource::Response
                    },
                    at_ms,
                    status,
                    failure_kind,
                });
            }
        }
        Ok(HealthReport {
            start_ms,
            end_ms,
            models: groups.into_iter().map(HealthAccumulator::finish).collect(),
        })
    }
}

struct HealthAccumulator {
    model: ModelHealth,
    latency_total_ms: f64,
    output_total_tokens: f64,
    output_duration_ms: f64,
}

impl HealthAccumulator {
    fn new(platform: Platform, model: String, hourly: Vec<HealthHour>) -> Self {
        Self {
            model: ModelHealth {
                platform,
                model,
                calls: 0,
                successes: 0,
                failures: 0,
                canceled: 0,
                unknown: 0,
                success_rate: None,
                avg_latency_ms: None,
                latency_samples: 0,
                avg_output_tps: None,
                speed_samples: 0,
                recent: Vec::new(),
                hourly,
            },
            latency_total_ms: 0.0,
            output_total_tokens: 0.0,
            output_duration_ms: 0.0,
        }
    }

    fn add(&mut self, status: CallStatus, duration_ms: Option<i64>, output_tokens: Option<i64>) {
        self.model.calls += 1;
        match status {
            CallStatus::Success => self.model.successes += 1,
            CallStatus::Failed => self.model.failures += 1,
            CallStatus::Canceled => self.model.canceled += 1,
            CallStatus::Unknown => self.model.unknown += 1,
        }
        if status != CallStatus::Success {
            return;
        }
        if let Some(duration) = valid_duration(duration_ms) {
            self.latency_total_ms += duration as f64;
            self.model.latency_samples += 1;
        }
        if let Some((tokens, duration)) = output_sample(output_tokens, duration_ms) {
            self.output_total_tokens += tokens as f64;
            self.output_duration_ms += duration as f64;
            self.model.speed_samples += 1;
        }
    }

    fn finish(mut self) -> ModelHealth {
        let known = self.model.successes + self.model.failures;
        self.model.success_rate = (known > 0).then(|| self.model.successes as f64 / known as f64);
        self.model.avg_latency_ms = (self.model.latency_samples > 0)
            .then(|| self.latency_total_ms / self.model.latency_samples as f64);
        self.model.avg_output_tps = (self.model.speed_samples > 0)
            .then(|| self.output_total_tokens * 1000.0 / self.output_duration_ms);
        self.model.recent.reverse();
        self.model
    }
}
