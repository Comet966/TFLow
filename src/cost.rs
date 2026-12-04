use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use anyhow::{Context, Result, ensure};
use rusqlite::params;
use serde::{Serialize, Serializer};

use crate::rates::{LONG_INPUT_THRESHOLD, Rates, VERSION, auto_review_rate, model_rates};
use crate::store::prepare_usage;
use crate::{Platform, UsageFilter, UsageStore};

const PER_MILLION: u128 = 1_000_000;
const AMOUNT_SCALE: u128 = PER_MILLION * PER_MILLION;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CostAmount(u128);

impl fmt::Display for CostAmount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let whole = self.0 / AMOUNT_SCALE;
        let remainder = self.0 % AMOUNT_SCALE;
        if remainder == 0 {
            return write!(f, "{whole}");
        }
        let fractional = format!("{remainder:012}");
        write!(f, "{whole}.{}", fractional.trim_end_matches('0'))
    }
}

impl Serialize for CostAmount {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CostGap {
    MissingApiRate,
    MissingCreditRate,
    NoPublicCreditConversion,
    IncompleteTokenBreakdown,
    UnknownContextTier,
}

#[derive(Debug, Default, Serialize)]
pub struct CostCoverage {
    pub records: u64,
    pub known_tokens: Option<i64>,
}

impl CostCoverage {
    fn add(&mut self, records: u64, tokens: Option<i64>) -> Result<()> {
        self.records += records;
        add_known(&mut self.known_tokens, tokens)
    }
}

#[derive(Debug, Default, Serialize)]
pub struct CostEstimate {
    pub amount: Option<CostAmount>,
    pub priced: CostCoverage,
    pub unpriced: BTreeMap<CostGap, CostCoverage>,
}

impl CostEstimate {
    fn observe(&mut self, amount: Result<CostAmount, CostGap>, tokens: Option<i64>) -> Result<()> {
        match amount {
            Ok(amount) => {
                self.add_amount(amount)?;
                self.priced.add(1, tokens)?;
            }
            Err(reason) => self.unpriced.entry(reason).or_default().add(1, tokens)?,
        }
        Ok(())
    }

    fn add_amount(&mut self, amount: CostAmount) -> Result<()> {
        self.amount = Some(CostAmount(
            self.amount
                .map_or(0, |total| total.0)
                .checked_add(amount.0)
                .context("cost exceeds the supported range")?,
        ));
        Ok(())
    }

    fn merge(&mut self, other: &Self) -> Result<()> {
        if let Some(amount) = other.amount {
            self.add_amount(amount)?;
        }
        self.priced
            .add(other.priced.records, other.priced.known_tokens)?;
        for (&reason, usage) in &other.unpriced {
            self.unpriced
                .entry(reason)
                .or_default()
                .add(usage.records, usage.known_tokens)?;
        }
        Ok(())
    }
}

#[derive(Debug, Default, Serialize)]
pub struct CostUsage {
    pub records: u64,
    pub input_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
}

impl CostUsage {
    fn merge(&mut self, other: &Self) -> Result<()> {
        self.records += other.records;
        add_known(&mut self.input_tokens, other.input_tokens)?;
        add_known(&mut self.cached_input_tokens, other.cached_input_tokens)?;
        add_known(&mut self.output_tokens, other.output_tokens)?;
        add_known(&mut self.total_tokens, other.total_tokens)?;
        Ok(())
    }

    fn billable_parts(&self) -> Result<[u128; 3], CostGap> {
        match (
            self.input_tokens,
            self.cached_input_tokens,
            self.output_tokens,
        ) {
            (Some(input), Some(cached), Some(output))
                if (0..=input).contains(&cached) && output >= 0 =>
            {
                Ok([(input - cached) as u128, cached as u128, output as u128])
            }
            _ => Err(CostGap::IncompleteTokenBreakdown),
        }
    }
}

fn add_known(target: &mut Option<i64>, value: Option<i64>) -> Result<()> {
    if let Some(value) = value {
        *target = Some(
            target
                .unwrap_or_default()
                .checked_add(value)
                .context("Token count exceeds the supported range")?,
        );
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct AppliedCostRate {
    pub tier: &'static str,
    pub source: &'static str,
    pub uncached_input_per_million: CostAmount,
    pub cached_input_per_million: CostAmount,
    pub output_per_million: CostAmount,
}

impl From<Rates> for AppliedCostRate {
    fn from(rate: Rates) -> Self {
        let [
            uncached_input_per_million,
            cached_input_per_million,
            output_per_million,
        ] = rate
            .micros
            .map(|value| CostAmount(u128::from(value) * PER_MILLION));
        Self {
            tier: rate.tier,
            source: rate.source,
            uncached_input_per_million,
            cached_input_per_million,
            output_per_million,
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct CostTotals {
    pub usage: CostUsage,
    pub api_equivalent_usd: CostEstimate,
    pub api_breakdown: ApiCostBreakdown,
    pub reference_credits: CostEstimate,
}

impl CostTotals {
    fn merge(&mut self, other: &Self) -> Result<()> {
        self.usage.merge(&other.usage)?;
        self.api_equivalent_usd.merge(&other.api_equivalent_usd)?;
        self.api_breakdown.merge(&other.api_breakdown)?;
        self.reference_credits.merge(&other.reference_credits)?;
        Ok(())
    }
}

#[derive(Debug, Default, Serialize)]
pub struct ApiCostBreakdown {
    pub input_usd: Option<CostAmount>,
    pub output_usd: Option<CostAmount>,
}

impl ApiCostBreakdown {
    fn merge(&mut self, other: &Self) -> Result<()> {
        for (target, incoming) in [
            (&mut self.input_usd, other.input_usd),
            (&mut self.output_usd, other.output_usd),
        ] {
            if let Some(amount) = incoming {
                *target = Some(CostAmount(
                    target
                        .map_or(0, |previous| previous.0)
                        .checked_add(amount.0)
                        .context("cost exceeds the supported range")?,
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct ModelCost {
    pub platform: Platform,
    pub model: String,
    pub api_model: Option<&'static str>,
    pub api_rates: Vec<AppliedCostRate>,
    pub credit_rate: Option<AppliedCostRate>,
    #[serde(flatten)]
    pub totals: CostTotals,
}

#[derive(Debug, Serialize)]
pub struct PlatformCost {
    pub platform: Platform,
    pub credit_unit: &'static str,
    #[serde(flatten)]
    pub totals: CostTotals,
}

#[derive(Debug, Serialize)]
pub struct UsageCostReport {
    pub start_ms: i64,
    pub end_ms: i64,
    pub rate_catalog: &'static str,
    pub api_equivalent_usd: CostEstimate,
    pub api_breakdown: ApiCostBreakdown,
    pub platforms: Vec<PlatformCost>,
    pub models: Vec<ModelCost>,
}

#[derive(Default)]
struct ModelCostAccumulator {
    api_model: Option<&'static str>,
    api_rates: BTreeSet<Rates>,
    credit_rate: Option<Rates>,
    totals: CostTotals,
}

impl ModelCostAccumulator {
    fn observe(
        &mut self,
        platform: Platform,
        model: &str,
        at_ms: i64,
        request: bool,
        usage: &CostUsage,
    ) -> Result<()> {
        self.totals.usage.merge(usage)?;
        let catalog = model_rates(platform, model, at_ms);
        self.api_model = catalog.as_ref().map(|rate| rate.api_model);
        let parts = usage.billable_parts();
        let api = catalog
            .as_ref()
            .ok_or(CostGap::MissingApiRate)
            .and_then(|rate| {
                let parts = parts?;
                let long_context = platform == Platform::Codex
                    && usage
                        .input_tokens
                        .is_some_and(|input| input > LONG_INPUT_THRESHOLD);
                if long_context && !request {
                    return Err(CostGap::UnknownContextTier);
                }
                let selected = if long_context {
                    rate.api.long_context()
                } else {
                    rate.api
                };
                self.api_rates.insert(selected);
                Ok(quote_parts(selected, parts))
            });
        if let Ok([uncached, cached, output]) = api {
            self.totals.api_breakdown.merge(&ApiCostBreakdown {
                input_usd: Some(CostAmount(uncached + cached)),
                output_usd: Some(CostAmount(output)),
            })?;
        }
        self.totals.api_equivalent_usd.observe(
            api.map(|parts| CostAmount(parts.into_iter().sum())),
            usage.total_tokens,
        )?;

        self.credit_rate = catalog
            .and_then(|rate| rate.credits)
            .or_else(|| auto_review_rate(platform, model));
        let credits = match (platform, self.credit_rate) {
            (_, Some(rate)) if rate.micros == [0; 3] => Ok(CostAmount(0)),
            (_, Some(rate)) => parts.map(|parts| quote(rate, parts)),
            (Platform::Codex, None) => Err(CostGap::MissingCreditRate),
            (Platform::Antigravity, None) => Err(CostGap::NoPublicCreditConversion),
        };
        self.totals
            .reference_credits
            .observe(credits, usage.total_tokens)?;
        Ok(())
    }

    fn finish(self, platform: Platform, model: String) -> ModelCost {
        ModelCost {
            platform,
            model,
            api_model: self.api_model,
            api_rates: self
                .api_rates
                .into_iter()
                .map(AppliedCostRate::from)
                .collect(),
            credit_rate: self.credit_rate.map(AppliedCostRate::from),
            totals: self.totals,
        }
    }
}

fn quote(rate: Rates, counts: [u128; 3]) -> CostAmount {
    CostAmount(quote_parts(rate, counts).into_iter().sum())
}

fn quote_parts(rate: Rates, counts: [u128; 3]) -> [u128; 3] {
    std::array::from_fn(|index| u128::from(rate.micros[index]) * counts[index])
}

impl UsageStore {
    /// Reprices canonical local usage with the bundled Standard token rate catalog.
    pub fn usage_cost(
        &self,
        start_ms: i64,
        end_ms: i64,
        filter: UsageFilter<'_>,
    ) -> Result<UsageCostReport> {
        ensure!(start_ms < end_ms, "cost report start must precede its end");
        let mut statement = prepare_usage(
            &self.connection,
            "SELECT at_ms, platform, model, request, input_tokens, cached_input_tokens,
                    output_tokens, total_tokens
             FROM canonical
             WHERE (?3 IS NULL OR platform = ?3) AND (?4 IS NULL OR model = ?4)",
        )?;
        let mut rows = statement.query(params![
            start_ms,
            end_ms,
            filter.platform.map(Platform::name),
            filter.model,
        ])?;
        let mut groups: BTreeMap<(Platform, String), ModelCostAccumulator> = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let platform: Platform = row.get_ref(1)?.as_str()?.parse()?;
            let model = row.get(2)?;
            let group = groups.entry((platform, model)).or_default();
            let usage = CostUsage {
                records: 1,
                input_tokens: row.get(4)?,
                cached_input_tokens: row.get(5)?,
                output_tokens: row.get(6)?,
                total_tokens: row.get(7)?,
            };
            group.observe(
                platform,
                row.get_ref(2)?.as_str()?,
                row.get(0)?,
                row.get(3)?,
                &usage,
            )?;
        }

        let models: Vec<_> = groups
            .into_iter()
            .map(|((platform, model), totals)| totals.finish(platform, model))
            .collect();
        let mut by_platform: BTreeMap<Platform, CostTotals> = BTreeMap::new();
        let mut api_equivalent_usd = CostEstimate::default();
        let mut api_breakdown = ApiCostBreakdown::default();
        for model in &models {
            by_platform
                .entry(model.platform)
                .or_default()
                .merge(&model.totals)?;
            api_equivalent_usd.merge(&model.totals.api_equivalent_usd)?;
            api_breakdown.merge(&model.totals.api_breakdown)?;
        }
        let platforms = by_platform
            .into_iter()
            .map(|(platform, totals)| PlatformCost {
                platform,
                credit_unit: match platform {
                    Platform::Codex => "chatgpt_credits",
                    Platform::Antigravity => "antigravity_ai_credits",
                },
                totals,
            })
            .collect();
        Ok(UsageCostReport {
            start_ms,
            end_ms,
            rate_catalog: VERSION,
            api_equivalent_usd,
            api_breakdown,
            platforms,
            models,
        })
    }
}
