use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{BufReader, Cursor, ErrorKind, Read, Seek};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, types::ValueRef};
use serde::{Deserialize, Serialize};

use crate::protobuf::{Value, Wire};
use crate::speed::{ActivityPhase, save_activity, save_request_timing};
use crate::store::{load_state, record_usage, save_state, suppress_usage};
use crate::{FileVersion, ImportStats, Imported, Outcome, Platform, Record, Tokens};

const PLATFORM: Platform = Platform::Antigravity;
const PLANNER_RESPONSE: i64 = 15;

pub(crate) fn discover_roots(gemini_dir: &Path, t3_home: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<_> = ["antigravity", "antigravity-cli", "antigravity-ide"]
        .into_iter()
        .map(|name| gemini_dir.join(name))
        .filter(|path| crate::sources::discovery_candidate(&path.join("conversations")))
        .collect();

    // T3 Code gives each Antigravity ACP instance its own session store.
    let providers = t3_home.join("userdata/providers/antigravity");
    if let Ok(instances) = fs::read_dir(providers) {
        for instance in instances.flatten() {
            if !instance.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let root = instance.path().join("antigravity-acp");
            if crate::sources::discovery_candidate(&root.join("conversations")) {
                roots.push(root);
            }
        }
    }
    roots.sort_unstable();
    roots
}

pub(crate) fn sync(
    connection: &mut Connection,
    directory: &Path,
    stats: &mut ImportStats,
    progress: &mut impl FnMut(&ImportStats),
) {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            stats.failure(directory, error);
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                stats.failure(directory, error);
                continue;
            }
        };
        let path = entry.path();
        if !path.extension().is_some_and(|ext| ext == "db") {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_file() => stats.imported(import_file(connection, &path), &path),
            Ok(_) => {}
            Err(error) => stats.failure(&path, error),
        }
        progress(stats);
    }
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
struct DatabaseVersion {
    #[serde(default)]
    revision: u8,
    file: FileVersion,
    wal: Option<FileVersion>,
}

impl DatabaseVersion {
    fn at(path: &Path) -> std::io::Result<Self> {
        let wal = match FileVersion::at(&side_file(path, "-wal")) {
            Ok(version) => Some(version),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self {
            revision: 4,
            file: FileVersion::at(path)?,
            wal,
        })
    }
}

fn side_file(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn open_source(path: &Path, version: &DatabaseVersion) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    let connection = if version.wal.is_none() {
        // SQLite can require writable side files for an idle WAL database.
        // When there is no WAL, read the database file without creating them.
        let absolute = path.canonicalize()?;
        #[cfg(windows)]
        let absolute = {
            // canonicalize uses a verbatim path. SQLite expects file:/C:/... for drive paths.
            let raw = absolute.to_str().context("invalid Windows database path")?;
            let normalized = raw.strip_prefix(r"\\?\").unwrap_or(raw);
            let path = if let Some(share) = normalized.strip_prefix(r"UNC\") {
                format!("////{share}")
            } else {
                format!("/{normalized}")
            };
            PathBuf::from(path.replace('\\', "/"))
        };
        let mut uri = String::from("file:");
        for byte in absolute.as_os_str().as_encoded_bytes() {
            use std::fmt::Write;
            match *byte {
                b'/' | b':' | b'.' | b'_' | b'-' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => {
                    uri.push(*byte as char)
                }
                _ => write!(uri, "%{byte:02X}")?,
            }
        }
        uri.push_str("?mode=ro&immutable=1");
        Connection::open_with_flags(uri, flags)?
    } else {
        ensure!(
            side_file(path, "-shm").is_file(),
            "read-only SQLite WAL access requires an existing shared-memory file"
        );
        Connection::open_with_flags(path, flags)?
    };
    connection.busy_timeout(Duration::from_secs(2))?;
    connection.pragma_update(None, "query_only", true)?;
    Ok(connection)
}

fn import_file(connection: &mut Connection, path: &Path) -> Result<Option<Imported>> {
    let version = DatabaseVersion::at(path)?;
    if load_state::<DatabaseVersion>(connection, PLATFORM, path)?.as_ref() == Some(&version) {
        return Ok(None);
    }
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = DatabaseVersion::at(path)?;
    if load_state::<DatabaseVersion>(&tx, PLATFORM, path)?.as_ref() == Some(&version) {
        return Ok(None);
    }

    let mut source = open_source(path, &version)?;
    let snapshot = source.transaction()?;
    let session = path
        .file_stem()
        .and_then(|name| name.to_str())
        .context("conversation filename is not UTF-8")?
        .to_ascii_lowercase();
    let mut imported = Imported::default();
    let fork_started = fork_started(&snapshot, &mut imported)?;
    let steps = read_steps(&snapshot, &mut imported)?;
    let generations = read_generations(&snapshot, &mut imported)?;
    if let Some((index, step)) = steps
        .iter()
        .rev()
        .find(|(_, step)| !inherited(fork_started, step.time.created.or(step.time.started)))
        && let Some(observed_ms) = step.time.latest()
    {
        let started_ms = if step.is_planner() && step.is_open() {
            match execution_ended(&snapshot, *index) {
                Ok(false) => step.time.started.or(step.time.created),
                Ok(true) => None,
                Err(_) => {
                    imported.malformed_records += 1;
                    None
                }
            }
        } else {
            None
        };
        let model = started_ms.and_then(|_| {
            generations.values().find_map(|generation| {
                if generation.steps.contains(index) {
                    generation
                        .model
                        .as_deref()
                        .filter(|model| known_label(model))
                } else {
                    None
                }
            })
        });
        let phase = if started_ms.is_some() {
            ActivityPhase::Generating
        } else if step.is_open()
            && !matches!(step.kind, 14 | 15 | 101)
            && matches!(execution_ended(&snapshot, *index), Ok(false))
        {
            ActivityPhase::Tools
        } else if !step.is_open() {
            ActivityPhase::Idle
        } else {
            ActivityPhase::Unknown
        };
        save_activity(
            &tx,
            PLATFORM,
            path,
            &session,
            model,
            started_ms.and(step.model_id),
            (started_ms, observed_ms, phase),
        )?;
    }
    let mut recorded_steps = HashSet::new();
    let mut model_labels = BTreeMap::new();

    for (index, generation) in generations {
        let planner = generation
            .steps
            .iter()
            .filter_map(|index| steps.get(index))
            .find(|step| step.is_planner());
        if planner.is_some_and(Step::is_open) {
            continue;
        }
        let linked = planner.or_else(|| generation.steps.iter().find_map(|index| steps.get(index)));
        let timing = linked.map(|step| step.time).unwrap_or_default();
        let started = generation.started.or(timing.started).or(timing.created);
        if inherited(fork_started, timing.created.or(started)) {
            continue;
        }
        let at_ms = timing
            .end()
            .or_else(|| {
                started
                    .zip(generation.duration_ms)
                    .and_then(|(start, duration)| start.checked_add(duration))
            })
            .or(timing.created)
            .or(started);
        let Some(at_ms) = at_ms else {
            imported.missing_timestamps += 1;
            continue;
        };
        if let Some(model_id) = planner.and_then(|step| step.model_id)
            && let Some(model) = generation.model.as_ref().filter(|model| known_label(model))
        {
            let label = model_labels
                .entry(model_id)
                .or_insert_with(|| (at_ms, model.clone()));
            if at_ms > label.0 {
                *label = (at_ms, model.clone());
            }
        }
        let key = format!("generation:{session}:{index}");
        let response = generation
            .response
            .or_else(|| planner.and_then(|step| step.response.clone()));
        let dedup_key = response
            .map(|id| format!("response:{id}"))
            .or_else(|| generation.request_id.map(|id| format!("request:{id}")));
        let outcome = match planner.and_then(Step::outcome) {
            Some(Outcome::Canceled) => Some(Outcome::Canceled),
            _ if generation.error => Some(Outcome::Failed),
            outcome => outcome,
        };
        let tokens = generation
            .tokens
            .or_else(|| planner.and_then(|step| step.tokens));
        if let Some((first, stream)) = generation.stream_timing {
            save_request_timing(&tx, PLATFORM, &key, first, stream)?;
        }
        imported.rows_changed += record_usage(
            &tx,
            PLATFORM,
            &Record {
                key,
                dedup_key,
                session: session.clone(),
                model: generation.model,
                at_ms,
                request: true,
                outcome,
                tokens,
                duration_ms: generation
                    .duration_ms
                    .or_else(|| planner.and_then(|step| step.time.duration())),
                priority: 30,
            },
        )?;
        for index in generation
            .steps
            .into_iter()
            .filter(|index| steps.get(index).is_some_and(Step::is_planner))
        {
            recorded_steps.insert(index);
            let key = format!("step:{session}:{index}");
            imported.rows_changed += suppress_usage(&tx, PLATFORM, &key)?;
        }
    }

    // A new session can report the same model ID before it writes a generation label.
    if !model_labels.is_empty() {
        let mut save_label = tx.prepare_cached(
            "INSERT INTO antigravity_model_labels (model_id, model, observed_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT(model_id) DO UPDATE SET model = excluded.model, observed_ms = excluded.observed_ms
             WHERE excluded.observed_ms > antigravity_model_labels.observed_ms",
        )?;
        for (id, (observed_ms, model)) in model_labels {
            save_label.execute(rusqlite::params![id, model, observed_ms])?;
        }
    }

    for (index, step) in &steps {
        if !step.is_planner()
            || step.is_open()
            || recorded_steps.contains(index)
            || (step.tokens.is_none() && step.outcome().is_none())
            || inherited(fork_started, step.time.created.or(step.time.started))
        {
            continue;
        }
        let Some(at_ms) = step.time.end().or(step.time.created).or(step.time.started) else {
            imported.missing_timestamps += 1;
            continue;
        };
        imported.rows_changed += record_usage(
            &tx,
            PLATFORM,
            &Record {
                key: format!("step:{session}:{index}"),
                dedup_key: step.response.as_ref().map(|id| format!("response:{id}")),
                session: session.clone(),
                model: None,
                at_ms,
                request: true,
                outcome: step.outcome(),
                tokens: step.tokens,
                duration_ms: step.time.duration(),
                priority: 20,
            },
        )?;
    }
    snapshot.commit()?;
    save_state(&tx, PLATFORM, path, &version)?;
    tx.commit()?;
    Ok(Some(imported))
}

fn inherited(fork: Option<i64>, time: Option<i64>) -> bool {
    fork.zip(time)
        .is_some_and(|(fork, time)| time < fork - 2000)
}

fn known_label(model: &str) -> bool {
    !model.is_empty() && !model.eq_ignore_ascii_case("unknown") && model != "未知模型"
}

fn fork_started(connection: &Connection, imported: &mut Imported) -> Result<Option<i64>> {
    let present: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'trajectory_metadata_blob')",
        [],
        |row| row.get(0),
    )?;
    if !present {
        return Ok(None);
    }
    let blob = connection
        .query_row(
            "SELECT data FROM trajectory_metadata_blob ORDER BY rowid LIMIT 1",
            [],
            |row| row.get::<_, Option<Vec<u8>>>(0),
        )
        .optional()?
        .flatten();
    let Some(blob) = blob else {
        return Ok(None);
    };
    let mut reader = Cursor::new(&blob);
    let mut wire = Wire::new(&mut reader, 0..blob.len() as u64);
    let mut created = None;
    let mut parent = false;
    let decoded = (|| -> Result<()> {
        while let Some((field, value)) = wire.next_field()? {
            if let Value::Bytes(range) = value {
                match field {
                    2 => created = wire.milliseconds(range, true)?,
                    5 => parent = !range.is_empty(),
                    _ => {}
                }
            }
        }
        Ok(())
    })();
    if decoded.is_err() {
        imported.malformed_records += 1;
        return Ok(None);
    }
    Ok(created.filter(|_| parent))
}

#[derive(Default, Clone, Copy)]
struct Timing {
    created: Option<i64>,
    started: Option<i64>,
    finished_generating: Option<i64>,
    last_chunk: Option<i64>,
    completed: Option<i64>,
}

impl Timing {
    fn latest(self) -> Option<i64> {
        [
            self.created,
            self.started,
            self.finished_generating,
            self.last_chunk,
            self.completed,
        ]
        .into_iter()
        .flatten()
        .max()
    }

    fn end(self) -> Option<i64> {
        self.finished_generating
            .or(self.last_chunk)
            .or(self.completed)
    }

    fn duration(self) -> Option<i64> {
        self.end()?
            .checked_sub(self.started.or(self.created)?)
            .filter(|&ms| ms > 0)
    }
}

fn execution_ended(connection: &Connection, step_index: i64) -> Result<bool> {
    let table = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'executor_metadata')",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    if !table {
        return Ok(false);
    }
    let data: Option<Vec<u8>> = connection
        .query_row(
            "SELECT CASE WHEN length(data) <= 1048576 THEN data END
             FROM executor_metadata ORDER BY idx DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let Some(data) = data else { return Ok(false) };
    let mut cursor = Cursor::new(&data);
    let mut wire = Wire::new(&mut cursor, 0..data.len() as u64);
    let mut reason = 0;
    let mut last_index = 0;
    while let Some((field, value)) = wire.next_field()? {
        match (field, value) {
            (1, Value::Varint(value)) => reason = value,
            (3, Value::Varint(value)) => last_index = i64::from(value as i32),
            _ => {}
        }
    }
    Ok(reason != 0 && last_index >= step_index)
}

#[derive(Default)]
struct Step {
    kind: i64,
    status: i64,
    time: Timing,
    model_id: Option<i64>,
    response: Option<String>,
    tokens: Option<Tokens>,
}

impl Step {
    fn is_planner(&self) -> bool {
        self.kind == PLANNER_RESPONSE
    }

    fn is_open(&self) -> bool {
        matches!(self.status, 1 | 2 | 8 | 9 | 11)
    }

    fn outcome(&self) -> Option<Outcome> {
        match self.status {
            3 => Some(Outcome::Success),
            7 => Some(Outcome::Failed),
            6 | 12 => Some(Outcome::Canceled),
            _ => None,
        }
    }
}

fn read_steps(connection: &Connection, imported: &mut Imported) -> Result<BTreeMap<i64, Step>> {
    let mut statement = connection
        .prepare("SELECT idx, step_type, status, metadata FROM steps ORDER BY idx, rowid")?;
    let mut rows = statement.query([])?;
    let mut steps = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let index = row.get(0)?;
        let mut step = Step {
            kind: row.get(1)?,
            status: row.get(2)?,
            ..Step::default()
        };
        if let ValueRef::Blob(data) = row.get_ref(3)?
            && decode_step(data, &mut step).is_err()
        {
            imported.malformed_records += 1;
            continue;
        }
        steps.insert(index, step);
    }
    Ok(steps)
}

fn decode_step(data: &[u8], step: &mut Step) -> Result<()> {
    let mut cursor = Cursor::new(data);
    let mut wire = Wire::new(&mut cursor, 0..data.len() as u64);
    while let Some((field, value)) = wire.next_field()? {
        match (field, value) {
            (1, Value::Bytes(range)) => step.time.created = wire.milliseconds(range, true)?,
            (7, Value::Bytes(range)) => {
                step.time.finished_generating = wire.milliseconds(range, true)?
            }
            (8, Value::Bytes(range)) => step.time.completed = wire.milliseconds(range, true)?,
            (9, Value::Bytes(range)) if step.is_planner() => {
                let usage = decode_usage(&mut wire.message(range))?;
                step.tokens = usage.tokens;
                step.response = usage.response;
            }
            (11, Value::Varint(id)) if step.is_planner() => {
                step.model_id = i64::try_from(id).ok().filter(|id| *id > 0);
            }
            (22, Value::Bytes(range)) => step.time.last_chunk = wire.milliseconds(range, true)?,
            (32, Value::Bytes(range)) => step.time.started = wire.milliseconds(range, true)?,
            _ => {}
        }
    }
    Ok(())
}

#[derive(Default)]
struct Generation {
    steps: Vec<i64>,
    model: Option<String>,
    request_id: Option<String>,
    response: Option<String>,
    tokens: Option<Tokens>,
    started: Option<i64>,
    duration_ms: Option<i64>,
    stream_timing: Option<(i64, i64)>,
    error: bool,
}

fn read_generations(
    connection: &Connection,
    imported: &mut Imported,
) -> Result<BTreeMap<i64, Generation>> {
    let mut statement = connection.prepare(
        "SELECT idx, rowid FROM gen_metadata WHERE typeof(data) = 'blob' ORDER BY idx, rowid",
    )?;
    let mut rows = statement.query([])?;
    let mut generations = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let index = row.get(0)?;
        let rowid = row.get(1)?;
        let blob = connection.blob_open("main", "gen_metadata", "data", rowid, true)?;
        let bytes = blob.len() as u64;
        let mut reader = BufReader::with_capacity(8192, blob);
        match decode_generation(&mut Wire::new(&mut reader, 0..bytes)) {
            Ok(Some(generation)) => {
                generations.insert(index, generation);
            }
            Ok(None) => {}
            Err(_) => imported.malformed_records += 1,
        }
    }
    Ok(generations)
}

fn decode_generation<R: Read + Seek>(wire: &mut Wire<'_, R>) -> Result<Option<Generation>> {
    let mut generation = Generation::default();
    while let Some((field, value)) = wire.next_field()? {
        match (field, value) {
            (1, Value::Bytes(range)) => decode_chat(&mut wire.message(range), &mut generation)?,
            (2, Value::Varint(index)) => generation.steps.push(i64::from(u32::try_from(index)?)),
            (2, Value::Bytes(range)) => wire.packed_indices(range, &mut generation.steps)?,
            (5, Value::Bytes(range)) => generation.error = !range.is_empty(),
            _ => {}
        }
    }
    Ok((generation.model.is_some()
        || generation.tokens.is_some()
        || generation.request_id.is_some()
        || generation.error)
        .then_some(generation))
}

fn decode_chat<R: Read + Seek>(wire: &mut Wire<'_, R>, generation: &mut Generation) -> Result<()> {
    let mut display = None;
    let mut model = None;
    let mut first_token = None;
    let mut stream_duration = None;
    while let Some((field, value)) = wire.next_field()? {
        if let Value::Bytes(range) = value {
            match field {
                4 => {
                    let usage = decode_usage(&mut wire.message(range))?;
                    generation.tokens = usage.tokens;
                    generation.response = usage.response;
                }
                9 => {
                    let mut start = wire.message(range);
                    while let Some((field, value)) = start.next_field()? {
                        if let (4, Value::Bytes(range)) = (field, value) {
                            generation.started = start.milliseconds(range, true)?;
                        }
                    }
                }
                11 => first_token = wire.milliseconds(range, false)?,
                12 => stream_duration = wire.milliseconds(range, false)?,
                19 => model = wire.text(range)?,
                20 => {
                    let mut entry = wire.message(range);
                    let mut key = None;
                    let mut data = None;
                    while let Some((field, value)) = entry.next_field()? {
                        if let Value::Bytes(range) = value {
                            match field {
                                1 => key = entry.text(range)?,
                                2 => data = Some(range),
                                _ => {}
                            }
                        }
                    }
                    if key.as_deref() == Some("request_id") {
                        generation.request_id =
                            data.map(|range| entry.text(range)).transpose()?.flatten();
                    }
                }
                21 => display = wire.text(range)?,
                _ => {}
            }
        }
    }
    generation.model = display.or(model);
    generation.stream_timing = first_token.zip(stream_duration);
    generation.duration_ms = generation
        .stream_timing
        .and_then(|(first, stream)| first.checked_add(stream))
        .filter(|&ms| ms > 0);
    Ok(())
}

struct Usage {
    tokens: Option<Tokens>,
    response: Option<String>,
}

fn decode_usage<R: Read + Seek>(wire: &mut Wire<'_, R>) -> Result<Usage> {
    let mut fresh = 0;
    let mut cached = 0;
    let mut output = 0;
    let mut reasoning = 0;
    let mut visible_output = 0;
    let mut response = None;
    let mut message_id = None;
    let mut saw_token_fields = false;
    while let Some((field, value)) = wire.next_field()? {
        match (field, value) {
            (2 | 3 | 5 | 9 | 10, Value::Varint(value)) => {
                let value = i64::try_from(value)?;
                saw_token_fields = true;
                match field {
                    2 => fresh = value,
                    3 => output = value,
                    5 => cached = value,
                    9 => reasoning = value,
                    _ => visible_output = value,
                }
            }
            (7, Value::Bytes(range)) => message_id = wire.text(range)?,
            (11, Value::Bytes(range)) => response = wire.text(range)?,
            _ => {}
        }
    }
    if output == 0 {
        output = reasoning
            .checked_add(visible_output)
            .context("output token count overflow")?;
    }
    let input = fresh
        .checked_add(cached)
        .context("input token count overflow")?;
    let tokens = saw_token_fields.then(|| Tokens {
        input: Some(input),
        cache_read: Some(cached),
        cache_write: None,
        output: Some(output),
        reasoning: Some(reasoning),
        total: input.checked_add(output),
    });
    Ok(Usage {
        tokens,
        response: response.or(message_id),
    })
}

#[cfg(test)]
mod tests {
    use super::discover_roots;
    use std::fs;

    #[test]
    fn read_only_snapshot_handles_spaces_unicode_and_uri_delimiters() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("本机 #1 50%.db");
        rusqlite::Connection::open(&path)?
            .execute_batch("CREATE TABLE sample(n); INSERT INTO sample VALUES(42);")?;
        let source = super::open_source(&path, &super::DatabaseVersion::at(&path)?)?;
        assert_eq!(
            source.query_row("SELECT n FROM sample", [], |row| row.get::<_, i64>(0))?,
            42
        );
        assert!(source.execute("DELETE FROM sample", []).is_err());
        Ok(())
    }

    #[test]
    fn discovers_antigravity_acp_profiles_alongside_native_stores() {
        let fixture = tempfile::tempdir().unwrap();
        let gemini_dir = fixture.path().join("gemini-data");
        let t3_home = fixture.path().join("custom-t3");
        let providers = t3_home.join("userdata/providers");
        let native = gemini_dir.join("antigravity");
        let acp = providers.join("antigravity/profile-a/antigravity-acp");
        let other_acp = providers.join("antigravity/profile-b/antigravity-acp");
        for root in [&native, &acp, &other_acp] {
            fs::create_dir_all(root.join("conversations")).unwrap();
        }
        fs::create_dir_all(providers.join("antigravity/uninitialized/antigravity-acp")).unwrap();
        fs::create_dir_all(providers.join("other/profile-c/antigravity-acp/conversations"))
            .unwrap();

        let mut expected = vec![native, acp, other_acp];
        expected.sort_unstable();
        assert_eq!(discover_roots(&gemini_dir, &t3_home), expected);
    }
}
