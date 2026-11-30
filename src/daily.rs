use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use chrono::{Days, NaiveDate};
use chrono_tz::Tz;
use rusqlite::params;
use serde::Serialize;

use crate::statistics::{day_coverage, local_date, midnight, observed_dates};
use crate::store::prepare_usage;
use crate::{DayCoverage, Platform, UNKNOWN_MODEL, UsageFilter, UsageStore, UsageTotals};

#[derive(Debug, Clone, Copy, Default)]
pub enum DailyPeriod {
    #[default]
    Today,
    Last7Days,
    Last30Days,
    Date(NaiveDate),
}

#[derive(Debug, Default, Serialize)]
pub struct CacheUsage {
    pub paired_input_tokens: i64,
    pub paired_cached_input_tokens: i64,
    pub paired_records: i64,
    /// Fraction of paired input Tokens served from cache.
    pub hit_rate: Option<f64>,
}

#[derive(Debug, Default, Serialize)]
pub struct UsageBreakdown {
    #[serde(flatten)]
    pub usage: UsageTotals,
    pub input_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    pub cache_write_input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub reasoning_output_tokens: Option<i64>,
    pub cache: CacheUsage,
}

impl UsageBreakdown {
    fn add(&mut self, other: &Self) -> Result<()> {
        self.usage.add(other.usage)?;
        for (total, value) in [
            (&mut self.input_tokens, other.input_tokens),
            (&mut self.cached_input_tokens, other.cached_input_tokens),
            (
                &mut self.cache_write_input_tokens,
                other.cache_write_input_tokens,
            ),
            (&mut self.output_tokens, other.output_tokens),
            (
                &mut self.reasoning_output_tokens,
                other.reasoning_output_tokens,
            ),
        ] {
            if let Some(value) = value {
                *total = Some(add_tokens(total.unwrap_or_default(), value)?);
            }
        }
        self.cache.paired_input_tokens = add_tokens(
            self.cache.paired_input_tokens,
            other.cache.paired_input_tokens,
        )?;
        self.cache.paired_cached_input_tokens = add_tokens(
            self.cache.paired_cached_input_tokens,
            other.cache.paired_cached_input_tokens,
        )?;
        self.cache.paired_records += other.cache.paired_records;
        Ok(())
    }

    fn finish(mut self) -> Self {
        if self.cache.paired_input_tokens > 0 {
            self.cache.hit_rate = Some(
                self.cache.paired_cached_input_tokens as f64
                    / self.cache.paired_input_tokens as f64,
            );
        }
        self
    }
}

fn add_tokens(left: i64, right: i64) -> Result<i64> {
    left.checked_add(right)
        .context("Token count exceeds the supported range")
}

#[derive(Debug, Serialize)]
pub struct DailyUsage {
    pub start_ms: i64,
    pub end_ms: i64,
    pub timezone: String,
    pub totals: UsageBreakdown,
    pub days: Vec<DailyUsageDay>,
    pub models: Vec<DailyModel>,
}

#[derive(Debug, Serialize)]
pub struct DailyUsageDay {
    pub date: NaiveDate,
    pub coverage: DayCoverage,
    pub totals: UsageBreakdown,
}

#[derive(Debug, Serialize)]
pub struct DailyModel {
    pub platform: Platform,
    pub model: String,
    pub totals: UsageBreakdown,
}

impl UsageStore {
    /// Uses the same local day boundaries and canonical usage rows as the heatmap.
    pub fn daily_usage(
        &self,
        as_of_ms: i64,
        timezone: Tz,
        period: DailyPeriod,
        filter: UsageFilter<'_>,
    ) -> Result<DailyUsage> {
        let today = local_date(as_of_ms, timezone)?;
        let (first, last, end_ms) = if let DailyPeriod::Date(date) = period {
            ensure!(date <= today, "usage date is in the future");
            let next = date.succ_opt().context("invalid usage date")?;
            (date, date, as_of_ms.min(midnight(next, timezone)?))
        } else {
            let days = match period {
                DailyPeriod::Today => 1,
                DailyPeriod::Last7Days => 7,
                DailyPeriod::Last30Days => 30,
                DailyPeriod::Date(_) => unreachable!(),
            };
            let first = today
                .checked_sub_days(Days::new(days - 1))
                .context("invalid daily usage range")?;
            (first, today, as_of_ms)
        };
        let start_ms = midnight(first, timezone)?;
        let snapshot = self.connection.unchecked_transaction()?;
        let bounds = observed_dates(&snapshot, as_of_ms, timezone, filter.platform)?;
        let mut days: BTreeMap<_, UsageBreakdown> = BTreeMap::new();
        let mut models: BTreeMap<_, UsageBreakdown> = BTreeMap::new();
        {
            let mut statement = prepare_usage(
                &snapshot,
                "SELECT at_ms, platform, COALESCE(model, ?3), request, total_tokens,
                        input_tokens, cached_input_tokens, cache_write_input_tokens,
                        output_tokens, reasoning_output_tokens
                 FROM canonical
                 WHERE (?4 IS NULL OR platform = ?4) AND (?5 IS NULL OR COALESCE(model, ?3) = ?5)",
            )?;
            let mut rows = statement.query(params![
                start_ms,
                end_ms,
                UNKNOWN_MODEL,
                filter.platform.map(Platform::name),
                filter.model,
            ])?;
            while let Some(row) = rows.next()? {
                let day = local_date(row.get(0)?, timezone)?;
                if !(first..=last).contains(&day) {
                    continue;
                }
                let platform: Platform = row.get_ref(1)?.as_str()?.parse()?;
                let model: String = row.get(2)?;
                let input: Option<i64> = row.get(5)?;
                let cached: Option<i64> = row.get(6)?;
                let mut record = UsageBreakdown {
                    usage: UsageTotals::from_record(row.get(3)?, row.get(4)?),
                    input_tokens: input,
                    cached_input_tokens: cached,
                    cache_write_input_tokens: row.get(7)?,
                    output_tokens: row.get(8)?,
                    reasoning_output_tokens: row.get(9)?,
                    cache: CacheUsage::default(),
                };
                if let (Some(input), Some(cached)) = (input, cached)
                    && input > 0
                    && (0..=input).contains(&cached)
                {
                    record.cache.paired_input_tokens = input;
                    record.cache.paired_cached_input_tokens = cached;
                    record.cache.paired_records = 1;
                }
                days.entry(day).or_default().add(&record)?;
                models.entry((platform, model)).or_default().add(&record)?;
            }
        }
        snapshot.commit()?;

        let platforms = if filter.platform.is_some() { 1 } else { 2 };
        let mut totals = UsageBreakdown::default();
        let mut daily = Vec::new();
        for date in first.iter_days().take_while(|&date| date <= last) {
            let day = days.remove(&date).unwrap_or_default();
            totals.add(&day)?;
            daily.push(DailyUsageDay {
                date,
                coverage: day_coverage(date, &bounds, platforms),
                totals: day.finish(),
            });
        }
        let mut models: Vec<_> = models
            .into_iter()
            .map(|((platform, model), totals)| DailyModel {
                platform,
                model,
                totals: totals.finish(),
            })
            .collect();
        models.sort_by_key(|model| std::cmp::Reverse(model.totals.usage.total_tokens));
        Ok(DailyUsage {
            start_ms,
            end_ms,
            timezone: timezone.to_string(),
            totals: totals.finish(),
            days: daily,
            models,
        })
    }
}
