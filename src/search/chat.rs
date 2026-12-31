//! Scopes `sessions` and `board`: the student's messages in agent sessions
//! (the session list of `agentprof scan`, `rf.session/1`) and the tasks and
//! notes of the work board (the configured board export command).
//!
//! Both are class `chat`. A board that cannot be read, or a cached export
//! older than `board_max_age`, makes the answer partial, never an error
//! (docs/state-machines.md 3.6 and 7.2).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};

use super::sources::{Doc, Listing, Loaded, Resolver, Row, What, file_stamp, sha256};
use super::units::Unit;
use super::{Class, Context, Scope, board};

/// A message longer than this many characters is cut.
const MESSAGE_CHARS: usize = 8000;

/// How a session's user messages are stored on disk.
enum SessionSource {
    /// One or more plain-JSONL transcript segment files
    /// (`transcript.status` is `"present"` or `"incomplete"`), ordered oldest-first.
    Transcript { segments: Vec<PathBuf> },
    /// T3's `orchestration_v2_projection_turn_items` table in `statev2.sqlite`
    /// (`transcript.status == "turn-items"`), keyed by `t3_thread_id`.
    TurnItems { file: PathBuf, thread_id: String },
}

/// A session of the `sessions` scope.
pub struct SessionDoc {
    title: Option<String>,
    start: Option<String>,
    /// The transcript path as the session list gives it.
    listed: String,
    source: SessionSource,
}

/// Returns true for zstd-compressed transcript segments (e.g. `.jsonl.zst`),
/// which `lab` skips because it does not link `zstd`.
fn is_zst_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zst"))
}

/// The sibling `transcript_full.jsonl` beside a compact Antigravity
/// `transcript.jsonl`, when `path` is one.
fn full_transcript_path(path: &Path) -> Option<PathBuf> {
    (path.file_name().and_then(|n| n.to_str()) == Some("transcript.jsonl"))
        .then(|| path.with_file_name("transcript_full.jsonl"))
}

fn transcript_segment_stamp(path: &Path) -> Option<String> {
    let mut stamp = file_stamp(path)?;
    if let Some(full) = full_transcript_path(path)
        && let Some(full_stamp) = file_stamp(&full)
    {
        stamp.push_str(":full=");
        stamp.push_str(&full_stamp);
    }
    Some(stamp)
}

/// Combined cache stamp over ordered transcript segments. Returns `None` only
/// when none of the segment files can be read.
fn transcript_segments_stamp(segments: &[PathBuf]) -> Option<String> {
    let mut any_present = false;
    let mut stamps = Vec::with_capacity(segments.len());
    for seg in segments {
        if let Some(st) = transcript_segment_stamp(seg) {
            any_present = true;
            stamps.push(st);
        } else {
            stamps.push("missing".into());
        }
    }
    any_present.then(|| stamps.join("|"))
}

pub fn list_sessions(ctx: &Context, resolver: &mut Resolver) -> Result<Listing, String> {
    let Some(rel) = &ctx.sessions else {
        return Ok(Listing::unavailable(
            "scope `sessions`: no session list is configured ([lab] agent_sessions or agent_findings)"
                .into(),
        ));
    };
    resolver.prepare([rel.as_str()])?;
    let Some(path) = resolver.get(rel) else {
        return Ok(Listing::unavailable(format!(
            "scope `sessions`: {rel} does not exist yet (run `agentprof scan`)"
        )));
    };
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut docs = Vec::new();
    // A list that names a session twice indexes it once.
    let mut seen = HashSet::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let s = |p: &str| v.pointer(p).and_then(Value::as_str).map(String::from);
        // Subagent sessions hold the agent's prompts, not the student's words.
        if s("/role").as_deref() == Some("subagent") {
            continue;
        }
        let (Some(source_name), Some(id)) = (s("/source"), s("/id")) else {
            continue;
        };
        let (listed, stamp, source) = match s("/transcript/status").as_deref() {
            Some(status @ ("present" | "incomplete")) => {
                let raw_segments: Vec<String> = v
                    .pointer("/transcript/segments")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .filter(|p| !p.is_empty())
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let transcript_path = s("/transcript/path").filter(|p| !p.is_empty());
                let plain_entries: Vec<(String, PathBuf)> = if raw_segments.is_empty() {
                    transcript_path
                        .iter()
                        .filter(|p| !is_zst_path(Path::new(p)))
                        .map(|p| (p.clone(), crate::config::expand_home(p)))
                        .collect()
                } else {
                    raw_segments
                        .into_iter()
                        .filter(|p| !is_zst_path(Path::new(p)))
                        .map(|p| {
                            let expanded = crate::config::expand_home(&p);
                            (p, expanded)
                        })
                        .collect()
                };
                let segments: Vec<PathBuf> =
                    plain_entries.iter().map(|(_, path)| path.clone()).collect();
                let Some(stamp) = transcript_segments_stamp(&segments) else {
                    continue;
                };
                let last_surviving = || {
                    plain_entries
                        .iter()
                        .rev()
                        .find(|(_, path)| path.is_file())
                        .map(|(raw, _)| raw.clone())
                };
                let listed = if status == "incomplete" {
                    transcript_path
                        .as_deref()
                        .filter(|p| {
                            !is_zst_path(Path::new(p)) && crate::config::expand_home(p).is_file()
                        })
                        .map(String::from)
                        .or_else(last_surviving)
                        .or(transcript_path)
                } else {
                    transcript_path
                        .filter(|p| !is_zst_path(Path::new(p)))
                        .or_else(last_surviving)
                };
                let Some(listed) =
                    listed.or_else(|| plain_entries.last().map(|(raw, _)| raw.clone()))
                else {
                    continue;
                };
                (listed, stamp, SessionSource::Transcript { segments })
            }
            Some("turn-items") => {
                let Some(thread_id) = s("/t3_thread_id").filter(|t| !t.is_empty()) else {
                    continue;
                };
                let Some(listed) = s("/transcript/path").filter(|p| !p.is_empty()) else {
                    continue;
                };
                let file = crate::config::expand_home(&listed);
                let Some(mut stamp) = file_stamp(&file) else {
                    continue;
                };
                let mut wal = file.as_os_str().to_os_string();
                wal.push("-wal");
                if let Some(wal_stamp) = file_stamp(Path::new(&wal)) {
                    stamp.push_str(":wal=");
                    stamp.push_str(&wal_stamp);
                }
                (listed, stamp, SessionSource::TurnItems { file, thread_id })
            }
            _ => continue,
        };
        let key = format!("session:{source_name}:{id}");
        if !seen.insert(key.clone()) {
            continue;
        }
        docs.push(Doc {
            scope: Scope::Sessions,
            key,
            stamp,
            what: What::Session(Box::new(SessionDoc {
                title: s("/title"),
                start: s("/start"),
                listed,
                source,
            })),
        });
    }
    Ok(Listing::complete(docs))
}

/// Drops injected openings and cuts an overlong message to `MESSAGE_CHARS`.
fn finish_user_text(raw: &str) -> Option<String> {
    let text = raw.trim();
    let injected = [
        "<",
        "# AGENTS.md",
        "[Request interrupted",
        "Caveat:",
        "[User attached one or more files without additional text.",
    ];
    if text.is_empty() || injected.iter().any(|p| text.starts_with(p)) {
        return None;
    }
    Some(match text.char_indices().nth(MESSAGE_CHARS) {
        Some((cut, _)) => text[..cut].to_string(),
        None => text.to_string(),
    })
}

/// Removes every `<tag ...>...</tag>` span where `open_prefix` is `<tag` and
/// `close_tag` is `</tag>`.
fn strip_tag_blocks(text: &str, open_prefix: &str, close_tag: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(open_prefix) {
        let after_prefix = &rest[pos + open_prefix.len()..];
        let valid_open = after_prefix
            .as_bytes()
            .first()
            .is_some_and(|b| matches!(b, b'>' | b' ' | b'\t' | b'\r' | b'\n'));
        if !valid_open {
            out.push_str(&rest[..pos + open_prefix.len()]);
            rest = after_prefix;
            continue;
        }
        let Some(end_rel) = after_prefix.find(close_tag) else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..pos]);
        rest = &after_prefix[end_rel + close_tag.len()..];
    }
    out.push_str(rest);
    out
}

/// Removes inline `[assistant-quote-N]` citation placeholders that T3 inserts
/// beside an `<assistant_citations>` block.
fn strip_assistant_quote_markers(text: &str) -> String {
    const PREFIX: &str = "[assistant-quote-";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(PREFIX) {
        let after = &rest[pos + PREFIX.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && after.as_bytes().get(digits) == Some(&b']') {
            out.push_str(&rest[..pos]);
            rest = &after[digits + 1..];
        } else {
            out.push_str(&rest[..pos + PREFIX.len()]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Strips T3 `<assistant_citations>...</assistant_citations>` blocks while
/// preserving any user-authored `citation.comment` strings inside them.
fn strip_assistant_citations(text: &str) -> String {
    const OPEN: &str = "<assistant_citations>";
    const CLOSE: &str = "</assistant_citations>";
    if !text.contains(OPEN) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut comments: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        out.push_str(&rest[..start]);
        let after = &rest[start + OPEN.len()..];
        let Some(end) = after.find(CLOSE) else {
            rest = "";
            break;
        };
        let inner = &after[..end];
        if let Some(arr_start) = inner.find('[')
            && let Some(arr_end) = inner.rfind(']')
            && arr_start < arr_end
            && let Ok(Value::Array(items)) =
                serde_json::from_str::<Value>(&inner[arr_start..=arr_end])
        {
            for item in items {
                if let Some(comment) = item
                    .pointer("/citation/comment")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                {
                    comments.push(comment.to_string());
                }
            }
        }
        rest = &after[end + CLOSE.len()..];
    }
    out.push_str(rest);
    let mut cleaned = strip_assistant_quote_markers(&out).trim().to_string();
    for comment in comments {
        if !cleaned.is_empty() {
            cleaned.push('\n');
        }
        cleaned.push_str(&comment);
    }
    cleaned
}

/// Removes synthetic `[Attached <kind> "..." is saved at: ...]` lines added by T3.
fn strip_attached_lines(text: &str) -> String {
    text.lines()
        .filter(|line| {
            let t = line.trim();
            !(t.starts_with("[Attached ") && t.contains("\" is saved at: ") && t.ends_with(']'))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Strips T3 Code prompt envelopes (`<t3_code_instructions>`,
/// `<t3_code_orchestration_instructions>`, `<user_request>`), trailing
/// `<runtime_info>`, side-chat framing, `<t3_context>`, `[Attached ...]`
/// lines, and `<assistant_citations>` boilerplate before passing the result to
/// `finish_user_text`.
fn clean_t3_text(raw: &str) -> Option<String> {
    let mut s = raw.trim();

    // 1. Strip leading T3 instruction envelopes (`<t3_code_instructions>` and/or
    //    `<t3_code_orchestration_instructions>`, which may be chained), then
    //    unwrap an optional `<user_request>...</user_request>` envelope.
    loop {
        let mut stripped = false;
        for (open, close) in [
            ("<t3_code_instructions>", "</t3_code_instructions>"),
            (
                "<t3_code_orchestration_instructions>",
                "</t3_code_orchestration_instructions>",
            ),
        ] {
            if let Some(rest) = s.strip_prefix(open) {
                let close_pos = rest.find(close)?;
                s = rest[close_pos + close.len()..].trim();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    if let Some(req_rest) = s.strip_prefix("<user_request>") {
        let req_end = req_rest.rfind("</user_request>")?;
        s = req_rest[..req_end].trim();
    }

    // Strip trailing T3 runtime block on plain follow-ups.
    const T3_RUNTIME_START: &str = "<runtime_info>In case you're asked: you are running in T3 Code";
    if let Some(idx) = s.rfind(T3_RUNTIME_START) {
        s = s[..idx].trim_end();
    }

    // 2. Unwrap T3 side-chat framing (`You are in a side chat beside the main thread...`).
    if s.starts_with("You are in a side chat beside the main thread.") {
        let marker = s
            .find("\nUser message:\n")
            .map(|i| i + "\nUser message:\n".len())
            .or_else(|| {
                s.find("\r\nUser message:\r\n")
                    .map(|i| i + "\r\nUser message:\r\n".len())
            })?;
        s = s[marker..].trim();
    }

    // 3. Strip T3 inline context, attached-file/image lines, and assistant citation boilerplate.
    let stripped = strip_tag_blocks(s, "<t3_context", "</t3_context>");
    let stripped = strip_attached_lines(&stripped);
    let stripped = strip_assistant_citations(&stripped);
    finish_user_text(&stripped)
}

/// Extracts only user-authored text from an Antigravity `USER_INPUT` content
/// string (plain, Orca, standalone CLI, or T3-wrapped) or a T3 `user_message`
/// turn item. Drops Antigravity `<USER_REQUEST>`/`<ADDITIONAL_METADATA>`
/// envelopes before delegating T3 wrapper/boilerplate stripping to
/// `clean_t3_text`.
fn clean_antigravity_text(raw: &str) -> Option<String> {
    let mut s = raw.trim();

    // Unwrap outer Antigravity `<USER_REQUEST>...</USER_REQUEST>` envelope
    // (discarding trailing `<ADDITIONAL_METADATA>`, `<USER_SETTINGS_CHANGE>`, etc.).
    if let Some(rest) = s.strip_prefix("<USER_REQUEST>") {
        if let Some(end) = rest.rfind("</USER_REQUEST>") {
            s = rest[..end].trim();
        } else {
            let trimmed = rest.trim();
            // Truncated before `</USER_REQUEST>` with T3 boilerplate at the start:
            // never leak T3 instructions into the index.
            if trimmed.starts_with("<t3_code") {
                return None;
            }
            s = trimmed;
        }
    }

    clean_t3_text(s)
}

fn truncates_content(v: &Value) -> bool {
    v.get("truncated_fields")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|item| item.as_str() == Some("content")))
}

/// Resolves the full `content` string of a truncated Antigravity `USER_INPUT`
/// record from sibling `transcript_full.jsonl` lines. Checks `line_index` first
/// (matching `step_index` when both carry one), then scans by `step_index`.
fn full_content_from_lines(v: &Value, line_index: usize, full_lines: &[String]) -> Option<String> {
    let target_step = v.get("step_index");
    let matches_record = |cand: &Value| -> bool {
        if cand.get("type").and_then(Value::as_str) != Some("USER_INPUT") {
            return false;
        }
        match (target_step, cand.get("step_index")) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
    };
    if let Some(line) = full_lines.get(line_index)
        && let Ok(cand) = serde_json::from_str::<Value>(line)
        && matches_record(&cand)
        && let Some(content) = cand.get("content").and_then(Value::as_str)
    {
        return Some(content.to_string());
    }
    let step = target_step?;
    for line in full_lines {
        if !line.contains("\"USER_INPUT\"") {
            continue;
        }
        let Ok(cand) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if cand.get("type").and_then(Value::as_str) == Some("USER_INPUT")
            && cand.get("step_index") == Some(step)
            && let Some(content) = cand.get("content").and_then(Value::as_str)
        {
            return Some(content.to_string());
        }
    }
    None
}

/// Extracts plain text from an ACP `session/prompt` `params.prompt` value
/// (either a string or an array of text content blocks / strings).
fn acp_prompt_text(prompt: &Value) -> Option<String> {
    match prompt {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                if let Some(s) = item.as_str() {
                    if !s.is_empty() {
                        parts.push(s);
                    }
                    continue;
                }
                let ty = item.get("type").and_then(Value::as_str);
                if matches!(ty, None | Some("text"))
                    && let Some(t) = item.get("text").and_then(Value::as_str)
                    && !t.is_empty()
                {
                    parts.push(t);
                }
            }
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

/// The text a person typed in one transcript record, if it holds any:
/// Claude Code `user` records that are not meta or sidechain, Codex
/// `response_item` user messages, Antigravity `USER_INPUT` (`USER_EXPLICIT`)
/// records, and headless Antigravity ACP client `session/prompt` records.
/// Tool results and injected context are not.
#[cfg(test)]
fn user_text(v: &Value) -> Option<String> {
    user_text_with_full(v, None)
}

fn user_text_with_full(v: &Value, full_override: Option<&str>) -> Option<String> {
    let cleaned_blocks = |content: &Value, kind: &str| -> Option<String> {
        match content {
            Value::String(s) => clean_t3_text(s),
            Value::Array(items) => {
                let texts: Vec<String> = items
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some(kind))
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .filter_map(clean_t3_text)
                    .collect();
                (!texts.is_empty())
                    .then(|| texts.join("\n"))
                    .and_then(|joined| finish_user_text(&joined))
            }
            _ => None,
        }
    };
    let flag = |k: &str| v.get(k).and_then(Value::as_bool) == Some(true);
    match v.get("type").and_then(Value::as_str) {
        Some("user") if !flag("isMeta") && !flag("isSidechain") => {
            cleaned_blocks(v.pointer("/message/content")?, "text")
        }
        Some("response_item")
            if v.pointer("/payload/type").and_then(Value::as_str) == Some("message")
                && v.pointer("/payload/role").and_then(Value::as_str) == Some("user") =>
        {
            cleaned_blocks(v.pointer("/payload/content")?, "input_text")
        }
        Some("USER_INPUT") if v.get("source").and_then(Value::as_str) == Some("USER_EXPLICIT") => {
            let content = full_override.or_else(|| v.get("content").and_then(Value::as_str))?;
            clean_antigravity_text(content)
        }
        _ if v.get("dir").and_then(Value::as_str) == Some("client")
            && v.pointer("/payload/method").and_then(Value::as_str) == Some("session/prompt") =>
        {
            let prompt = acp_prompt_text(v.pointer("/payload/params/prompt")?)?;
            clean_antigravity_text(&prompt)
        }
        _ => None,
    }
}

/// Openings of user-role messages that an agent or a tool wrote, by rule.
const LEFT_OUT: &[(&str, &[&str])] = &[
    (
        "compaction",
        &["This session is being continued from a previous conversation"],
    ),
    (
        "brief",
        &[
            "Act as the ",
            "Goal: do board task",
            "You own board task",
            "Work board task",
            "# Worker\n",
            "# Worker\r\n",
            "# Judge\n",
            "# Judge\r\n",
            "[T3 Code: scheduled task ",
            "[T3 Code: the agent in T3 thread ",
            "[T3 Code: this message came through T3 Code's tools",
        ],
    ),
    (
        "wake-up",
        &[
            "the user answered ask",
            "Continue where you left off",
            "Delegated task turn ended.",
            "Delegated tasks turns ended.",
            "Stop hook feedback:",
            "Stop hook blocked termination:",
            "Wake-up hook:",
            "[Wake-up",
        ],
    ),
];
/// A message of fewer words is too short to find.
const MIN_WORDS: usize = 3;

/// The rule that leaves a message out of the scope, if one does.
fn left_out(text: &str) -> Option<&'static str> {
    LEFT_OUT
        .iter()
        .find(|(_, openings)| openings.iter().any(|o| text.starts_with(o)))
        .map(|(rule, _)| *rule)
        .or_else(|| {
            ((text.starts_with("Pull request #")
                && text.ends_with(", so T3 Code stopped watching it."))
                || (text.starts_with("board ") && text.contains("away from it")))
            .then_some("wake-up")
        })
        .or_else(|| (super::han::word_count(text) < MIN_WORDS).then_some("short"))
}

fn session_heading(s: &SessionDoc) -> (Option<String>, String) {
    let date = s
        .start
        .as_deref()
        .map(|d| d.chars().take(10).collect::<String>());
    let heading = [date.clone(), s.title.clone()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    (date, heading)
}

fn finish_loaded_session(
    s: &SessionDoc,
    date: Option<String>,
    heading: String,
    anchor: String,
    units: Vec<Unit>,
    dropped: BTreeMap<&str, usize>,
) -> Loaded {
    let hash = sha256(
        units
            .iter()
            .map(|u| format!("{}\n{}\n", u.start, u.body))
            .chain([heading])
            .collect::<String>()
            .as_bytes(),
    );
    Loaded {
        row: Row {
            class: Some(Class::Chat),
            title: s.title.clone(),
            date,
            kind: Some("session".into()),
            anchor: Some(anchor),
            info: (!dropped.is_empty()).then(|| json!({ "left_out": dropped })),
            ..Row::default()
        },
        units,
        hash,
        stale: Vec::new(),
        note: None,
    }
}

/// Opens a SQLite database strictly read-only, falling back to `immutable=1`
/// only when `mode=ro` fails and no `-wal` file exists beside it.
fn open_sqlite_ro(path: &Path) -> Result<Option<Connection>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let try_open = |conn: rusqlite::Result<Connection>| -> rusqlite::Result<Connection> {
        let c = conn?;
        c.busy_timeout(Duration::from_millis(2_000))?;
        c.query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |_| Ok(()))?;
        Ok(c)
    };
    let ro = try_open(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    ));
    match ro {
        Ok(c) => Ok(Some(c)),
        Err(e) => {
            let mut wal = path.as_os_str().to_os_string();
            wal.push("-wal");
            if Path::new(&wal).exists() {
                return Err(format!("{}: {e}", path.display()));
            }
            let encoded = path
                .to_string_lossy()
                .replace('%', "%25")
                .replace('?', "%3F")
                .replace('#', "%23");
            let uri = format!("file:{encoded}?immutable=1");
            let c = try_open(Connection::open_with_flags(
                uri,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
            ))
            .map_err(|e2| format!("{}: {e2}", path.display()))?;
            Ok(Some(c))
        }
    }
}

/// Returns whether a JSON metadata field carries a non-empty, truthy value.
///
/// Treats missing values, `null`, `false`, empty/whitespace strings, empty
/// arrays, and empty objects as absent so falsy/empty optional fields do not
/// misclassify real user messages as automated or compacted.
fn is_present_json(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
        Some(Value::Bool(true) | Value::Number(_)) => true,
    }
}

/// Loads user messages for a rotated Antigravity session from T3's
/// `orchestration_v2_projection_turn_items` table (`type = 'user_message'`).
fn load_turn_items(s: &SessionDoc, file: &Path, thread_id: &str) -> Result<Option<Loaded>, String> {
    let Some(conn) = open_sqlite_ro(file)? else {
        return Ok(None);
    };
    let has_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'orchestration_v2_projection_turn_items')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| format!("{}: {e}", file.display()))?;
    if !has_table {
        return Ok(None);
    }
    let mut stmt = conn
        .prepare(
            "SELECT ordinal, payload_json \
             FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND type = 'user_message' \
             ORDER BY ordinal",
        )
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let rows = stmt
        .query_map([thread_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let (date, heading) = session_heading(s);
    let mut dropped: BTreeMap<&str, usize> = BTreeMap::new();
    let mut units = Vec::new();
    for row in rows {
        let (ordinal, payload_json) = row.map_err(|e| format!("{}: {e}", file.display()))?;
        let Ok(payload) = serde_json::from_str::<Value>(&payload_json) else {
            continue;
        };
        if is_present_json(payload.get("idleCompaction")) {
            *dropped.entry("compaction").or_default() += 1;
            continue;
        }
        let automated = is_present_json(payload.get("scheduledTaskId"))
            || is_present_json(payload.get("senderThreadId"))
            || is_present_json(payload.get("linkedSender"))
            || payload
                .get("createdBy")
                .and_then(Value::as_str)
                .map(str::trim)
                .is_some_and(|by| !by.is_empty() && by != "user");
        if automated {
            *dropped.entry("brief").or_default() += 1;
            continue;
        }
        let Some(raw) = payload.get("text").and_then(Value::as_str) else {
            continue;
        };
        let Some(body) = clean_antigravity_text(raw) else {
            continue;
        };
        if let Some(rule) = left_out(&body) {
            *dropped.entry(rule).or_default() += 1;
            continue;
        }
        let ord = usize::try_from(ordinal).unwrap_or(0);
        units.push(Unit {
            start: ord,
            end: ord,
            heading: heading.clone(),
            body,
        });
    }
    let anchor = format!("{}::thread:{thread_id}", s.listed);
    Ok(Some(finish_loaded_session(
        s, date, heading, anchor, units, dropped,
    )))
}

/// One unit per message the student typed, at its cumulative 1-based transcript
/// line across ordered segments (or turn-item ordinal for rotated T3 sessions).
/// The messages left out are counted by rule in the row's `info.left_out`.
pub fn load_session(s: &SessionDoc) -> Result<Option<Loaded>, String> {
    let segments = match &s.source {
        SessionSource::TurnItems { file, thread_id } => {
            return load_turn_items(s, file, thread_id);
        }
        SessionSource::Transcript { segments } => segments,
    };
    let (date, heading) = session_heading(s);
    let mut dropped: BTreeMap<&str, usize> = BTreeMap::new();
    let mut units = Vec::new();
    let mut any_read = false;
    let mut line_offset = 0usize;
    for seg in segments {
        if is_zst_path(seg) {
            continue;
        }
        let bytes = match std::fs::read(seg) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", seg.display())),
        };
        any_read = true;
        let text = String::from_utf8_lossy(&bytes);
        // Lazily read sibling `transcript_full.jsonl` only when a record truncates `content`.
        let mut full_lines: Option<Option<Vec<String>>> = None;
        let mut seg_lines = 0usize;
        for (i, line) in text.lines().enumerate() {
            seg_lines = i + 1;
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let full_override = if v.get("type").and_then(Value::as_str) == Some("USER_INPUT")
                && v.get("source").and_then(Value::as_str) == Some("USER_EXPLICIT")
                && truncates_content(&v)
            {
                let loaded_full = full_lines.get_or_insert_with(|| {
                    let path = full_transcript_path(seg)?;
                    let raw = std::fs::read(path).ok()?;
                    Some(
                        String::from_utf8_lossy(&raw)
                            .lines()
                            .map(String::from)
                            .collect(),
                    )
                });
                loaded_full
                    .as_deref()
                    .and_then(|lines| full_content_from_lines(&v, i, lines))
            } else {
                None
            };
            let Some(body) = user_text_with_full(&v, full_override.as_deref()) else {
                continue;
            };
            if let Some(rule) = left_out(&body) {
                *dropped.entry(rule).or_default() += 1;
                continue;
            }
            let line_no = line_offset + i + 1;
            units.push(Unit {
                start: line_no,
                end: line_no,
                heading: heading.clone(),
                body,
            });
        }
        line_offset += seg_lines;
    }
    if !any_read {
        return Ok(None);
    }
    Ok(Some(finish_loaded_session(
        s,
        date,
        heading,
        s.listed.clone(),
        units,
        dropped,
    )))
}

/// The board's tasks from the cached export, or a notice why the board could
/// not be read. A query never waits for the export: a cache older than
/// `board_max_age`, or none, starts a detached refresh (board.rs).
pub fn list_board(ctx: &Context) -> Listing {
    let Some(command) = &ctx.board_export else {
        return Listing::unavailable(
            "scope `board`: no board export command is configured ([lab.search] board_export \
             or [lab.archive] board_export)"
                .into(),
        );
    };
    let max_age = board::max_age(ctx.project);
    let cache = board::read(&ctx.dir, command);
    if let Some(c) = &cache
        && c.age < max_age
    {
        return Listing::complete(board_docs(&c.tasks));
    }
    let refresh = match board::start(ctx.project, &ctx.dir) {
        Ok(board::Refresh::Started) => "a refresh started".to_string(),
        Ok(board::Refresh::Running) => "a refresh is running".to_string(),
        Ok(board::Refresh::Waiting) => format!(
            "the next refresh starts after {} from the last failure",
            board::age_text(board::RETRY_AFTER)
        ),
        Err(e) => format!("a refresh did not start: {e}"),
    };
    let failed = board::last_error(&ctx.dir)
        .map(|(e, ago)| {
            format!(
                "; the last refresh failed {} ago: {e}",
                board::age_text(ago)
            )
        })
        .unwrap_or_default();
    match cache {
        Some(c) => {
            let mut listing = Listing::complete(board_docs(&c.tasks));
            listing.notices.push(format!(
                "scope `board`: the board export is {} old, older than board_max_age ({}); \
                 the answer uses it and {refresh}{failed}",
                board::age_text(c.age),
                board::age_text(max_age),
            ));
            listing
        }
        None => Listing::unavailable(format!(
            "scope `board`: no board export is cached yet; {refresh} \
             (`lab search --refresh-board` waits for it){failed}"
        )),
    }
}

/// A doc for each task; an export that names a task twice indexes it once.
fn board_docs(tasks: &[Value]) -> Vec<Doc> {
    let mut seen = HashSet::new();
    tasks
        .iter()
        .filter_map(|t| {
            let id = t.get("id")?.as_str()?.to_string();
            seen.insert(id.clone()).then_some(())?;
            Some(Doc {
                scope: Scope::Board,
                key: format!("board:{id}"),
                stamp: sha256(t.to_string().as_bytes()),
                what: What::Task(Box::new(t.clone())),
            })
        })
        .collect()
}

/// A task: one unit of its title, body, acceptance and summary, and one per
/// note, numbered from 1 in the order the export gives them.
pub fn load_task(t: &Value) -> Loaded {
    let s = |k: &str| {
        t.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let id = s("id").unwrap_or_default().to_string();
    let title = s("title").map(String::from);
    let main = [s("title"), s("body"), s("acceptance"), s("summary")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    let mut units = vec![Unit {
        start: 0,
        end: 0,
        heading: String::new(),
        body: main,
    }];
    let notes = t
        .get("notes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for (n, note) in notes.enumerate() {
        let field = |k: &str| note.get(k).and_then(Value::as_str).unwrap_or_default();
        let text = match note {
            Value::String(s) => s.as_str(),
            _ => field("text"),
        };
        if text.trim().is_empty() {
            continue;
        }
        let date: String = field("at").chars().take(10).collect();
        units.push(Unit {
            start: n + 1,
            end: n + 1,
            heading: [field("kind"), &date]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
            body: text.trim().to_string(),
        });
    }
    Loaded {
        row: Row {
            class: Some(Class::Chat),
            record_id: Some(id.clone()),
            title,
            summary: s("status").map(String::from),
            date: s("updated_at")
                .or(s("created_at"))
                .map(|d| d.chars().take(10).collect()),
            status: None,
            kind: Some("task".into()),
            info: Some(json!({ "status": s("status") })),
            ids: id,
            ..Row::default()
        },
        units,
        hash: sha256(t.to_string().as_bytes()),
        stale: Vec::new(),
        note: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_typed_messages_and_skips_tool_results_and_injected_text() {
        let text = |line: &str| user_text(&serde_json::from_str(line).unwrap());
        assert_eq!(
            text(r#"{"type":"user","message":{"content":"Why does HiREC win?"}}"#).as_deref(),
            Some("Why does HiREC win?")
        );
        assert_eq!(
            text(r#"{"type":"user","message":{"content":[{"type":"text","text":"a"},{"type":"tool_result","content":"x"}]}}"#).as_deref(),
            Some("a")
        );
        assert!(
            text(r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}"#)
                .is_none()
        );
        assert!(text(r#"{"type":"user","isMeta":true,"message":{"content":"m"}}"#).is_none());
        assert!(
            text(r#"{"type":"user","message":{"content":"<command-name>/x</command-name>"}}"#)
                .is_none()
        );
        assert!(text(r#"{"type":"assistant","message":{"content":"no"}}"#).is_none());
        assert_eq!(
            text(r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"codex q"}]}}"#).as_deref(),
            Some("codex q")
        );
    }

    #[test]
    fn reads_antigravity_user_input_and_strips_t3_wrappers() {
        let text = |v: Value| user_text(&v);
        // Plain Orca / standalone Antigravity USER_EXPLICIT record.
        assert_eq!(
            text(json!({
                "type": "USER_INPUT",
                "source": "USER_EXPLICIT",
                "content": "<USER_REQUEST>\nCompare the bitemporal retrieval baselines.\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-12-26T12:00:00+09:00.\n</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\nModel Selection\n</USER_SETTINGS_CHANGE>"
            }))
            .as_deref(),
            Some("Compare the bitemporal retrieval baselines.")
        );
        // Non-explicit USER_INPUT and SYSTEM_MESSAGE are skipped.
        assert!(
            text(json!({
                "type": "USER_INPUT",
                "source": "SYSTEM",
                "content": "<USER_REQUEST>\nSystem prompt\n</USER_REQUEST>"
            }))
            .is_none()
        );
        assert!(
            text(json!({
                "type": "SYSTEM_MESSAGE",
                "source": "SYSTEM",
                "content": "The following is a <SYSTEM_MESSAGE>"
            }))
            .is_none()
        );
        // T3-wrapped record with <t3_code_instructions>, <user_request>, and <runtime_info>.
        assert_eq!(
            text(json!({
                "type": "USER_INPUT",
                "source": "USER_EXPLICIT",
                "content": "<USER_REQUEST>\n<t3_code_instructions>\n## T3 Code interaction mode: Default\nBoilerplate rules.\n</t3_code_instructions>\n\n<user_request>\nExplain why FinQA recall dropped on restated filings.\n</user_request><runtime_info>In case you're asked: you are running in T3 Code through the Antigravity harness.</runtime_info>\nUse `t3_feedback` only when the user asks you to send T3 feedback.\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\ntime\n</ADDITIONAL_METADATA>"
            }))
            .as_deref(),
            Some("Explain why FinQA recall dropped on restated filings.")
        );
        // T3 orchestration instructions variant.
        assert_eq!(
            text(json!({
                "type": "USER_INPUT",
                "source": "USER_EXPLICIT",
                "content": "<USER_REQUEST>\n<t3_code_orchestration_instructions>Orchestration rules</t3_code_orchestration_instructions>\n\n<user_request>\nCheck the thesis milestones.\n</user_request>\n</USER_REQUEST>"
            }))
            .as_deref(),
            Some("Check the thesis milestones.")
        );
        // Plain follow-up with trailing T3 <runtime_info>.
        assert_eq!(
            text(json!({
                "type": "USER_INPUT",
                "source": "USER_EXPLICIT",
                "content": "<USER_REQUEST>\nSummarize slide eight.\n<runtime_info>In case you're asked: you are running in T3 Code through the Antigravity harness.</runtime_info>\n</USER_REQUEST>"
            }))
            .as_deref(),
            Some("Summarize slide eight.")
        );
        // Truncated T3 boilerplate without closing tag never leaks.
        assert!(
            text(json!({
                "type": "USER_INPUT",
                "source": "USER_EXPLICIT",
                "content": "<USER_REQUEST>\n<t3_code_instructions>\n## T3 Code interaction mode: Default..."
            }))
            .is_none()
        );
        // Side-chat framing + assistant citations + t3_context + attached image line.
        assert_eq!(
            text(json!({
                "type": "USER_INPUT",
                "source": "USER_EXPLICIT",
                "content": "<USER_REQUEST>\n<t3_code_instructions>rules</t3_code_instructions>\n\n<user_request>\nYou are in a side chat beside the main thread. The main thread may still be running in the same worktree.\n\nUse t3_thread_read on thread abc.\n\nUser message:\n[assistant-quote-1] Could we audit the EDINET parser?\n\n<t3_context version=\"1\">\n<context kind=\"image\" id=\"1\">\nname: shot.png\n</context>\n</t3_context>\n\n<assistant_citations>\nThe following citations refer to earlier assistant responses.\n[{\"id\":\"assistant-quote-1\",\"citation\":{\"text\":\"Assistant prose should not appear\",\"comment\":\"Keep it concise\"}}]\n</assistant_citations>\n\n[Attached image \"shot.png\" is saved at: /tmp/t3/userdata/attachments/shot.png]\n</user_request>\n</USER_REQUEST>"
            }))
            .as_deref(),
            Some("Could we audit the EDINET parser?\nKeep it concise")
        );
        // Attachment-only messages drop cleanly.
        assert!(
            text(json!({
                "type": "USER_INPUT",
                "source": "USER_EXPLICIT",
                "content": "<USER_REQUEST>\n[Attached image \"a.jpg\" is saved at: /tmp/a.jpg]\n</USER_REQUEST>"
            }))
            .is_none()
        );
        assert!(
            text(json!({
                "type": "USER_INPUT",
                "source": "USER_EXPLICIT",
                "content": "<USER_REQUEST>\n[Attached file \"report.pdf\" is saved at: /tmp/report.pdf]\n</USER_REQUEST>"
            }))
            .is_none()
        );
        assert!(
            text(json!({
                "type": "USER_INPUT",
                "source": "USER_EXPLICIT",
                "content": "<USER_REQUEST>\n[User attached one or more files without additional text. Respond using the conversation context and the attached files.]\n</USER_REQUEST>"
            }))
            .is_none()
        );
        // Prose mentioning `<t3_code_instructions>` mid-sentence is preserved.
        assert_eq!(
            text(json!({
                "type": "USER_INPUT",
                "source": "USER_EXPLICIT",
                "content": "<USER_REQUEST>\nWhy does <t3_code_instructions> show up in chat?\n</USER_REQUEST>"
            }))
            .as_deref(),
            Some("Why does <t3_code_instructions> show up in chat?")
        );
    }

    #[test]
    fn clean_antigravity_text_strips_chained_t3_instruction_envelopes() {
        // Stacked <t3_code_instructions> + <t3_code_orchestration_instructions> + <user_request>.
        assert_eq!(
            clean_antigravity_text(
                "<USER_REQUEST>\n\
                 <t3_code_instructions>\nInteraction mode rules.\n</t3_code_instructions>\n\n\
                 <t3_code_orchestration_instructions>\nOrchestration rules.\n</t3_code_orchestration_instructions>\n\n\
                 <user_request>\nAudit the FinQA restatement table.\n</user_request>\
                 <runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>\n\
                 </USER_REQUEST>\n<ADDITIONAL_METADATA>\ntime\n</ADDITIONAL_METADATA>"
            )
            .as_deref(),
            Some("Audit the FinQA restatement table.")
        );
        // Reversed stacking order without outer <USER_REQUEST> (e.g. ACP / turn items).
        assert_eq!(
            clean_antigravity_text(
                "<t3_code_orchestration_instructions>Orch rules</t3_code_orchestration_instructions>\n\
                 <t3_code_instructions>Code rules</t3_code_instructions>\n\
                 <user_request>\nCompare dense and BM25 recall.\n</user_request>"
            )
            .as_deref(),
            Some("Compare dense and BM25 recall.")
        );
        // Instruction block followed by bare text (no <user_request> wrapper).
        assert_eq!(
            clean_antigravity_text(
                "<USER_REQUEST>\n\
                 <t3_code_instructions>Interaction rules</t3_code_instructions>\n\n\
                 Explain why bitemporal recall improved.\n\
                 <runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>\n\
                 </USER_REQUEST>"
            )
            .as_deref(),
            Some("Explain why bitemporal recall improved.")
        );
        // Stacked instruction blocks followed by bare text without <user_request>.
        assert_eq!(
            clean_antigravity_text(
                "<t3_code_instructions>Code rules</t3_code_instructions>\n\
                 <t3_code_orchestration_instructions>Orch rules</t3_code_orchestration_instructions>\n\n\
                 Check the EDINET footnote parser."
            )
            .as_deref(),
            Some("Check the EDINET footnote parser.")
        );
        // Truncated inside T3 instruction boilerplate without closing tag returns None.
        assert!(
            clean_antigravity_text(
                "<t3_code_instructions>\n## T3 Code interaction mode: Default..."
            )
            .is_none()
        );
        assert!(
            clean_antigravity_text(
                "<t3_code_orchestration_instructions>\n## Orchestration rules truncated..."
            )
            .is_none()
        );
        assert!(
            clean_antigravity_text(
                "<USER_REQUEST>\n\
                 <t3_code_instructions>Code rules</t3_code_instructions>\n\
                 <t3_code_orchestration_instructions>Truncated orchestration boilerplate...\n\
                 </USER_REQUEST>"
            )
            .is_none()
        );
    }

    #[test]
    fn claude_code_and_codex_strip_t3_envelopes_and_followup_boilerplate() {
        let claude = |content: Value| {
            user_text(&json!({
                "type": "user",
                "message": {"content": content}
            }))
        };
        let codex = |content: Value| {
            user_text(&json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": content
                }
            }))
        };

        // 1. T3-wrapped first messages: single and chained instruction envelopes.
        let t3_first = "<t3_code_instructions>\n## T3 Code interaction mode: Default\nRules.\n</t3_code_instructions>\n\n\
            <user_request>\nExplain why FinQA recall dropped on restated filings.\n</user_request>\
            <runtime_info>In case you're asked: you are running in T3 Code through Claude Code.</runtime_info>";
        assert_eq!(
            claude(json!(t3_first)).as_deref(),
            Some("Explain why FinQA recall dropped on restated filings.")
        );
        assert_eq!(
            claude(json!([{"type": "text", "text": t3_first}])).as_deref(),
            Some("Explain why FinQA recall dropped on restated filings.")
        );
        assert_eq!(
            codex(json!([{"type": "input_text", "text": t3_first}])).as_deref(),
            Some("Explain why FinQA recall dropped on restated filings.")
        );

        let t3_chained = "<t3_code_instructions>\nCode rules.\n</t3_code_instructions>\n\n\
            <t3_code_orchestration_instructions>\nOrchestration rules.\n</t3_code_orchestration_instructions>\n\n\
            <user_request>\nAudit the EDINET footnote parser.\n</user_request>\
            <runtime_info>In case you're asked: you are running in T3 Code through Codex.</runtime_info>";
        assert_eq!(
            claude(json!(t3_chained)).as_deref(),
            Some("Audit the EDINET footnote parser.")
        );
        assert_eq!(
            codex(json!([{"type": "input_text", "text": t3_chained}])).as_deref(),
            Some("Audit the EDINET footnote parser.")
        );

        // Orchestration-only wrapper and truncated T3 boilerplate.
        let t3_orch = "<t3_code_orchestration_instructions>Orch rules</t3_code_orchestration_instructions>\n\
            <user_request>\nCompare BM25 and dense recall.\n</user_request>";
        assert_eq!(
            claude(json!(t3_orch)).as_deref(),
            Some("Compare BM25 and dense recall.")
        );
        assert_eq!(
            codex(json!([{"type": "input_text", "text": t3_orch}])).as_deref(),
            Some("Compare BM25 and dense recall.")
        );
        assert!(
            claude(json!(
                "<t3_code_instructions>\nTruncated without closing tag"
            ))
            .is_none()
        );
        assert!(
            codex(json!([{"type": "input_text", "text": "<t3_code_orchestration_instructions>\nTruncated"}]))
                .is_none()
        );

        // 2. Follow-ups strip trailing <runtime_info>, <t3_context>, [Attached ...],
        //    <assistant_citations>, and side-chat framing.
        let followup_runtime = "Summarize table three findings.\n\
            <runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>\n\
            Use `t3_feedback` only when asked.";
        assert_eq!(
            claude(json!(followup_runtime)).as_deref(),
            Some("Summarize table three findings.")
        );
        assert_eq!(
            codex(json!([{"type": "input_text", "text": followup_runtime}])).as_deref(),
            Some("Summarize table three findings.")
        );

        let followup_rich = "You are in a side chat beside the main thread. The main thread may still be running.\n\n\
            Use t3_thread_read on thread abc.\n\n\
            User message:\n\
            [assistant-quote-1] Could we recheck the bitemporal index?\n\n\
            <t3_context version=\"1\">\n<context kind=\"image\" id=\"1\">\nname: shot.png\n</context>\n</t3_context>\n\n\
            <assistant_citations>\nThe following citations refer to earlier assistant responses.\n\
            [{\"id\":\"assistant-quote-1\",\"citation\":{\"text\":\"Assistant prose must stay out\",\"comment\":\"Check edge cases\"}}]\n\
            </assistant_citations>\n\n\
            [Attached image \"shot.png\" is saved at: /tmp/t3/userdata/attachments/shot.png]\n\
            <runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>";
        assert_eq!(
            claude(json!(followup_rich)).as_deref(),
            Some("Could we recheck the bitemporal index?\nCheck edge cases")
        );
        assert_eq!(
            codex(json!([{"type": "input_text", "text": followup_rich}])).as_deref(),
            Some("Could we recheck the bitemporal index?\nCheck edge cases")
        );

        // Attachment-only / context-only follow-ups drop cleanly.
        assert!(
            claude(json!(
                "[Attached file \"report.pdf\" is saved at: /tmp/report.pdf]"
            ))
            .is_none()
        );
        assert!(
            codex(json!([{"type": "input_text", "text": "<t3_context version=\"1\">ctx</t3_context>\n<runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>"}]))
                .is_none()
        );
    }

    #[test]
    fn claude_code_and_codex_multi_block_messages_filter_injected_blocks_per_block() {
        let claude = |content: Value| {
            user_text(&json!({
                "type": "user",
                "message": {"content": content}
            }))
        };
        let codex = |content: Value| {
            user_text(&json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": content
                }
            }))
        };

        // Leading <ide_opened_file> block in Claude Code preserves following user text.
        assert_eq!(
            claude(json!([
                {"type": "text", "text": "<ide_opened_file>The user opened src/search/chat.rs in the IDE.</ide_opened_file>"},
                {"type": "text", "text": "Why does HiREC beat dense retrieval?"}
            ]))
            .as_deref(),
            Some("Why does HiREC beat dense retrieval?")
        );

        // Leading <environment_context> block in Codex preserves following user text
        // (including T3-wrapped user text).
        assert_eq!(
            codex(json!([
                {"type": "input_text", "text": "<environment_context>\n  <cwd>/repo</cwd>\n</environment_context>"},
                {"type": "input_text", "text": "<t3_code_instructions>rules</t3_code_instructions>\n\n<user_request>\nCheck the EDGAR restatement table.\n</user_request><runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>"}
            ]))
            .as_deref(),
            Some("Check the EDGAR restatement table.")
        );

        // Leading `# AGENTS.md` block in Codex preserves following user text.
        assert_eq!(
            codex(json!([
                {"type": "input_text", "text": "# AGENTS.md instructions for /repo\n\n<INSTRUCTIONS>\nFollow rules.\n</INSTRUCTIONS>"},
                {"type": "input_text", "text": "Compare E5 and BM25 on FinQA."}
            ]))
            .as_deref(),
            Some("Compare E5 and BM25 on FinQA.")
        );

        // Multiple user text blocks separated by injected blocks join cleanly.
        assert_eq!(
            claude(json!([
                {"type": "text", "text": "<ide_opened_file>src/lib.rs</ide_opened_file>"},
                {"type": "text", "text": "First user paragraph."},
                {"type": "text", "text": "<system-reminder>Injected reminder.</system-reminder>"},
                {"type": "text", "text": "Second user paragraph.\n<runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>"}
            ]))
            .as_deref(),
            Some("First user paragraph.\nSecond user paragraph.")
        );

        // Pure injected XML blocks stay excluded (single and multi-block).
        assert!(
            claude(json!([
                {"type": "text", "text": "<task-notification><status>completed</status></task-notification>"}
            ]))
            .is_none()
        );
        assert!(
            claude(json!([
                {"type": "text", "text": "<local-command-caveat>Caveat: local command output.</local-command-caveat>"},
                {"type": "text", "text": "<command-name>/clear</command-name>"}
            ]))
            .is_none()
        );
        assert!(
            codex(json!([
                {"type": "input_text", "text": "<environment_context>\n  <cwd>/repo</cwd>\n</environment_context>"}
            ]))
            .is_none()
        );
        assert!(
            codex(json!([
                {"type": "input_text", "text": "# AGENTS.md instructions for /repo"},
                {"type": "input_text", "text": "<environment_context><cwd>/repo</cwd></environment_context>"}
            ]))
            .is_none()
        );
    }

    #[test]
    fn t3_hosted_claude_and_codex_sessions_index_clean_user_messages() {
        let dir = tempfile::tempdir().unwrap();

        let claude_path = dir.path().join("claude-t3.jsonl");
        std::fs::write(
            &claude_path,
            [
                json!({
                    "type": "user",
                    "message": {
                        "content": "<t3_code_instructions>rules</t3_code_instructions>\n\
                            <t3_code_orchestration_instructions>orch</t3_code_orchestration_instructions>\n\
                            <user_request>\nExplain why FinQA recall dropped.\n</user_request>\
                            <runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>"
                    }
                }),
                json!({
                    "type": "user",
                    "message": {
                        "content": [
                            {"type": "text", "text": "<task-notification><status>ok</status></task-notification>"}
                        ]
                    }
                }),
                json!({
                    "type": "user",
                    "message": {
                        "content": [
                            {"type": "text", "text": "<ide_opened_file>src/search/chat.rs</ide_opened_file>"},
                            {"type": "text", "text": "Audit the follow-up table numbers.\n\n<t3_context version=\"1\">ctx</t3_context>\n[Attached image \"plot.png\" is saved at: /tmp/plot.png]\n<runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>"}
                        ]
                    }
                }),
            ]
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        )
        .unwrap();

        let claude_loaded = load_session(&SessionDoc {
            title: Some("Claude T3 session".into()),
            start: Some("2026-12-30T10:00:00Z".into()),
            listed: claude_path.to_string_lossy().into_owned(),
            source: SessionSource::Transcript {
                segments: vec![claude_path],
            },
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            claude_loaded
                .units
                .iter()
                .map(|u| (u.start, u.body.as_str()))
                .collect::<Vec<_>>(),
            [
                (1, "Explain why FinQA recall dropped."),
                (3, "Audit the follow-up table numbers."),
            ]
        );

        let codex_path = dir.path().join("codex-t3.jsonl");
        std::fs::write(
            &codex_path,
            [
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [
                            {"type": "input_text", "text": "# AGENTS.md instructions for /repo"},
                            {"type": "input_text", "text": "<environment_context><cwd>/repo</cwd></environment_context>"}
                        ]
                    }
                }),
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [
                            {"type": "input_text", "text": "<environment_context><cwd>/repo</cwd></environment_context>"},
                            {"type": "input_text", "text": "<t3_code_instructions>rules</t3_code_instructions>\n<user_request>\nCompare dense and sparse FinQA scores.\n</user_request><runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>"}
                        ]
                    }
                }),
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [
                            {"type": "input_text", "text": "You are in a side chat beside the main thread.\n\nUser message:\nCheck the EDINET footnote recall.\n<runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>"}
                        ]
                    }
                }),
            ]
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        )
        .unwrap();

        let codex_loaded = load_session(&SessionDoc {
            title: Some("Codex T3 session".into()),
            start: Some("2026-12-30T11:00:00Z".into()),
            listed: codex_path.to_string_lossy().into_owned(),
            source: SessionSource::Transcript {
                segments: vec![codex_path],
            },
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            codex_loaded
                .units
                .iter()
                .map(|u| (u.start, u.body.as_str()))
                .collect::<Vec<_>>(),
            [
                (2, "Compare dense and sparse FinQA scores."),
                (3, "Check the EDINET footnote recall."),
            ]
        );
    }

    #[test]
    fn antigravity_truncated_content_falls_back_to_sibling_full_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let compact = dir.path().join("transcript.jsonl");
        let full = dir.path().join("transcript_full.jsonl");
        std::fs::write(
            &compact,
            [
                json!({
                    "step_index": 0,
                    "source": "USER_EXPLICIT",
                    "type": "USER_INPUT",
                    "content": "<USER_REQUEST>\n<t3_code_instructions>\n## T3 Code...",
                    "truncated_fields": ["content"]
                })
                .to_string(),
                json!({
                    "step_index": 1,
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "content": "ignored model output"
                })
                .to_string(),
                json!({
                    "step_index": 2,
                    "source": "USER_EXPLICIT",
                    "type": "USER_INPUT",
                    "content": "<USER_REQUEST>\nFollow up on the FinQA audit.\n</USER_REQUEST>"
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        std::fs::write(
            &full,
            [
                json!({
                    "step_index": 0,
                    "source": "USER_EXPLICIT",
                    "type": "USER_INPUT",
                    "content": "<USER_REQUEST>\n<t3_code_instructions>\n## T3 Code boilerplate\n</t3_code_instructions>\n\n<user_request>\nCheck the EDGAR restatement table.\n</user_request><runtime_info>In case you're asked: you are running in T3 Code.</runtime_info>\n</USER_REQUEST>"
                })
                .to_string(),
                json!({
                    "step_index": 1,
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "content": "ignored model output"
                })
                .to_string(),
                json!({
                    "step_index": 2,
                    "source": "USER_EXPLICIT",
                    "type": "USER_INPUT",
                    "content": "<USER_REQUEST>\nFollow up on the FinQA audit.\n</USER_REQUEST>"
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let doc = SessionDoc {
            title: Some("EDGAR audit".into()),
            start: Some("2026-12-20T09:00:00Z".into()),
            listed: compact.to_string_lossy().into_owned(),
            source: SessionSource::Transcript {
                segments: vec![compact],
            },
        };
        let loaded = load_session(&doc).unwrap().unwrap();
        let seen: Vec<(usize, &str)> = loaded
            .units
            .iter()
            .map(|u| (u.start, u.body.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                (1, "Check the EDGAR restatement table."),
                (3, "Follow up on the FinQA audit."),
            ]
        );
    }

    #[test]
    fn turn_items_sqlite_loads_only_user_authored_messages_and_logs_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("statev2.sqlite");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_turn_items (
                turn_item_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                ordinal INTEGER NOT NULL,
                type TEXT NOT NULL,
                status TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                payload_json TEXT NOT NULL
            );",
        )
        .unwrap();
        let rows = [
            (
                "ti-1",
                "t-1",
                1,
                "user_message",
                json!({"createdBy": "user", "text": "Compare BM25 and dense retrieval on FinQA."}),
            ),
            (
                "ti-2",
                "t-1",
                2,
                "assistant_message",
                json!({"text": "assistant reply should never be indexed"}),
            ),
            (
                "ti-3",
                "t-1",
                3,
                "user_message",
                json!({"createdBy": "user", "scheduledTaskId": "sched-1", "text": "Weekly scheduled E5 recheck prompt."}),
            ),
            (
                "ti-4",
                "t-1",
                4,
                "user_message",
                json!({"createdBy": "agent", "senderThreadId": "t-parent", "text": "Agent to agent delegation brief."}),
            ),
            (
                "ti-5",
                "t-1",
                5,
                "user_message",
                json!({"createdBy": "user", "idleCompaction": {"reason": "idle"}, "text": "Compaction summary text."}),
            ),
            (
                "ti-6",
                "t-1",
                6,
                "user_message",
                json!({"createdBy": "user", "text": "yes please"}),
            ),
            (
                "ti-7",
                "t-2",
                1,
                "user_message",
                json!({"createdBy": "user", "text": "Another thread message must stay separate."}),
            ),
        ];
        for (id, tid, ord, kind, payload) in rows {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_turn_items \
                 (turn_item_id, thread_id, ordinal, type, status, updated_at, payload_json) \
                 VALUES (?1, ?2, ?3, ?4, 'completed', '2026-12-01T00:00:00Z', ?5)",
                rusqlite::params![id, tid, ord, kind, payload.to_string()],
            )
            .unwrap();
        }
        drop(conn);

        let doc = SessionDoc {
            title: Some("FinQA thread".into()),
            start: Some("2026-12-01T10:00:00Z".into()),
            listed: "~/.t3/userdata/statev2.sqlite".into(),
            source: SessionSource::TurnItems {
                file: db,
                thread_id: "t-1".into(),
            },
        };
        let loaded = load_session(&doc).unwrap().unwrap();
        assert_eq!(
            loaded.row.anchor.as_deref(),
            Some("~/.t3/userdata/statev2.sqlite::thread:t-1")
        );
        assert_eq!(loaded.units.len(), 1);
        assert_eq!(loaded.units[0].start, 1);
        assert_eq!(
            loaded.units[0].body,
            "Compare BM25 and dense retrieval on FinQA."
        );
        assert_eq!(
            loaded.row.info,
            Some(json!({"left_out": {"brief": 2, "compaction": 1, "short": 1}}))
        );
    }

    #[test]
    fn is_present_json_treats_falsy_and_empty_values_as_absent() {
        assert!(!is_present_json(None));
        for absent in [
            json!(null),
            json!(false),
            json!(""),
            json!("   \t\n "),
            json!([]),
            json!({}),
        ] {
            assert!(!is_present_json(Some(&absent)), "expected absent: {absent}");
        }
        for present in [
            json!(true),
            json!(0),
            json!(1),
            json!("sched-1"),
            json!(" a "),
            json!([1]),
            json!({"reason": "idle"}),
        ] {
            assert!(
                is_present_json(Some(&present)),
                "expected present: {present}"
            );
        }
    }

    #[test]
    fn turn_items_sqlite_keeps_falsy_or_empty_metadata_and_filters_truthy() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("statev2.sqlite");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_turn_items (
                turn_item_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                ordinal INTEGER NOT NULL,
                type TEXT NOT NULL,
                status TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                payload_json TEXT NOT NULL
            );",
        )
        .unwrap();
        let rows = [
            // Kept: falsy/empty metadata and empty/whitespace/trimmed-user createdBy
            (
                "ti-1",
                1,
                json!({
                    "createdBy": "user",
                    "idleCompaction": false,
                    "text": "Keep user turn when idleCompaction is false."
                }),
            ),
            (
                "ti-2",
                2,
                json!({
                    "createdBy": "user",
                    "idleCompaction": null,
                    "scheduledTaskId": "",
                    "senderThreadId": "   ",
                    "linkedSender": {},
                    "text": "Keep user turn with null and empty metadata."
                }),
            ),
            (
                "ti-3",
                3,
                json!({
                    "createdBy": "user",
                    "idleCompaction": [],
                    "scheduledTaskId": false,
                    "senderThreadId": [],
                    "linkedSender": false,
                    "text": "Keep user turn with empty arrays and false booleans."
                }),
            ),
            (
                "ti-4",
                4,
                json!({
                    "createdBy": "",
                    "text": "Keep user turn when createdBy is empty."
                }),
            ),
            (
                "ti-5",
                5,
                json!({
                    "createdBy": "   \t ",
                    "text": "Keep user turn when createdBy is whitespace."
                }),
            ),
            (
                "ti-6",
                6,
                json!({
                    "createdBy": " user ",
                    "text": "Keep user turn when createdBy trims to user."
                }),
            ),
            (
                "ti-7",
                7,
                json!({
                    "idleCompaction": "",
                    "scheduledTaskId": {},
                    "senderThreadId": null,
                    "linkedSender": [],
                    "text": "Keep user turn with omitted createdBy and empty fields."
                }),
            ),
            // Filtered: truthy/non-empty metadata and non-user createdBy
            (
                "ti-8",
                8,
                json!({
                    "createdBy": "user",
                    "idleCompaction": true,
                    "text": "Drop idleCompaction boolean true."
                }),
            ),
            (
                "ti-9",
                9,
                json!({
                    "createdBy": "user",
                    "idleCompaction": {"reason": "idle"},
                    "text": "Drop idleCompaction non-empty object."
                }),
            ),
            (
                "ti-10",
                10,
                json!({
                    "createdBy": "user",
                    "scheduledTaskId": "sched-2",
                    "text": "Drop non-empty scheduledTaskId."
                }),
            ),
            (
                "ti-11",
                11,
                json!({
                    "createdBy": "user",
                    "senderThreadId": "t-parent",
                    "text": "Drop non-empty senderThreadId."
                }),
            ),
            (
                "ti-12",
                12,
                json!({
                    "createdBy": "user",
                    "linkedSender": {"threadId": "t-linked"},
                    "text": "Drop non-empty linkedSender."
                }),
            ),
            (
                "ti-13",
                13,
                json!({
                    "createdBy": "agent",
                    "text": "Drop createdBy agent."
                }),
            ),
            (
                "ti-14",
                14,
                json!({
                    "createdBy": " system ",
                    "text": "Drop trimmed non-user createdBy."
                }),
            ),
        ];
        for (id, ord, payload) in rows {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_turn_items \
                 (turn_item_id, thread_id, ordinal, type, status, updated_at, payload_json) \
                 VALUES (?1, 't-presence', ?2, 'user_message', 'completed', '2026-12-31T00:00:00Z', ?3)",
                rusqlite::params![id, ord, payload.to_string()],
            )
            .unwrap();
        }
        drop(conn);

        let doc = SessionDoc {
            title: Some("Presence check thread".into()),
            start: Some("2026-12-31T10:00:00Z".into()),
            listed: "/tmp/statev2.sqlite".into(),
            source: SessionSource::TurnItems {
                file: db,
                thread_id: "t-presence".into(),
            },
        };
        let loaded = load_session(&doc).unwrap().unwrap();
        let kept: Vec<(usize, &str)> = loaded
            .units
            .iter()
            .map(|u| (u.start, u.body.as_str()))
            .collect();
        assert_eq!(
            kept,
            [
                (1, "Keep user turn when idleCompaction is false."),
                (2, "Keep user turn with null and empty metadata."),
                (3, "Keep user turn with empty arrays and false booleans."),
                (4, "Keep user turn when createdBy is empty."),
                (5, "Keep user turn when createdBy is whitespace."),
                (6, "Keep user turn when createdBy trims to user."),
                (7, "Keep user turn with omitted createdBy and empty fields."),
            ]
        );
        assert_eq!(
            loaded.row.info,
            Some(json!({"left_out": {"brief": 5, "compaction": 2}}))
        );
    }

    #[test]
    fn injected_and_short_messages_are_left_out_by_rule() {
        assert_eq!(
            left_out("This session is being continued from a previous conversation that ran out"),
            Some("compaction")
        );
        assert_eq!(
            left_out("Act as the research sub-agent for task 12."),
            Some("brief")
        );
        assert_eq!(left_out("the user answered ask 4: use B"), Some("wake-up"));
        assert_eq!(
            left_out(
                "[T3 Code: scheduled task \"s1\" sent this prompt, not the user typing in this chat.]\n\nRun E5"
            ),
            Some("brief")
        );
        assert_eq!(
            left_out(
                "[T3 Code: the agent in T3 thread \"t1\" sent this message, not the user.]\n\nUpdate"
            ),
            Some("brief")
        );
        assert_eq!(
            left_out("# Worker\n\nYou do one assigned task in your own worktree."),
            Some("brief")
        );
        assert_eq!(
            left_out("# Worker\r\n\r\nYou do one assigned task in your own worktree."),
            Some("brief")
        );
        assert_eq!(
            left_out("# Judge\n\nYou review one task pull request."),
            Some("brief")
        );
        assert_eq!(
            left_out("# Judge\r\n\r\nYou review one task pull request."),
            Some("brief")
        );
        assert_eq!(
            left_out(
                "Pull request #350 (https://github.com/o/r/pull/350) was merged into main by u as abc, so T3 Code stopped watching it."
            ),
            Some("wake-up")
        );
        assert_eq!(
            left_out("Stop hook feedback:\nFinish running cargo test before stopping."),
            Some("wake-up")
        );
        assert_eq!(
            left_out(
                "Stop hook blocked termination: open task research-factory-850 is still doing."
            ),
            Some("wake-up")
        );
        assert_eq!(
            left_out("Wake-up hook: board task research-factory-850 received a new note."),
            Some("wake-up")
        );
        assert_eq!(
            left_out("[Wake-up] Background check finished with exit code 0."),
            Some("wake-up")
        );
        assert_eq!(
            left_out(
                "board research-factory-850 is still doing; park it before walking away from it."
            ),
            Some("wake-up")
        );
        assert_eq!(left_out("yes please"), Some("short"));
        assert_eq!(left_out("Why does HiREC win?"), None);
        assert_eq!(
            left_out("Why did the Stop hook feedback: message trigger on our test run?"),
            None
        );
        assert_eq!(
            left_out("How does Stop hook blocked termination: interact with subagents?"),
            None
        );
        assert_eq!(
            left_out("Can we inspect the Wake-up hook: timing in session logs?"),
            None
        );
        assert_eq!(
            left_out("Where do [Wake-up notices get logged in the transcript?"),
            None
        );
        assert_eq!(
            left_out("Why did the board task keep moving away from it in the demo?"),
            None
        );
        assert_eq!(
            left_out("board notes should mention the ablation results"),
            None
        );
    }

    #[test]
    fn hook_wake_up_prompts_are_excluded_across_transcript_formats() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Claude Code + Codex + native Antigravity + headless ACP JSONL records.
        let claude = dir.path().join("claude.jsonl");
        std::fs::write(
            &claude,
            [
                json!({"type": "user", "message": {"content": "Stop hook feedback:\nFix clippy warnings."}}),
                json!({"type": "user", "message": {"content": "Stop hook blocked termination: task still doing."}}),
                json!({"type": "user", "message": {"content": "Why did the stop hook fire on my commit?"}}),
            ]
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        )
        .unwrap();
        let claude_loaded = load_session(&SessionDoc {
            title: Some("Claude hooks".into()),
            start: Some("2026-12-30T01:00:00Z".into()),
            listed: claude.to_string_lossy().into_owned(),
            source: SessionSource::Transcript {
                segments: vec![claude],
            },
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            claude_loaded
                .units
                .iter()
                .map(|u| (u.start, u.body.as_str()))
                .collect::<Vec<_>>(),
            [(3, "Why did the stop hook fire on my commit?")]
        );
        assert_eq!(
            claude_loaded.row.info,
            Some(json!({"left_out": {"wake-up": 2}}))
        );

        let codex = dir.path().join("codex.jsonl");
        std::fs::write(
            &codex,
            [
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": "Wake-up hook: peer task completed."}]
                    }
                }),
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": "board research-factory-850 is still open; do not walk away from it."}]
                    }
                }),
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": "How should we organize board tasks for the ablation study?"}]
                    }
                }),
            ]
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        )
        .unwrap();
        let codex_loaded = load_session(&SessionDoc {
            title: Some("Codex hooks".into()),
            start: Some("2026-12-30T02:00:00Z".into()),
            listed: codex.to_string_lossy().into_owned(),
            source: SessionSource::Transcript {
                segments: vec![codex],
            },
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            codex_loaded
                .units
                .iter()
                .map(|u| (u.start, u.body.as_str()))
                .collect::<Vec<_>>(),
            [(
                3,
                "How should we organize board tasks for the ablation study?"
            )]
        );
        assert_eq!(
            codex_loaded.row.info,
            Some(json!({"left_out": {"wake-up": 2}}))
        );

        let antigravity = dir.path().join("antigravity.jsonl");
        std::fs::write(
            &antigravity,
            [
                json!({
                    "type": "USER_INPUT",
                    "source": "USER_EXPLICIT",
                    "content": "<USER_REQUEST>\n[Wake-up] Subagent finished building the index.\n</USER_REQUEST>"
                }),
                json!({
                    "type": "USER_INPUT",
                    "source": "USER_EXPLICIT",
                    "content": "<USER_REQUEST>\nStop hook feedback: add unit tests for left_out.\n</USER_REQUEST>"
                }),
                json!({
                    "type": "USER_INPUT",
                    "source": "USER_EXPLICIT",
                    "content": "<USER_REQUEST>\nShould the stop hook check board tasks before pushing?\n</USER_REQUEST>"
                }),
            ]
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        )
        .unwrap();
        let ag_loaded = load_session(&SessionDoc {
            title: Some("Antigravity hooks".into()),
            start: Some("2026-12-30T03:00:00Z".into()),
            listed: antigravity.to_string_lossy().into_owned(),
            source: SessionSource::Transcript {
                segments: vec![antigravity],
            },
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            ag_loaded
                .units
                .iter()
                .map(|u| (u.start, u.body.as_str()))
                .collect::<Vec<_>>(),
            [(3, "Should the stop hook check board tasks before pushing?")]
        );
        assert_eq!(
            ag_loaded.row.info,
            Some(json!({"left_out": {"wake-up": 2}}))
        );

        let acp = dir.path().join("acp.jsonl");
        std::fs::write(
            &acp,
            [
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 1,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": "Stop hook feedback:\nRun clippy before finishing."}
                    }
                }),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 2,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": [{"type": "text", "text": "Stop hook blocked termination: dirty worktree."}]}
                    }
                }),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 3,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": "Wake-up hook: scheduled check triggered."}
                    }
                }),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 4,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": [{"type": "text", "text": "[Wake-up] Background job exited."}]}
                    }
                }),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 5,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": "board research-factory-850 is still doing; do not step away from it."}
                    }
                }),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 6,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": "Explain why the stop hook and board check ran twice."}
                    }
                }),
            ]
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        )
        .unwrap();
        let acp_loaded = load_session(&SessionDoc {
            title: Some("ACP hooks".into()),
            start: Some("2026-12-30T04:00:00Z".into()),
            listed: acp.to_string_lossy().into_owned(),
            source: SessionSource::Transcript {
                segments: vec![acp],
            },
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            acp_loaded
                .units
                .iter()
                .map(|u| (u.start, u.body.as_str()))
                .collect::<Vec<_>>(),
            [(6, "Explain why the stop hook and board check ran twice.")]
        );
        assert_eq!(
            acp_loaded.row.info,
            Some(json!({"left_out": {"wake-up": 5}}))
        );

        // 2. T3 SQLite turn-items format.
        let db = dir.path().join("statev2.sqlite");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_turn_items (
                turn_item_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                ordinal INTEGER NOT NULL,
                type TEXT NOT NULL,
                status TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                payload_json TEXT NOT NULL
            );",
        )
        .unwrap();
        for (id, ord, text) in [
            ("ti-1", 1, "Stop hook feedback:\nResolve failing tests."),
            ("ti-2", 2, "Stop hook blocked termination: unpushed commit."),
            ("ti-3", 3, "Wake-up hook: PR checks updated."),
            ("ti-4", 4, "[Wake-up: timer] Check daemon logs."),
            (
                "ti-5",
                5,
                "board research-factory-850 is still doing; do not move away from it.",
            ),
            (
                "ti-6",
                6,
                "Can you explain the board workflow and stop hook rules?",
            ),
        ] {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_turn_items \
                 (turn_item_id, thread_id, ordinal, type, status, updated_at, payload_json) \
                 VALUES (?1, 't-hooks', ?2, 'user_message', 'completed', '2026-12-30T05:00:00Z', ?3)",
                rusqlite::params![id, ord, json!({"createdBy": "user", "text": text}).to_string()],
            )
            .unwrap();
        }
        drop(conn);
        let t3_loaded = load_session(&SessionDoc {
            title: Some("T3 hooks".into()),
            start: Some("2026-12-30T05:00:00Z".into()),
            listed: "~/.t3/userdata/statev2.sqlite".into(),
            source: SessionSource::TurnItems {
                file: db,
                thread_id: "t-hooks".into(),
            },
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            t3_loaded
                .units
                .iter()
                .map(|u| (u.start, u.body.as_str()))
                .collect::<Vec<_>>(),
            [(6, "Can you explain the board workflow and stop hook rules?")]
        );
        assert_eq!(
            t3_loaded.row.info,
            Some(json!({"left_out": {"wake-up": 5}}))
        );
    }

    #[test]
    fn reads_headless_acp_session_prompts_and_filters_briefs() {
        // String prompt, text-block array prompt, T3/USER_REQUEST unwrapping,
        // and ignoring non-client or non-prompt ACP JSON-RPC records.
        assert_eq!(
            user_text(&json!({
                "at": "2026-12-27T01:00:01Z",
                "dir": "client",
                "payload": {
                    "id": 2,
                    "jsonrpc": "2.0",
                    "method": "session/prompt",
                    "params": {
                        "prompt": "Compare BM25 and dense retrieval on FinQA.",
                        "sessionId": "s-acp"
                    }
                }
            }))
            .as_deref(),
            Some("Compare BM25 and dense retrieval on FinQA.")
        );
        assert_eq!(
            user_text(&json!({
                "at": "2026-12-27T01:00:02Z",
                "dir": "client",
                "payload": {
                    "id": 3,
                    "jsonrpc": "2.0",
                    "method": "session/prompt",
                    "params": {
                        "prompt": [
                            {"type": "text", "text": "Audit the EDINET table parser."},
                            {"type": "image", "data": "base64..."},
                            {"text": "Focus on restated footnotes."}
                        ],
                        "sessionId": "s-acp"
                    }
                }
            }))
            .as_deref(),
            Some("Audit the EDINET table parser.\nFocus on restated footnotes.")
        );
        assert_eq!(
            user_text(&json!({
                "dir": "client",
                "payload": {
                    "jsonrpc": "2.0",
                    "method": "session/prompt",
                    "params": {
                        "prompt": [
                            {"type": "text", "text": "<USER_REQUEST>\n<t3_code_instructions>rules</t3_code_instructions>\n\n<user_request>\nCheck the EDGAR restatement table.\n</user_request>\n</USER_REQUEST>"}
                        ]
                    }
                }
            }))
            .as_deref(),
            Some("Check the EDGAR restatement table.")
        );
        assert!(
            user_text(&json!({
                "dir": "client",
                "payload": {
                    "jsonrpc": "2.0",
                    "method": "session/prompt",
                    "params": {"prompt": [{"type": "image", "data": "base64..."}]}
                }
            }))
            .is_none()
        );
        assert!(
            user_text(&json!({
                "dir": "agent",
                "payload": {
                    "jsonrpc": "2.0",
                    "method": "session/prompt",
                    "params": {"prompt": "Agent echo must not index."}
                }
            }))
            .is_none()
        );
        assert!(
            user_text(&json!({
                "dir": "client",
                "payload": {
                    "jsonrpc": "2.0",
                    "method": "session/new",
                    "params": {"cwd": "/tmp/demo"}
                }
            }))
            .is_none()
        );

        // End-to-end single-segment ACP transcript: indexes string and array
        // prompts and counts # Worker / # Judge briefs under left_out.brief.
        let dir = tempfile::tempdir().unwrap();
        let acp = dir.path().join("run-1.jsonl");
        std::fs::write(
            &acp,
            [
                json!({
                    "dir": "client",
                    "payload": {"id": 1, "jsonrpc": "2.0", "method": "session/new", "params": {"cwd": "/tmp/demo"}}
                })
                .to_string(),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 2,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": "# Worker\n\nYou do one assigned task in your own worktree."}
                    }
                })
                .to_string(),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 3,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": [{"type": "text", "text": "# Judge\r\n\r\nReview the pull request diff."}]}
                    }
                })
                .to_string(),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 4,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": "Explain the bitemporal recall drop."}
                    }
                })
                .to_string(),
                json!({
                    "dir": "agent",
                    "payload": {
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Model output"}}}
                    }
                })
                .to_string(),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 5,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": [
                            {"type": "text", "text": "Now compare against the BM25 baseline."},
                            {"type": "image", "data": "ignored"},
                            {"type": "text", "text": "Include table 3 numbers."}
                        ]}
                    }
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();

        let doc = SessionDoc {
            title: Some("ACP audit".into()),
            start: Some("2026-12-27T01:00:00Z".into()),
            listed: acp.to_string_lossy().into_owned(),
            source: SessionSource::Transcript {
                segments: vec![acp],
            },
        };
        let loaded = load_session(&doc).unwrap().unwrap();
        let seen: Vec<(usize, &str)> = loaded
            .units
            .iter()
            .map(|u| (u.start, u.body.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                (4, "Explain the bitemporal recall drop."),
                (
                    6,
                    "Now compare against the BM25 baseline.\nInclude table 3 numbers."
                ),
            ]
        );
        assert_eq!(loaded.row.info, Some(json!({"left_out": {"brief": 2}})));
    }

    #[test]
    fn multi_segment_acp_and_codex_sessions_index_all_segments_in_order_with_combined_stamps() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("research.toml"),
            "[project]\nname = \"demo\"\n\n[lab]\nagent_sessions = \"sessions.jsonl\"\n\n[lab.archive]\nlinks = []\n",
        )
        .unwrap();

        let acp_seg1 = root.join("run-acp-1.jsonl");
        let acp_seg2 = root.join("run-acp-2.jsonl");
        std::fs::write(
            &acp_seg1,
            [
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 1,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": "# Worker\n\nAutomated worker brief."}
                    }
                })
                .to_string(),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 2,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": "First ACP segment question about HiREC."}
                    }
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        std::fs::write(
            &acp_seg2,
            [
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 1,
                        "jsonrpc": "2.0",
                        "method": "session/load",
                        "params": {"sessionId": "acp-multi"}
                    }
                })
                .to_string(),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 2,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": [{"type": "text", "text": "Second ACP segment follow-up on ablations."}]}
                    }
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();

        let codex_seg1 = root.join("rollout-codex-1.jsonl");
        let codex_seg2 = root.join("rollout-codex-2.jsonl");
        std::fs::write(
            &codex_seg1,
            [
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": "First Codex rollout question on EDINET."}]
                    }
                })
                .to_string(),
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": "Ignored assistant reply."}]
                    }
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        std::fs::write(
            &codex_seg2,
            json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "Resumed Codex rollout follow-up on filings."}]
                }
            })
            .to_string(),
        )
        .unwrap();

        std::fs::write(
            root.join("sessions.jsonl"),
            [
                json!({
                    "source": "antigravity",
                    "id": "acp-multi",
                    "title": "Resumed ACP session",
                    "start": "2026-12-27T01:00:00Z",
                    "transcript": {
                        "status": "present",
                        "path": acp_seg2.to_string_lossy(),
                        "segments": [
                            acp_seg1.to_string_lossy(),
                            acp_seg2.to_string_lossy()
                        ]
                    }
                })
                .to_string(),
                json!({
                    "source": "codex",
                    "id": "codex-multi",
                    "title": "Resumed Codex session",
                    "start": "2026-12-28T02:00:00Z",
                    "transcript": {
                        "status": "present",
                        "path": codex_seg2.to_string_lossy(),
                        "segments": [
                            codex_seg1.to_string_lossy(),
                            codex_seg2.to_string_lossy()
                        ]
                    }
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();

        let project = crate::config::Project::discover(root, None).unwrap();
        let ctx = Context::new(&project, vec![Scope::Sessions]).unwrap();
        let listing = list_sessions(&ctx, &mut Resolver::new(root).unwrap()).unwrap();
        assert_eq!(listing.docs.len(), 2);

        let acp_doc = listing
            .docs
            .iter()
            .find(|d| d.key == "session:antigravity:acp-multi")
            .unwrap();
        let acp_stamp_before = acp_doc.stamp.clone();
        assert_eq!(
            acp_stamp_before,
            format!(
                "{}|{}",
                file_stamp(&acp_seg1).unwrap(),
                file_stamp(&acp_seg2).unwrap()
            )
        );
        let What::Session(acp_session) = &acp_doc.what else {
            panic!("expected session doc");
        };
        let acp_loaded = load_session(acp_session).unwrap().unwrap();
        let acp_seen: Vec<(usize, &str)> = acp_loaded
            .units
            .iter()
            .map(|u| (u.start, u.body.as_str()))
            .collect();
        assert_eq!(
            acp_seen,
            [
                (2, "First ACP segment question about HiREC."),
                (4, "Second ACP segment follow-up on ablations."),
            ]
        );
        assert_eq!(acp_loaded.row.info, Some(json!({"left_out": {"brief": 1}})));

        let codex_doc = listing
            .docs
            .iter()
            .find(|d| d.key == "session:codex:codex-multi")
            .unwrap();
        let codex_stamp_before = codex_doc.stamp.clone();
        assert_eq!(
            codex_stamp_before,
            format!(
                "{}|{}",
                file_stamp(&codex_seg1).unwrap(),
                file_stamp(&codex_seg2).unwrap()
            )
        );
        let What::Session(codex_session) = &codex_doc.what else {
            panic!("expected session doc");
        };
        let codex_loaded = load_session(codex_session).unwrap().unwrap();
        let codex_seen: Vec<(usize, &str)> = codex_loaded
            .units
            .iter()
            .map(|u| (u.start, u.body.as_str()))
            .collect();
        assert_eq!(
            codex_seen,
            [
                (1, "First Codex rollout question on EDINET."),
                (3, "Resumed Codex rollout follow-up on filings."),
            ]
        );

        // Editing an earlier segment invalidates the combined stamp even when
        // transcript.path (the newest segment) is unchanged.
        std::fs::write(
            &acp_seg1,
            [
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 1,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": "Updated earlier ACP segment prompt."}
                    }
                })
                .to_string(),
                json!({
                    "dir": "client",
                    "payload": {
                        "id": 2,
                        "jsonrpc": "2.0",
                        "method": "session/prompt",
                        "params": {"prompt": "Second prompt in earlier ACP segment."}
                    }
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let listing_after = list_sessions(&ctx, &mut Resolver::new(root).unwrap()).unwrap();
        let acp_stamp_after = &listing_after
            .docs
            .iter()
            .find(|d| d.key == "session:antigravity:acp-multi")
            .unwrap()
            .stamp;
        assert_ne!(acp_stamp_after, &acp_stamp_before);
    }

    #[test]
    fn incomplete_codex_session_indexes_surviving_segments_and_anchors_last_surviving() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("research.toml"),
            "[project]\nname = \"demo\"\n\n[lab]\nagent_sessions = \"sessions.jsonl\"\n\n[lab.archive]\nlinks = []\n",
        )
        .unwrap();

        let seg1 = root.join("rollout-codex-1.jsonl");
        let seg2 = root.join("rollout-codex-2.jsonl");
        let missing_newest = root.join("rollout-codex-3.jsonl");
        let missing_mid = root.join("rollout-codex-missing-mid.jsonl");
        std::fs::write(
            &seg1,
            [
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": "Earlier Codex segment question on FinQA."}]
                    }
                })
                .to_string(),
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": "Ignored assistant reply."}]
                    }
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        std::fs::write(
            &seg2,
            json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "Second surviving Codex segment on EDINET."}]
                }
            })
            .to_string(),
        )
        .unwrap();

        std::fs::write(
            root.join("sessions.jsonl"),
            [
                json!({
                    "source": "codex",
                    "id": "codex-incomplete-multi",
                    "title": "Incomplete Codex session",
                    "start": "2026-12-29T02:00:00Z",
                    "transcript": {
                        "status": "incomplete",
                        "path": missing_newest.to_string_lossy(),
                        "segments": [
                            seg1.to_string_lossy(),
                            seg2.to_string_lossy()
                        ]
                    }
                })
                .to_string(),
                json!({
                    "source": "codex",
                    "id": "codex-incomplete-trailing-missing",
                    "title": "Incomplete Codex with missing tail in segments",
                    "start": "2026-12-29T03:00:00Z",
                    "transcript": {
                        "status": "incomplete",
                        "path": missing_newest.to_string_lossy(),
                        "segments": [
                            seg1.to_string_lossy(),
                            missing_mid.to_string_lossy()
                        ]
                    }
                })
                .to_string(),
                json!({
                    "source": "codex",
                    "id": "codex-incomplete-all-missing",
                    "title": "Unreadable incomplete Codex session",
                    "start": "2026-12-29T04:00:00Z",
                    "transcript": {
                        "status": "incomplete",
                        "path": missing_newest.to_string_lossy(),
                        "segments": [missing_mid.to_string_lossy()]
                    }
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();

        let project = crate::config::Project::discover(root, None).unwrap();
        let ctx = Context::new(&project, vec![Scope::Sessions]).unwrap();
        let listing = list_sessions(&ctx, &mut Resolver::new(root).unwrap()).unwrap();
        assert_eq!(listing.docs.len(), 2);

        let multi_doc = listing
            .docs
            .iter()
            .find(|d| d.key == "session:codex:codex-incomplete-multi")
            .unwrap();
        assert_eq!(
            multi_doc.stamp,
            format!(
                "{}|{}",
                file_stamp(&seg1).unwrap(),
                file_stamp(&seg2).unwrap()
            )
        );
        let What::Session(multi_session) = &multi_doc.what else {
            panic!("expected session doc");
        };
        let multi_loaded = load_session(multi_session).unwrap().unwrap();
        assert_eq!(
            multi_loaded.row.anchor.as_deref(),
            Some(seg2.to_string_lossy().as_ref())
        );
        let multi_seen: Vec<(usize, &str)> = multi_loaded
            .units
            .iter()
            .map(|u| (u.start, u.body.as_str()))
            .collect();
        assert_eq!(
            multi_seen,
            [
                (1, "Earlier Codex segment question on FinQA."),
                (3, "Second surviving Codex segment on EDINET."),
            ]
        );

        let tail_doc = listing
            .docs
            .iter()
            .find(|d| d.key == "session:codex:codex-incomplete-trailing-missing")
            .unwrap();
        assert_eq!(
            tail_doc.stamp,
            format!("{}|missing", file_stamp(&seg1).unwrap())
        );
        let What::Session(tail_session) = &tail_doc.what else {
            panic!("expected session doc");
        };
        let tail_loaded = load_session(tail_session).unwrap().unwrap();
        assert_eq!(
            tail_loaded.row.anchor.as_deref(),
            Some(seg1.to_string_lossy().as_ref())
        );
        let tail_seen: Vec<(usize, &str)> = tail_loaded
            .units
            .iter()
            .map(|u| (u.start, u.body.as_str()))
            .collect();
        assert_eq!(tail_seen, [(1, "Earlier Codex segment question on FinQA.")]);
    }

    #[test]
    fn zst_segments_are_skipped_without_stamping_or_corrupting_line_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("research.toml"),
            "[project]\nname = \"demo\"\n\n[lab]\nagent_sessions = \"sessions.jsonl\"\n\n[lab.archive]\nlinks = []\n",
        )
        .unwrap();

        let zst_seg = root.join("rollout-codex-1.jsonl.zst");
        let upper_zst_seg = root.join("rollout-codex-2.JSONL.ZST");
        let plain_seg = root.join("rollout-codex-3.jsonl");
        let missing_seg = root.join("rollout-codex-4.jsonl");
        // Binary payloads containing embedded 0x0a bytes that would shift
        // line_offset if ever decoded as UTF-8.
        std::fs::write(
            &zst_seg,
            b"\x28\xb5\x2f\xfd\x00\nfake-line-1\nfake-line-2\n\xff\n",
        )
        .unwrap();
        std::fs::write(&upper_zst_seg, b"\x28\xb5\x2f\xfd\nmore-binary\nlines\n").unwrap();
        std::fs::write(
            &plain_seg,
            [
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": "Plain JSONL prompt after archived zst segment."}]
                    }
                })
                .to_string(),
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": "Ignored assistant reply."}]
                    }
                })
                .to_string(),
                json!({
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": "Second plain JSONL prompt at line three."}]
                    }
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();

        std::fs::write(
            root.join("sessions.jsonl"),
            [
                json!({
                    "source": "codex",
                    "id": "codex-zst-and-plain",
                    "title": "Mixed zst and plain Codex session",
                    "start": "2026-12-29T05:00:00Z",
                    "transcript": {
                        "status": "present",
                        "path": plain_seg.to_string_lossy(),
                        "segments": [
                            zst_seg.to_string_lossy(),
                            upper_zst_seg.to_string_lossy(),
                            plain_seg.to_string_lossy()
                        ]
                    }
                })
                .to_string(),
                json!({
                    "source": "codex",
                    "id": "codex-incomplete-zst-and-plain",
                    "title": "Incomplete mixed zst and plain Codex session",
                    "start": "2026-12-29T05:30:00Z",
                    "transcript": {
                        "status": "incomplete",
                        "path": missing_seg.to_string_lossy(),
                        "segments": [
                            zst_seg.to_string_lossy(),
                            plain_seg.to_string_lossy(),
                            upper_zst_seg.to_string_lossy()
                        ]
                    }
                })
                .to_string(),
                json!({
                    "source": "codex",
                    "id": "codex-only-zst-segments",
                    "title": "Only zst segments",
                    "start": "2026-12-29T06:00:00Z",
                    "transcript": {
                        "status": "present",
                        "path": zst_seg.to_string_lossy(),
                        "segments": [zst_seg.to_string_lossy()]
                    }
                })
                .to_string(),
                json!({
                    "source": "codex",
                    "id": "codex-only-zst-path",
                    "title": "Single zst transcript path",
                    "start": "2026-12-29T06:30:00Z",
                    "transcript": {
                        "status": "present",
                        "path": upper_zst_seg.to_string_lossy()
                    }
                })
                .to_string(),
                json!({
                    "source": "codex",
                    "id": "codex-incomplete-only-zst",
                    "title": "Incomplete with only zst segment",
                    "start": "2026-12-29T07:00:00Z",
                    "transcript": {
                        "status": "incomplete",
                        "path": missing_seg.to_string_lossy(),
                        "segments": [upper_zst_seg.to_string_lossy()]
                    }
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();

        let project = crate::config::Project::discover(root, None).unwrap();
        let ctx = Context::new(&project, vec![Scope::Sessions]).unwrap();
        let listing = list_sessions(&ctx, &mut Resolver::new(root).unwrap()).unwrap();
        assert_eq!(listing.docs.len(), 2);

        let expected_stamp = file_stamp(&plain_seg).unwrap();
        for key in [
            "session:codex:codex-zst-and-plain",
            "session:codex:codex-incomplete-zst-and-plain",
        ] {
            let doc = listing.docs.iter().find(|d| d.key == key).unwrap();
            assert_eq!(doc.stamp, expected_stamp);
            let What::Session(session) = &doc.what else {
                panic!("expected session doc");
            };
            let loaded = load_session(session).unwrap().unwrap();
            assert_eq!(
                loaded.row.anchor.as_deref(),
                Some(plain_seg.to_string_lossy().as_ref())
            );
            let seen: Vec<(usize, &str)> = loaded
                .units
                .iter()
                .map(|u| (u.start, u.body.as_str()))
                .collect();
            assert_eq!(
                seen,
                [
                    (1, "Plain JSONL prompt after archived zst segment."),
                    (3, "Second plain JSONL prompt at line three."),
                ]
            );
        }

        // Changing a skipped .zst file does not alter the session stamp.
        std::fs::write(&zst_seg, b"\x28\xb5\x2f\xfd\x00\nchanged\n").unwrap();
        let listing_after = list_sessions(&ctx, &mut Resolver::new(root).unwrap()).unwrap();
        let stamp_after = &listing_after
            .docs
            .iter()
            .find(|d| d.key == "session:codex:codex-zst-and-plain")
            .unwrap()
            .stamp;
        assert_eq!(stamp_after, &expected_stamp);

        // Defense in depth: load_session itself skips .zst segments cleanly.
        let direct = SessionDoc {
            title: Some("Direct zst test".into()),
            start: Some("2026-12-29T08:00:00Z".into()),
            listed: plain_seg.to_string_lossy().into_owned(),
            source: SessionSource::Transcript {
                segments: vec![zst_seg, upper_zst_seg, plain_seg],
            },
        };
        let direct_loaded = load_session(&direct).unwrap().unwrap();
        let direct_seen: Vec<(usize, &str)> = direct_loaded
            .units
            .iter()
            .map(|u| (u.start, u.body.as_str()))
            .collect();
        assert_eq!(
            direct_seen,
            [
                (1, "Plain JSONL prompt after archived zst segment."),
                (3, "Second plain JSONL prompt at line three."),
            ]
        );
    }

    #[test]
    fn a_task_gives_a_unit_and_one_per_note() {
        let t: Value = serde_json::from_str(
            r#"{"id":"rf-1","title":"T","body":"B","status":"done","notes":[{"kind":"decision","at":"2026-11-01T00:00:00Z","text":"keep X"},{"text":""}]}"#,
        )
        .unwrap();
        let l = load_task(&t);
        assert_eq!(l.row.record_id.as_deref(), Some("rf-1"));
        let seen: Vec<(usize, &str, &str)> = l
            .units
            .iter()
            .map(|u| (u.start, u.heading.as_str(), u.body.as_str()))
            .collect();
        assert_eq!(
            seen,
            [(0, "", "T\nB"), (1, "decision · 2026-11-01", "keep X")]
        );
    }
}
