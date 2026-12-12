mod antigravity;
mod codex;
mod cost;
mod daily;
mod health;
mod preferences;
mod protobuf;
mod quota;
mod rates;
mod sources;
mod speed;
mod statistics;
mod store;

use std::env;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub use chrono_tz::Tz;
pub use cost::{
    ApiCostBreakdown, AppliedCostRate, CostAmount, CostCoverage, CostEstimate, CostGap, CostTotals,
    CostUsage, ModelCost, PlatformCost, UsageCostReport,
};
pub use daily::{CacheUsage, DailyModel, DailyPeriod, DailyUsage, DailyUsageDay, UsageBreakdown};
pub use health::{CallObservation, CallSource, CallStatus, HealthHour, HealthReport, ModelHealth};
pub use preferences::{
    AppearancePreferences, DashboardFont, MenuBarMode, ThemeMode, VisiblePlatforms,
};
pub use quota::{CurrentAccount, QuotaBucket, QuotaState, QuotaStatus, current_account};
pub use sources::{
    SourceCoverage, SourceDiscovery, SourceLocation, SourceProgress, SourceStatus, SourceSync,
    SourceSyncState,
};
pub use speed::{
    ActivityPhase, ActivitySnapshot, LIVE_TPS_INTERVAL, LIVE_TPS_WINDOW, LiveSpeed,
    LiveSpeedSummary, LiveTpsTotals, RequestCursor, RequestDetail, RequestPage, RequestSpeed,
    SessionActivity, SpeedPoint, SpeedReference,
};
pub use statistics::{
    DayCoverage, HeatmapDay, HourBucket, HourCoverage, HourlyModel, HourlyUsage, UsageFilter,
    UsageHeatmap, UsageTotals,
};
pub use store::{ModelUsage, UsageStore};

pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Antigravity,
    Codex,
}

impl Platform {
    fn name(self) -> &'static str {
        match self {
            Self::Antigravity => "antigravity",
            Self::Codex => "codex",
        }
    }
}

impl FromStr for Platform {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "antigravity" => Ok(Self::Antigravity),
            "codex" => Ok(Self::Codex),
            _ => anyhow::bail!("unknown platform {value:?}"),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
struct Tokens {
    #[serde(rename = "input_tokens")]
    input: Option<i64>,
    #[serde(rename = "cached_input_tokens")]
    cache_read: Option<i64>,
    #[serde(rename = "cache_write_input_tokens")]
    cache_write: Option<i64>,
    #[serde(rename = "output_tokens")]
    output: Option<i64>,
    #[serde(rename = "reasoning_output_tokens")]
    reasoning: Option<i64>,
    #[serde(rename = "total_tokens")]
    total: Option<i64>,
}

impl Tokens {
    fn validate(mut self) -> Option<Self> {
        let fields = [
            self.input,
            self.cache_read,
            self.cache_write,
            self.output,
            self.reasoning,
            self.total,
        ];
        if fields.iter().flatten().any(|&value| value < 0) || fields.iter().all(Option::is_none) {
            return None;
        }
        self.total = self.total.or_else(|| self.input?.checked_add(self.output?));
        Some(self)
    }

    fn has_usage(self) -> bool {
        [
            self.total,
            self.input,
            self.output,
            self.cache_read,
            self.cache_write,
            self.reasoning,
        ]
        .into_iter()
        .flatten()
        .any(|value| value > 0)
    }

    fn same_cumulative(self, other: Self) -> bool {
        self.total.is_some()
            && self.total == other.total
            && compatible(self.input, other.input)
            && compatible(self.output, other.output)
            && compatible(self.cache_read, other.cache_read)
            && compatible(self.cache_write, other.cache_write)
            && compatible(self.reasoning, other.reasoning)
    }

    fn difference(self, earlier: Self) -> Option<Self> {
        fn sub(current: Option<i64>, earlier: Option<i64>) -> Option<Option<i64>> {
            match (current, earlier) {
                (Some(current), Some(earlier)) if current >= earlier => {
                    Some(Some(current - earlier))
                }
                (Some(_), Some(_)) => None,
                _ => Some(None),
            }
        }

        Self {
            input: sub(self.input, earlier.input)?,
            cache_read: sub(self.cache_read, earlier.cache_read)?,
            cache_write: sub(self.cache_write, earlier.cache_write)?,
            output: sub(self.output, earlier.output)?,
            reasoning: sub(self.reasoning, earlier.reasoning)?,
            total: sub(self.total, earlier.total)?,
        }
        .validate()
    }
}

fn compatible(left: Option<i64>, right: Option<i64>) -> bool {
    !matches!((left, right), (Some(left), Some(right)) if left != right)
}

#[derive(Debug, Clone, Copy)]
enum Outcome {
    Success,
    Failed,
    Canceled,
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }
}

struct Record {
    key: String,
    dedup_key: Option<String>,
    session: String,
    model: Option<String>,
    at_ms: i64,
    request: bool,
    outcome: Option<Outcome>,
    tokens: Option<Tokens>,
    duration_ms: Option<i64>,
    priority: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
struct FileVersion {
    len: u64,
    modified_ns: u128,
    identity: Option<(u64, u64)>,
}

impl FileVersion {
    fn at(path: &Path) -> std::io::Result<Self> {
        Self::from_metadata(&fs::metadata(path)?)
    }

    fn from_metadata(metadata: &Metadata) -> std::io::Result<Self> {
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            Some((metadata.dev(), metadata.ino()))
        };
        #[cfg(not(unix))]
        let identity = None;

        Ok(Self {
            len: metadata.len(),
            modified_ns: metadata
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            identity,
        })
    }
}

#[derive(Debug, Default)]
pub struct Sources {
    pub codex_home: Option<PathBuf>,
    pub antigravity_roots: Vec<PathBuf>,
}

impl Sources {
    pub fn local() -> Result<Self> {
        let home = env::home_dir().context("cannot find the current user profile")?;
        let codex_home = env::var_os("CODEX_HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"));
        let t3_home = env::var_os("T3CODE_HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".t3"));
        let antigravity_roots = antigravity::discover_roots(&home.join(".gemini"), &t3_home);
        Ok(Self {
            codex_home: sources::discovery_candidate(&codex_home).then_some(codex_home),
            antigravity_roots,
        })
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct ImportStats {
    pub scanned: usize,
    pub unchanged: usize,
    pub failed: usize,
    pub rows_changed: usize,
    pub malformed_records: usize,
    pub oversized_records: usize,
    pub missing_timestamps: usize,
    pub errors: Vec<String>,
}

impl ImportStats {
    fn failure(&mut self, path: &Path, error: impl std::fmt::Display) {
        self.failed += 1;
        self.errors.push(format!("{}: {error}", path.display()));
    }

    fn imported(&mut self, result: Result<Option<Imported>>, path: &Path) {
        match result {
            Ok(Some(imported)) => {
                self.scanned += 1;
                self.rows_changed += imported.rows_changed;
                self.malformed_records += imported.malformed_records;
                self.oversized_records += imported.oversized_records;
                self.missing_timestamps += imported.missing_timestamps;
            }
            Ok(None) => self.unchanged += 1,
            Err(error) => self.failure(path, format_args!("{error:#}")),
        }
    }
}

#[derive(Debug, Default)]
struct Imported {
    rows_changed: usize,
    malformed_records: usize,
    oversized_records: usize,
    missing_timestamps: usize,
}

#[derive(Debug, Default, Serialize)]
pub struct SyncReport {
    pub antigravity: ImportStats,
    pub codex: ImportStats,
}
