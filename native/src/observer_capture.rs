//! Deterministic, bounded parsing of a pinned Codex JSONL transcript.
//!
//! This is deliberately a transcript adapter, not an authority boundary. The
//! hook runtime must reject subagent payloads before calling `parse`.

use crate::{
    Error, Result, identity,
    observer_contract::{CaptureBatch, Cursor, Event},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    sync::OnceLock,
};

const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_EVENTS: usize = 1024;
const MAX_CAPTURE_BYTES: usize = 8 * 1024 * 1024;
const MAX_EXCLUDED_CALL_IDS: usize = 1024;

static SECRET_PATTERNS: OnceLock<Vec<regex::Regex>> = OnceLock::new();

fn err(message: impl Into<String>) -> Error {
    Error(format!("observer capture: {}", message.into()))
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn canonical_transcript(
    path: &Path,
    header_only: bool,
) -> Result<(PathBuf, File, Vec<u8>, String)> {
    let canonical = path
        .canonicalize()
        .map_err(|e| err(format!("transcript path: {e}")))?;
    let before =
        fs::symlink_metadata(path).map_err(|e| err(format!("transcript metadata: {e}")))?;
    if before.file_type().is_symlink() || !before.is_file() {
        return Err(err("transcript must be a regular non-symlink file"));
    }
    let mut file = File::open(&canonical).map_err(|e| err(format!("open transcript: {e}")))?;
    let opened = file
        .metadata()
        .map_err(|e| err(format!("opened transcript metadata: {e}")))?;
    if !opened.is_file() || opened.len() > MAX_SOURCE_BYTES {
        return Err(err("transcript is not regular or exceeds 64 MiB"));
    }
    let mut bytes = Vec::new();
    let mut reader = (&mut file).take(MAX_SOURCE_BYTES + 1);
    if header_only {
        BufReader::new(reader).read_until(b'\n', &mut bytes)
    } else {
        bytes.reserve(opened.len() as usize);
        reader.read_to_end(&mut bytes)
    }
    .map_err(|e| err(format!("read transcript: {e}")))?;
    let after_read = file
        .metadata()
        .map_err(|e| err(format!("transcript metadata after read: {e}")))?;
    let after_path = path
        .canonicalize()
        .map_err(|e| err(format!("transcript path changed: {e}")))?;
    let after =
        fs::symlink_metadata(path).map_err(|e| err(format!("transcript metadata changed: {e}")))?;
    if after_path != canonical
        || after.file_type().is_symlink()
        || after_read.len() > MAX_SOURCE_BYTES
        || (header_only && after_read.len() < bytes.len() as u64)
        || (!header_only && after_read.len() != bytes.len() as u64)
    {
        return Err(err("transcript path was replaced while reading"));
    }
    let identity = checked_path_identity(&canonical, &file, &opened, &after)?;
    Ok((canonical, file, bytes, identity))
}

fn checked_path_identity(
    path: &Path,
    _file: &File,
    _opened: &fs::Metadata,
    _named: &fs::Metadata,
) -> Result<String> {
    #[cfg(unix)]
    let (opened, named) = {
        use std::os::unix::fs::MetadataExt;
        ((_opened.dev(), _opened.ino()), (_named.dev(), _named.ino()))
    };
    #[cfg(windows)]
    let (opened, named) = {
        let handle_id = fs_id::FileID::new(_file)?;
        let path_id = fs_id::FileID::new(path)?;
        let key = |id: fs_id::FileID| (id.storage_id(), id.internal_file_id());
        (key(handle_id), key(path_id))
    };
    #[cfg(any(unix, windows))]
    {
        if opened != named {
            return Err(err("transcript path was replaced while reading"));
        }
        let (volume, index) = opened;
        Ok(digest(format!("{}\0{volume}\0{index}", path.display()).as_bytes()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        if _opened.len() != _named.len() || _opened.modified().ok() != _named.modified().ok() {
            return Err(err("transcript path was replaced while reading"));
        }
        Ok(digest(
            format!(
                "{}\0{}\0{:?}",
                path.display(),
                _opened.len(),
                _opened.modified().ok()
            )
            .as_bytes(),
        ))
    }
}

fn parse_line(bytes: &[u8]) -> Result<Value> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| err("complete transcript row is not UTF-8"))?;
    serde_json::from_str(text).map_err(|e| err(format!("invalid complete JSONL row: {e}")))
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn source_session_id(value: &Value) -> Result<String> {
    if value.get("type").and_then(Value::as_str) != Some("session_meta") {
        return Err(err("transcript has no complete session_meta root row"));
    }
    let payload = value
        .get("payload")
        .ok_or_else(|| err("session_meta has no payload"))?;
    let session_id = payload.get("session_id").and_then(Value::as_str);
    let id = payload.get("id").and_then(Value::as_str);
    if session_id.is_some() && id.is_some() && session_id != id {
        return Err(err("session_meta root identity fields disagree"));
    }
    let id = session_id
        .or(id)
        .ok_or_else(|| err("session_meta has no root session identity"))?;
    if !crate::observer_contract::valid_id(id) {
        return Err(err("session_meta root identity is invalid"));
    }
    let source = payload.get("source");
    if source.is_some_and(is_subagent_source) {
        return Err(err("transcript belongs to a subagent source"));
    }
    Ok(id.to_owned())
}

fn is_subagent_source(source: &Value) -> bool {
    let Some(object) = source.as_object() else {
        return false;
    };
    if object.contains_key("subagent") {
        return true;
    }
    match object.get("thread_source") {
        Some(Value::String(value)) => value.eq_ignore_ascii_case("subagent"),
        Some(Value::Object(value)) => {
            value
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind.eq_ignore_ascii_case("subagent"))
                || value.contains_key("subagent")
                || value.contains_key("parent_thread_id")
        }
        _ => false,
    }
}

fn source_identity(file_identity: &str, session_meta: &[u8]) -> String {
    let mut input = Vec::with_capacity(file_identity.len() + session_meta.len() + 1);
    input.extend_from_slice(file_identity.as_bytes());
    input.push(0);
    input.extend_from_slice(session_meta);
    digest(&input)
}

fn secret_patterns() -> &'static [regex::Regex] {
    // These bounded patterns catch obvious credential shapes; they are not a
    // universal secret detector.
    SECRET_PATTERNS.get_or_init(|| {
        [
            r"(?i)\bBearer\s+[A-Za-z0-9._~+/-]{12,}=*",
            r"\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16})\b",
            r"(?i)\b(?:postgres(?:ql)?|mysql|mongodb(?:\+srv)?|redis)://[^:/@\s]+:[^/@\s]+",
            r#"(?i)["']?(?:api[_-]?key|access[_-]?token|refresh[_-]?token|secret|password|passwd|(?:aws[_-])?secret[_-]?access[_-]?key)["']?\s*[:=]\s*(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s,;}]+)"#,
            r#"(?i)["']?token["']?\s*[:=]\s*(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[0-9]*[A-Za-z_./+~-][A-Za-z0-9._~+/-]*=*)"#,
            r"(?i)\b(?:(?:my|the)\s+)?password\s+is\s+\S+",
        ].into_iter().map(|pattern| regex::Regex::new(pattern).expect("constant secret pattern")).collect()
    })
}

fn redact(text: &str) -> (String, bool) {
    let mut out = text.to_owned();
    let mut changed = false;
    for pattern in secret_patterns() {
        let next = pattern.replace_all(&out, "[REDACTED]").into_owned();
        changed |= next != out;
        out = next;
    }
    (out, changed)
}

fn text_content(payload: &Value) -> Result<String> {
    let content = payload
        .get("content")
        .ok_or_else(|| err("message has no content"))?;
    if let Some(text) = content.as_str() {
        return Ok(text.to_owned());
    }
    let parts = content
        .as_array()
        .ok_or_else(|| err("message content is neither text nor an array"))?;
    let mut texts = Vec::new();
    for part in parts {
        let kind = string(part, "type").ok_or_else(|| err("message content part has no type"))?;
        match kind {
            "input_text" | "output_text" | "text" => {
                let text =
                    string(part, "text").ok_or_else(|| err("text content part has no text"))?;
                if !text.is_empty() {
                    texts.push(text);
                }
            }
            // These are known non-text message parts. Their binary or structured
            // payloads are not copied into the inbox.
            "input_image" | "image" | "refusal" | "audio" | "input_audio" | "output_audio"
            | "audio_transcript" | "video_frame" => {}
            other => return Err(err(format!("unknown message content part '{other}'"))),
        }
    }
    Ok(texts.join("\n"))
}

fn tool_result(payload: &Value) -> Result<String> {
    let output = payload
        .get("output")
        .or_else(|| payload.get("content"))
        .ok_or_else(|| err("tool result has no output"))?;
    match output {
        Value::String(text) => Ok(text.clone()),
        Value::Array(blocks)
            if blocks.iter().all(|block| {
                matches!(
                    string(block, "type"),
                    Some("input_text" | "output_text" | "text")
                ) && string(block, "text").is_some()
            }) =>
        {
            Ok(blocks
                .iter()
                .filter_map(|block| string(block, "text"))
                .collect::<Vec<_>>()
                .join("\n"))
        }
        other => {
            serde_json::to_string(other).map_err(|e| err(format!("serialize tool output: {e}")))
        }
    }
}

fn call_name(payload: &Value) -> Option<&str> {
    string(payload, "name").or_else(|| payload.get("tool").and_then(Value::as_str))
}

fn command_argument(value: &Value, depth: usize) -> Option<String> {
    if depth > 4 {
        return None;
    }
    match value {
        Value::String(text) => {
            if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                command_argument(&parsed, depth + 1).or_else(|| Some(text.clone()))
            } else {
                Some(text.clone())
            }
        }
        Value::Object(object) => {
            let mut base = None;
            for key in ["cmd", "command", "script"] {
                if let Some(value) = object.get(key) {
                    if let Some(command) = command_argument(value, depth + 1) {
                        base = Some(command);
                        break;
                    }
                }
            }
            if let Some(base) = base {
                if let Some(args) = object.get("args").or_else(|| object.get("argv")) {
                    if let Some(args) = command_argument(args, depth + 1) {
                        return Some(format!("{base} {args}"));
                    }
                }
                return Some(base);
            }
            for key in ["arguments", "tool_input", "input"] {
                if let Some(value) = object.get(key) {
                    if let Some(command) = command_argument(value, depth + 1) {
                        return Some(command);
                    }
                }
            }
            None
        }
        Value::Array(values) => {
            let words = values
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?;
            shlex::try_join(words).ok()
        }
        _ => None,
    }
}

fn is_exec_tool_name(name: &str) -> bool {
    let basename = name
        .rsplit(|ch| matches!(ch, '.' | '/' | ':'))
        .next()
        .unwrap_or(name);
    matches!(
        basename,
        "exec" | "exec_command" | "shell" | "shell_command" | "local_shell_call" | "bash"
    )
}

const MAX_CODE_MODE_INPUT_BYTES: usize = 64 * 1024;

enum CodeModeOperation {
    ExecCommand(String),
    NativeManagement,
}

fn js_skip_trivia(input: &str, position: &mut usize) {
    let bytes = input.as_bytes();
    loop {
        while *position < bytes.len() && bytes[*position].is_ascii_whitespace() {
            *position += 1;
        }
        if bytes
            .get(*position..)
            .is_some_and(|tail| tail.starts_with(b"//"))
        {
            *position += 2;
            while *position < bytes.len() && bytes[*position] != b'\n' {
                *position += 1;
            }
        } else if bytes
            .get(*position..)
            .is_some_and(|tail| tail.starts_with(b"/*"))
        {
            *position += 2;
            while *position + 1 < bytes.len() && &bytes[*position..*position + 2] != b"*/" {
                *position += 1;
            }
            *position = (*position + 2).min(bytes.len());
        } else {
            break;
        }
    }
}

fn js_skip_string(input: &str, position: &mut usize) -> bool {
    let bytes = input.as_bytes();
    let Some(&quote) = bytes.get(*position) else {
        return false;
    };
    if !matches!(quote, b'\'' | b'"' | b'`') {
        return false;
    }
    *position += 1;
    while *position < bytes.len() {
        if quote == b'`' && bytes[*position..].starts_with(b"${") {
            return false;
        }
        match bytes[*position] {
            b'\\' => {
                *position += 1;
                if *position < bytes.len() {
                    let ch_len = input[*position..]
                        .chars()
                        .next()
                        .map(char::len_utf8)
                        .unwrap_or(1);
                    *position += ch_len;
                }
            }
            value if value == quote => {
                *position += 1;
                return true;
            }
            b'\n' | b'\r' if quote != b'`' => return false,
            _ => *position += 1,
        }
    }
    false
}

fn js_decode_string_body(body: &str) -> Option<String> {
    let mut output = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            output.push(ch);
            continue;
        }
        match chars.next()? {
            'n' => output.push('\n'),
            'r' => output.push('\r'),
            't' => output.push('\t'),
            'b' => output.push('\u{0008}'),
            'f' => output.push('\u{000c}'),
            '\\' => output.push('\\'),
            '\'' => output.push('\''),
            '"' => output.push('"'),
            '`' => output.push('`'),
            '$' => output.push('$'),
            other => output.push(other),
        }
    }
    Some(output)
}

fn js_parse_literal_string(input: &str, position: &mut usize) -> Option<String> {
    let bytes = input.as_bytes();
    let start = *position;
    let quote = *bytes.get(start)?;
    if !matches!(quote, b'\'' | b'"' | b'`') {
        return None;
    }
    let mut end = start + 1;
    while end < bytes.len() {
        match bytes[end] {
            b'\\' => {
                end += 1;
                if end < bytes.len() {
                    end += input[end..].chars().next()?.len_utf8();
                }
            }
            value if value == quote => break,
            b'\n' | b'\r' if quote != b'`' => return None,
            _ => end += 1,
        }
    }
    if end >= bytes.len() || bytes[end] != quote {
        return None;
    }
    let body = &input[start + 1..end];
    if quote == b'`' && body.contains("${") {
        return None;
    }
    let decoded = js_decode_string_body(body)?;
    *position = end + 1;
    Some(decoded)
}

fn js_skip_expression(input: &str, position: &mut usize) {
    let bytes = input.as_bytes();
    let mut stack = Vec::new();
    while *position < bytes.len() {
        js_skip_trivia(input, position);
        if *position >= bytes.len() {
            break;
        }
        let byte = bytes[*position];
        if matches!(byte, b'\'' | b'"' | b'`') {
            if !js_skip_string(input, position) {
                break;
            }
            continue;
        }
        if stack.is_empty() && matches!(byte, b',' | b'}') {
            break;
        }
        match byte {
            b'{' => stack.push(b'}'),
            b'[' => stack.push(b']'),
            b'(' => stack.push(b')'),
            b'}' | b']' | b')' if stack.last() == Some(&byte) => {
                stack.pop();
            }
            _ => {}
        }
        *position += input[*position..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(1);
    }
}

fn js_exec_command_literal(input: &str, name_end: usize) -> Option<String> {
    let bytes = input.as_bytes();
    let mut position = name_end;
    js_skip_trivia(input, &mut position);
    if bytes.get(position) != Some(&b'(') {
        return None;
    }
    position += 1;
    js_skip_trivia(input, &mut position);
    if bytes.get(position) != Some(&b'{') {
        return None;
    }
    position += 1;
    let mut command = None;
    loop {
        js_skip_trivia(input, &mut position);
        if position >= bytes.len() {
            return None;
        }
        if bytes[position] == b'}' {
            return command;
        }
        let key = if matches!(bytes[position], b'\'' | b'"') {
            js_parse_literal_string(input, &mut position)?
        } else {
            let start = position;
            while position < bytes.len()
                && (bytes[position].is_ascii_alphanumeric()
                    || matches!(bytes[position], b'_' | b'$'))
            {
                position += 1;
            }
            if start == position {
                return None;
            }
            input[start..position].to_owned()
        };
        js_skip_trivia(input, &mut position);
        if bytes.get(position) != Some(&b':') {
            return None;
        }
        position += 1;
        js_skip_trivia(input, &mut position);
        if key == "cmd" {
            if command.is_some() {
                return None;
            }
            command = Some(js_parse_literal_string(input, &mut position)?);
            js_skip_trivia(input, &mut position);
        } else {
            js_skip_expression(input, &mut position);
        }
        if bytes.get(position) == Some(&b',') {
            position += 1;
            continue;
        }
        if bytes.get(position) == Some(&b'}') {
            return command;
        }
        return None;
    }
}

/// Read only literal `tools.exec_command({cmd: "..."})` calls from a code-mode
/// input. This is lexical recognition, not JavaScript evaluation.
fn code_mode_management_operations(input: &str) -> Option<Vec<CodeModeOperation>> {
    if input.len() > MAX_CODE_MODE_INPUT_BYTES {
        return None;
    }
    let bytes = input.as_bytes();
    let mut position = 0usize;
    let mut operations = Vec::new();
    while position < bytes.len() {
        js_skip_trivia(input, &mut position);
        if position >= bytes.len() {
            break;
        }
        if matches!(bytes[position], b'\'' | b'"' | b'`') {
            if !js_skip_string(input, &mut position) {
                return None;
            }
            continue;
        }
        if bytes
            .get(position..)
            .is_some_and(|tail| tail.starts_with(b"//") || tail.starts_with(b"/*"))
        {
            continue;
        }
        // Recognize direct, unconditional calls only. A lexical occurrence in
        // unused code, a conditional, or a shadowed binding proves no execution.
        if bytes[position] == b'/'
            || ["=>", "&&", "||", "?"]
                .iter()
                .any(|operator| input[position..].starts_with(operator))
        {
            return None;
        }
        if bytes[position].is_ascii_alphabetic() || matches!(bytes[position], b'_' | b'$') {
            let mut end = position;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'$'))
            {
                end += 1;
            }
            let word = &input[position..end];
            if matches!(
                word,
                "function"
                    | "class"
                    | "if"
                    | "else"
                    | "for"
                    | "while"
                    | "do"
                    | "switch"
                    | "try"
                    | "catch"
                    | "with"
                    | "return"
                    | "throw"
                    | "eval"
            ) {
                return None;
            }
            let mut next = end;
            js_skip_trivia(input, &mut next);
            // Only the adjacent spelling is classified below. Spaced or
            // commented references may be aliases, so preserve their output.
            if word == "tools" && (next != end || bytes.get(next) != Some(&b'.')) {
                return None;
            }
        }
        if input[position..].starts_with("tools.")
            && (position == 0
                || !(bytes[position - 1].is_ascii_alphanumeric()
                    || matches!(bytes[position - 1], b'_' | b'$')))
        {
            let method_start = position + "tools.".len();
            let mut method_end = method_start;
            while method_end < bytes.len()
                && (bytes[method_end].is_ascii_alphanumeric()
                    || matches!(bytes[method_end], b'_' | b'$'))
            {
                method_end += 1;
            }
            let mut methods = vec![&input[method_start..method_end]];
            let mut path_end = method_end;
            loop {
                js_skip_trivia(input, &mut path_end);
                if bytes.get(path_end) != Some(&b'.') {
                    break;
                }
                path_end += 1;
                js_skip_trivia(input, &mut path_end);
                let start = path_end;
                while path_end < bytes.len()
                    && (bytes[path_end].is_ascii_alphanumeric()
                        || matches!(bytes[path_end], b'_' | b'$'))
                {
                    path_end += 1;
                }
                if start == path_end {
                    return None;
                }
                methods.push(&input[start..path_end]);
            }
            let mut after_method = path_end;
            js_skip_trivia(input, &mut after_method);
            if bytes.get(after_method) != Some(&b'(') {
                return None;
            }
            if bytes.get(after_method) == Some(&b'(') {
                if methods.len() == 1 && methods[0] == "exec_command" {
                    operations.push(CodeModeOperation::ExecCommand(js_exec_command_literal(
                        input, path_end,
                    )?));
                } else if matches!(
                    methods.as_slice(),
                    ["collaboration", "spawn_agent"]
                        | ["collaboration", "followup_task"]
                        | ["collaboration", "wait_agent"]
                        | ["collaboration", "send_message"]
                        | ["collaboration", "send_message_to_thread"]
                ) || methods.len() == 1
                    && matches!(
                        methods[0],
                        "spawn_agent"
                            | "followup_task"
                            | "wait_agent"
                            | "send_message"
                            | "send_message_to_thread"
                            | "mcp__codex_app__send_message_to_thread"
                    )
                {
                    operations.push(CodeModeOperation::NativeManagement);
                } else {
                    return None;
                }
            }
            position = path_end.max(position + 1);
            continue;
        }
        position += input[position..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(1);
    }
    (!operations.is_empty()).then_some(operations)
}

fn is_kpop_management_command(command: &str) -> bool {
    is_kpop_management_command_depth(command, 0)
}

fn is_kpop_management_command_depth(command: &str, depth: usize) -> bool {
    if depth > 2 {
        return false;
    }
    for segment in shell_segments(command) {
        let Some(words) = shlex::split(&segment) else {
            continue;
        };
        if management_from_words(&words, depth) {
            return true;
        }
    }
    false
}

/// Split shell control operators only outside quotes. `shlex::split` correctly
/// handles word quoting but intentionally leaves `;` attached to words.
fn shell_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut escaped = false;
    for ch in command.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            current.push(ch);
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            current.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            current.push(ch);
        } else if matches!(ch, ';' | '&' | '|' | '(' | ')') {
            if !current.trim().is_empty() {
                segments.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        } else {
            current.push(ch);
        }
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }
    segments
}

fn basename(word: &str) -> &str {
    Path::new(word)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(word)
}

fn skip_options(words: &[String], mut index: usize, takes_value: &[&str]) -> usize {
    while let Some(value) = words.get(index) {
        if value == "--" {
            return index + 1;
        }
        if !value.starts_with('-') {
            break;
        }
        let key = value.split('=').next().unwrap_or(value);
        if takes_value.contains(&key) && !value.contains('=') {
            index = (index + 2).min(words.len());
        } else {
            index += 1;
        }
    }
    index
}

fn management_from_words(words: &[String], depth: usize) -> bool {
    let mut index = 0usize;
    while index < words.len() {
        let word = &words[index];
        if word.contains('=') && !word.starts_with('-') {
            index += 1;
            continue;
        }
        let executable = basename(word);
        match executable {
            "env" => {
                index += 1;
                index = skip_options(
                    words,
                    index,
                    &["-u", "--unset", "-C", "--chdir", "-S", "--split-string"],
                );
                continue;
            }
            "sudo" => {
                index += 1;
                index = skip_options(
                    words,
                    index,
                    &[
                        "-u",
                        "--user",
                        "-g",
                        "--group",
                        "-h",
                        "--host",
                        "-p",
                        "--prompt",
                        "-C",
                        "--close-from",
                        "-D",
                        "--chdir",
                        "-R",
                        "--chroot",
                        "-r",
                        "--role",
                        "-t",
                        "--type",
                        "-T",
                        "--command-timeout",
                    ],
                );
                continue;
            }
            "command" => {
                index += 1;
                index = skip_options(words, index, &[]);
                continue;
            }
            "exec" => {
                index += 1;
                index = skip_options(words, index, &["-a"]);
                continue;
            }
            "time" => {
                index += 1;
                index = skip_options(words, index, &["-f", "--format", "-o", "--output"]);
                continue;
            }
            "nohup" => {
                index += 1;
                continue;
            }
            "nice" => {
                index += 1;
                index = skip_options(words, index, &["-n", "--adjustment"]);
                continue;
            }
            "timeout" => {
                index += 1;
                index = skip_options(words, index, &["-k", "--kill-after", "-s", "--signal"]);
                if index < words.len() && !words[index].starts_with('-') {
                    index += 1; // timeout duration
                }
                continue;
            }
            "xargs" => {
                index += 1;
                index = skip_options(
                    words,
                    index,
                    &[
                        "-a",
                        "--arg-file",
                        "-d",
                        "--delimiter",
                        "-E",
                        "--eof",
                        "-I",
                        "--replace",
                        "-L",
                        "--max-lines",
                        "-n",
                        "--max-args",
                        "-P",
                        "--max-procs",
                        "-s",
                        "--max-chars",
                    ],
                );
                continue;
            }
            "sh" | "bash" | "dash" | "zsh" | "fish" => {
                let mut option = index + 1;
                while option < words.len() {
                    let value = words[option].as_str();
                    if value == "--" {
                        break;
                    }
                    // Only POSIX short-option clusters can contain -c. A long
                    // option such as --norc must not be mistaken for a command.
                    if value.starts_with('-')
                        && !value.starts_with("--")
                        && value[1..].contains('c')
                    {
                        if let Some(script) = words.get(option + 1) {
                            return is_kpop_management_command_depth(script, depth + 1);
                        }
                        return false;
                    }
                    if value.starts_with('-') || value.starts_with('+') {
                        if matches!(value, "-o" | "+o" | "--rcfile" | "--init-file") {
                            option = (option + 2).min(words.len());
                        } else {
                            option += 1;
                        }
                    } else {
                        break;
                    }
                }
                return false;
            }
            "kpop" | "kpopper" => {
                index += 1;
                index = skip_options(
                    words,
                    index,
                    &[
                        "--workspace",
                        "--record",
                        "--state-dir",
                        "--state",
                        "--project",
                        "--input",
                    ],
                );
                return words.get(index).is_some_and(|value| {
                    matches!(value.as_str(), "observer" | "ingest" | "update")
                });
            }
            _ => return false,
        }
    }
    false
}

fn excluded_call(payload: &Value) -> bool {
    let name = call_name(payload).unwrap_or("").to_ascii_lowercase();
    let lifecycle = [
        "spawn_agent",
        "followup_task",
        "wait_agent",
        "send_message",
        "send_message_to_thread",
    ]
    .iter()
    .any(|part| name.contains(part));
    if lifecycle {
        return true;
    }
    if is_kpop_management_command(&name) {
        return true;
    }
    if name == "exec" && string(payload, "input").is_some() {
        return string(payload, "input")
            .and_then(code_mode_management_operations)
            .is_some_and(|commands| {
                commands.iter().all(|operation| match operation {
                    CodeModeOperation::ExecCommand(command) => is_kpop_management_command(command),
                    CodeModeOperation::NativeManagement => true,
                })
            });
    }
    if !is_exec_tool_name(&name)
        && payload.get("command").is_none()
        && string(payload, "type") != Some("local_shell_call")
    {
        return false;
    }
    payload
        .get("arguments")
        .or_else(|| payload.get("action"))
        .or_else(|| payload.get("command"))
        .and_then(|arguments| command_argument(arguments, 0))
        .is_some_and(|command| is_kpop_management_command(&command))
}

fn call_id(payload: &Value) -> Option<&str> {
    string(payload, "call_id").or_else(|| string(payload, "id"))
}

fn local_shell_output(payload: &Value) -> Result<Option<String>> {
    if let Some(output) = payload.get("output") {
        return tool_result(&json!({"output": output})).map(Some);
    }
    let mut output = Vec::new();
    for key in ["stdout", "stderr"] {
        if let Some(value) = payload.get(key) {
            let text = match value {
                Value::String(text) => text.clone(),
                other => serde_json::to_string(other)
                    .map_err(|e| err(format!("serialize local shell {key}: {e}")))?,
            };
            if !text.is_empty() {
                output.push(text);
            }
        }
    }
    Ok((!output.is_empty()).then(|| output.join("\n")))
}

fn chunks(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + crate::observer_contract::MAX_EVENT_BYTES).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        result.push(text[start..end].to_owned());
        start = end;
    }
    result
}

fn event_id(identity: &str, start: u64, end: u64, chunk_index: u32) -> String {
    let raw =
        serde_json::to_vec(&(identity, start, end, chunk_index)).expect("event tuple serializes");
    identity::sha256(&raw)[..32].to_owned()
}

fn append_events(
    events: &mut Vec<Event>,
    primary: &str,
    path: &str,
    identity: &str,
    start: u64,
    end: u64,
    row_digest: &str,
    role: &str,
    kind: &str,
    text: &str,
    timestamp: Option<String>,
    is_tool: bool,
    max_events: usize,
    max_bytes: usize,
) -> Result<bool> {
    if text.is_empty() {
        return Ok(true);
    }
    let (redacted_text, redacted) = redact(text);
    let (pieces, truncated) = if is_tool {
        let mut end_at = redacted_text
            .len()
            .min(crate::observer_contract::MAX_EVENT_BYTES);
        while !redacted_text.is_char_boundary(end_at) {
            end_at -= 1;
        }
        (
            vec![redacted_text[..end_at].to_owned()],
            redacted_text.len() > end_at,
        )
    } else {
        (chunks(&redacted_text), false)
    };
    if pieces.is_empty() {
        return Ok(true);
    }
    let byte_total: usize = events.iter().map(|e| e.text.len()).sum();
    let row_bytes: usize = pieces.iter().map(String::len).sum();
    if pieces.len() > MAX_EVENTS || row_bytes > MAX_CAPTURE_BYTES {
        return Err(err("single transcript row exceeds capture limits"));
    }
    if events.len().saturating_add(pieces.len()) > max_events
        || byte_total.saturating_add(row_bytes) > max_bytes
    {
        return Ok(false);
    }
    let count = pieces.len() as u32;
    for (index, piece) in pieces.into_iter().enumerate() {
        events.push(Event {
            id: event_id(identity, start, end, index as u32),
            primary_id: primary.to_owned(),
            source_path: path.to_owned(),
            source_identity: identity.to_owned(),
            start_byte: start,
            end_byte: end,
            source_sha256: row_digest.to_owned(),
            kind: kind.to_owned(),
            role: role.to_owned(),
            text: piece,
            truncated,
            redacted,
            chunk_index: index as u32,
            chunk_count: count,
            timestamp: timestamp.clone(),
        });
    }
    Ok(true)
}

/// Pin the header while a new session waits for delegated authority. An
/// unfinished header is retried on the next root callback.
pub(crate) fn opening_cursor(path: &Path, primary: &str) -> Result<Option<Cursor>> {
    let (canonical, _file, bytes, file_id) = canonical_transcript(path, true)?;
    let Some(newline) = bytes.iter().position(|byte| *byte == b'\n') else {
        return Ok(None);
    };
    let meta = parse_line(&bytes[..newline])?;
    if source_session_id(&meta)? != primary {
        return Err(err("transcript root session does not match primary"));
    }
    let header = &bytes[..=newline];
    Ok(Some(Cursor {
        source_path: canonical.to_string_lossy().into_owned(),
        source_identity: source_identity(&file_id, header),
        offset: header.len() as u64,
        prefix_sha256: digest(header),
        excluded_call_ids: Vec::new(),
    }))
}

/// Pin the current complete transcript boundary for activation on an existing session.
/// Pre-activation messages are skipped; open observer/lifecycle calls remain excluded
/// so their later results cannot enter the first post-activation delta.
pub fn cursor_at_activation(path: &Path, primary: &str) -> Result<Cursor> {
    if !crate::observer_contract::valid_id(primary) {
        return Err(err("invalid primary id"));
    }
    let (canonical_path, _file, bytes, file_id) = canonical_transcript(path, false)?;
    let path_text = canonical_path.to_string_lossy().into_owned();
    let mut excluded = BTreeSet::new();
    let mut position = 0usize;
    let mut pinned_identity = None;
    let mut first = true;

    while position < bytes.len() {
        let Some(relative_end) = bytes[position..].iter().position(|b| *b == b'\n') else {
            return Err(err("activation requires a complete transcript EOF"));
        };
        let end = position + relative_end + 1;
        let row = &bytes[position..end - 1];
        if row.is_empty() {
            return Err(err("empty complete JSONL row"));
        }
        let value = parse_line(row)?;
        if first {
            if position != 0 {
                return Err(err("session_meta must be the first transcript row"));
            }
            let session_id = source_session_id(&value)?;
            if session_id != primary {
                return Err(err("transcript root session does not match primary"));
            }
            pinned_identity = Some(source_identity(&file_id, &bytes[position..end]));
            first = false;
        } else if string(&value, "type") == Some("session_meta") {
            return Err(err("duplicate session_meta root row"));
        }

        if string(&value, "type") == Some("response_item") {
            let payload = value
                .get("payload")
                .ok_or_else(|| err("response_item has no payload"))?;
            match string(payload, "type") {
                Some("function_call") | Some("custom_tool_call") | Some("local_shell_call")
                    if excluded_call(payload) && local_shell_output(payload)?.is_none() =>
                {
                    let call_id = call_id(payload)
                        .ok_or_else(|| err("excluded management call has no call_id"))?;
                    excluded.insert(call_id.to_owned());
                    if excluded.len() > MAX_EXCLUDED_CALL_IDS {
                        return Err(err("excluded call-id limit exceeded"));
                    }
                }
                Some("local_shell_call") if local_shell_output(payload)?.is_some() => {
                    if let Some(id) = call_id(payload) {
                        excluded.remove(id);
                    }
                }
                Some("function_call_output") | Some("custom_tool_call_output") => {
                    if let Some(call_id) = call_id(payload) {
                        excluded.remove(call_id);
                    }
                }
                _ => {}
            }
        }
        position = end;
    }

    let source_identity =
        pinned_identity.ok_or_else(|| err("no complete session_meta root row"))?;
    Ok(Cursor {
        source_path: path_text,
        source_identity,
        offset: position as u64,
        prefix_sha256: digest(&bytes[..position]),
        excluded_call_ids: excluded.into_iter().collect(),
    })
}

/// Parse new complete rows from a transcript whose path and root identity are pinned.
pub fn parse(path: &Path, primary: &str, cursor: Option<&Cursor>) -> Result<CaptureBatch> {
    parse_bounded(path, primary, cursor, MAX_EVENTS, MAX_CAPTURE_BYTES)
}

/// Parse a complete-row prefix within the caller's remaining inbox capacity.
/// Budgets are capped at the contract batch maximum. When the next row does not
/// fit, its bytes and exclusion state remain untouched for the next call.
pub fn parse_bounded(
    path: &Path,
    primary: &str,
    cursor: Option<&Cursor>,
    max_events: usize,
    max_bytes: usize,
) -> Result<CaptureBatch> {
    parse_bounded_status(path, primary, cursor, max_events, max_bytes).map(|(batch, _)| batch)
}

/// Parse within the caller's remaining inbox capacity and report whether a
/// complete semantic row was withheld. A partial final JSONL line is not a
/// capacity blocker and remains represented only by the unchanged cursor.
pub fn parse_bounded_status(
    path: &Path,
    primary: &str,
    cursor: Option<&Cursor>,
    max_events: usize,
    max_bytes: usize,
) -> Result<(CaptureBatch, bool)> {
    if !crate::observer_contract::valid_id(primary) {
        return Err(err("invalid primary id"));
    }
    let max_events = max_events.min(MAX_EVENTS);
    let max_bytes = max_bytes.min(MAX_CAPTURE_BYTES);
    let (canonical_path, _file, bytes, file_id) = canonical_transcript(path, false)?;
    let path_text = canonical_path.to_string_lossy().into_owned();

    // Locate and validate the first root metadata row before emitting anything.
    let mut metadata: Option<(usize, usize, Value)> = None;
    let mut scan = 0usize;
    while scan < bytes.len() {
        let Some(relative_end) = bytes[scan..].iter().position(|b| *b == b'\n') else {
            break;
        };
        let end = scan + relative_end + 1;
        let row = &bytes[scan..end - 1];
        if row.is_empty() {
            return Err(err("empty complete JSONL row"));
        }
        let value = parse_line(row)?;
        if value.get("type").and_then(Value::as_str) == Some("session_meta") {
            metadata = Some((scan, end, value));
            break;
        }
        scan = end;
    }
    let (meta_start, meta_end, meta_value) =
        metadata.ok_or_else(|| err("no complete session_meta root row"))?;
    if meta_start != 0 {
        return Err(err("session_meta must be the first transcript row"));
    }
    let session_id = source_session_id(&meta_value)?;
    if session_id != primary {
        return Err(err("transcript root session does not match primary"));
    }
    let source_identity = source_identity(&file_id, &bytes[meta_start..meta_end]);
    let offset = cursor.map_or(0, |c| c.offset as usize);
    if let Some(cursor) = cursor {
        if cursor.source_path != path_text || cursor.source_identity != source_identity {
            return Err(err("transcript source path or identity changed"));
        }
        if cursor.offset as u64 > bytes.len() as u64 {
            return Err(err("transcript was truncated"));
        }
        if digest(&bytes[..cursor.offset as usize]) != cursor.prefix_sha256 {
            return Err(err("transcript prefix was rewritten"));
        }
        if offset > 0 && bytes.get(offset - 1) != Some(&b'\n') {
            return Err(err("cursor is not at a complete row boundary"));
        }
    }

    let mut excluded = cursor
        .map(|c| c.excluded_call_ids.iter().cloned().collect::<BTreeSet<_>>())
        .unwrap_or_default();
    if excluded.len() > MAX_EXCLUDED_CALL_IDS {
        return Err(err("excluded call-id limit exceeded"));
    }
    let mut events = Vec::new();
    let mut position = offset;
    // Only the host preamble ahead of the first turn_context is metadata.
    // User messages with similar text after that boundary remain evidence.
    let mut before_turn = offset <= meta_end + 1;
    let mut capacity_blocked = false;
    while position < bytes.len() {
        let Some(relative_end) = bytes[position..].iter().position(|b| *b == b'\n') else {
            break;
        };
        let end = position + relative_end + 1;
        let row = &bytes[position..end - 1];
        if row.is_empty() {
            return Err(err("empty complete JSONL row"));
        }
        let value = parse_line(row)?;
        let record_type =
            string(&value, "type").ok_or_else(|| err("transcript row has no type"))?;
        let payload = value.get("payload").unwrap_or(&Value::Null);
        let timestamp = string(&value, "timestamp").map(str::to_owned);
        let row_hash = digest(&bytes[position..end]);
        if record_type == "turn_context" { before_turn=false; }
        match record_type {
            "session_meta" => {
                if position != meta_start {
                    return Err(err("duplicate session_meta root row"));
                }
            }
            "response_item" => {
                let payload_type = string(payload, "type")
                    .ok_or_else(|| err("response_item has no payload type"))?;
                match payload_type {
                    "message" => {
                        let role =
                            string(payload, "role").ok_or_else(|| err("message has no role"))?;
                        match role {
                            "user" | "assistant" => {
                                let text = text_content(payload)?;
                                let host_context = before_turn && role == "user"
                                    && (text.starts_with("<environment_context>")
                                        || (text.starts_with("# AGENTS.md instructions for ")
                                            && text.contains("\n<INSTRUCTIONS>")))
                                    && text.trim_end().ends_with("</environment_context>");
                                before_turn=false;
                                if !append_events(
                                    &mut events,
                                    primary,
                                    &path_text,
                                    &source_identity,
                                    position as u64,
                                    end as u64,
                                    &row_hash,
                                    role,
                                    if host_context {"host_context"} else if role=="assistant" && payload["phase"]=="commentary" {"progress"} else {"message"},
                                    &text,
                                    timestamp,
                                    false,
                                    max_events,
                                    max_bytes,
                                )? {
                                    capacity_blocked = true;
                                    break;
                                }
                            }
                            // Developer/system messages are hook context, not conversation content.
                            "developer" | "system" => {}
                            other => return Err(err(format!("unknown message role '{other}'"))),
                        }
                    }
                    "function_call" | "custom_tool_call" => {
                        if excluded_call(payload) {
                            let call_id = call_id(payload)
                                .ok_or_else(|| err("excluded management call has no call_id"))?;
                            excluded.insert(call_id.to_owned());
                            if excluded.len() > MAX_EXCLUDED_CALL_IDS {
                                return Err(err("excluded call-id limit exceeded"));
                            }
                        }
                    }
                    "local_shell_call" => {
                        let output = local_shell_output(payload)?;
                        let id = call_id(payload);
                        let management =
                            excluded_call(payload) || id.is_some_and(|id| excluded.contains(id));
                        if management {
                            if output.is_none() {
                                let call_id = id.ok_or_else(|| {
                                    err("excluded management call has no call_id")
                                })?;
                                excluded.insert(call_id.to_owned());
                                if excluded.len() > MAX_EXCLUDED_CALL_IDS {
                                    return Err(err("excluded call-id limit exceeded"));
                                }
                            } else if let Some(id) = id {
                                excluded.remove(id);
                            }
                        } else if let Some(output) = output {
                            if !append_events(
                                &mut events,
                                primary,
                                &path_text,
                                &source_identity,
                                position as u64,
                                end as u64,
                                &row_hash,
                                "tool",
                                "tool_result",
                                &output,
                                timestamp,
                                true,
                                max_events,
                                max_bytes,
                            )? {
                                capacity_blocked = true;
                                break;
                            }
                        }
                    }
                    "function_call_output" | "custom_tool_call_output" => {
                        let call_id =
                            call_id(payload).ok_or_else(|| err("tool result has no call_id"))?;
                        if excluded.remove(call_id) { /* correlated management result */
                        } else {
                            let text = tool_result(payload)?;
                            if !append_events(
                                &mut events,
                                primary,
                                &path_text,
                                &source_identity,
                                position as u64,
                                end as u64,
                                &row_hash,
                                "tool",
                                "tool_result",
                                &text,
                                timestamp,
                                true,
                                max_events,
                                max_bytes,
                            )? {
                                capacity_blocked = true;
                                break;
                            }
                        }
                    }
                    // Native subagent communication is outside the observed root
                    // conversation, including the observer's own replies.
                    "agent_message" => {}
                    // Known non-content response records. Unknown record kinds fail closed.
                    "reasoning"
                    | "compaction"
                    | "ghost_snapshot"
                    | "web_search_call"
                    | "web_search_output"
                    | "image_generation_call"
                    | "computer_call"
                    | "computer_call_output"
                    | "code_interpreter_call"
                    | "mcp_list_tools"
                    | "mcp_call"
                    | "mcp_tool_call"
                    | "additional_tools" => {}
                    other => {
                        return Err(err(format!("unknown response_item payload type '{other}'")));
                    }
                }
            }
            // event_msg may contain a duplicate visible assistant message; it is never
            // the source of captured conversation text. Other known lifecycle records
            // are metadata and can advance the cursor.
            "event_msg" | "turn_context" | "world_state" | "thread_settings" | "hook_context"
            | "assistant_context" | "compacted" | "token_usage_record"
            | "inter_agent_communication_metadata" => {}
            other => return Err(err(format!("unknown transcript record type '{other}'"))),
        }
        position = end;
    }
    if excluded.len() > MAX_EXCLUDED_CALL_IDS {
        return Err(err("excluded call-id limit exceeded"));
    }
    let new_cursor = Cursor {
        source_path: path_text,
        source_identity,
        offset: position as u64,
        prefix_sha256: digest(&bytes[..position]),
        excluded_call_ids: excluded.into_iter().collect(),
    };
    let batch = CaptureBatch {
        cursor: new_cursor,
        events,
    };
    batch.validate(primary)?;
    Ok((batch, capacity_blocked))
}
