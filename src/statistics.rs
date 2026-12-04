use std::collections::BTreeMap;

use anyhow::{Context, Result};
use chrono::{DateTime, LocalResult, Months, NaiveDate, Offset, TimeZone};
use chrono_tz::{GapInfo, Tz};
use rusqlite::{Connection, params};
use serde::Serialize;

use crate::store::prepare_usage;
use crate::{DAY_MS, Platform, UsageStore};

const HOUR_MS: i64 = 60 * 60 * 1000;

#[derive(Debug, Default, Clone, Copy)]
pub struct UsageFilter<'a> {
    pub platform: Option<Platform>,
    pub model: Option<&'a str>,
}

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy, Serialize)]
pub struct UsageTotals {
    pub calls: i64,
    pub usage_only_records: i64,
    /// Sum of the Token counts actually recorded.
    pub total_tokens: i64,
    pub missing_token_records: i64,
}

impl UsageTotals {
    pub(crate) fn from_record(request: bool, tokens: Option<i64>) -> Self {
        Self {
            calls: i64::from(request),
            usage_only_records: i64::from(!request),
            total_tokens: tokens.unwrap_or_default(),
            missing_token_records: i64::from(tokens.is_none()),
        }
    }

    pub(crate) fn add(&mut self, other: Self) -> Result<()> {
        self.total_tokens = self
            .total_tokens
            .checked_add(other.total_tokens)
            .context("total Token count exceeds the supported range")?;
        self.calls += other.calls;
        self.usage_only_records += other.usage_only_records;
        self.missing_token_records += other.missing_token_records;
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct HourlyUsage {
    pub start_ms: i64,
    pub end_ms: i64,
    pub timezone: String,
    pub totals: UsageTotals,
    pub buckets: Vec<HourBucket>,
    pub models: Vec<HourlyModel>,
}

#[derive(Debug, Serialize)]
pub struct HourBucket {
    pub start_ms: i64,
    pub end_ms: i64,
    pub totals: UsageTotals,
    pub coverage: Vec<HourCoverage>,
}

#[derive(Debug, Serialize)]
pub struct HourCoverage {
    pub platform: Platform,
    pub state: DayCoverage,
}

#[derive(Debug, Serialize)]
pub struct HourlyModel {
    pub platform: Platform,
    pub model: String,
    /// Aligned by index with `HourlyUsage::buckets`.
    pub hourly: Vec<UsageTotals>,
    pub totals: UsageTotals,
    pub call_share: Option<f64>,
    pub token_share: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct UsageHeatmap {
    pub start_ms: i64,
    pub end_ms: i64,
    pub timezone: String,
    pub totals: UsageTotals,
    pub days: Vec<HeatmapDay>,
}

#[derive(Debug, Serialize)]
pub struct HeatmapDay {
    pub date: NaiveDate,
    pub totals: UsageTotals,
    pub coverage: DayCoverage,
}

/// Based on each selected platform's first and last imported observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DayCoverage {
    Unobserved,
    Partial,
    Observed,
}

impl UsageStore {
    /// Returns aligned hourly model series and their totals over `[end_ms - 24h, end_ms)`.
    pub fn hourly_usage(
        &self,
        end_ms: i64,
        timezone: Tz,
        filter: UsageFilter<'_>,
    ) -> Result<HourlyUsage> {
        let start_ms = end_ms
            .checked_sub(DAY_MS)
            .context("invalid hourly time range")?;
        let mut buckets = hour_buckets(start_ms, end_ms, timezone)?;
        let snapshot = self.connection.unchecked_transaction()?;
        for bounds in observed_bounds(&snapshot, end_ms, filter.platform)? {
            for bucket in &mut buckets {
                bucket.coverage.push(HourCoverage {
                    platform: bounds.platform,
                    state: bounds.coverage(bucket.start_ms, bucket.end_ms),
                });
            }
        }
        let mut series = BTreeMap::new();
        visit_usage(&snapshot, start_ms, end_ms, filter, |record| {
            let bucket = buckets.partition_point(|bucket| bucket.end_ms <= record.at_ms);
            let points = series
                .entry((record.platform, record.model))
                .or_insert_with(|| vec![UsageTotals::default(); buckets.len()]);
            points[bucket].add(record.totals)
        })?;
        snapshot.commit()?;

        let mut models = Vec::with_capacity(series.len());
        let mut totals = UsageTotals::default();
        for ((platform, model), hourly) in series {
            let mut model_totals = UsageTotals::default();
            for (bucket, point) in buckets.iter_mut().zip(&hourly) {
                bucket.totals.add(*point)?;
                model_totals.add(*point)?;
            }
            totals.add(model_totals)?;
            models.push(HourlyModel {
                platform,
                model,
                hourly,
                totals: model_totals,
                call_share: None,
                token_share: None,
            });
        }
        for model in &mut models {
            model.call_share = share(model.totals.calls, totals.calls);
            if model.totals.missing_token_records
                < model.totals.calls + model.totals.usage_only_records
            {
                model.token_share = share(model.totals.total_tokens, totals.total_tokens);
            }
        }
        models.sort_by_key(|model| std::cmp::Reverse(model.totals.total_tokens));

        Ok(HourlyUsage {
            start_ms,
            end_ms,
            timezone: timezone.to_string(),
            totals,
            buckets,
            models,
        })
    }

    /// Returns one entry per civil date in the preceding 12 months.
    pub fn annual_heatmap(
        &self,
        end_ms: i64,
        timezone: Tz,
        filter: UsageFilter<'_>,
    ) -> Result<UsageHeatmap> {
        let before_end = end_ms.checked_sub(1).context("invalid heatmap end")?;
        let last_day = local_date(before_end, timezone)?;
        let first_day = last_day
            .checked_sub_months(Months::new(12))
            .and_then(|date| date.succ_opt())
            .context("invalid heatmap date range")?;
        let start_ms = midnight(first_day, timezone)?;
        let snapshot = self.connection.unchecked_transaction()?;
        let bounds = observed_bounds(&snapshot, end_ms, filter.platform)?;
        let mut by_day = BTreeMap::new();
        visit_usage(&snapshot, start_ms, end_ms, filter, |record| {
            let day = local_date(record.at_ms, timezone)?;
            by_day
                .entry(day)
                .or_insert_with(UsageTotals::default)
                .add(record.totals)
        })?;
        snapshot.commit()?;

        let mut totals = UsageTotals::default();
        let mut days = Vec::new();
        for date in first_day.iter_days().take_while(|&date| date <= last_day) {
            let day = by_day.get(&date).copied().unwrap_or_default();
            totals.add(day)?;
            days.push(HeatmapDay {
                date,
                totals: day,
                coverage: day_coverage(date, timezone, &bounds)?,
            });
        }
        Ok(UsageHeatmap {
            start_ms,
            end_ms,
            timezone: timezone.to_string(),
            totals,
            days,
        })
    }
}

fn share(part: i64, total: i64) -> Option<f64> {
    (total > 0).then(|| part as f64 / total as f64)
}

struct UsageRow {
    at_ms: i64,
    platform: Platform,
    model: String,
    totals: UsageTotals,
}

fn visit_usage(
    connection: &Connection,
    start_ms: i64,
    end_ms: i64,
    filter: UsageFilter<'_>,
    mut visit: impl FnMut(UsageRow) -> Result<()>,
) -> Result<()> {
    let mut statement = prepare_usage(
        connection,
        "SELECT at_ms, platform, model, request, total_tokens FROM canonical
         WHERE (?3 IS NULL OR platform = ?3) AND (?4 IS NULL OR model = ?4)",
    )?;
    let mut rows = statement.query(params![
        start_ms,
        end_ms,
        filter.platform.map(Platform::name),
        filter.model,
    ])?;
    while let Some(row) = rows.next()? {
        let request: bool = row.get(3)?;
        let tokens: Option<i64> = row.get(4)?;
        visit(UsageRow {
            at_ms: row.get(0)?,
            platform: row.get_ref(1)?.as_str()?.parse()?,
            model: row.get(2)?,
            totals: UsageTotals::from_record(request, tokens),
        })?;
    }
    Ok(())
}

pub(crate) struct ObservedBounds {
    platform: Platform,
    endpoints: Option<(i64, i64)>,
}

impl ObservedBounds {
    fn coverage(&self, start_ms: i64, end_ms: i64) -> DayCoverage {
        let Some((first, last)) = self.endpoints else {
            return DayCoverage::Unobserved;
        };
        if start_ms >= end_ms || first >= end_ms || last < start_ms {
            DayCoverage::Unobserved
        } else if first <= start_ms && last >= end_ms - 1 {
            DayCoverage::Observed
        } else {
            DayCoverage::Partial
        }
    }
}

pub(crate) fn observed_bounds(
    connection: &Connection,
    end_ms: i64,
    selected: Option<Platform>,
) -> Result<Vec<ObservedBounds>> {
    // The platform/time index can seek each end independently, skipping duplicate observations.
    let mut statement = prepare_usage(
        connection,
        "SELECT (SELECT at_ms FROM canonical WHERE platform = ?3 ORDER BY at_ms LIMIT 1),
                (SELECT at_ms FROM canonical WHERE platform = ?3 ORDER BY at_ms DESC LIMIT 1)",
    )?;
    let mut bounds = Vec::new();
    for platform in [Platform::Antigravity, Platform::Codex] {
        if selected.is_some_and(|filter| filter != platform) {
            continue;
        }
        let endpoints = statement.query_row(params![i64::MIN, end_ms, platform.name()], |row| {
            let first: Option<i64> = row.get(0)?;
            let last: Option<i64> = row.get(1)?;
            Ok(first.zip(last))
        })?;
        bounds.push(ObservedBounds {
            platform,
            endpoints,
        });
    }
    Ok(bounds)
}

pub(crate) fn day_coverage(
    date: NaiveDate,
    timezone: Tz,
    bounds: &[ObservedBounds],
) -> Result<DayCoverage> {
    let start_ms = midnight(date, timezone)?;
    let end_ms = midnight(date.succ_opt().context("invalid usage date")?, timezone)?;
    let mut states = bounds
        .iter()
        .map(|source| source.coverage(start_ms, end_ms));
    let coverage = if states.clone().all(|state| state == DayCoverage::Unobserved) {
        DayCoverage::Unobserved
    } else if states.all(|state| state == DayCoverage::Observed) {
        DayCoverage::Observed
    } else {
        DayCoverage::Partial
    };
    Ok(coverage)
}

pub(crate) fn local_date(at_ms: i64, timezone: Tz) -> Result<NaiveDate> {
    let time =
        DateTime::from_timestamp_millis(at_ms).context("time outside the supported range")?;
    let offset = timezone.offset_from_utc_datetime(&time.naive_utc()).fix();
    Ok(time
        .naive_utc()
        .checked_add_offset(offset)
        .context("local time outside the supported range")?
        .date())
}

pub(crate) fn midnight(day: NaiveDate, timezone: Tz) -> Result<i64> {
    let local = day.and_hms_opt(0, 0, 0).context("invalid midnight")?;
    let date = match timezone.from_local_datetime(&local) {
        LocalResult::Single(date) => Some(date),
        LocalResult::Ambiguous(first, second) => Some(first.min(second)),
        LocalResult::None => GapInfo::new(&local, &timezone).and_then(|gap| gap.end),
    };
    Ok(date
        .context("cannot determine the start of the local day")?
        .timestamp_millis())
}

pub(crate) fn hour_buckets(start_ms: i64, end_ms: i64, timezone: Tz) -> Result<Vec<HourBucket>> {
    let mut buckets = Vec::new();
    let mut start = start_ms;
    while start < end_ms {
        let offset = offset_ms(start, timezone)?;
        let since_hour = (start + offset).rem_euclid(HOUR_MS);
        let limit = (start + HOUR_MS - since_hour).min(end_ms);
        let mut end = limit;
        // A clock change can fall inside an hour, including half-hour DST transitions.
        if offset_ms(limit, timezone)? != offset {
            let mut before = start;
            while end - before > 1 {
                let middle = before + (end - before) / 2;
                if offset_ms(middle, timezone)? == offset {
                    before = middle;
                } else {
                    end = middle;
                }
            }
        }
        buckets.push(HourBucket {
            start_ms: start,
            end_ms: end,
            totals: UsageTotals::default(),
            coverage: Vec::new(),
        });
        start = end;
    }
    Ok(buckets)
}

fn offset_ms(at_ms: i64, timezone: Tz) -> Result<i64> {
    let time =
        DateTime::from_timestamp_millis(at_ms).context("time outside the supported range")?;
    let offset = timezone.offset_from_utc_datetime(&time.naive_utc()).fix();
    Ok(i64::from(offset.local_minus_utc()) * 1000)
}
