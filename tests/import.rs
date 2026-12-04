use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use agent_usage::{
    ActivityPhase, CallSource, CallStatus, ModelUsage, Platform, SourceDiscovery, SourceSyncState,
    Sources, SpeedReference, UsageFilter, UsageStore,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

fn log_row(second: u8, ordinal: u64, kind: &str, payload: Value) -> Value {
    json!({
        "timestamp": format!("2026-11-28T00:00:{second:02}Z"),
        "type": kind,
        "ordinal": ordinal,
        "payload": payload
    })
}

fn append(path: &Path, contents: &[u8]) {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap()
        .write_all(contents)
        .unwrap();
}

fn append_rows(path: &Path, rows: &[Value]) {
    for row in rows {
        append(path, format!("{row}\n").as_bytes());
    }
}

fn tokens(input: i64, cache: i64, output: i64) -> Value {
    json!({
        "input_tokens": input, "cached_input_tokens": cache,
        "output_tokens": output, "total_tokens": input + output
    })
}

fn snapshot(total: &Value, delta: &Value) -> Value {
    json!({ "type": "token_count", "info": { "total_token_usage": total, "last_token_usage": delta } })
}

fn response(thread: &str, turn: &str, id: &str, usage: &Value, total: &Value) -> Value {
    json!({
        "thread_id": thread, "turn_id": turn, "response_id": id,
        "usage": usage, "thread_token_usage": total
    })
}

fn view(store: &UsageStore) -> Vec<ModelUsage> {
    store.model_usage(0, i64::MAX).unwrap()
}

#[test]
fn source_status_survives_reopen_and_one_platform_can_be_retried_independently() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path().join("codex");
    let sessions = home.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let agy = fixture.path().join("conversations");
    fs::create_dir(&agy).unwrap();
    let path = fixture.path().join("usage.sqlite3");
    let mut sources = Sources {
        codex_home: Some(home),
        antigravity_roots: vec![],
    };
    let mut store = UsageStore::open(&path).unwrap();
    let codex = Platform::Codex;
    let antigravity = Platform::Antigravity;
    let initial = store.source_status(&sources, codex).unwrap();
    assert_eq!(initial.discovery, SourceDiscovery::Found);
    assert!(initial.last_sync.is_none());
    assert!(initial.coverage.is_none());
    let absent = store.sync_platform(&sources, antigravity).unwrap();
    assert_eq!(absent.state, SourceSyncState::NotFound);

    sources.antigravity_roots.push(agy.clone());
    let empty = store.sync_platform(&sources, antigravity).unwrap();
    assert_eq!(empty.state, SourceSyncState::Succeeded);
    assert!(
        store
            .source_status(&sources, antigravity)
            .unwrap()
            .coverage
            .is_none()
    );
    fs::write(agy.join("broken.db"), "not a database").unwrap();
    let log = sessions.join("rollout-source.jsonl");
    let usage = tokens(5, 2, 3);
    let mut payload = response("thread", "one", "one", &usage, &usage);
    payload["model"] = json!("codex fixture");
    append_rows(
        &log,
        &[
            log_row(0, 0, "session_meta", json!({"id": "thread"})),
            log_row(1, 1, "token_usage_record", payload),
        ],
    );
    let report = store.sync(&sources);
    assert_eq!(report.antigravity.failed, 1);
    assert_eq!(report.codex.rows_changed, 1);
    drop(store);

    let mut store = UsageStore::open(&path).unwrap();
    let failed = store.source_status(&sources, antigravity).unwrap();
    assert_eq!(failed.last_success_ms, Some(empty.finished_ms));
    assert_eq!(
        failed.last_sync.as_ref().unwrap().state,
        SourceSyncState::Failed
    );
    assert!(failed.last_sync.unwrap().stats.errors[0].contains("broken.db"));
    let codex_status = store.source_status(&sources, codex).unwrap();
    let coverage = codex_status.coverage.unwrap();
    assert_eq!(coverage.observed_records, 1);
    assert_eq!(coverage.first_observed_ms, coverage.last_observed_ms);
    let codex_run = codex_status.last_sync.unwrap();
    assert_eq!(codex_run.state, SourceSyncState::Succeeded);

    let (valid, usage) = antigravity_db(&agy.join("valid.db"), 1_790_000_000);
    add_generation(&valid, 1, &usage);
    drop(valid);
    let partial = store.sync_selected(&sources, Some(antigravity));
    assert_eq!(
        (partial.antigravity.scanned, partial.antigravity.failed),
        (1, 1)
    );
    let partial = store.source_status(&sources, antigravity).unwrap();
    assert_eq!(partial.last_sync.unwrap().state, SourceSyncState::Partial);
    assert_eq!(partial.last_success_ms, Some(empty.finished_ms));
    assert_eq!(partial.coverage.unwrap().observed_records, 1);
    let unchanged = store.source_status(&sources, codex).unwrap();
    assert_eq!(unchanged.coverage.unwrap(), coverage);
    assert_eq!(
        unchanged.last_sync.unwrap().finished_ms,
        codex_run.finished_ms
    );

    fs::remove_file(agy.join("broken.db")).unwrap();
    let retried = store.sync_platform(&sources, antigravity).unwrap();
    assert_eq!(retried.state, SourceSyncState::Succeeded);
    assert_eq!(retried.stats.unchanged, 1);
    assert_eq!(
        store
            .source_status(&sources, antigravity)
            .unwrap()
            .last_success_ms,
        Some(retried.finished_ms)
    );
}

fn assert_model(row: &ModelUsage, model: &str, calls: i64, snapshots: i64, tokens: i64) {
    assert_eq!(
        (
            &*row.model,
            row.calls,
            row.usage_only_records,
            row.total_tokens
        ),
        (model, calls, snapshots, Some(tokens))
    );
}

#[test]
fn codex_handles_partial_appends_and_deduplicates_archives_and_snapshots() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path();
    let active = home.join("sessions");
    let archive = home.join("archived_sessions");
    fs::create_dir(&active).unwrap();
    fs::create_dir(&archive).unwrap();
    let log = active.join("rollout-fixture.jsonl");
    let first = tokens(100, 30, 10);
    append_rows(
        &log,
        &[
            log_row(0, 0, "session_meta", json!({"id": "main"})),
            log_row(
                1,
                1,
                "turn_context",
                json!({"model": "model-a", "turn_id": "a"}),
            ),
            log_row(2, 2, "event_msg", snapshot(&first, &first)),
            log_row(3, 3, "event_msg", snapshot(&first, &first)),
        ],
    );
    let sources = Sources {
        codex_home: Some(home.to_owned()),
        antigravity_roots: vec![],
    };
    let db = home.join("usage.sqlite3");
    let mut store = UsageStore::open(&db).unwrap();
    assert_eq!(store.sync(&sources).codex.rows_changed, 1);
    assert_model(&view(&store)[0], "model-a", 0, 1, 110);
    assert_eq!(store.sync(&sources).codex.unchanged, 1);

    let direct = log_row(
        4,
        4,
        "token_usage_record",
        response("main", "a", "resp-a", &first, &first),
    );
    let encoded = format!("{direct}\n");
    let boundary = encoded.len() / 2;
    append(&log, &encoded.as_bytes()[..boundary]);
    assert_eq!(store.sync(&sources).codex.rows_changed, 0);
    drop(store);
    let mut store = UsageStore::open(&db).unwrap();
    append(&log, &encoded.as_bytes()[boundary..]);
    let next = tokens(50, 20, 10);
    let total = tokens(150, 50, 20);
    append_rows(
        &log,
        &[
            log_row(
                5,
                5,
                "turn_context",
                json!({"model": "model-b", "turn_id": "b"}),
            ),
            log_row(
                6,
                6,
                "token_usage_record",
                response("main", "b", "resp-b", &next, &total),
            ),
            log_row(7, 7, "event_msg", snapshot(&total, &next)),
            log_row(
                8,
                8,
                "compacted",
                json!({
                    "compaction_response_id": "resp-b",
                    "latest_token_usage_record": response("main", "b", "resp-b", &next, &total)
                }),
            ),
        ],
    );
    let second = store.sync(&sources);
    assert_eq!(second.codex.failed, 0);
    assert_eq!(second.codex.scanned, 1);
    let before = view(&store);
    assert_model(&before[0], "model-a", 1, 0, 110);
    assert_model(&before[1], "model-b", 1, 0, 60);
    assert_eq!(before[0].cached_input_tokens, Some(30));

    let compressed = zstd::stream::encode_all(fs::File::open(&log).unwrap(), 1).unwrap();
    fs::write(archive.join("rollout-fixture.jsonl.zst"), compressed).unwrap();
    assert_eq!(store.sync(&sources).codex.rows_changed, 0);
    assert_eq!(view(&store), before);
}

#[test]
fn codex_recovers_unterminated_archive_records_from_existing_checkpoints() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path();
    let sessions = home.join("sessions");
    let archives = home.join("archived_sessions");
    fs::create_dir(&sessions).unwrap();
    fs::create_dir(&archives).unwrap();
    let live = sessions.join("rollout-tail.jsonl");
    let archive = archives.join("rollout-tail.jsonl");
    append_rows(
        &live,
        &[log_row(0, 0, "session_meta", json!({"id":"tail"}))],
    );
    let usage = tokens(6, 1, 4);
    let record = |time, id| {
        let mut payload = response("tail", "turn", id, &usage, &usage);
        payload["model"] = json!("codex fixture");
        log_row(time, time as u64, "token_usage_record", payload).to_string()
    };
    append(&live, record(1, "first").as_bytes());
    let sources = Sources {
        codex_home: Some(home.to_owned()),
        antigravity_roots: vec![],
    };
    let db = home.join("usage.sqlite3");
    let mut store = UsageStore::open(&db).unwrap();
    assert_eq!(store.sync(&sources).codex.rows_changed, 0);
    fs::rename(&live, &archive).unwrap();
    // Older importers saved the same pre-tail offset for plain archives and live logs.
    Connection::open(&db).unwrap().execute(
        "UPDATE source_state SET path=?1, state=json_remove(state, '$.archive_tail_checked') WHERE path=?2",
        params![archive.as_os_str().as_encoded_bytes(), live.as_os_str().as_encoded_bytes()],
    ).unwrap();
    assert_eq!(store.sync(&sources).codex.rows_changed, 1);
    assert_model(&view(&store)[0], "codex fixture", 1, 0, 10);
    assert_eq!(store.sync(&sources).codex.unchanged, 1);

    let second = record(2, "second");
    let (prefix, suffix) = second.as_bytes().split_at(second.len() / 2);
    append(&archive, b"\n");
    append(&archive, prefix);
    assert_eq!(store.sync(&sources).codex.rows_changed, 0);
    assert_eq!(store.sync(&sources).codex.unchanged, 1);
    append(&archive, suffix);
    assert_eq!(store.sync(&sources).codex.rows_changed, 1);
    assert_model(&view(&store)[0], "codex fixture", 2, 0, 20);
}

#[test]
fn codex_uses_inherited_counter_only_as_a_baseline() {
    let fixture = tempfile::tempdir().unwrap();
    let sessions = fixture.path().join("sessions");
    fs::create_dir(&sessions).unwrap();
    let tokens_inherited = tokens(100, 20, 10);
    let tokens_child = tokens(12, 3, 2);
    let total = tokens(112, 23, 12);
    append_rows(
        &sessions.join("rollout-child.jsonl"),
        &[
            log_row(
                0,
                0,
                "session_meta",
                json!({"id": "child", "subagent_history_start_ordinal": 4}),
            ),
            log_row(
                1,
                1,
                "turn_context",
                json!({"model": "parent-model", "turn_id": "p"}),
            ),
            log_row(
                2,
                2,
                "token_usage_record",
                response(
                    "parent",
                    "p",
                    "parent-call",
                    &tokens_inherited,
                    &tokens_inherited,
                ),
            ),
            log_row(
                3,
                3,
                "event_msg",
                snapshot(&tokens_inherited, &tokens_inherited),
            ),
            log_row(
                4,
                4,
                "turn_context",
                json!({"model": "child-model", "turn_id": "c"}),
            ),
            log_row(5, 5, "event_msg", snapshot(&total, &tokens_child)),
        ],
    );
    let mut store = UsageStore::open(&fixture.path().join("usage.sqlite3")).unwrap();
    let stats = store.sync(&Sources {
        codex_home: Some(fixture.path().to_path_buf()),
        antigravity_roots: vec![],
    });
    assert_eq!(stats.codex.failed, 0);
    let rows = view(&store);
    assert_eq!(rows.len(), 1);
    assert_model(&rows[0], "child-model", 0, 1, 14);
}

#[test]
fn codex_uses_the_next_tool_result_to_time_a_request_and_replaces_its_estimate() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = dir.path().join("sessions");
    fs::create_dir(&sessions).unwrap();
    let log = sessions.join("rollout-speed.jsonl");
    let db = dir.path().join("usage.sqlite3");
    let sources = Sources {
        codex_home: Some(dir.path().to_owned()),
        antigravity_roots: vec![],
    };
    let base = chrono::DateTime::parse_from_rfc3339("2026-11-28T00:00:00Z")
        .unwrap()
        .timestamp_millis();
    let filter = UsageFilter::default();
    let first = tokens(10, 0, 20);
    let direct = log_row(
        4,
        5,
        "token_usage_record",
        response("thread", "turn", "first", &first, &first),
    );
    append_rows(
        &log,
        &[
            log_row(0, 0, "session_meta", json!({"id": "thread"})),
            log_row(
                1,
                1,
                "event_msg",
                json!({"type": "task_started", "turn_id": "turn"}),
            ),
            log_row(
                1,
                2,
                "turn_context",
                json!({"model": "model-a", "turn_id": "turn"}),
            ),
            log_row(
                2,
                3,
                "response_item",
                json!({"type": "message", "role": "user"}),
            ),
            log_row(3, 4, "response_item", json!({"type": "function_call"})),
            direct.clone(),
        ],
    );
    let mut store = UsageStore::open(&db).unwrap();
    assert_eq!(store.sync(&sources).codex.failed, 0);
    assert!(store.live_speeds(base + 5000, filter).unwrap().is_empty());
    assert_eq!(
        store.session_activity(base + 5000, filter).unwrap()[0].phase,
        ActivityPhase::Tools
    );
    append_rows(
        &log,
        &[
            log_row(
                10,
                5,
                "response_item",
                json!({"type": "function_call_output"}),
            ),
            direct,
        ],
    );
    assert_eq!(store.sync(&sources).codex.failed, 0);
    let live = store.live_speeds(base + 11000, filter).unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].started_ms, base + 10000);
    assert_eq!(live[0].reference, Some(SpeedReference::Session));
    assert_eq!(live[0].estimated_output_tps, Some(10.0));
    let trend = store.speed_series(base + 11000, 10, filter).unwrap();
    assert_eq!(trend[1].completed_tps, Some(10.0));
    assert_eq!(trend[9].estimated_tps, Some(10.0));
    let snapshot = store.activity_snapshot(base + 11000, 10, filter).unwrap();
    assert_eq!(snapshot.sessions[0].phase, ActivityPhase::Generating);
    assert_eq!(snapshot.sessions[0].session, snapshot.live[0].session);
    assert_eq!(snapshot.series[1].completed_tps, trend[1].completed_tps);
    assert_eq!(
        snapshot.series[9].estimated_tps,
        snapshot.live[0].estimated_output_tps
    );
    assert!(store.live_speeds(base + 311000, filter).unwrap().is_empty());

    drop(store);
    let second = tokens(10, 0, 80);
    append_rows(
        &log,
        &[
            log_row(
                14,
                6,
                "token_usage_record",
                response("thread", "turn", "second", &second, &tokens(20, 0, 100)),
            ),
            log_row(
                15,
                7,
                "event_msg",
                json!({"type": "turn_aborted", "turn_id": "turn"}),
            ),
            log_row(
                16,
                8,
                "response_item",
                json!({"type": "function_call_output"}),
            ),
        ],
    );
    let mut store = UsageStore::open(&db).unwrap();
    assert_eq!(store.sync(&sources).codex.failed, 0);
    let finished = store
        .request_speeds(base, base + 17000, filter, 10)
        .unwrap();
    assert_eq!(finished.len(), 2);
    assert_eq!(
        (finished[0].duration_ms, finished[0].output_tps),
        (Some(4000), Some(20.0))
    );
    assert_eq!(
        (finished[1].duration_ms, finished[1].output_tps),
        (Some(2000), Some(10.0))
    );
    assert!(store.live_speeds(base + 17000, filter).unwrap().is_empty());
    let report = store.model_health(base + 17000, filter, 1).unwrap();
    let model = &report.models[0];
    assert_eq!((model.calls, model.successes, model.canceled), (2, 2, 0));
    assert_eq!(model.avg_latency_ms, Some(3000.0));
    assert_eq!(model.avg_output_tps, Some(100.0 / 6.0));
    assert_eq!((model.latency_samples, model.speed_samples), (2, 2));
    assert_eq!(model.recent.len(), 1);
    assert_eq!(model.recent[0].status, CallStatus::Success);
    assert_eq!(
        model.hourly.iter().map(|hour| hour.successes).sum::<u64>(),
        2
    );
    let page = store
        .request_page(base, base + 17000, filter, 1, None)
        .unwrap();
    let next = store
        .request_page(base, base + 17000, filter, 1, page.next_cursor.as_ref())
        .unwrap();
    assert_eq!(next.items[0].request_key, finished[1].request_key);
    assert!(next.next_cursor.is_none());
    let detail = store
        .request_detail(Platform::Codex, &page.items[0].request_key)
        .unwrap()
        .unwrap();
    assert_eq!(detail.start_ms, Some(base + 10000));
    assert_eq!(detail.input_tokens, Some(10));
    assert_eq!(detail.timing_basis, Some("request_events"));
}

#[test]
fn codex_health_counts_only_terminal_events_for_an_unsettled_model_request() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = dir.path().join("sessions");
    let archive = dir.path().join("archived_sessions");
    fs::create_dir(&sessions).unwrap();
    fs::create_dir(&archive).unwrap();
    let log = sessions.join("rollout-health.jsonl");
    let start = |sec, ordinal, turn: &str| {
        log_row(
            sec,
            ordinal,
            "event_msg",
            json!({"type":"task_started","turn_id":turn}),
        )
    };
    let context = |sec, ordinal, turn: &str| {
        log_row(
            sec,
            ordinal,
            "turn_context",
            json!({"model":"model-a","turn_id":turn}),
        )
    };
    let abort = |sec, ordinal, turn: &str| {
        log_row(
            sec,
            ordinal,
            "event_msg",
            json!({"type":"turn_aborted","turn_id":turn,"reason":"interrupted"}),
        )
    };
    append_rows(
        &log,
        &[
            log_row(0, 0, "session_meta", json!({"id":"thread"})),
            start(1, 1, "failure"),
            context(2, 2, "failure"),
            log_row(3, 3, "event_msg", json!({"type":"stream_error"})),
            log_row(
                4,
                4,
                "event_msg",
                json!({"type":"task_complete","turn_id":"failure","error":{"codex_error_info":"RateLimitExceeded"}}),
            ),
            start(5, 5, "canceled"),
            context(6, 6, "canceled"),
            abort(7, 7, "canceled"),
            start(8, 8, "tool"),
            context(9, 9, "tool"),
            log_row(10, 10, "response_item", json!({"type":"function_call"})),
            abort(11, 11, "tool"),
            start(12, 12, "undocumented"),
            context(13, 13, "undocumented"),
            log_row(
                14,
                14,
                "event_msg",
                json!({"type":"task_complete","turn_id":"undocumented"}),
            ),
        ],
    );
    let compressed = zstd::stream::encode_all(fs::File::open(log).unwrap(), 1).unwrap();
    fs::write(archive.join("rollout-health.jsonl.zst"), compressed).unwrap();
    let sources = Sources {
        codex_home: Some(dir.path().to_owned()),
        antigravity_roots: vec![],
    };
    let mut store = UsageStore::open(&dir.path().join("usage.sqlite3")).unwrap();
    assert_eq!(store.sync(&sources).codex.failed, 0);
    let end = chrono::DateTime::parse_from_rfc3339("2026-11-28T00:00:15Z")
        .unwrap()
        .timestamp_millis();
    let report = store
        .model_health(
            end,
            UsageFilter {
                platform: Some(Platform::Codex),
                model: Some("model-a"),
            },
            20,
        )
        .unwrap();
    let model = &report.models[0];
    assert_eq!(
        (model.calls, model.failures, model.canceled, model.unknown),
        (2, 1, 1, 0)
    );
    assert_eq!(model.success_rate, Some(0.0));
    assert_eq!(model.avg_latency_ms, None);
    assert_eq!(model.avg_output_tps, None);
    assert_eq!(model.recent[0].status, CallStatus::Failed);
    assert_eq!(model.recent[0].source, CallSource::CodexTurnTerminal);
    assert_eq!(model.recent[0].failure_kind.as_deref(), Some("rate_limit"));
    assert_eq!(model.recent[1].status, CallStatus::Canceled);
    assert!(view(&store).is_empty());
}

fn varint(mut value: u64, output: &mut Vec<u8>) {
    while value >= 128 {
        output.push(value as u8 | 0x80);
        value >>= 7;
    }
    output.push(value as u8);
}

fn field(output: &mut Vec<u8>, number: u64, value: u64) {
    varint(number << 3, output);
    varint(value, output);
}

fn bytes(output: &mut Vec<u8>, number: u64, value: &[u8]) {
    varint(number << 3 | 2, output);
    varint(value.len() as u64, output);
    output.extend_from_slice(value);
}

fn antigravity_db(path: &Path, seconds: u64) -> (Connection, Vec<u8>) {
    let source = Connection::open(path).unwrap();
    source
        .execute_batch(
            "PRAGMA journal_mode = WAL;
         CREATE TABLE steps (idx INTEGER, step_type INTEGER, status INTEGER, metadata BLOB);
         CREATE TABLE gen_metadata (idx INTEGER, data BLOB, size INTEGER);",
        )
        .unwrap();
    let mut usage = Vec::new();
    field(&mut usage, 2, 100);
    field(&mut usage, 3, 10);
    field(&mut usage, 5, 20);
    bytes(&mut usage, 11, b"same-response");
    let mut time = Vec::new();
    field(&mut time, 1, seconds);
    let mut metadata = Vec::new();
    bytes(&mut metadata, 1, &time);
    bytes(&mut metadata, 7, &time);
    bytes(&mut metadata, 9, &usage);
    source
        .execute("INSERT INTO steps VALUES (1, 15, 3, ?)", [metadata])
        .unwrap();
    (source, usage)
}

fn add_generation(connection: &Connection, step: u8, usage: &[u8]) {
    let mut chat = Vec::new();
    bytes(&mut chat, 4, usage);
    bytes(&mut chat, 5, &vec![0; 2 * 1024 * 1024]);
    bytes(&mut chat, 21, b"Gemini fixture");
    let mut generation = Vec::new();
    bytes(&mut generation, 1, &chat);
    bytes(&mut generation, 2, &[step]);
    connection
        .execute(
            "INSERT INTO gen_metadata VALUES (?1, ?2, ?3)",
            params![step, generation, generation.len()],
        )
        .unwrap();
}

#[test]
fn antigravity_resolves_open_planner_model_ids_from_other_conversations() {
    let dir = tempfile::tempdir().unwrap();
    let conversations = dir.path().join("conversations");
    fs::create_dir(&conversations).unwrap();
    let seconds = 1_790_000_000;
    let base = seconds as i64 * 1000;
    let model_id = 1532;
    let step_metadata = |start, end, id| {
        let mut data = Vec::new();
        let mut timestamp = Vec::new();
        field(&mut timestamp, 1, start);
        bytes(&mut data, 1, &timestamp);
        if let Some(end) = end {
            timestamp.clear();
            field(&mut timestamp, 1, end);
            bytes(&mut data, 7, &timestamp);
        }
        field(&mut data, 11, id);
        data
    };
    let (active, _) = antigravity_db(&conversations.join("active.db"), seconds);
    let (unattributed, _) = antigravity_db(&conversations.join("unattributed.db"), seconds);
    for (source, id) in [(&active, model_id), (&unattributed, model_id + 1)] {
        source
            .execute(
                "INSERT INTO steps VALUES (2, 15, 8, ?)",
                [step_metadata(seconds + 3, None, id)],
            )
            .unwrap();
    }
    let sources = Sources {
        codex_home: None,
        antigravity_roots: vec![conversations.clone()],
    };
    let mut store = UsageStore::open(&dir.path().join("usage.sqlite3")).unwrap();
    let filter = UsageFilter::default();
    let now = base + 4000;
    assert_eq!(store.sync(&sources).antigravity.scanned, 2);
    assert!(store.live_speeds(now, filter).unwrap().is_empty());

    let (sample, usage) = antigravity_db(&conversations.join("sample.db"), seconds);
    sample
        .execute(
            "UPDATE steps SET metadata = ? WHERE idx = 1",
            [step_metadata(seconds, Some(seconds + 2), model_id)],
        )
        .unwrap();
    add_generation(&sample, 1, &usage);
    let sync = store.sync(&sources).antigravity;
    assert_eq!((sync.scanned, sync.unchanged, sync.failed), (1, 2, 0));
    let activity = store.activity_snapshot(now, 2, filter).unwrap();
    assert_eq!(activity.sessions.len(), 1);
    assert_eq!(activity.sessions[0].model, "Gemini fixture");
    assert_eq!(activity.live.len(), 1);
    assert_eq!(activity.live[0].session, "active");
    assert_eq!(activity.live[0].reference, Some(SpeedReference::Model));
    assert_eq!(activity.live[0].estimated_output_tps, Some(5.0));

    active
        .execute(
            "UPDATE steps SET status = 3, metadata = ? WHERE idx = 2",
            [step_metadata(seconds + 3, Some(seconds + 5), model_id)],
        )
        .unwrap();
    assert_eq!(store.sync(&sources).antigravity.scanned, 1);
    assert!(store.live_speeds(base + 6000, filter).unwrap().is_empty());
}

#[test]
fn antigravity_replaces_an_open_planner_estimate_with_its_own_final_timing() {
    let dir = tempfile::tempdir().unwrap();
    let conversations = dir.path().join("conversations");
    fs::create_dir(&conversations).unwrap();
    let seconds = 1_790_000_000;
    let base = seconds as i64 * 1000;
    let (source, first) = antigravity_db(&conversations.join("fixture.db"), seconds);
    let metadata = |start, end, usage: &[u8]| {
        let mut wire = Vec::new();
        let mut time = Vec::new();
        field(&mut time, 1, start);
        bytes(&mut wire, 1, &time);
        if let Some(end) = end {
            time.clear();
            field(&mut time, 1, end);
            bytes(&mut wire, 7, &time);
        }
        bytes(&mut wire, 9, usage);
        wire
    };
    source
        .execute(
            "UPDATE steps SET metadata = ? WHERE idx = 1",
            [metadata(seconds, Some(seconds + 2), &first)],
        )
        .unwrap();
    source
        .execute(
            "INSERT INTO steps VALUES (2, 15, 11, ?)",
            [metadata(seconds + 3, None, &[])],
        )
        .unwrap();
    add_generation(&source, 1, &first);
    add_generation(&source, 2, &[]);
    let sources = Sources {
        codex_home: None,
        antigravity_roots: vec![conversations],
    };
    let mut store = UsageStore::open(&dir.path().join("usage.sqlite3")).unwrap();
    let filter = UsageFilter::default();
    assert_eq!(store.sync(&sources).antigravity.failed, 0);
    let live = store.live_speeds(base + 4000, filter).unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].estimated_output_tps, Some(5.0));
    assert_eq!(live[0].reference, Some(SpeedReference::Session));
    let mut second = Vec::new();
    field(&mut second, 3, 28);
    source
        .execute(
            "UPDATE steps SET status = 3, metadata = ? WHERE idx = 2",
            [metadata(seconds + 3, Some(seconds + 7), &second)],
        )
        .unwrap();
    assert_eq!(store.sync(&sources).antigravity.failed, 0);
    let speeds = store.request_speeds(base, base + 8000, filter, 10).unwrap();
    assert_eq!(speeds.len(), 2);
    assert_eq!(
        (speeds[0].duration_ms, speeds[0].output_tps),
        (Some(4000), Some(7.0))
    );
    assert!(store.live_speeds(base + 8000, filter).unwrap().is_empty());
    source
        .execute(
            "INSERT INTO steps VALUES (3, 15, 7, ?)",
            [metadata(seconds + 8, Some(seconds + 10), &second)],
        )
        .unwrap();
    source
        .execute(
            "INSERT INTO steps VALUES (4, 15, 6, ?)",
            [metadata(seconds + 11, Some(seconds + 12), &[])],
        )
        .unwrap();
    source
        .execute(
            "INSERT INTO steps VALUES (5, 15, 10, ?)",
            [metadata(seconds + 13, Some(seconds + 14), &second)],
        )
        .unwrap();
    for step in 3..=5 {
        add_generation(&source, step, &[]);
    }
    assert_eq!(store.sync(&sources).antigravity.failed, 0);
    let report = store.model_health(base + 15000, filter, 3).unwrap();
    let model = &report.models[0];
    assert_eq!(
        (
            model.calls,
            model.successes,
            model.failures,
            model.canceled,
            model.unknown
        ),
        (5, 2, 1, 1, 1)
    );
    assert_eq!(model.success_rate, Some(2.0 / 3.0));
    assert_eq!(model.avg_latency_ms, Some(3000.0));
    assert_eq!(model.avg_output_tps, Some(38.0 / 6.0));
    assert_eq!((model.latency_samples, model.speed_samples), (2, 2));
    let statuses: Vec<_> = model.recent.iter().map(|call| call.status).collect();
    assert_eq!(
        statuses,
        [
            CallStatus::Failed,
            CallStatus::Canceled,
            CallStatus::Unknown
        ]
    );
}

#[test]
fn antigravity_reads_wal_enriches_steps_and_deduplicates_copied_responses() {
    let fixture = tempfile::tempdir().unwrap();
    let conversations = fixture.path().join("conversations");
    fs::create_dir(&conversations).unwrap();
    let (first, usage) = antigravity_db(&conversations.join("first.db"), 1_795_819_200);
    let mut store = UsageStore::open(&fixture.path().join("usage.sqlite3")).unwrap();
    let sources = Sources {
        codex_home: None,
        antigravity_roots: vec![conversations.clone()],
    };
    assert_eq!(store.sync(&sources).antigravity.rows_changed, 1);
    assert!(view(&store).is_empty());

    add_generation(&first, 1, &usage);
    let update = store.sync(&sources);
    assert_eq!(update.antigravity.scanned, 1);
    assert_eq!(update.antigravity.failed, 0);
    assert_model(&view(&store)[0], "Gemini fixture", 1, 0, 130);
    assert_eq!(view(&store)[0].cached_input_tokens, Some(20));

    let (later, usage) = antigravity_db(&conversations.join("copy.db"), 1_795_819_300);
    add_generation(&later, 1, &usage);
    assert_eq!(store.sync(&sources).antigravity.rows_changed, 1);
    assert_eq!(store.sync(&sources).antigravity.unchanged, 2);
    assert_eq!(view(&store).len(), 1);
    assert_model(&view(&store)[0], "Gemini fixture", 1, 0, 130);
    assert!(
        store
            .model_usage(1_795_819_250_000, i64::MAX)
            .unwrap()
            .is_empty()
    );
}
