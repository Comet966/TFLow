//! Tauri 2 bridge for the local usage dashboard.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use agent_usage::{
    AppearancePreferences, CurrentAccount, DAY_MS, DailyPeriod, DailyUsage, HealthReport,
    HourlyUsage, LiveSpeed, Platform, QuotaStatus, RequestCursor, RequestDetail, RequestPage,
    SessionActivity, SourceProgress, SourceStatus, SourceSync, Sources, SpeedPoint, Tz,
    UsageCostReport, UsageFilter, UsageHeatmap, UsageStore, current_account,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Builder, Emitter, Manager, RunEvent, Runtime, State};

const PLATFORMS: [Platform; 2] = [Platform::Codex, Platform::Antigravity];
type CommandResult<T> = Result<T, String>;

#[derive(Clone)]
pub struct BackendOptions {
    pub database: Option<PathBuf>,
    pub source_interval: Option<Duration>,
    pub quota_interval: Option<Duration>,
}

impl Default for BackendOptions {
    fn default() -> Self {
        Self {
            database: None,
            source_interval: Some(Duration::from_secs(2)),
            quota_interval: Some(Duration::from_secs(300)),
        }
    }
}

#[derive(Clone)]
struct Backend {
    database: PathBuf,
    progress: Arc<Mutex<BTreeMap<Platform, Option<SourceProgress>>>>,
    shutdown: Arc<(Mutex<bool>, Condvar)>,
}

impl Backend {
    fn new(database: PathBuf) -> Self {
        Self {
            database,
            progress: Default::default(),
            shutdown: Default::default(),
        }
    }

    fn open(&self) -> CommandResult<UsageStore> {
        UsageStore::open_existing(&self.database).map_err(error)
    }

    fn wait(&self, interval: Duration) -> bool {
        let (lock, signal) = &*self.shutdown;
        let stopped = lock.lock().unwrap();
        !*signal
            .wait_timeout_while(stopped, interval, |stopped| !*stopped)
            .unwrap()
            .0
    }

    fn stop(&self) {
        let (lock, signal) = &*self.shutdown;
        *lock.lock().unwrap() = true;
        signal.notify_all();
    }
}

#[derive(Deserialize)]
struct Query {
    platform: Option<Platform>,
    model: Option<String>,
    end_ms: Option<i64>,
    timezone: Option<String>,
}

impl Query {
    fn end(&self) -> CommandResult<i64> {
        if let Some(end) = self.end_ms {
            return Ok(end);
        }
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(error)?;
        i64::try_from(elapsed.as_millis()).map_err(error)
    }

    fn rolling_start(&self, end: i64) -> CommandResult<i64> {
        end.checked_sub(DAY_MS)
            .ok_or_else(|| "invalid query time range".into())
    }

    fn timezone(&self) -> CommandResult<Tz> {
        self.timezone
            .as_deref()
            .map(str::parse)
            .transpose()
            .map(|tz| tz.unwrap_or(Tz::UTC))
            .map_err(error)
    }

    fn filter(&self) -> UsageFilter<'_> {
        UsageFilter {
            platform: self.platform,
            model: self.model.as_deref(),
        }
    }
}

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

async fn read<T: Send + 'static>(
    state: State<'_, Backend>,
    read: impl FnOnce(UsageStore) -> CommandResult<T> + Send + 'static,
) -> CommandResult<T> {
    let backend = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || read(backend.open()?))
        .await
        .map_err(error)?
}

#[tauri::command]
async fn daily(
    state: State<'_, Backend>,
    query: Query,
    period: Option<String>,
    date: Option<String>,
) -> CommandResult<DailyUsage> {
    let period = match (period.as_deref(), date) {
        (None, Some(date)) => DailyPeriod::Date(date.parse().map_err(error)?),
        (None | Some("today"), None) => DailyPeriod::Today,
        (Some("7d"), None) => DailyPeriod::Last7Days,
        (Some("30d"), None) => DailyPeriod::Last30Days,
        _ => return Err("invalid usage period or date".into()),
    };
    read(state, move |store| {
        store
            .daily_usage(query.end()?, query.timezone()?, period, query.filter())
            .map_err(error)
    })
    .await
}

#[tauri::command]
async fn hourly(state: State<'_, Backend>, query: Query) -> CommandResult<HourlyUsage> {
    read(state, move |store| {
        store
            .hourly_usage(query.end()?, query.timezone()?, query.filter())
            .map_err(error)
    })
    .await
}

#[tauri::command]
async fn heatmap(state: State<'_, Backend>, query: Query) -> CommandResult<UsageHeatmap> {
    read(state, move |store| {
        store
            .annual_heatmap(query.end()?, query.timezone()?, query.filter())
            .map_err(error)
    })
    .await
}

#[tauri::command]
async fn health(
    state: State<'_, Backend>,
    query: Query,
    limit: Option<usize>,
) -> CommandResult<HealthReport> {
    read(state, move |store| {
        store
            .model_health_in_timezone(
                query.end()?,
                query.timezone()?,
                query.filter(),
                limit.unwrap_or(20),
            )
            .map_err(error)
    })
    .await
}

#[tauri::command]
async fn cost(
    state: State<'_, Backend>,
    query: Query,
    start_ms: Option<i64>,
) -> CommandResult<UsageCostReport> {
    read(state, move |store| {
        let end = query.end()?;
        let start = match start_ms {
            Some(start) => start,
            None => query.rolling_start(end)?,
        };
        store.usage_cost(start, end, query.filter()).map_err(error)
    })
    .await
}

#[tauri::command]
async fn requests(
    state: State<'_, Backend>,
    query: Query,
    limit: Option<usize>,
    cursor: Option<RequestCursor>,
) -> CommandResult<RequestPage> {
    read(state, move |store| {
        let end = query.end()?;
        store
            .request_page(
                query.rolling_start(end)?,
                end,
                query.filter(),
                limit.unwrap_or(50),
                cursor.as_ref(),
            )
            .map_err(error)
    })
    .await
}

#[tauri::command]
async fn request_detail(
    state: State<'_, Backend>,
    platform: Platform,
    key: String,
) -> CommandResult<Option<RequestDetail>> {
    read(state, move |store| {
        store.request_detail(platform, &key).map_err(error)
    })
    .await
}

#[derive(Serialize)]
struct ActivitySnapshot {
    sessions: Vec<SessionActivity>,
    live: Vec<LiveSpeed>,
    series: Vec<SpeedPoint>,
}

#[tauri::command]
async fn activity(
    state: State<'_, Backend>,
    query: Query,
    seconds: Option<u32>,
) -> CommandResult<ActivitySnapshot> {
    read(state, move |store| {
        let end = query.end()?;
        let filter = query.filter();
        Ok(ActivitySnapshot {
            sessions: store.session_activity(end, filter).map_err(error)?,
            live: store.live_speeds(end, filter).map_err(error)?,
            series: store
                .speed_series(end, seconds.unwrap_or(60), filter)
                .map_err(error)?,
        })
    })
    .await
}

#[derive(Serialize)]
struct SourceSnapshot {
    status: SourceStatus,
    syncing: bool,
    progress: Option<SourceProgress>,
}

#[tauri::command]
async fn sources(
    state: State<'_, Backend>,
    platform: Option<Platform>,
) -> CommandResult<Vec<SourceSnapshot>> {
    let backend = state.inner().clone();
    read(state, move |store| {
        let sources = Sources::local().map_err(error)?;
        PLATFORMS
            .into_iter()
            .filter(|p| platform.is_none_or(|selected| selected == *p))
            .map(|p| {
                let status = store.source_status(&sources, p).map_err(error)?;
                let progress = backend.progress.lock().unwrap().get(&p).copied();
                Ok(SourceSnapshot {
                    status,
                    syncing: progress.is_some(),
                    progress: progress.flatten(),
                })
            })
            .collect()
    })
    .await
}

#[derive(Clone, Serialize)]
struct SourceEvent<'a> {
    platform: Platform,
    running: bool,
    progress: Option<SourceProgress>,
    error: Option<&'a str>,
}

fn sync_source_now<R: Runtime>(
    app: &AppHandle<R>,
    backend: &Backend,
    platform: Platform,
) -> CommandResult<SourceSync> {
    {
        let mut progress = backend.progress.lock().unwrap();
        if progress.contains_key(&platform) {
            return Err("source sync already running".into());
        }
        progress.insert(platform, None);
    }
    let mut last_event = None;
    let result: CommandResult<SourceSync> = (|| {
        let sources = Sources::local().map_err(error)?;
        backend
            .open()?
            .sync_platform_with_progress(&sources, platform, |progress| {
                backend
                    .progress
                    .lock()
                    .unwrap()
                    .insert(platform, Some(progress));
                if last_event
                    .is_none_or(|last: Instant| last.elapsed() >= Duration::from_millis(150))
                {
                    last_event = Some(Instant::now());
                    let _ = app.emit(
                        "agent-usage://source",
                        SourceEvent {
                            platform,
                            running: true,
                            progress: Some(progress),
                            error: None,
                        },
                    );
                }
            })
            .map_err(error)
    })();
    backend.progress.lock().unwrap().remove(&platform);
    let _ = app.emit(
        "agent-usage://source",
        SourceEvent {
            platform,
            running: false,
            progress: None,
            error: result.as_ref().err().map(String::as_str),
        },
    );
    result
}

#[tauri::command]
async fn sync_source<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, Backend>,
    platform: Platform,
) -> CommandResult<SourceSync> {
    let backend = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || sync_source_now(&app, &backend, platform))
        .await
        .map_err(error)?
}

#[tauri::command]
async fn quota(state: State<'_, Backend>, platform: Platform) -> CommandResult<QuotaStatus> {
    read(state, move |store| {
        store.quota_status(platform).map_err(error)
    })
    .await
}

fn refresh_quota_now<R: Runtime>(
    app: &AppHandle<R>,
    backend: &Backend,
    platform: Platform,
) -> CommandResult<QuotaStatus> {
    let result = backend
        .open()
        .and_then(|store| store.refresh_quota(platform).map_err(error));
    let _ = app.emit("agent-usage://quota", platform);
    result
}

#[tauri::command]
async fn refresh_quota<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, Backend>,
    platform: Platform,
) -> CommandResult<QuotaStatus> {
    let backend = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || refresh_quota_now(&app, &backend, platform))
        .await
        .map_err(error)?
}

#[tauri::command]
async fn account(platform: Platform) -> CommandResult<Option<CurrentAccount>> {
    tauri::async_runtime::spawn_blocking(move || current_account(platform).map_err(error))
        .await
        .map_err(error)?
}

#[tauri::command]
async fn appearance(state: State<'_, Backend>) -> CommandResult<AppearancePreferences> {
    read(state, |store| store.appearance().map_err(error)).await
}

#[tauri::command]
async fn save_appearance(
    state: State<'_, Backend>,
    preferences: AppearancePreferences,
) -> CommandResult<()> {
    read(state, move |store| {
        store.save_appearance(&preferences).map_err(error)
    })
    .await
}

fn start_worker<R: Runtime>(
    app: AppHandle<R>,
    backend: Backend,
    interval: Duration,
    operation: impl Fn(&AppHandle<R>, &Backend, Platform) + Send + 'static,
) {
    let interval = interval.max(Duration::from_secs(1));
    tauri::async_runtime::spawn_blocking(move || {
        loop {
            for platform in PLATFORMS {
                if *backend.shutdown.0.lock().unwrap() {
                    return;
                }
                operation(&app, &backend, platform);
            }
            if !backend.wait(interval) {
                return;
            }
        }
    });
}

/// Registers local application commands and the background worker lifecycle.
pub fn attach<R: Runtime>(builder: Builder<R>, options: BackendOptions) -> Builder<R> {
    builder
        .plugin(
            tauri::plugin::Builder::<R, ()>::new("agent-usage-lifecycle")
                .setup(move |app, _| {
                    let database = match options.database {
                        Some(path) => path,
                        None => app.path().app_data_dir()?.join("usage.sqlite3"),
                    };
                    if let Some(parent) = database
                        .parent()
                        .filter(|parent| !parent.as_os_str().is_empty())
                    {
                        std::fs::create_dir_all(parent)?;
                    }
                    UsageStore::open(&database).map_err(|e| std::io::Error::other(error(e)))?;
                    let backend = Backend::new(database);
                    app.manage(backend.clone());
                    if let Some(interval) = options.source_interval {
                        start_worker(app.clone(), backend.clone(), interval, |app, backend, p| {
                            let _ = sync_source_now(app, backend, p);
                        });
                    }
                    if let Some(interval) = options.quota_interval {
                        start_worker(app.clone(), backend, interval, |app, backend, p| {
                            let _ = refresh_quota_now(app, backend, p);
                        });
                    }
                    Ok(())
                })
                .on_event(|app, event| {
                    if matches!(event, RunEvent::Exit)
                        && let Some(backend) = app.try_state::<Backend>()
                    {
                        backend.stop();
                    }
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            daily,
            hourly,
            heatmap,
            health,
            cost,
            requests,
            request_detail,
            activity,
            sources,
            sync_source,
            quota,
            refresh_quota,
            account,
            appearance,
            save_appearance,
        ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_worker_checks_each_platform_and_stops_on_signal() {
        let app = tauri::test::mock_app();
        let backend = Backend::new(PathBuf::from("unused"));
        let (sent, received) = std::sync::mpsc::channel();
        start_worker(
            app.handle().clone(),
            backend.clone(),
            Duration::from_secs(60),
            move |_, _, platform| {
                sent.send(platform).unwrap();
            },
        );
        assert_eq!(
            received.recv_timeout(Duration::from_secs(3)).unwrap(),
            Platform::Codex
        );
        assert_eq!(
            received.recv_timeout(Duration::from_secs(3)).unwrap(),
            Platform::Antigravity
        );
        backend.stop();
        assert_eq!(
            received.recv_timeout(Duration::from_secs(3)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
