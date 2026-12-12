use agent_usage_desktop::{BackendOptions, attach};
use serde_json::{Value, json};
use tauri::{
    WebviewWindowBuilder,
    ipc::{CallbackFn, InvokeBody},
    test::{INVOKE_KEY, get_ipc_response, mock_builder, mock_context, noop_assets},
    webview::InvokeRequest,
};

#[test]
fn desktop_bridge_serves_queries_and_persists_appearance_through_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("desktop.sqlite3");
    let preferences_file = dir.path().join("preferences.json");
    let legacy = agent_usage::AppearancePreferences {
        chart_palette: "legacy".into(),
        ..Default::default()
    };
    agent_usage::UsageStore::open(&database)
        .unwrap()
        .save_appearance(&legacy)
        .unwrap();
    let app = attach(
        mock_builder(),
        BackendOptions {
            database: Some(database.clone()),
            preferences_file: Some(preferences_file.clone()),
            source_interval: None,
            quota_interval: None,
        },
    )
    .build(mock_context(noop_assets()))
    .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let invoke = |command: &str, args: Value| -> Value {
        get_ipc_response(
            &window,
            InvokeRequest {
                cmd: command.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_owned(),
            },
        )
        .unwrap()
        .deserialize()
        .unwrap()
    };
    assert_eq!(invoke("appearance", json!({}))["theme"], "system");
    assert_eq!(invoke("appearance", json!({}))["chart_palette"], "legacy");
    assert!(
        invoke(
            "save_appearance",
            json!({"preferences": {"theme": "dark", "chart_palette": "test", "font": "songti"}})
        )
        .is_null()
    );
    let saved: agent_usage::AppearancePreferences =
        serde_json::from_slice(&std::fs::read(&preferences_file).unwrap()).unwrap();
    assert_eq!(saved.theme, agent_usage::ThemeMode::Dark);
    assert_eq!(saved.chart_palette, "test");
    assert_eq!(saved.font, agent_usage::DashboardFont::Songti);
    assert_eq!(invoke("appearance", json!({}))["font"], "songti");
    assert_eq!(saved.menu_bar, agent_usage::MenuBarMode::Both);
    assert_eq!(
        agent_usage::UsageStore::open(&database)
            .unwrap()
            .appearance()
            .unwrap(),
        legacy
    );
    assert!(
        invoke(
            "save_appearance",
            json!({"preferences": {
                "theme": "light", "chart_palette": "ocean", "font": "inter",
                "visible_platforms": "antigravity", "menu_bar": "fastest"
            }})
        )
        .is_null()
    );
    assert_eq!(
        invoke("appearance", json!({})),
        json!({
            "theme": "light", "chart_palette": "ocean", "font": "inter",
            "visible_platforms": "antigravity", "menu_bar": "fastest"
        })
    );
    let hourly = invoke(
        "hourly",
        json!({"query": {"end_ms": 1795939200000_i64, "timezone": "Asia/Shanghai"}}),
    );
    assert_eq!(hourly["buckets"][0]["coverage"][0]["state"], "unobserved");
    let selected = invoke(
        "daily",
        json!({
            "query": {"end_ms": 1795939200000_i64, "timezone": "Asia/Shanghai"},
            "date": "2026-11-28"
        }),
    );
    assert_eq!(selected["days"][0]["date"], "2026-11-28");
    let cost = invoke(
        "cost",
        json!({
            "query": {"end_ms": selected["end_ms"]}, "startMs": selected["start_ms"]
        }),
    );
    assert_eq!(cost["start_ms"], selected["start_ms"]);
    assert_eq!(
        cost["api_breakdown"],
        json!({"input_usd": null, "output_usd": null})
    );
    assert_eq!(
        invoke("sources", json!({"platform": "codex"}))[0]["syncing"],
        false
    );
    assert_eq!(invoke("requests", json!({"query": {}}))["items"], json!([]));
    let activity = invoke(
        "activity",
        json!({"query": {"end_ms": 1795939200000_i64}, "seconds": 3}),
    );
    let series = activity["series"].as_array().unwrap();
    assert_eq!(series.len(), 6);
    assert_eq!(series[0]["start_ms"], 1795939197000_i64);
    assert_eq!(series[0]["end_ms"], 1795939197500_i64);
    assert_eq!(series[5]["end_ms"], 1795939200000_i64);
    assert_eq!(invoke("live_speeds", json!({"query": {}})), json!([]));
    assert_eq!(
        invoke("live_speed_summary", json!({"query": {}})),
        json!({"live": [], "totals": {"codex": null, "antigravity": null}})
    );
    assert_eq!(
        invoke("quota", json!({"platform": "codex"}))["state"],
        "never_refreshed"
    );
}
