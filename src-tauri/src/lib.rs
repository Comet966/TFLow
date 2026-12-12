//! Tauri 2 bridge for the local usage dashboard.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use agent_usage::{
    ActivitySnapshot, AppearancePreferences, CurrentAccount, DAY_MS, DailyPeriod, DailyUsage,
    HealthReport, HourlyUsage, LiveSpeed, LiveSpeedSummary, Platform, QuotaStatus, RequestCursor,
    RequestDetail, RequestPage, SourceProgress, SourceStatus, SourceSync, Sources, Tz,
    UsageCostReport, UsageFilter, UsageHeatmap, UsageStore, current_account,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Builder, Emitter, Manager, RunEvent, Runtime, State};

mod preferences;

#[cfg(all(feature = "desktop", target_os = "macos"))]
pub mod menu_bar;

const PLATFORMS: [Platform; 2] = [Platform::Codex, Platform::Antigravity];
const SOURCE_SYNC_INTERVAL: Duration = Duration::from_millis(500);
type CommandResult<T> = Result<T, String>;

#[derive(Clone)]
pub struct BackendOptions {
    pub database: Option<PathBuf>,
    pub preferences_file: Option<PathBuf>,
    pub source_interval: Option<Duration>,
    pub quota_interval: Option<Duration>,
}

impl Default for BackendOptions {
    fn default() -> Self {
        Self {
            database: None,
            preferences_file: None,
            source_interval: Some(SOURCE_SYNC_INTERVAL),
            quota_interval: Some(Duration::from_secs(300)),
        }
    }
}

#[derive(Clone)]
struct Backend {
    database: PathBuf,
    preferences_file: PathBuf,
    progress: Arc<Mutex<BTreeMap<Platform, Option<SourceProgress>>>>,
    shutdown: Arc<(Mutex<bool>, Condvar)>,
}

impl Backend {
    fn new(database: PathBuf, preferences_file: PathBuf) -> Self {
        Self {
            database,
            preferences_file,
            progress: Default::default(),
            shutdown: Default::default(),
        }
    }

    fn open(&self) -> CommandResult<UsageStore> {
        UsageStore::open_existing(&self.database).map_err(error)
    }

    fn appearance(&self) -> CommandResult<AppearancePreferences> {
        preferences::read(&self.preferences_file)
    }

    fn wait(&self, interval: Duration) -> bool {
        let (lock, signal) = &*self.shutdown;
        let stopped = lock.lock().unwrap();
        !*signal
            .wait_timeout_while(stopped, interval, |stopped| !*stopped)
            .unwrap()
            .0
    }

    fn wait_for_next_tick(&self, started: Instant, interval: Duration) -> bool {
        // If work exceeded the interval, leave time before trying again.
        let remaining = interval
            .checked_sub(started.elapsed())
            .filter(|delay| !delay.is_zero());
        self.wait(remaining.unwrap_or(interval))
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

#[tauri::command]
async fn activity(
    state: State<'_, Backend>,
    query: Query,
    seconds: Option<u32>,
) -> CommandResult<ActivitySnapshot> {
    read(state, move |store| {
        store
            .live_activity_snapshot(query.end()?, seconds.unwrap_or(60), query.filter())
            .map_err(error)
    })
    .await
}

#[tauri::command]
async fn live_speeds(state: State<'_, Backend>, query: Query) -> CommandResult<Vec<LiveSpeed>> {
    read(state, move |store| {
        store
            .live_speeds(query.end()?, query.filter())
            .map_err(error)
    })
    .await
}

#[tauri::command]
async fn live_speed_summary(
    state: State<'_, Backend>,
    query: Query,
) -> CommandResult<LiveSpeedSummary> {
    read(state, move |store| {
        store
            .live_speed_summary(query.end()?, query.filter())
            .map_err(error)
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
    manual: bool,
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
                if !(manual || progress.initial_import)
                    || last_event
                        .is_some_and(|last: Instant| last.elapsed() < Duration::from_millis(150))
                {
                    return;
                }
                last_event = Some(Instant::now());
                backend
                    .progress
                    .lock()
                    .unwrap()
                    .insert(platform, Some(progress));
                let _ = app.emit(
                    "agent-usage://source",
                    SourceEvent {
                        platform,
                        running: true,
                        progress: Some(progress),
                        error: None,
                    },
                );
            })
            .map_err(error)
    })();
    backend.progress.lock().unwrap().remove(&platform);
    if manual || last_event.is_some() {
        let _ = app.emit(
            "agent-usage://source",
            SourceEvent {
                platform,
                running: false,
                progress: None,
                error: result.as_ref().err().map(String::as_str),
            },
        );
    }
    result
}

#[tauri::command]
async fn sync_source<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, Backend>,
    platform: Platform,
) -> CommandResult<SourceSync> {
    let backend = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || sync_source_now(&app, &backend, platform, true))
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
    let backend = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || backend.appearance())
        .await
        .map_err(error)?
}

#[tauri::command]
async fn save_appearance<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, Backend>,
    preferences: AppearancePreferences,
) -> CommandResult<()> {
    let path = state.preferences_file.clone();
    let theme = preferences.theme;
    tauri::async_runtime::spawn_blocking(move || preferences::save(&path, &preferences))
        .await
        .map_err(error)??;
    apply_native_theme(&app, theme);
    Ok(())
}

fn apply_native_theme<R: Runtime>(app: &AppHandle<R>, mode: agent_usage::ThemeMode) {
    use agent_usage::ThemeMode;
    use tauri::{Theme, window::Color};

    let (theme, background) = match mode {
        ThemeMode::System => (None, None),
        ThemeMode::Light => (Some(Theme::Light), Some(Color(244, 247, 251, 255))),
        ThemeMode::Dark => (Some(Theme::Dark), Some(Color(20, 30, 42, 255))),
    };
    if let Some(window) = app.get_webview_window("main") {
        if let Err(issue) = window.set_theme(theme) {
            eprintln!("Agent Usage window appearance: {issue}");
        }
        if let Err(issue) = window.set_background_color(background) {
            eprintln!("Agent Usage window background: {issue}");
        }
    }
}

fn start_worker<R: Runtime>(
    app: AppHandle<R>,
    backend: Backend,
    interval: Duration,
    operation: impl Fn(&AppHandle<R>, &Backend, Platform) + Send + 'static,
) {
    let interval = interval.max(SOURCE_SYNC_INTERVAL);
    tauri::async_runtime::spawn_blocking(move || {
        loop {
            let started = Instant::now();
            for platform in PLATFORMS {
                if *backend.shutdown.0.lock().unwrap() {
                    return;
                }
                operation(&app, &backend, platform);
            }
            if !backend.wait_for_next_tick(started, interval) {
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
                    let preferences_file = match options.preferences_file {
                        Some(path) => path,
                        None => app.path().app_config_dir()?.join("preferences.json"),
                    };
                    if let Some(parent) = database
                        .parent()
                        .filter(|parent| !parent.as_os_str().is_empty())
                    {
                        std::fs::create_dir_all(parent)?;
                    }
                    let store =
                        UsageStore::open(&database).map_err(|e| std::io::Error::other(error(e)))?;
                    if let Err(error) = store.enable_write_ahead_logging() {
                        eprintln!("Agent Usage SQLite journal: {error}");
                    }
                    if let Err(issue) = preferences::migrate(&preferences_file, &store) {
                        eprintln!("Agent Usage settings migration: {issue}");
                    }
                    drop(store);
                    let backend = Backend::new(database, preferences_file);
                    app.manage(backend.clone());
                    let first_scan_pending =
                        Arc::new(AtomicBool::new(options.source_interval.is_some()));
                    if let Some(interval) = options.source_interval {
                        let pending = first_scan_pending.clone();
                        start_worker(
                            app.clone(),
                            backend.clone(),
                            interval,
                            move |app, backend, p| {
                                let _ = sync_source_now(app, backend, p, false);
                                if p == Platform::Antigravity {
                                    pending.store(false, Ordering::Release);
                                }
                            },
                        );
                    }
                    if let Some(interval) = options.quota_interval {
                        start_worker(app.clone(), backend, interval, move |app, backend, p| {
                            // Give the first history import priority over quota snapshot writes.
                            while first_scan_pending.load(Ordering::Acquire) {
                                if !backend.wait(Duration::from_millis(250)) {
                                    return;
                                }
                            }
                            if let Err(error) = refresh_quota_now(app, backend, p) {
                                eprintln!("Agent Usage {p:?} quota snapshot: {error}");
                            }
                        });
                    }
                    Ok(())
                })
                .on_event(|app, event| {
                    let Some(backend) = app.try_state::<Backend>() else {
                        return;
                    };
                    match event {
                        RunEvent::Ready => {
                            if let Ok(saved) = backend.appearance() {
                                apply_native_theme(app, saved.theme);
                            }
                            // AppKit status items require the main event loop to be running.
                            #[cfg(all(feature = "desktop", target_os = "macos"))]
                            if let Err(error) = menu_bar::attach(app, backend.inner().clone()) {
                                eprintln!("TFLow menu bar unavailable: {error}");
                            }
                        }
                        RunEvent::Exit => backend.stop(),
                        _ => (),
                    };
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
            live_speeds,
            live_speed_summary,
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
        let backend = Backend::new(PathBuf::from("unused"), PathBuf::from("unused-preferences"));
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
