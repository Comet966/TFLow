use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use chrono::DateTime;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Platform, UsageStore};

const CLIENT_TIMEOUT: Duration = Duration::from_secs(20);
const REFRESH_LEASE_MS: i64 = 30_000;
const MAX_OUTPUT: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaBucket {
    pub group_id: String,
    pub group_name: Option<String>,
    pub bucket_id: String,
    pub window: Option<String>,
    pub window_minutes: Option<i64>,
    pub remaining_percent: f64,
    pub reset_at_ms: Option<i64>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaState {
    NeverRefreshed,
    Refreshing,
    Fresh,
    Stale,
    Unavailable,
}

#[derive(Debug, Serialize)]
pub struct QuotaStatus {
    pub platform: Platform,
    pub source: &'static str,
    pub state: QuotaState,
    pub last_attempt_ms: Option<i64>,
    pub last_success_ms: Option<i64>,
    pub buckets: Vec<QuotaBucket>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CurrentAccount {
    pub kind: String,
    pub email: Option<String>,
}

/// Reads the current client identity on demand without persisting personal identifiers.
pub fn current_account(platform: Platform) -> Result<Option<CurrentAccount>> {
    if platform != Platform::Codex {
        return Ok(None);
    }
    let mut client = codex_client()?;
    client.send(json!({"id": 2, "method": "account/read", "params": {"refreshToken": false}}))?;
    let result = client.rpc_result(2)?;
    Ok(result.get("account").and_then(|account| {
        Some(CurrentAccount {
            kind: account.get("type")?.as_str()?.to_owned(),
            email: account
                .get("email")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }))
}

impl UsageStore {
    pub fn quota_status(&self, platform: Platform) -> Result<QuotaStatus> {
        let source = match platform {
            Platform::Codex => "codex_app_server",
            Platform::Antigravity => "agy_cli",
        };
        let mut status = QuotaStatus {
            platform,
            source,
            state: QuotaState::NeverRefreshed,
            last_attempt_ms: None,
            last_success_ms: None,
            buckets: Vec::new(),
            error: None,
        };
        let entry = self
            .connection
            .query_row(
                "SELECT started_ms, finished_ms, updated_ms, buckets, error
             FROM quota_snapshots WHERE platform = ?",
                [platform.name()],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()?;
        if let Some((started, finished, updated, buckets, error)) = entry {
            status.last_attempt_ms = Some(started);
            status.last_success_ms = updated;
            if let Some(buckets) = buckets {
                status.buckets =
                    serde_json::from_str(&buckets).context("invalid stored quota snapshot")?;
            }
            status.error = error;
            if finished.is_none() {
                if now_ms()? - started < REFRESH_LEASE_MS {
                    status.state = QuotaState::Refreshing;
                    return Ok(status);
                }
                status.error = Some("quota refresh was interrupted".into());
            }
            status.state = match (status.error.is_some(), updated.is_some()) {
                (false, true) => QuotaState::Fresh,
                (true, true) => QuotaState::Stale,
                (_, false) => QuotaState::Unavailable,
            };
        }
        Ok(status)
    }

    /// Queries the selected client's existing login and updates its local quota snapshot.
    pub fn refresh_quota(&self, platform: Platform) -> Result<QuotaStatus> {
        self.refresh_quota_with(platform, || match platform {
            Platform::Codex => codex_quota(),
            Platform::Antigravity => antigravity_quota(),
        })
    }

    fn refresh_quota_with(
        &self,
        platform: Platform,
        fetch: impl FnOnce() -> Result<Vec<QuotaBucket>>,
    ) -> Result<QuotaStatus> {
        let started = now_ms()?;
        let changed = self.connection.execute(
            "INSERT INTO quota_snapshots (platform, started_ms) VALUES (?1, ?2)
             ON CONFLICT(platform) DO UPDATE SET started_ms = excluded.started_ms,
                finished_ms = NULL, error = NULL
             WHERE quota_snapshots.finished_ms IS NOT NULL OR quota_snapshots.started_ms <= ?3",
            params![platform.name(), started, started - REFRESH_LEASE_MS],
        )?;
        if changed == 0 {
            return self.quota_status(platform);
        }
        let result = fetch().and_then(|buckets| {
            ensure!(!buckets.is_empty(), "client returned no quota buckets");
            Ok(serde_json::to_string(&buckets)?)
        });
        let finished = now_ms()?;
        match result {
            Ok(buckets) => self.connection.execute(
                "UPDATE quota_snapshots SET finished_ms = ?3, updated_ms = ?3, buckets = ?4
                 WHERE platform = ?1 AND started_ms = ?2",
                params![platform.name(), started, finished, buckets],
            )?,
            Err(error) => self.connection.execute(
                "UPDATE quota_snapshots SET finished_ms = ?3, error = ?4
                 WHERE platform = ?1 AND started_ms = ?2",
                params![platform.name(), started, finished, error.to_string()],
            )?,
        };
        self.quota_status(platform)
    }
}

fn now_ms() -> Result<i64> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexLimits {
    rate_limits: Option<CodexGroup>,
    rate_limits_by_limit_id: Option<BTreeMap<String, CodexGroup>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexGroup {
    limit_id: Option<String>,
    limit_name: Option<String>,
    primary: Option<CodexWindow>,
    secondary: Option<CodexWindow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexWindow {
    used_percent: f64,
    window_duration_mins: Option<i64>,
    resets_at: Option<i64>,
}

fn parse_codex(payload: Value) -> Result<Vec<QuotaBucket>> {
    let data: CodexLimits =
        serde_json::from_value(payload).context("invalid Codex quota response")?;
    let groups = data
        .rate_limits_by_limit_id
        .filter(|map| !map.is_empty())
        .unwrap_or_else(|| {
            data.rate_limits
                .into_iter()
                .map(|group| ("codex".to_owned(), group))
                .collect()
        });
    let mut buckets = Vec::new();
    for (key, group) in groups {
        let id = group.limit_id.unwrap_or(key);
        for (slot, window) in [("primary", group.primary), ("secondary", group.secondary)] {
            if let Some(window) = window {
                let remaining = percent(100.0 - window.used_percent)?;
                buckets.push(QuotaBucket {
                    group_id: id.clone(),
                    group_name: group.limit_name.clone(),
                    bucket_id: format!("{id}:{slot}"),
                    window: None,
                    window_minutes: window.window_duration_mins.filter(|minutes| *minutes > 0),
                    remaining_percent: remaining,
                    reset_at_ms: window
                        .resets_at
                        .filter(|seconds| *seconds > 0)
                        .and_then(|seconds| seconds.checked_mul(1000)),
                });
            }
        }
    }
    Ok(buckets)
}

#[derive(Deserialize)]
struct AgyResponse {
    status: Option<String>,
    command: AgyCommand,
}

#[derive(Deserialize)]
struct AgyCommand {
    data: AgyData,
}

#[derive(Deserialize)]
struct AgyData {
    groups: Vec<AgyGroup>,
}

#[derive(Deserialize)]
struct AgyGroup {
    #[serde(alias = "displayName", alias = "display_name")]
    name: String,
    buckets: Vec<AgyBucket>,
}

#[derive(Deserialize)]
struct AgyBucket {
    #[serde(alias = "bucket_id", alias = "bucketId")]
    id: String,
    window: Option<String>,
    #[serde(alias = "remainingFraction")]
    remaining_fraction: Option<f64>,
    #[serde(alias = "resetTime")]
    reset_time: Option<String>,
    #[serde(default, alias = "is_disabled")]
    disabled: bool,
}

fn parse_antigravity(payload: &str) -> Result<Vec<QuotaBucket>> {
    let data: AgyResponse =
        serde_json::from_str(payload).context("invalid Antigravity quota response")?;
    ensure!(
        data.status
            .as_deref()
            .is_none_or(|status| status == "SUCCESS"),
        "Antigravity quota command failed"
    );
    let mut buckets = Vec::new();
    for group in data.command.data.groups {
        for bucket in group.buckets.into_iter().filter(|bucket| !bucket.disabled) {
            let fraction = bucket
                .remaining_fraction
                .context("Antigravity quota is missing its remaining fraction")?;
            let window_minutes = match bucket.window.as_deref() {
                Some("weekly") => Some(7 * 24 * 60),
                Some("5h") => Some(5 * 60),
                _ => None,
            };
            let reset_at_ms = bucket
                .reset_time
                .as_deref()
                .filter(|time| !time.is_empty())
                .map(DateTime::parse_from_rfc3339)
                .transpose()
                .context("invalid Antigravity reset time")?
                .map(|time| time.timestamp_millis())
                .filter(|ms| *ms > 0);
            buckets.push(QuotaBucket {
                group_id: group.name.clone(),
                group_name: Some(group.name.clone()),
                bucket_id: bucket.id,
                window: bucket.window,
                window_minutes,
                remaining_percent: percent(fraction * 100.0)?,
                reset_at_ms,
            });
        }
    }
    Ok(buckets)
}

fn percent(value: f64) -> Result<f64> {
    ensure!(
        (0.0..=100.0).contains(&value),
        "client returned a quota percentage outside 0 to 100"
    );
    Ok(value)
}

fn codex_client() -> Result<Client> {
    let mut client = Client::start("codex", &["app-server"], true)?;
    client.send(json!({"id": 1, "method": "initialize", "params": {
        "clientInfo": {"name": "agent_usage", "version": env!("CARGO_PKG_VERSION")}
    }}))?;
    client.rpc_result(1)?;
    client.send(json!({"method": "initialized"}))?;
    Ok(client)
}

fn codex_quota() -> Result<Vec<QuotaBucket>> {
    let mut client = codex_client()?;
    client.send(json!({"id": 2, "method": "account/rateLimits/read"}))?;
    parse_codex(client.rpc_result(2)?)
}

fn antigravity_quota() -> Result<Vec<QuotaBucket>> {
    let client = Client::start(
        "agy",
        &[
            "--print",
            "/usage",
            "--output-format",
            "json",
            "--log-file",
            "/dev/null",
        ],
        false,
    )?;
    let mut output = String::new();
    while let Some(line) = client.next_line()? {
        ensure!(
            output.len() + line.len() <= MAX_OUTPUT,
            "Antigravity quota output is too large"
        );
        output.push_str(&line);
    }
    let mut client = client;
    loop {
        if let Some(status) = client.child.try_wait()? {
            ensure!(
                status.success(),
                "Antigravity CLI quota query failed ({status})"
            );
            break;
        }
        ensure!(
            Instant::now() < client.deadline,
            "Antigravity CLI quota query timed out"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    parse_antigravity(&output)
}

struct Client {
    child: Child,
    lines: Receiver<io::Result<String>>,
    deadline: Instant,
}

impl Client {
    fn start(name: &str, args: &[&str], writable: bool) -> Result<Self> {
        #[cfg(target_os = "macos")]
        let client_path = {
            // Finder-launched apps do not inherit the shell's PATH for CLI shims such as Codex.
            let inherited = std::env::var_os("PATH");
            let mut paths: Vec<_> = inherited
                .as_deref()
                .into_iter()
                .flat_map(std::env::split_paths)
                .collect();
            if let Some(home) = std::env::var_os("HOME") {
                paths.push(std::path::PathBuf::from(home).join(".local/bin"));
            }
            paths.extend(["/opt/homebrew/bin".into(), "/usr/local/bin".into()]);
            std::env::join_paths(paths).ok()
        };
        let spawn = |program: &std::ffi::OsStr| {
            let mut command = Command::new(program);
            #[cfg(target_os = "macos")]
            if let Some(path) = &client_path {
                command.env("PATH", path);
            }
            command
                .args(args)
                .stdin(if writable {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
        };
        let mut child = spawn(name.as_ref())
            .or_else(|error| {
                if error.kind() != io::ErrorKind::NotFound {
                    return Err(error);
                }
                let Some(home) = std::env::var_os("HOME") else {
                    return Err(error);
                };
                let local = std::path::PathBuf::from(home).join(".local/bin").join(name);
                spawn(local.as_os_str())
            })
            .with_context(|| format!("could not start {name} for quota refresh"))?;
        let stdout = child
            .stdout
            .take()
            .context("quota client stdout is unavailable")?;
        let (send, lines) = mpsc::sync_channel(8);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                let result = (&mut reader)
                    .take(MAX_OUTPUT as u64 + 1)
                    .read_line(&mut line);
                let item = match result {
                    Ok(0) => break,
                    Ok(size) if size <= MAX_OUTPUT => Ok(line),
                    Ok(_) => Err(io::Error::other("quota response line is too large")),
                    Err(error) => Err(error),
                };
                let failed = item.is_err();
                if send.send(item).is_err() || failed {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            lines,
            deadline: Instant::now() + CLIENT_TIMEOUT,
        })
    }

    fn send(&mut self, request: Value) -> Result<()> {
        let stdin = self
            .child
            .stdin
            .as_mut()
            .context("quota client stdin is unavailable")?;
        serde_json::to_writer(&mut *stdin, &request)?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        Ok(())
    }

    fn next_line(&self) -> Result<Option<String>> {
        match self
            .lines
            .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
        {
            Ok(line) => Ok(Some(line?)),
            Err(RecvTimeoutError::Disconnected) => Ok(None),
            Err(RecvTimeoutError::Timeout) => bail!("quota client timed out"),
        }
    }

    fn rpc_result(&self, id: u64) -> Result<Value> {
        while let Some(line) = self.next_line()? {
            if let Ok(mut response) = serde_json::from_str::<Value>(&line)
                && response.get("id").and_then(Value::as_u64) == Some(id)
            {
                if let Some(result) = response.get_mut("result") {
                    return Ok(result.take());
                }
                let code = response.pointer("/error/code").and_then(Value::as_i64);
                bail!("Codex App Server quota request failed (RPC code {code:?})");
            }
        }
        bail!("Codex App Server closed before returning quota data")
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_converts_used_percent_and_keeps_all_reported_windows() -> Result<()> {
        let window = json!({"usedPercent":33,"windowDurationMins":10080,"resetsAt":1796460922});
        let buckets = parse_codex(json!({
            "rateLimits":{"primary":window},
            "rateLimitsByLimitId":{
                "codex":{"limitId":"codex","primary":window,"secondary":null},
                "other":{"limitName":"Other","secondary":{"usedPercent":100,"resetsAt":null}}
            }
        }))?;
        assert_eq!(buckets.len(), 2);
        assert_eq!(buckets[0].remaining_percent, 67.0);
        assert_eq!(buckets[0].reset_at_ms, Some(1_796_460_922_000));
        assert_eq!(buckets[1].remaining_percent, 0.0);
        assert_eq!(buckets[1].reset_at_ms, None);
        assert_eq!(
            parse_codex(json!({"rateLimits":{"primary":window}}))?,
            buckets[..1]
        );
        Ok(())
    }

    #[test]
    fn antigravity_maps_fraction_and_treats_epoch_reset_as_unknown() -> Result<()> {
        let response = json!({"status":"SUCCESS", "command":{"data":{"groups":[
            {"name":"Gemini Models","buckets":[
                {"id":"gemini-5h","window":"5h","remaining_fraction":0.17,"reset_time":"2026-11-29T07:18:44Z"},
                {"id":"gemini-weekly","window":"weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"},
                {"id":"disabled","disabled":true}
            ]}
        ]}}});
        let buckets = parse_antigravity(&response.to_string())?;
        assert_eq!(buckets.len(), 2);
        assert_eq!(buckets[0].remaining_percent, 17.0);
        assert_eq!(buckets[0].window_minutes, Some(300));
        assert!(buckets[0].reset_at_ms.is_some());
        assert_eq!(buckets[1].reset_at_ms, None);
        Ok(())
    }

    #[test]
    fn failed_or_empty_refresh_keeps_the_last_valid_snapshot() -> Result<()> {
        let db = UsageStore::open(std::path::Path::new(":memory:"))?;
        let platform = Platform::Codex;
        assert_eq!(db.quota_status(platform)?.state, QuotaState::NeverRefreshed);
        let initial = db.refresh_quota_with(platform, || {
            assert_eq!(db.quota_status(platform)?.state, QuotaState::Refreshing);
            assert_eq!(
                db.refresh_quota_with(platform, || panic!("duplicate refresh"))?
                    .state,
                QuotaState::Refreshing
            );
            parse_codex(json!({"rateLimits":{"primary":{"usedPercent":28}}}))
        })?;
        assert_eq!(initial.state, QuotaState::Fresh);
        let stale = db.refresh_quota_with(platform, || Ok(Vec::new()))?;
        assert_eq!(stale.state, QuotaState::Stale);
        assert_eq!(stale.last_success_ms, initial.last_success_ms);
        assert_eq!(stale.buckets, initial.buckets);
        assert!(stale.error.is_some());
        let unavailable =
            db.refresh_quota_with(Platform::Antigravity, || bail!("client unavailable"))?;
        assert_eq!(unavailable.state, QuotaState::Unavailable);
        assert!(unavailable.buckets.is_empty());
        assert_eq!(db.quota_status(platform)?.state, QuotaState::Stale);
        Ok(())
    }
}
