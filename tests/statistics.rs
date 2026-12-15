use agent_usage::{
    CostGap, DAY_MS, DailyPeriod, DayCoverage, Platform, UsageFilter, UsageStore, UsageTotals,
};
use chrono::{DateTime, NaiveDate};
use chrono_tz::{America::New_York, Asia::Shanghai, Australia::Lord_Howe};
use rusqlite::{Connection, params};

fn ms(time: &str) -> i64 {
    DateTime::parse_from_rfc3339(time)
        .unwrap()
        .timestamp_millis()
}

fn add(db: &Connection, platform: &str, model: &str, at: &str, request: bool, tokens: Option<i64>) {
    db.execute(
        "INSERT INTO usage_records (platform, key, session, model, at_ms, request, total_tokens, priority)
         VALUES (?1, ?2, 'fixture', ?3, ?4, ?5, ?6, 30)",
        params![platform, format!("{model}:{at}"), model, ms(at), request, tokens],
    ).unwrap();
}

#[test]
fn cost_applies_per_request_context_and_date_tiers_and_keeps_unknowns_visible() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("usage.sqlite3");
    let store = UsageStore::open(&path).unwrap();
    let db = Connection::open(&path).unwrap();
    let start = ms("2026-11-30T23:59:00Z");
    let cutoff = ms("2026-12-01T00:00:00Z");
    for (index, (platform, model, at, request, input, cached, output)) in [
        (
            "codex",
            "gpt-6.2-sol",
            start,
            true,
            272_000,
            Some(100_000),
            1_000,
        ),
        (
            "codex",
            "gpt-6.2-sol",
            start + 1,
            true,
            272_001,
            Some(100_000),
            1_000,
        ),
        (
            "codex",
            "gpt-6.2-sol",
            start + 2,
            false,
            272_001,
            Some(100_000),
            1_000,
        ),
        ("codex", "gpt-6.2-sol", start + 3, true, 90, None, 10),
        (
            "codex",
            "codex-auto-review",
            start + 4,
            true,
            50,
            Some(25),
            2,
        ),
        (
            "antigravity",
            "Gemini 4 Carbon (High)",
            cutoff - 1,
            true,
            100,
            Some(60),
            10,
        ),
        (
            "antigravity",
            "Gemini 4 Carbon (High)",
            cutoff,
            true,
            100,
            Some(60),
            10,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        db.execute(
            "INSERT INTO usage_records (platform, key, session, model, at_ms, request, input_tokens,
                cached_input_tokens, output_tokens, total_tokens, priority)
             VALUES (?1, ?2, 'fixture', ?3, ?4, ?5, ?6, ?7, ?8, ?9, 30)",
            params![platform, index.to_string(), model, at, request, input, cached, output, input + output],
        ).unwrap();
    }
    let report = store
        .usage_cost(start, cutoff + 1, UsageFilter::default())
        .unwrap();
    let sol = report
        .models
        .iter()
        .find(|model| model.model == "gpt-6.2-sol")
        .unwrap();
    assert_eq!(sol.api_rates.len(), 2);
    let api = &sol.totals.api_equivalent_usd;
    assert_eq!(api.amount.unwrap().to_string(), "1.087004");
    assert_eq!(
        sol.totals.api_breakdown.input_usd.unwrap().to_string(),
        "1.062004"
    );
    assert_eq!(
        sol.totals.api_breakdown.output_usd.unwrap().to_string(),
        "0.025"
    );
    assert_eq!(api.priced.records, 2);
    assert_eq!(
        api.unpriced[&CostGap::UnknownContextTier].known_tokens,
        Some(273_001)
    );
    assert_eq!(
        api.unpriced[&CostGap::IncompleteTokenBreakdown].known_tokens,
        Some(100)
    );
    assert_eq!(
        sol.totals.reference_credits.amount.unwrap().to_string(),
        "27.3001"
    );

    let auto_review = report
        .models
        .iter()
        .find(|model| model.model == "codex-auto-review")
        .unwrap();
    assert!(auto_review.totals.api_equivalent_usd.amount.is_none());
    assert_eq!(
        auto_review
            .totals
            .reference_credits
            .amount
            .unwrap()
            .to_string(),
        "0"
    );
    let antigravity = report
        .platforms
        .iter()
        .find(|group| group.platform == Platform::Antigravity)
        .unwrap();
    assert_eq!(
        antigravity
            .totals
            .api_equivalent_usd
            .amount
            .unwrap()
            .to_string(),
        "0.000558"
    );
    assert!(antigravity.totals.reference_credits.amount.is_none());
    assert_eq!(
        antigravity.totals.reference_credits.unpriced[&CostGap::NoPublicCreditConversion].records,
        2
    );
    assert_eq!(
        report.api_equivalent_usd.amount.unwrap().to_string(),
        "1.087562"
    );
    assert_eq!(
        report.api_breakdown.input_usd.unwrap().to_string(),
        "1.062262"
    );
    assert_eq!(
        report.api_breakdown.output_usd.unwrap().to_string(),
        "0.0253"
    );
}

#[test]
fn usage_reports_discard_unknown_model_records_after_deduplication() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("usage.sqlite3");
    drop(UsageStore::open(&path).unwrap());
    let db = Connection::open(&path).unwrap();
    let start = ms("2026-11-01T00:00:00Z");
    let end = ms("2026-11-01T16:00:00Z");
    for (key, dedup, model, request, tokens, priority) in [
        ("named", None, Some("gpt-6.2-sol"), true, 40, 30),
        ("unpriced", None, Some("unpriced-model"), true, 60, 30),
        ("missing", None, None, true, 100, 30),
        ("blank", None, Some(" \t "), false, 200, 30),
        ("unknown-en", None, Some(" Unknown "), true, 300, 30),
        ("unknown-zh", None, Some("未知模型"), true, 400, 30),
        ("unknown-winner", Some("duplicate"), None, true, 500, 40),
        (
            "known-copy",
            Some("duplicate"),
            Some("gpt-6.2-sol"),
            true,
            500,
            30,
        ),
    ] {
        db.execute(
            "INSERT INTO usage_records (platform, key, dedup_key, session, model, at_ms, request,
                input_tokens, cached_input_tokens, output_tokens, total_tokens, priority)
             VALUES ('codex', ?1, ?2, 'fixture', ?3, ?4, ?5, 0, 0, ?6, ?6, ?7)",
            params![key, dedup, model, start + 1000, request, tokens, priority],
        )
        .unwrap();
    }
    drop(db);
    let store = UsageStore::open_existing(&path).unwrap();
    let models = store.model_usage(start, end).unwrap();
    assert_eq!(
        models
            .iter()
            .map(|row| (row.model.as_str(), row.total_tokens))
            .collect::<Vec<_>>(),
        [("unpriced-model", Some(60)), ("gpt-6.2-sol", Some(40))]
    );

    let utc = chrono_tz::UTC;
    let filter = UsageFilter::default();
    let daily = store
        .daily_usage(end, utc, DailyPeriod::Today, filter)
        .unwrap();
    let hourly = store.hourly_usage(end, utc, filter).unwrap();
    let heatmap = store.annual_heatmap(end, utc, filter).unwrap();
    let expected = UsageTotals {
        calls: 2,
        total_tokens: 100,
        ..Default::default()
    };
    assert_eq!(daily.totals.usage, expected);
    assert_eq!(hourly.totals, expected);
    assert_eq!(heatmap.totals, expected);
    assert_eq!(heatmap.days.last().unwrap().totals, expected);

    let costs = store.usage_cost(start, end, filter).unwrap();
    assert_eq!(costs.models.len(), 2);
    let api = costs.api_equivalent_usd;
    assert_eq!((api.priced.records, api.priced.known_tokens), (1, Some(40)));
    let missing_rate = &api.unpriced[&CostGap::MissingApiRate];
    assert_eq!(
        (missing_rate.records, missing_rate.known_tokens),
        (1, Some(60))
    );
}

#[test]
fn daily_ranges_and_heatmap_details_share_usage_and_weighted_cache_samples() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("usage.sqlite3");
    let store = UsageStore::open(&path).unwrap();
    let db = Connection::open(&path).unwrap();
    let end = ms("2026-11-29T12:00:00+08:00");
    add(
        &db,
        "codex",
        "a",
        "2026-11-22T23:59:59+08:00",
        true,
        Some(12),
    );
    add(
        &db,
        "codex",
        "a",
        "2026-11-23T00:00:00+08:00",
        true,
        Some(13),
    );
    add(
        &db,
        "antigravity",
        "a",
        "2026-11-28T23:59:59+08:00",
        true,
        Some(14),
    );
    add(
        &db,
        "codex",
        "a",
        "2026-11-29T00:00:00+08:00",
        true,
        Some(120),
    );
    add(
        &db,
        "codex",
        "a",
        "2026-11-29T00:01:00+08:00",
        false,
        Some(20),
    );
    add(
        &db,
        "codex",
        "a",
        "2026-11-29T01:00:00+08:00",
        true,
        Some(31),
    );
    add(
        &db,
        "codex",
        "b",
        "2026-11-29T01:01:00+08:00",
        true,
        Some(42),
    );
    add(
        &db,
        "codex",
        "x",
        "2026-11-29T12:00:00+08:00",
        true,
        Some(999),
    );
    for (at, input, cached) in [
        ("2026-11-29T00:00:00+08:00", Some(100), Some(25)),
        ("2026-11-29T00:01:00+08:00", Some(10), Some(10)),
        ("2026-11-29T01:00:00+08:00", Some(30), None),
        ("2026-11-29T01:01:00+08:00", Some(20), Some(21)),
    ] {
        db.execute(
            "UPDATE usage_records SET input_tokens = ?1, cached_input_tokens = ?2 WHERE at_ms = ?3",
            params![input, cached, ms(at)],
        )
        .unwrap();
    }
    let filter = UsageFilter::default();
    let today = store
        .daily_usage(end, Shanghai, DailyPeriod::Today, filter)
        .unwrap();
    assert_eq!(today.totals.usage.calls, 3);
    assert_eq!(today.totals.usage.usage_only_records, 1);
    assert_eq!(today.totals.usage.total_tokens, 213);
    assert_eq!(today.totals.cache.paired_records, 2);
    assert_eq!(today.totals.cache.paired_input_tokens, 110);
    assert_eq!(today.totals.cache.paired_cached_input_tokens, 35);
    assert_eq!(today.totals.cache.hit_rate, Some(35.0 / 110.0));
    assert_eq!(today.totals.cached_input_tokens, Some(56));
    assert_eq!(
        today
            .models
            .iter()
            .find(|row| row.model == "b")
            .unwrap()
            .totals
            .cache
            .hit_rate,
        None
    );

    let week = store
        .daily_usage(end, Shanghai, DailyPeriod::Last7Days, filter)
        .unwrap();
    assert_eq!(week.days.len(), 7);
    assert_eq!(week.totals.usage.total_tokens, 240);
    let month = store
        .daily_usage(end, Shanghai, DailyPeriod::Last30Days, filter)
        .unwrap();
    assert_eq!(month.days.len(), 30);
    assert_eq!(month.totals.usage.total_tokens, 252);
    let date = NaiveDate::from_ymd_opt(2026, 11, 28).unwrap();
    let agy = UsageFilter {
        platform: Some(Platform::Antigravity),
        model: Some("a"),
    };
    let details = store
        .daily_usage(end, Shanghai, DailyPeriod::Date(date), agy)
        .unwrap();
    let heatmap = store.annual_heatmap(end, Shanghai, agy).unwrap();
    let cell = heatmap.days.iter().find(|day| day.date == date).unwrap();
    assert_eq!(details.totals.usage, cell.totals);
    assert_eq!(details.days[0].coverage, cell.coverage);
    assert_eq!(details.totals.usage.total_tokens, 14);
    assert_eq!(details.totals.cache.hit_rate, None);
    assert_eq!(details.totals.cache_write_input_tokens, None);
}

#[test]
fn selected_day_uses_civil_midnights_across_daylight_saving() {
    let fixture = tempfile::tempdir().unwrap();
    let store = UsageStore::open(&fixture.path().join("usage.sqlite3")).unwrap();
    let date = NaiveDate::from_ymd_opt(2024, 11, 3).unwrap();
    let details = store
        .daily_usage(
            ms("2024-11-05T00:00:00Z"),
            New_York,
            DailyPeriod::Date(date),
            UsageFilter::default(),
        )
        .unwrap();
    assert_eq!(details.start_ms, ms("2024-11-03T00:00:00-04:00"));
    assert_eq!(details.end_ms, ms("2024-11-04T00:00:00-05:00"));
    assert_eq!(details.end_ms - details.start_ms, DAY_MS + 3_600_000);
}

#[test]
fn hourly_buckets_and_model_shares_use_the_same_clipped_window() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("usage.sqlite3");
    let store = UsageStore::open(&path).unwrap();
    let db = Connection::open(&path).unwrap();
    let end = ms("2026-11-28T08:30:00Z");
    add(
        &db,
        "codex",
        "shared",
        "2026-11-27T08:30:00Z",
        true,
        Some(100),
    );
    add(
        &db,
        "antigravity",
        "shared",
        "2026-11-27T08:59:59.999Z",
        true,
        Some(40),
    );
    add(
        &db,
        "codex",
        "shared",
        "2026-11-27T09:00:00Z",
        true,
        Some(110),
    );
    add(
        &db,
        "codex",
        "snapshot-only",
        "2026-11-27T09:10:00Z",
        false,
        Some(7),
    );
    add(
        &db,
        "codex",
        "unmetered",
        "2026-11-27T10:00:00Z",
        true,
        None,
    );
    add(
        &db,
        "codex",
        "original",
        "2026-11-27T08:29:59.999Z",
        true,
        Some(999),
    );
    add(
        &db,
        "codex",
        "duplicate",
        "2026-11-27T11:00:00Z",
        true,
        Some(999),
    );
    add(&db, "codex", "end", "2026-11-28T08:30:00Z", true, Some(999));
    db.execute_batch(
        "UPDATE usage_records SET dedup_key = 'one-request' WHERE model IN ('original', 'duplicate');
         UPDATE usage_records SET priority = 20 WHERE model = 'duplicate';",
    ).unwrap();

    let report = store
        .hourly_usage(end, Shanghai, UsageFilter::default())
        .unwrap();
    assert_eq!(report.buckets.len(), 25);
    assert_eq!(report.buckets[0].end_ms, ms("2026-11-27T09:00:00Z"));
    assert_eq!(report.buckets[0].totals.calls, 2);
    assert_eq!(report.buckets[0].totals.total_tokens, 140);
    assert_eq!(report.buckets[0].coverage[0].state, DayCoverage::Partial);
    assert_eq!(report.buckets[0].coverage[1].state, DayCoverage::Observed);
    assert_eq!(report.buckets[1].totals.total_tokens, 117);
    assert_eq!(report.buckets[24].end_ms, end);
    assert_eq!(report.buckets[24].totals, UsageTotals::default());
    assert!(
        report.buckets[24]
            .coverage
            .iter()
            .all(|entry| entry.state == DayCoverage::Unobserved)
    );
    assert_eq!(
        report.totals,
        UsageTotals {
            calls: 4,
            total_tokens: 257,
            usage_only_records: 1,
            missing_token_records: 1,
        }
    );
    assert_eq!(report.models.len(), 4);
    for model in &report.models {
        assert_eq!(model.hourly.len(), report.buckets.len());
        assert_eq!(
            model.hourly.iter().map(|bucket| bucket.calls).sum::<i64>(),
            model.totals.calls
        );
        assert_eq!(
            model
                .hourly
                .iter()
                .map(|bucket| bucket.total_tokens)
                .sum::<i64>(),
            model.totals.total_tokens
        );
    }
    let unmetered = report
        .models
        .iter()
        .find(|model| model.model == "unmetered")
        .unwrap();
    assert_eq!(unmetered.call_share, Some(0.25));
    assert_eq!(unmetered.token_share, None);
    assert!(
        (report
            .models
            .iter()
            .filter_map(|row| row.token_share)
            .sum::<f64>()
            - 1.0)
            .abs()
            < 1e-12
    );

    let codex = Some(Platform::Codex);
    let filtered = store
        .hourly_usage(
            end,
            Shanghai,
            UsageFilter {
                platform: codex,
                model: Some("shared"),
            },
        )
        .unwrap();
    assert_eq!(filtered.totals.calls, 2);
    assert_eq!(filtered.totals.total_tokens, 210);
    assert_eq!(filtered.models[0].token_share, Some(1.0));
    let snapshot = store
        .hourly_usage(
            end,
            Shanghai,
            UsageFilter {
                platform: codex,
                model: Some("snapshot-only"),
            },
        )
        .unwrap();
    assert_eq!(snapshot.models[0].call_share, None);
    assert_eq!(snapshot.models[0].token_share, Some(1.0));
}

#[test]
fn annual_heatmap_groups_by_local_date_and_marks_observed_coverage() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("usage.sqlite3");
    let store = UsageStore::open(&path).unwrap();
    let db = Connection::open(&path).unwrap();
    add(
        &db,
        "codex",
        "a",
        "2023-04-15T12:00:00+08:00",
        true,
        Some(1),
    );
    add(
        &db,
        "antigravity",
        "b",
        "2023-05-01T12:00:00+08:00",
        true,
        Some(2),
    );
    add(
        &db,
        "codex",
        "a",
        "2024-02-28T23:59:59.999+08:00",
        true,
        Some(100),
    );
    add(
        &db,
        "codex",
        "a",
        "2024-02-29T00:00:00+08:00",
        true,
        Some(200),
    );
    add(
        &db,
        "antigravity",
        "b",
        "2024-03-01T00:00:00+08:00",
        true,
        Some(50),
    );
    add(
        &db,
        "codex",
        "a",
        "2024-03-01T00:30:00+08:00",
        true,
        Some(75),
    );
    add(
        &db,
        "antigravity",
        "b",
        "2024-03-01T01:15:00+08:00",
        true,
        Some(999),
    );

    let end = ms("2024-03-01T01:15:00+08:00");
    let report = store
        .annual_heatmap(end, Shanghai, UsageFilter::default())
        .unwrap();
    assert_eq!(report.days.len(), 366);
    assert_eq!(report.days[0].date.to_string(), "2023-03-02");
    let day = |key| {
        report
            .days
            .iter()
            .find(|day| day.date.to_string() == key)
            .unwrap()
    };
    assert_eq!(day("2023-04-01").coverage, DayCoverage::Unobserved);
    assert_eq!(day("2023-04-20").coverage, DayCoverage::Partial);
    assert_eq!(day("2024-02-27").coverage, DayCoverage::Observed);
    assert_eq!(day("2024-02-27").totals.total_tokens, 0);
    assert_eq!(day("2024-02-28").totals.total_tokens, 100);
    assert_eq!(day("2024-02-29").totals.total_tokens, 200);
    assert_eq!(day("2024-03-01").totals.total_tokens, 125);
    assert_eq!(report.totals.total_tokens, 428);
    assert_eq!(report.totals.calls, 6);
    let midnight = store
        .annual_heatmap(
            ms("2024-03-01T00:00:00+08:00"),
            Shanghai,
            UsageFilter::default(),
        )
        .unwrap();
    assert_eq!(midnight.days.last().unwrap().date.to_string(), "2024-02-29");
    assert_eq!(midnight.totals.total_tokens, 303);
}

#[test]
fn coverage_counts_exact_millisecond_boundaries_and_ignores_noncanonical_observations() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("usage.sqlite3");
    let store = UsageStore::open(&path).unwrap();
    let db = Connection::open(&path).unwrap();
    for (model, at) in [
        ("suppressed", "2026-10-29T12:00:00Z"),
        ("duplicate", "2026-10-30T12:00:00Z"),
        ("first", "2026-11-01T00:00:00Z"),
        ("last", "2026-11-01T23:59:59.999Z"),
        ("future_winner", "2026-11-03T12:00:00Z"),
    ] {
        add(&db, "codex", model, at, true, Some(1));
    }
    db.execute_batch(
        "UPDATE usage_records SET suppressed = 1 WHERE model = 'suppressed';
         UPDATE usage_records SET dedup_key = 'copied' WHERE model IN ('duplicate', 'future_winner');
         UPDATE usage_records SET priority = 40 WHERE model = 'future_winner';",
    )
    .unwrap();

    let end = ms("2026-11-02T00:00:00Z");
    let utc = chrono_tz::UTC;
    let filter = UsageFilter {
        platform: Some(Platform::Codex),
        model: Some("first"),
    };
    let hourly = store.hourly_usage(end, utc, filter).unwrap();
    assert_eq!(hourly.totals.calls, 1);
    assert!(
        hourly
            .buckets
            .iter()
            .all(|bucket| bucket.coverage[0].state == DayCoverage::Observed)
    );
    let heatmap = store.annual_heatmap(end, utc, filter).unwrap();
    let coverage = |day: &str| {
        heatmap
            .days
            .iter()
            .find(|cell| cell.date.to_string() == day)
            .unwrap()
            .coverage
    };
    assert_eq!(coverage("2026-10-29"), DayCoverage::Unobserved);
    assert_eq!(coverage("2026-10-30"), DayCoverage::Unobserved);
    assert_eq!(coverage("2026-11-01"), DayCoverage::Observed);
    let date = DailyPeriod::Date(NaiveDate::from_ymd_opt(2026, 11, 1).unwrap());
    assert_eq!(
        store.daily_usage(end, utc, date, filter).unwrap().days[0].coverage,
        DayCoverage::Observed
    );
    assert_eq!(
        store
            .daily_usage(end, utc, date, UsageFilter::default())
            .unwrap()
            .days[0]
            .coverage,
        DayCoverage::Partial
    );
}

#[test]
fn hourly_clock_change_keeps_contiguous_buckets() {
    let fixture = tempfile::tempdir().unwrap();
    let store = UsageStore::open(&fixture.path().join("usage.sqlite3")).unwrap();
    let end = ms("2024-10-06T04:12:34Z");
    let report = store
        .hourly_usage(end, Lord_Howe, UsageFilter::default())
        .unwrap();
    assert_eq!(report.start_ms, end - DAY_MS);
    assert_eq!(report.buckets[0].start_ms, end - DAY_MS);
    assert_eq!(report.buckets.last().unwrap().end_ms, end);
    assert!(
        report
            .buckets
            .windows(2)
            .all(|pair| pair[0].end_ms == pair[1].start_ms)
    );
    assert!(
        report
            .buckets
            .iter()
            .all(|bucket| (1..=3_600_000).contains(&(bucket.end_ms - bucket.start_ms)))
    );
    assert!(
        report
            .buckets
            .iter()
            .any(|bucket| bucket.start_ms == ms("2024-10-05T15:30:00Z")
                && bucket.end_ms == ms("2024-10-05T16:00:00Z"))
    );
    assert!(report.models.is_empty());
}

#[test]
fn astra_63_prices_cached_input_and_long_requests_without_scaling_credits() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("usage.sqlite3");
    let store = UsageStore::open(&path).unwrap();
    let db = Connection::open(&path).unwrap();
    for (input, usd, credits) in [(272_000, "1.456", "36.4"), (272_001, "2.892016", "36.4002")] {
        db.execute(
            "INSERT INTO usage_records (platform, key, session, model, at_ms, request,
             input_tokens, cached_input_tokens, output_tokens, total_tokens, priority)
             VALUES ('codex', ?1, 'fixture', 'gpt-6.3-astra', ?1, 1, ?1, 100000, 1000, ?1+1000, 30)",
            [input],
        ).unwrap();
        let report = store
            .usage_cost(input, input + 1, UsageFilter::default())
            .unwrap();
        let model = &report.models[0];
        assert_eq!(model.api_model, Some("gpt-6.3-astra"));
        assert_eq!(
            model.totals.api_equivalent_usd.amount.unwrap().to_string(),
            usd
        );
        assert_eq!(
            model.totals.reference_credits.amount.unwrap().to_string(),
            credits
        );
    }
}
