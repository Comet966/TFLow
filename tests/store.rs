use agent_usage::UsageStore;
use anyhow::Result;
use rusqlite::Connection;
use tempfile::tempdir;

#[test]
fn upgrades_unversioned_stores_once_and_allows_reports_during_sync() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("usage.sqlite3");
    let mut writer = Connection::open(&path)?;
    writer.execute_batch(
        "PRAGMA application_id = 0x41555347;
         CREATE TABLE speed_activity (
             platform TEXT NOT NULL, path BLOB NOT NULL, session TEXT NOT NULL,
             model TEXT, started_ms INTEGER, observed_ms INTEGER NOT NULL,
             PRIMARY KEY (platform, path)
         );
         INSERT INTO speed_activity VALUES ('codex', X'00', 'session', NULL, NULL, 1);",
    )?;
    UsageStore::open(&path)?;
    let phase: String =
        writer.query_row("SELECT phase FROM speed_activity", [], |row| row.get(0))?;
    assert_eq!(phase, "unknown");
    writer.execute_batch(
        "INSERT INTO usage_records (platform, key, session, model, at_ms, request, total_tokens, priority)
         VALUES ('codex', 'r', 'session', 'model', 1, 1, 42, 1);",
    )?;

    let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute("UPDATE usage_records SET total_tokens = 100", [])?;
    let reader = UsageStore::open(&path)?;
    assert_eq!(reader.model_usage(0, 2)?[0].total_tokens, Some(42));
    tx.commit()?;
    assert_eq!(reader.model_usage(0, 2)?[0].total_tokens, Some(100));
    Ok(())
}

#[test]
fn refuses_newer_schemas_and_unclaimed_databases_with_user_tables() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("another.sqlite3");
    let db = Connection::open(&path)?;
    // An underscore in the SQLite-reserved prefix must be treated literally.
    db.execute_batch("CREATE TABLE sqliteXdata (id INTEGER)")?;
    assert!(UsageStore::open(&path).is_err());
    let id: i32 = db.pragma_query_value(None, "application_id", |row| row.get(0))?;
    assert_eq!(id, 0);

    db.execute_batch("PRAGMA application_id = 0x41555347; PRAGMA user_version = 999;")?;
    assert!(UsageStore::open(&path).is_err());
    assert!(UsageStore::open_existing(&path).is_err());
    let version: i32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, 999);
    Ok(())
}
