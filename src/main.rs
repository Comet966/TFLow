use std::env;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_usage::{
    DAY_MS, DailyPeriod, Platform, Sources, Tz, UsageFilter, UsageStore, current_account,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde_json::json;

const HELP: &str = "agent-usage sync --db PATH [--platform PLATFORM] [--codex-home PATH] [--antigravity-root PATH ...]
agent-usage sources --db PATH [--platform PLATFORM] [--codex-home PATH] [--antigravity-root PATH ...]
agent-usage report --db PATH [--end RFC3339] [--json]
agent-usage heatmap --db PATH [--end RFC3339] [--timezone IANA] [--platform PLATFORM] [--model MODEL]
agent-usage hourly --db PATH [--end RFC3339] [--timezone IANA] [--platform PLATFORM] [--model MODEL]
agent-usage daily --db PATH [--period today|7d|30d | --date YYYY-MM-DD] [--end RFC3339] [--timezone IANA] [--platform PLATFORM] [--model MODEL]
agent-usage quota --db PATH [--platform PLATFORM] [--refresh]
agent-usage account [--platform PLATFORM]
agent-usage speed --db PATH [--end RFC3339 | --watch] [--platform PLATFORM] [--model MODEL] [--limit N]
agent-usage health --db PATH [--end RFC3339] [--timezone IANA] [--platform PLATFORM] [--model MODEL] [--limit N]
agent-usage cost --db PATH [--start RFC3339] [--end RFC3339] [--platform PLATFORM] [--model MODEL]

sync imports changed Antigravity and Codex files into the local database.
sources shows current discovery, imported coverage, and the last scan result per platform.
report shows usage per model over the 24 hours preceding the given end time.
heatmap returns daily usage for the last 12 months as JSON.
hourly returns a rolling 24-hour series and per-model shares as JSON.
daily returns local-day usage, per-model totals and cache statistics as JSON.
quota returns stored quota status or refreshes it from the local clients.
account reads the selected client's current account identity when available.
speed returns recent per-request output speeds and current estimates as JSON.
health returns rolling 24-hour model health and the latest N results per model as JSON.
cost returns API-equivalent USD, reference credits, and pricing coverage as JSON.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Sync,
    Sources,
    Report,
    Heatmap,
    Hourly,
    Daily,
    Quota,
    Account,
    Speed,
    Health,
    Cost,
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let Some(command) = args.next() else {
        println!("{HELP}");
        return Ok(());
    };
    let command = match command.to_str() {
        Some("sync") => Command::Sync,
        Some("sources") => Command::Sources,
        Some("report") => Command::Report,
        Some("heatmap") => Command::Heatmap,
        Some("hourly") => Command::Hourly,
        Some("daily") => Command::Daily,
        Some("quota") => Command::Quota,
        Some("account") => Command::Account,
        Some("speed") => Command::Speed,
        Some("health") => Command::Health,
        Some("cost") => Command::Cost,
        Some("-h" | "--help") => {
            println!("{HELP}");
            return Ok(());
        }
        _ => bail!("{HELP}"),
    };
    let sync = command == Command::Sync;
    let source_query = command == Command::Sources;
    let chart = matches!(command, Command::Heatmap | Command::Hourly | Command::Daily);
    let speed = command == Command::Speed;
    let health = command == Command::Health;
    let cost = command == Command::Cost;
    let mut db = None;
    let mut end = None;
    let mut cost_start = None;
    let mut codex_home = None;
    let mut antigravity_roots = Vec::new();
    let mut json_output = false;
    let mut timezone = Tz::UTC;
    let mut platform = None;
    let mut model = None;
    let mut daily_period = None;
    let mut refresh_quota = false;
    let mut watch = false;
    let mut limit = if health { 20 } else { 50 };
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--db") => db = Some(PathBuf::from(args.next().context("--db requires a path")?)),
            Some("--codex-home") if sync || source_query => {
                codex_home = Some(PathBuf::from(
                    args.next().context("--codex-home requires a path")?,
                ))
            }
            Some("--antigravity-root") if sync || source_query => antigravity_roots.push(
                PathBuf::from(args.next().context("--antigravity-root requires a path")?),
            ),
            Some("--end") if !sync && !source_query => {
                let value = args.next().context("--end requires an RFC3339 time")?;
                end = Some(
                    DateTime::parse_from_rfc3339(value.to_str().context("invalid --end time")?)?
                        .timestamp_millis(),
                );
            }
            Some("--start") if cost => {
                let value = args.next().context("--start requires an RFC3339 time")?;
                cost_start = Some(
                    DateTime::parse_from_rfc3339(value.to_str().context("invalid --start time")?)?
                        .timestamp_millis(),
                );
            }
            Some("--json") if !sync => json_output = true,
            Some("--refresh") if command == Command::Quota => refresh_quota = true,
            Some("--watch") if speed => watch = true,
            Some("--limit") if speed || health => {
                limit = args
                    .next()
                    .context("--limit requires a number")?
                    .to_str()
                    .context("invalid --limit")?
                    .parse()?;
            }
            Some("--period") if command == Command::Daily => {
                ensure!(daily_period.is_none(), "provide one --period or --date");
                let value = args.next().context("--period requires today, 7d or 30d")?;
                daily_period = Some(match value.to_str() {
                    Some("today") => DailyPeriod::Today,
                    Some("7d") => DailyPeriod::Last7Days,
                    Some("30d") => DailyPeriod::Last30Days,
                    _ => bail!("--period requires today, 7d or 30d"),
                });
            }
            Some("--date") if command == Command::Daily => {
                ensure!(daily_period.is_none(), "provide one --period or --date");
                let value = args.next().context("--date requires YYYY-MM-DD")?;
                let date =
                    NaiveDate::parse_from_str(value.to_str().context("invalid date")?, "%Y-%m-%d")?;
                daily_period = Some(DailyPeriod::Date(date));
            }
            Some("--timezone") if chart || health => {
                let name = args
                    .next()
                    .context("--timezone requires an IANA timezone")?;
                timezone = name
                    .to_str()
                    .context("invalid timezone")?
                    .parse()
                    .with_context(|| format!("unknown IANA timezone {name:?}"))?;
            }
            Some("--platform") if command != Command::Report => {
                let name = args.next().context("--platform requires a name")?;
                let name = name.to_str().context("invalid platform")?;
                platform = if name == "all" {
                    None
                } else {
                    Some(name.parse()?)
                };
            }
            Some("--model") if chart || speed || health || cost => {
                model = Some(
                    args.next()
                        .context("--model requires a name")?
                        .into_string()
                        .map_err(|_| anyhow::anyhow!("invalid model label"))?,
                );
            }
            Some("-h" | "--help") => {
                println!("{HELP}");
                return Ok(());
            }
            _ => bail!("unknown option {:?}\n{HELP}", flag),
        }
    }
    if command == Command::Account {
        let mut accounts = Vec::new();
        for candidate in [Platform::Codex, Platform::Antigravity] {
            if platform.is_none_or(|selected| candidate == selected) {
                accounts
                    .push(json!({"platform": candidate, "account": current_account(candidate)?}));
            }
        }
        println!("{}", serde_json::to_string_pretty(&accounts)?);
        return Ok(());
    }
    let db = db.context("--db is required")?;
    if sync || source_query {
        let mut sources = Sources::local()?;
        if let Some(home) = codex_home {
            sources.codex_home = Some(home);
        }
        if !antigravity_roots.is_empty() {
            sources.antigravity_roots = antigravity_roots;
        }
        let mut store = UsageStore::open(&db)?;
        if source_query {
            let statuses = [Platform::Codex, Platform::Antigravity]
                .into_iter()
                .filter(|&candidate| platform.is_none_or(|selected| selected == candidate))
                .map(|candidate| store.source_status(&sources, candidate))
                .collect::<Result<Vec<_>>>()?;
            println!("{}", serde_json::to_string_pretty(&statuses)?);
            return Ok(());
        }
        let report = store.sync_selected(&sources, platform);
        println!("{}", serde_json::to_string_pretty(&report)?);
        ensure!(
            (platform != Some(Platform::Antigravity) && sources.codex_home.is_some())
                || (platform != Some(Platform::Codex) && !sources.antigravity_roots.is_empty()),
            "no selected data source was found"
        );
        ensure!(
            report.antigravity.failed == 0 && report.codex.failed == 0,
            "some files could not be imported"
        );
        return Ok(());
    }

    if command == Command::Quota {
        let store = UsageStore::open(&db)?;
        let mut statuses = Vec::new();
        for selected in [Platform::Codex, Platform::Antigravity] {
            if platform.is_none_or(|platform| platform == selected) {
                statuses.push(if refresh_quota {
                    store.refresh_quota(selected)?
                } else {
                    store.quota_status(selected)?
                });
            }
        }
        println!("{}", serde_json::to_string_pretty(&statuses)?);
        return Ok(());
    }

    let filter = UsageFilter {
        platform,
        model: model.as_deref(),
    };
    if speed && watch {
        ensure!(end.is_none(), "--watch does not accept --end");
        ensure!((1..=1000).contains(&limit), "speed limit must be 1 to 1000");
        let mut sources = Sources::local()?;
        if platform == Some(Platform::Codex) {
            sources.antigravity_roots.clear();
        }
        if platform == Some(Platform::Antigravity) {
            sources.codex_home = None;
        }
        ensure!(
            sources.codex_home.is_some() || !sources.antigravity_roots.is_empty(),
            "no selected data source was found"
        );
        let mut store = UsageStore::open(&db)?;
        loop {
            let sync = store.sync_selected(&sources, platform);
            let mut report = speed_report(&store, now_ms()?, filter, limit, true)?;
            report["source_errors"] = json!({
                "codex": sync.codex.failed,
                "antigravity": sync.antigravity.failed,
            });
            println!("{report}");
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    ensure!(db.is_file(), "usage database does not exist");
    let realtime = end.is_none();
    let end = match end {
        Some(end) => end,
        None => now_ms()?,
    };
    let store = UsageStore::open(&db)?;
    match command {
        Command::Heatmap => {
            println!(
                "{}",
                serde_json::to_string_pretty(&store.annual_heatmap(end, timezone, filter)?)?
            );
            return Ok(());
        }
        Command::Hourly => {
            println!(
                "{}",
                serde_json::to_string_pretty(&store.hourly_usage(end, timezone, filter)?)?
            );
            return Ok(());
        }
        Command::Daily => {
            let report =
                store.daily_usage(end, timezone, daily_period.unwrap_or_default(), filter)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(());
        }
        Command::Speed => {
            println!(
                "{}",
                serde_json::to_string_pretty(&speed_report(&store, end, filter, limit, realtime)?)?
            );
            return Ok(());
        }
        Command::Health => {
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &store.model_health_in_timezone(end, timezone, filter, limit)?
                )?
            );
            return Ok(());
        }
        Command::Cost => {
            let start = match cost_start {
                Some(start) => start,
                None => end
                    .checked_sub(DAY_MS)
                    .context("invalid cost report range")?,
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&store.usage_cost(start, end, filter)?)?
            );
            return Ok(());
        }
        Command::Report => {}
        Command::Sync | Command::Sources | Command::Quota | Command::Account => unreachable!(),
    }
    let start = end.checked_sub(DAY_MS).context("invalid report range")?;
    let start_at = format_date(start)?;
    let end_at = format_date(end)?;
    let models = store.model_usage(start, end)?;
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "start": start_at, "end": end_at, "models": models,
            }))?
        );
    } else {
        println!("{start_at} to {end_at} (end exclusive)");
        println!("platform\tmodel\tconfirmed_calls\tusage_only_records\ttokens");
        for model in models {
            let tokens = model
                .total_tokens
                .map_or_else(|| "—".to_owned(), |tokens| tokens.to_string());
            println!(
                "{}\t{}\t{}\t{}\t{}",
                model.platform, model.model, model.calls, model.usage_only_records, tokens
            );
        }
    }
    Ok(())
}

fn speed_report(
    store: &UsageStore,
    end: i64,
    filter: UsageFilter<'_>,
    limit: usize,
    live: bool,
) -> Result<serde_json::Value> {
    let start = end
        .checked_sub(DAY_MS)
        .context("invalid speed report range")?;
    let recent = store.request_speeds(start, end, filter, limit)?;
    let in_flight = if live {
        Some(store.live_speeds(end, filter)?)
    } else {
        None
    };
    Ok(json!({"start_ms": start, "end_ms": end, "recent": recent, "in_flight": in_flight}))
}

fn now_ms() -> Result<i64> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

fn format_date(ms: i64) -> Result<String> {
    Ok(DateTime::<Utc>::from_timestamp_millis(ms)
        .context("invalid report time")?
        .to_rfc3339_opts(SecondsFormat::Millis, true))
}
