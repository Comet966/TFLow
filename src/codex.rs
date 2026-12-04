use std::collections::VecDeque;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Result, ensure};
use chrono::DateTime;
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::speed::{ActivityPhase, save_activity};
use crate::store::{load_state, record_usage, save_state, suppress_usage};
use crate::{FileVersion, ImportStats, Imported, Outcome, Platform, Record, Tokens};

const PLATFORM: Platform = Platform::Codex;
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const ANCHOR_BYTES: u64 = 128;
const IMPORT_REVISION: u8 = 4;

pub(crate) fn sync(
    connection: &mut Connection,
    home: &Path,
    stats: &mut ImportStats,
    progress: &mut impl FnMut(&ImportStats),
) {
    for directory in ["sessions", "archived_sessions"] {
        let live = directory == "sessions";
        let directory = home.join(directory);
        match fs::metadata(&directory) {
            Ok(metadata) if metadata.is_dir() => {
                visit(connection, &directory, live, stats, progress)
            }
            Ok(_) => stats.failure(&directory, "session location is not a directory"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => stats.failure(&directory, error),
        }
    }
}

fn visit(
    connection: &mut Connection,
    directory: &Path,
    live: bool,
    stats: &mut ImportStats,
    progress: &mut impl FnMut(&ImportStats),
) {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => return stats.failure(directory, error),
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
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => visit(connection, &path, live, stats, progress),
            Ok(kind) if kind.is_file() => {
                let name = entry.file_name();
                let Some(name) = name.to_str().filter(|name| name.starts_with("rollout-")) else {
                    continue;
                };
                let stem = name
                    .strip_suffix(".jsonl.zst")
                    .or_else(|| name.strip_suffix(".jsonl"));
                if let Some(stem) = stem {
                    stats.imported(
                        import_file(connection, &path, stem, name.ends_with(".zst"), live),
                        &path,
                    );
                    progress(stats);
                }
            }
            Ok(_) => {}
            Err(error) => stats.failure(&path, error),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Checkpoint {
    #[serde(default)]
    revision: u8,
    version: FileVersion,
    offset: u64,
    anchor: u64,
    state: ParseState,
    #[serde(default)]
    archive_tail_checked: bool,
}

impl Checkpoint {
    fn is_current(&self, version: &FileVersion, plain_archive: bool) -> bool {
        self.revision == IMPORT_REVISION
            && self.version == *version
            // Older readers stopped before the last line of a plain archive
            // when it had no newline. Resume those checkpoints once.
            && (!plain_archive || self.offset == version.len || self.archive_tail_checked)
    }
}

fn import_file(
    connection: &mut Connection,
    path: &Path,
    fallback_session: &str,
    compressed: bool,
    live: bool,
) -> Result<Option<Imported>> {
    let plain_archive = !compressed && !live;
    let version = FileVersion::at(path)?;
    let previous = load_state::<Checkpoint>(connection, PLATFORM, path)?;
    if previous
        .as_ref()
        .is_some_and(|previous| previous.is_current(&version, plain_archive))
    {
        return Ok(None);
    }

    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let previous = load_state::<Checkpoint>(&tx, PLATFORM, path)?;
    let mut file = File::open(path)?;
    let version = FileVersion::from_metadata(&file.metadata()?)?;
    if previous
        .as_ref()
        .is_some_and(|previous| previous.is_current(&version, plain_archive))
    {
        return Ok(None);
    }

    let mut offset = 0;
    let mut state = ParseState::default();
    if let Some(previous) = previous.filter(|previous| {
        previous.revision == IMPORT_REVISION
            && !compressed
            && previous.version.identity == version.identity
            && previous.offset <= version.len
    }) && read_anchor(&mut file, previous.offset)? == previous.anchor
    {
        offset = previous.offset;
        state = previous.state;
    }
    file.seek(SeekFrom::Start(offset))?;
    let bytes = version.len - offset;
    let mut imported = Imported::default();
    let mut anchor = 0;
    if compressed {
        let decoder = zstd::stream::read::Decoder::new(file.take(bytes))?;
        read_log(
            BufReader::with_capacity(64 * 1024, decoder),
            &tx,
            &mut state,
            fallback_session,
            true,
            &mut imported,
        )?;
    } else {
        let limit = (&mut file).take(bytes);
        offset += read_log(
            BufReader::with_capacity(64 * 1024, limit),
            &tx,
            &mut state,
            fallback_session,
            plain_archive,
            &mut imported,
        )?;
        anchor = read_anchor(&mut file, offset)?;
        if live && let Some(observed_ms) = state.timing.observed_ms {
            let session = state.session.as_deref().unwrap_or(fallback_session);
            let model = state.timing.turn.as_deref().and_then(|turn| {
                state
                    .models_by_turn
                    .iter()
                    .find(|(id, _)| id == turn)
                    .map(|(_, model)| model.as_str())
            });
            save_activity(
                &tx,
                PLATFORM,
                path,
                session,
                model,
                None,
                (
                    state.timing.started_ms,
                    observed_ms,
                    if state.timing.tools_running {
                        ActivityPhase::Tools
                    } else if state.timing.started_ms.is_some() {
                        ActivityPhase::Generating
                    } else {
                        ActivityPhase::Idle
                    },
                ),
            )?;
        }
    }
    save_state(
        &tx,
        PLATFORM,
        path,
        &Checkpoint {
            revision: IMPORT_REVISION,
            version,
            offset,
            anchor,
            state,
            archive_tail_checked: plain_archive,
        },
    )?;
    tx.commit()?;
    Ok(Some(imported))
}

fn read_anchor(file: &mut File, offset: u64) -> std::io::Result<u64> {
    let count = offset.min(ANCHOR_BYTES);
    file.seek(SeekFrom::Start(offset - count))?;
    let mut anchor = vec![0; count as usize];
    file.read_exact(&mut anchor)?;
    let mut hasher = DefaultHasher::new();
    anchor.hash(&mut hasher);
    Ok(hasher.finish())
}

fn read_log(
    mut reader: impl BufRead,
    connection: &Connection,
    state: &mut ParseState,
    fallback_session: &str,
    finalized: bool,
    stats: &mut Imported,
) -> Result<u64> {
    let mut buffer = Vec::new();
    let mut consumed = 0;
    loop {
        let (length, complete) = read_line(&mut reader, &mut buffer)?;
        if length == 0 || (!complete && !finalized) {
            return Ok(consumed);
        }
        consumed += length;
        if length > MAX_LINE_BYTES as u64 {
            stats.oversized_records += 1;
            continue;
        }
        if buffer.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match parse_line(&buffer) {
            Ok(Some(event)) => state.apply(connection, event, fallback_session, stats)?,
            Ok(None) => {}
            // An archive may still be getting copied. Keep its incomplete JSON
            // available for the next append without replaying preceding lines.
            Err(error) if !complete && error.is_eof() => {
                stats.malformed_records += 1;
                return Ok(consumed - length);
            }
            Err(_) => stats.malformed_records += 1,
        }
    }
}

fn read_line(reader: &mut impl BufRead, buffer: &mut Vec<u8>) -> std::io::Result<(u64, bool)> {
    buffer.clear();
    let mut length = 0;
    loop {
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            return Ok((length, false));
        }
        let newline = bytes.iter().position(|&byte| byte == b'\n');
        let count = newline.map_or(bytes.len(), |position| position + 1);
        length += count as u64;
        if length <= MAX_LINE_BYTES as u64 {
            buffer.extend_from_slice(&bytes[..count]);
        }
        reader.consume(count);
        if newline.is_some() {
            return Ok((length, true));
        }
    }
}

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    timestamp: Option<&'a str>,
    ordinal: Option<u64>,
    #[serde(borrow)]
    payload: &'a RawValue,
}

#[derive(Deserialize)]
struct SessionMeta {
    id: Option<String>,
    session_id: Option<String>,
    timestamp: Option<String>,
    subagent_history_start_ordinal: Option<u64>,
    forked_from_id: Option<String>,
    parent_thread_id: Option<String>,
    history_base: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct TurnContext {
    model: Option<String>,
    turn_id: Option<String>,
}

#[derive(Deserialize)]
struct Usage {
    thread_id: Option<String>,
    response_id: Option<String>,
    turn_id: Option<String>,
    model: Option<String>,
    usage: Option<Tokens>,
    thread_token_usage: Option<Tokens>,
}

#[derive(Deserialize)]
struct TokenCount {
    total_token_usage: Option<Tokens>,
    last_token_usage: Option<Tokens>,
}

#[derive(Deserialize)]
struct EventMessage<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(borrow)]
    info: Option<&'a RawValue>,
    turn_id: Option<String>,
    reason: Option<String>,
    error: Option<TurnError>,
}

#[derive(Deserialize)]
struct TurnError {
    codex_error_info: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct ResponseItem<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    role: Option<&'a str>,
}

#[derive(Deserialize)]
struct Compacted {
    compaction_response_id: Option<String>,
    latest_token_usage_record: Option<Usage>,
}

enum Payload {
    Session(SessionMeta),
    Model(TurnContext),
    Usage(Usage, bool),
    Cumulative(TokenCount),
    Activity(Activity),
    TurnEnd(TurnEnd),
}

struct TurnEnd {
    turn_id: Option<String>,
    outcome: Option<Outcome>,
    failure_kind: Option<&'static str>,
}

enum Activity {
    StartTurn(Option<String>),
    EndTurn(Option<String>),
    Input,
    ToolResult,
    ToolCall,
    Output,
}

struct Event<'a> {
    payload: Payload,
    timestamp: Option<&'a str>,
    ordinal: Option<u64>,
}

fn parse_line(line: &[u8]) -> serde_json::Result<Option<Event<'_>>> {
    let envelope: Envelope<'_> = serde_json::from_slice(line)?;
    let payload = envelope.payload.get();
    let payload = match envelope.kind {
        "session_meta" => Payload::Session(serde_json::from_str(payload)?),
        "turn_context" => Payload::Model(serde_json::from_str(payload)?),
        "token_usage_record" => Payload::Usage(serde_json::from_str(payload)?, false),
        "response_item" => {
            let item: ResponseItem<'_> = serde_json::from_str(payload)?;
            let activity = match (item.kind, item.role) {
                ("message", Some("user")) => Activity::Input,
                ("reasoning", _) | ("message", Some("assistant")) => Activity::Output,
                (kind, _) if kind.ends_with("_output") => Activity::ToolResult,
                (kind, _) if kind.ends_with("_call") => Activity::ToolCall,
                _ => return Ok(None),
            };
            Payload::Activity(activity)
        }
        "event_msg" => {
            let message: EventMessage<'_> = serde_json::from_str(payload)?;
            match (message.kind, message.info) {
                ("token_count", Some(info)) => {
                    Payload::Cumulative(serde_json::from_str(info.get())?)
                }
                ("token_usage_record", _) => Payload::Usage(serde_json::from_str(payload)?, false),
                ("task_started", _) => Payload::Activity(Activity::StartTurn(message.turn_id)),
                ("task_complete" | "turn_aborted", _) => Payload::TurnEnd(message.turn_end()),
                ("user_message", _) => Payload::Activity(Activity::Input),
                _ => return Ok(None),
            }
        }
        "compacted" => {
            let compaction: Compacted = serde_json::from_str(payload)?;
            let Some(usage) = compaction.latest_token_usage_record.filter(|usage| {
                usage.response_id.is_some()
                    && usage.response_id == compaction.compaction_response_id
            }) else {
                return Ok(None);
            };
            Payload::Usage(usage, true)
        }
        _ => return Ok(None),
    };
    Ok(Some(Event {
        payload,
        timestamp: envelope.timestamp,
        ordinal: envelope.ordinal,
    }))
}

impl EventMessage<'_> {
    fn turn_end(self) -> TurnEnd {
        let outcome = if self.error.is_some() {
            Some(Outcome::Failed)
        } else if self.kind == "turn_aborted" && self.reason.as_deref() != Some("review_ended") {
            Some(Outcome::Canceled)
        } else {
            None
        };
        TurnEnd {
            turn_id: self.turn_id,
            outcome,
            failure_kind: self
                .error
                .and_then(|error| failure_kind(error.codex_error_info.as_ref()?)),
        }
    }
}

fn failure_kind(info: &serde_json::Value) -> Option<&'static str> {
    let object = info.as_object().and_then(|entries| entries.iter().next());
    let code = object
        .and_then(|(_, details)| details.get("http_status_code"))
        .and_then(serde_json::Value::as_u64);
    match code {
        Some(429) => return Some("rate_limit"),
        Some(408 | 504) => return Some("timeout"),
        _ => {}
    }
    let category = info
        .as_str()
        .or_else(|| object.map(|(name, _)| name.as_str()))?;
    let normalized = category.replace('_', "").to_ascii_lowercase();
    match normalized.as_str() {
        "ratelimitexceeded" | "usagelimitexceeded" => Some("rate_limit"),
        "timeout" | "requesttimeout" => Some("timeout"),
        _ => None,
    }
}

#[derive(Default, Deserialize, Serialize)]
struct ParseState {
    header_seen: bool,
    session: Option<String>,
    created_ms: Option<i64>,
    inherited_before: Option<u64>,
    forked: bool,
    model: Option<String>,
    models_by_turn: VecDeque<(String, String)>,
    modern_usage: bool,
    cumulative: Option<Tokens>,
    pending: Option<LegacyMatch>,
    #[serde(default)]
    timing: RequestTiming,
}

#[derive(Default, Deserialize, Serialize)]
struct RequestTiming {
    turn: Option<String>,
    #[serde(default)]
    turn_open: bool,
    started_ms: Option<i64>,
    observed_ms: Option<i64>,
    saw_output: bool,
    #[serde(default)]
    awaiting_tool: bool,
    #[serde(default)]
    tools_running: bool,
    recent_responses: VecDeque<String>,
}

impl RequestTiming {
    fn matches_turn(&self, turn: Option<&str>) -> bool {
        self.turn
            .as_deref()
            .zip(turn)
            .is_none_or(|(known, incoming)| known == incoming)
    }

    fn apply(&mut self, activity: Activity, at_ms: i64) {
        if self.observed_ms.is_some_and(|observed| at_ms < observed) {
            return;
        }
        match activity {
            Activity::StartTurn(turn) => {
                self.turn = turn;
                self.turn_open = true;
                self.started_ms = Some(at_ms);
                self.saw_output = false;
                self.awaiting_tool = false;
                self.tools_running = false;
            }
            Activity::EndTurn(turn) if self.matches_turn(turn.as_deref()) => {
                self.turn = None;
                self.turn_open = false;
                self.started_ms = None;
                self.saw_output = false;
                self.awaiting_tool = false;
                self.tools_running = false;
            }
            Activity::Input if !self.saw_output => {
                self.turn_open = true;
                self.started_ms = Some(at_ms);
            }
            Activity::ToolResult if self.turn_open && !self.saw_output => {
                self.started_ms = Some(at_ms);
                self.awaiting_tool = false;
                self.tools_running = false;
            }
            Activity::ToolCall if self.started_ms.is_some() => {
                self.saw_output = true;
                self.awaiting_tool = true;
            }
            Activity::Output if self.started_ms.is_some() => self.saw_output = true,
            _ => return,
        }
        self.observed_ms = Some(at_ms);
    }

    fn finish(&mut self, response: &str, turn: Option<&str>, at_ms: i64) -> Option<i64> {
        if self.recent_responses.iter().any(|id| id == response) {
            return None;
        }
        if self.recent_responses.len() == 32 {
            self.recent_responses.pop_front();
        }
        self.recent_responses.push_back(response.to_owned());
        if !self.matches_turn(turn) || self.observed_ms.is_some_and(|observed| at_ms < observed) {
            return None;
        }
        self.saw_output = false;
        self.tools_running = self.awaiting_tool;
        self.awaiting_tool = false;
        self.observed_ms = Some(at_ms);
        self.started_ms
            .take()
            .and_then(|start| at_ms.checked_sub(start))
            .filter(|ms| *ms > 0)
    }
}

#[derive(Deserialize, Serialize)]
struct LegacyMatch {
    key: String,
    total: Tokens,
    delta: Tokens,
}

impl ParseState {
    fn apply(
        &mut self,
        connection: &Connection,
        event: Event<'_>,
        fallback_session: &str,
        stats: &mut Imported,
    ) -> Result<()> {
        let at = event.timestamp.and_then(timestamp);
        let payload = match event.payload {
            Payload::Session(meta) => {
                if !self.header_seen {
                    self.header_seen = true;
                    self.session = meta.id.or(meta.session_id).filter(|id| !id.is_empty());
                    self.created_ms = meta.timestamp.as_deref().and_then(timestamp).or(at);
                    self.inherited_before = meta.subagent_history_start_ordinal;
                    self.forked = self.inherited_before.is_some()
                        || meta.forked_from_id.is_some()
                        || meta.parent_thread_id.is_some()
                        || meta.history_base.is_some();
                }
                return Ok(());
            }
            payload => payload,
        };
        let inherits_position = self
            .inherited_before
            .zip(event.ordinal)
            .is_some_and(|(start, ordinal)| ordinal < start);
        let inherits_time = self.forked
            && self
                .created_ms
                .zip(at)
                .is_some_and(|(created, at)| at < created - 2_000);
        if inherits_position || inherits_time {
            if let Payload::Cumulative(snapshot) = payload {
                self.cumulative = snapshot
                    .total_token_usage
                    .and_then(Tokens::validate)
                    .or(self.cumulative);
            }
            return Ok(());
        }
        match payload {
            Payload::Model(context) => {
                if self.timing.started_ms.is_some() && self.timing.turn.is_none() {
                    self.timing.turn.clone_from(&context.turn_id);
                }
                self.set_model(context);
            }
            Payload::Activity(activity) => {
                if let Some(at) = at {
                    self.timing.apply(activity, at);
                }
            }
            Payload::TurnEnd(end) => {
                if let Some(at) = at {
                    self.record_terminal(connection, &end, at, fallback_session)?;
                    self.timing.apply(Activity::EndTurn(end.turn_id), at);
                }
            }
            Payload::Usage(usage, compacted) => {
                let Some(at) = at else {
                    stats.missing_timestamps += 1;
                    return Ok(());
                };
                stats.rows_changed +=
                    self.record_response(connection, usage, at, compacted, fallback_session)?;
            }
            Payload::Cumulative(snapshot) if !self.modern_usage => {
                let Some(at) = at else {
                    stats.missing_timestamps += 1;
                    return Ok(());
                };
                let timestamp = event.timestamp.unwrap_or_default();
                stats.rows_changed += self.record_legacy(
                    connection,
                    snapshot,
                    at,
                    timestamp,
                    event.ordinal,
                    fallback_session,
                )?;
            }
            Payload::Cumulative(_) => {}
            Payload::Session(_) => unreachable!(),
        }
        Ok(())
    }

    fn set_model(&mut self, context: TurnContext) {
        self.model = context.model.filter(|model| !model.is_empty());
        if let (Some(turn), Some(model)) = (context.turn_id, self.model.as_ref()) {
            self.models_by_turn.retain(|(known, _)| known != &turn);
            if self.models_by_turn.len() >= 32 {
                self.models_by_turn.pop_front();
            }
            self.models_by_turn.push_back((turn, model.clone()));
        }
    }

    fn record_terminal(
        &self,
        connection: &Connection,
        end: &TurnEnd,
        at_ms: i64,
        fallback_session: &str,
    ) -> Result<()> {
        let (Some(outcome), Some(turn)) = (end.outcome, self.timing.turn.as_deref()) else {
            return Ok(());
        };
        // A terminal turn event is evidence for at most one unmatched model request.
        if !self.timing.matches_turn(end.turn_id.as_deref())
            || self.timing.awaiting_tool
            || self.timing.started_ms.is_none_or(|start| start >= at_ms)
            || self
                .timing
                .observed_ms
                .is_some_and(|observed| observed > at_ms)
        {
            return Ok(());
        }
        let session = self.session.as_deref().unwrap_or(fallback_session);
        let model = self
            .models_by_turn
            .iter()
            .find(|(id, _)| id == turn)
            .map(|(_, model)| model);
        connection.prepare_cached(
            "INSERT INTO codex_request_terminals (session, turn_id, model, at_ms, outcome, failure_kind)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(session, turn_id) DO UPDATE SET
                 model = coalesce(excluded.model, codex_request_terminals.model),
                 failure_kind = coalesce(excluded.failure_kind, codex_request_terminals.failure_kind)
             WHERE codex_request_terminals.model IS NULL AND excluded.model IS NOT NULL
                OR codex_request_terminals.failure_kind IS NULL AND excluded.failure_kind IS NOT NULL",
        )?.execute(params![session, turn, model, at_ms, outcome.name(), end.failure_kind])?;
        Ok(())
    }

    fn record_response(
        &mut self,
        connection: &Connection,
        usage: Usage,
        at_ms: i64,
        compacted: bool,
        fallback_session: &str,
    ) -> Result<usize> {
        if let (Some(own), Some(owner)) = (self.session.as_deref(), usage.thread_id.as_deref())
            && own != owner
        {
            return Ok(0);
        }
        let session = self
            .session
            .as_deref()
            .or(usage.thread_id.as_deref())
            .unwrap_or(fallback_session);
        let tokens = usage.usage.and_then(Tokens::validate);
        let response_id = usage.response_id.filter(|id| !id.is_empty());
        if tokens.is_none() && response_id.is_none() {
            return Ok(0);
        }
        let mut writes = 0;
        if let Some(pending) = self.pending.take()
            && let (Some(total), Some(delta)) =
                (usage.thread_token_usage.and_then(Tokens::validate), tokens)
            && total.same_cumulative(pending.total)
            && delta.same_cumulative(pending.delta)
        {
            writes += suppress_usage(connection, PLATFORM, &pending.key)?;
        }
        // The persisted per-response records and token_count snapshots cover the same
        // requests on current logs. A snapshot-only prefix is still usable after upgrades.
        if !compacted {
            self.modern_usage = true;
        }
        let model = usage.model.filter(|model| !model.is_empty()).or_else(|| {
            match usage.turn_id.as_deref() {
                Some(turn) => self
                    .models_by_turn
                    .iter()
                    .find(|(known, _)| known == turn)
                    .map(|(_, model)| model.clone()),
                None => self.model.clone(),
            }
        });
        let key = response_id.as_ref().map_or_else(
            || format!("unidentified-response:{session}:{at_ms}"),
            |id| format!("response:{session}:{id}"),
        );
        let request = response_id.is_some();
        let duration_ms = if compacted {
            None
        } else {
            response_id
                .as_deref()
                .and_then(|id| self.timing.finish(id, usage.turn_id.as_deref(), at_ms))
        };
        writes += record_usage(
            connection,
            PLATFORM,
            &Record {
                key,
                dedup_key: None,
                session: session.to_owned(),
                model,
                at_ms,
                request,
                outcome: tokens.map(|_| Outcome::Success),
                tokens,
                duration_ms,
                priority: if compacted { 30 } else { 40 },
            },
        )?;
        Ok(writes)
    }

    fn record_legacy(
        &mut self,
        connection: &Connection,
        snapshot: TokenCount,
        at_ms: i64,
        timestamp: &str,
        ordinal: Option<u64>,
        fallback_session: &str,
    ) -> Result<usize> {
        let Some(total) = snapshot.total_token_usage.and_then(Tokens::validate) else {
            return Ok(0);
        };
        let last = snapshot.last_token_usage.and_then(Tokens::validate);
        let previous = self.cumulative.replace(total);
        let delta = match previous {
            Some(previous) if previous.same_cumulative(total) => return Ok(0),
            Some(previous) => total.difference(previous).or(last),
            None => last.or_else(|| (!self.forked).then_some(total)),
        };
        let Some(delta) = delta.filter(|usage| usage.has_usage()) else {
            self.pending = None;
            return Ok(0);
        };
        if self.timing.saw_output {
            self.timing.started_ms = None;
            self.timing.observed_ms = Some(at_ms);
            self.timing.saw_output = false;
            self.timing.awaiting_tool = false;
        }
        let session = self.session.as_deref().unwrap_or(fallback_session);
        let ordinal = ordinal.map_or_else(String::new, |value| value.to_string());
        let key = format!("snapshot:{session}:{timestamp}:{ordinal}");
        ensure!(
            !timestamp.is_empty(),
            "missing original timestamp for legacy usage"
        );
        let writes = record_usage(
            connection,
            PLATFORM,
            &Record {
                key: key.clone(),
                dedup_key: None,
                session: session.to_owned(),
                model: self.model.clone(),
                at_ms,
                request: false,
                outcome: None,
                tokens: Some(delta),
                duration_ms: None,
                priority: 20,
            },
        )?;
        self.pending = Some(LegacyMatch { key, total, delta });
        Ok(writes)
    }
}

fn timestamp(value: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|time| time.timestamp_millis())
}
