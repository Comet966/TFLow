use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::store::prepare_usage;
use crate::{ImportStats, Platform, Sources, SyncReport, UsageStore, antigravity, codex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceDiscovery {
    Found,
    NotFound,
    Unavailable,
}

#[derive(Debug, Serialize)]
pub struct SourceLocation {
    pub path: String,
    pub discovery: SourceDiscovery,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceSyncState {
    Succeeded,
    Partial,
    Failed,
    NotFound,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct SourceSync {
    pub state: SourceSyncState,
    pub started_ms: i64,
    pub finished_ms: i64,
    pub stats: ImportStats,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct SourceProgress {
    pub started_ms: i64,
    pub initial_import: bool,
    pub processed: usize,
    pub failed: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct SourceCoverage {
    pub first_observed_ms: i64,
    pub last_observed_ms: i64,
    pub observed_records: i64,
}

#[derive(Debug, Serialize)]
pub struct SourceStatus {
    pub platform: Platform,
    pub discovery: SourceDiscovery,
    pub locations: Vec<SourceLocation>,
    pub coverage: Option<SourceCoverage>,
    pub last_success_ms: Option<i64>,
    pub last_sync: Option<SourceSync>,
}

impl UsageStore {
    /// Combines current discovery, imported history and the last completed scan of one platform.
    pub fn source_status(&self, sources: &Sources, platform: Platform) -> Result<SourceStatus> {
        let locations = inspect(sources, platform);
        let discovery = discovery(&locations);
        let snapshot = self.connection.unchecked_transaction()?;
        let saved: Option<(String, Option<i64>)> = snapshot
            .query_row(
                "SELECT last_run, last_success_ms FROM source_sync_runs WHERE platform = ?",
                [platform.name()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (last_sync, last_success_ms) = match saved {
            Some((run, success)) => (Some(serde_json::from_str(&run)?), success),
            None => (None, None),
        };
        let coverage = {
            let mut statement = prepare_usage(
                &snapshot,
                "SELECT min(at_ms), max(at_ms), count(*) FROM canonical
                 WHERE platform = ?3 GROUP BY platform",
            )?;
            statement
                .query_row(params![i64::MIN, i64::MAX, platform.name()], |row| {
                    Ok(SourceCoverage {
                        first_observed_ms: row.get(0)?,
                        last_observed_ms: row.get(1)?,
                        observed_records: row.get(2)?,
                    })
                })
                .optional()?
        };
        snapshot.commit()?;
        Ok(SourceStatus {
            platform,
            discovery,
            locations: locations
                .into_iter()
                .map(|(_, location)| location)
                .collect(),
            coverage,
            last_success_ms,
            last_sync,
        })
    }

    /// Scans one platform, persisting its result independently from the other platform.
    pub fn sync_platform(&mut self, sources: &Sources, platform: Platform) -> Result<SourceSync> {
        self.sync_platform_with_progress(sources, platform, |_| {})
    }

    pub fn sync_platform_with_progress(
        &mut self,
        sources: &Sources,
        platform: Platform,
        mut progress: impl FnMut(SourceProgress),
    ) -> Result<SourceSync> {
        let started_ms = now_ms()?;
        let initial_import = !self.connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM source_state WHERE platform = ?)",
            [platform.name()],
            |row| row.get::<_, bool>(0),
        )?;
        let mut update = |stats: &ImportStats| {
            progress(SourceProgress {
                started_ms,
                initial_import,
                processed: stats.scanned + stats.unchanged + stats.failed,
                failed: stats.failed,
            })
        };
        let locations = inspect(sources, platform);
        let discovery = discovery(&locations);
        let mut stats = ImportStats::default();
        update(&stats);
        for (path, location) in locations {
            match (location.discovery, platform) {
                (SourceDiscovery::Found, Platform::Antigravity) => {
                    antigravity::sync(&mut self.connection, &path, &mut stats, &mut update);
                }
                (SourceDiscovery::Found, Platform::Codex) => {
                    codex::sync(&mut self.connection, &path, &mut stats, &mut update);
                }
                _ => stats.failure(
                    &path,
                    location.error.as_deref().unwrap_or("source is unavailable"),
                ),
            }
        }
        update(&stats);
        let state = match discovery {
            SourceDiscovery::NotFound => SourceSyncState::NotFound,
            _ if stats.failed > 0 && stats.scanned + stats.unchanged == 0 => {
                SourceSyncState::Failed
            }
            _ if stats.failed > 0
                || stats.malformed_records > 0
                || stats.oversized_records > 0
                || stats.missing_timestamps > 0 =>
            {
                SourceSyncState::Partial
            }
            _ => SourceSyncState::Succeeded,
        };
        let finished_ms = now_ms()?.max(started_ms);
        let report = SourceSync {
            state,
            started_ms,
            finished_ms,
            stats,
        };
        let success = (state == SourceSyncState::Succeeded).then_some(finished_ms);
        self.connection.execute(
            "INSERT INTO source_sync_runs (platform, last_run, finished_ms, last_success_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(platform) DO UPDATE SET
                last_run = CASE WHEN excluded.finished_ms >= source_sync_runs.finished_ms
                    THEN excluded.last_run ELSE source_sync_runs.last_run END,
                finished_ms = max(source_sync_runs.finished_ms, excluded.finished_ms),
                last_success_ms = CASE WHEN excluded.last_success_ms IS NOT NULL
                    AND (source_sync_runs.last_success_ms IS NULL
                        OR excluded.last_success_ms > source_sync_runs.last_success_ms)
                    THEN excluded.last_success_ms ELSE source_sync_runs.last_success_ms END",
            params![
                platform.name(),
                serde_json::to_string(&report)?,
                finished_ms,
                success
            ],
        )?;
        Ok(report)
    }

    pub fn sync(&mut self, sources: &Sources) -> SyncReport {
        self.sync_selected(sources, None)
    }

    /// Preserves sync's per-platform report shape for existing callers.
    pub fn sync_selected(&mut self, sources: &Sources, selected: Option<Platform>) -> SyncReport {
        let mut report = SyncReport::default();
        for (platform, stats) in [
            (Platform::Antigravity, &mut report.antigravity),
            (Platform::Codex, &mut report.codex),
        ] {
            if selected.is_none_or(|selected| selected == platform) {
                match self.sync_platform(sources, platform) {
                    Ok(run) => *stats = run.stats,
                    Err(error) => stats.failure(Path::new(platform.name()), error),
                }
            }
        }
        report
    }
}

pub(crate) fn discovery_candidate(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(_) => true,
        Err(error) => error.kind() != ErrorKind::NotFound,
    }
}

fn inspect(sources: &Sources, platform: Platform) -> Vec<(PathBuf, SourceLocation)> {
    let mut paths: Vec<_> = match platform {
        Platform::Codex => sources.codex_home.iter().cloned().collect(),
        Platform::Antigravity => sources
            .antigravity_roots
            .iter()
            .map(|root| {
                if root.file_name().is_some_and(|name| name == "conversations") {
                    root.clone()
                } else {
                    root.join("conversations")
                }
            })
            .collect(),
    };
    paths.sort_unstable();
    paths.dedup();
    paths
        .into_iter()
        .map(|path| {
            let (discovery, error) = match fs::metadata(&path) {
                Ok(metadata) if metadata.is_dir() => (SourceDiscovery::Found, None),
                Ok(_) => (
                    SourceDiscovery::Unavailable,
                    Some("source location is not a directory".into()),
                ),
                Err(error) => (
                    if error.kind() == ErrorKind::NotFound {
                        SourceDiscovery::NotFound
                    } else {
                        SourceDiscovery::Unavailable
                    },
                    Some(error.to_string()),
                ),
            };
            let location = SourceLocation {
                path: path.to_string_lossy().into_owned(),
                discovery,
                error,
            };
            (path, location)
        })
        .collect()
}

fn discovery(locations: &[(PathBuf, SourceLocation)]) -> SourceDiscovery {
    [SourceDiscovery::Found, SourceDiscovery::Unavailable]
        .into_iter()
        .find(|state| {
            locations
                .iter()
                .any(|(_, location)| location.discovery == *state)
        })
        .unwrap_or(SourceDiscovery::NotFound)
}

fn now_ms() -> Result<i64> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}
