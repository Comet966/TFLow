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
    let app = attach(
        mock_builder(),
        BackendOptions {
            database: Some(database.clone()),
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
                url: "tauri://localhost".parse().unwrap(),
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
    assert!(
        invoke(
            "save_appearance",
            json!({"preferences": {"theme": "dark", "chart_palette": "test"}})
        )
        .is_null()
    );
    let saved = agent_usage::UsageStore::open(&database)
        .unwrap()
        .appearance()
        .unwrap();
    assert_eq!(saved.theme, agent_usage::ThemeMode::Dark);
    assert_eq!(saved.chart_palette, "test");
    let hourly = invoke(
        "hourly",
        json!({"query": {"end_ms": 1795939200000_i64, "timezone": "Asia/Shanghai"}}),
    );
    assert_eq!(hourly["buckets"][0]["coverage"][0]["state"], "unobserved");
    assert_eq!(
        invoke("sources", json!({"platform": "codex"}))[0]["syncing"],
        false
    );
    assert_eq!(invoke("requests", json!({"query": {}}))["items"], json!([]));
    assert_eq!(
        invoke("activity", json!({"query": {}, "seconds": 3}))["series"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        invoke("quota", json!({"platform": "codex"}))["state"],
        "never_refreshed"
    );
}
