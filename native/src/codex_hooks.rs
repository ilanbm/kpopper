//! One Codex command per lifecycle boundary. Checked graph work is demand-driven.
mod spawn;
use crate::{
    Error, Result, host_hooks::Output, public_session, public_workspace, source_capture::ReadMode,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
struct Binding {
    root: PathBuf,
    record: PathBuf,
    #[serde(default)]
    target: Option<PathBuf>,
    epoch: String,
}

pub(crate) fn read_private(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && m.len() <= 64 * 1024 => Ok(Some(fs::read(path)?)),
        Ok(_) => Err(Error("invalid private hook state".into())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn save_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| Error("missing hook state directory".into()))?,
    )?;
    temp.write_all(bytes)?;
    temp.persist(path).map_err(|e| Error(e.error.to_string()))?;
    Ok(())
}

fn binding(dir: &Path) -> Result<Option<Binding>> {
    let Some(raw) = read_private(&dir.join("dispatch.json"))? else {
        return Ok(None);
    };
    let b: Binding = serde_json::from_slice(&raw)?;
    crate::require(
        uuid::Uuid::try_parse(&b.epoch).is_ok(),
        "invalid dispatcher epoch",
    )?;
    Ok(Some(b))
}

fn check_bound_record(
    cwd: &Path,
    sid: &str,
    location: &public_workspace::Location,
    fresh: bool,
) -> Result<()> {
    let Some(dir) = crate::view_continuation::existing_home(sid)? else {
        return Ok(());
    };
    let Some(mut b) = binding(&dir)? else {
        return Ok(());
    };
    if fresh && !cwd.canonicalize()?.starts_with(&b.root) {
        return Ok(());
    }
    // A fresh Simple workspace receives its persistent location on first write.
    // Only a publication by this session can replace its provisional binding.
    if b.target.is_none()
        && b.root == location.workspace
        && location.status == "found"
        && let Some(receipt) =
            crate::session_activity::publication_receipt_path(sid, &location.record)?
        && !crate::session_activity::publication_subjects(&receipt).is_empty()
    {
        b.record = location.record.clone();
        b.target = Some(location.record.canonicalize()?);
        save_private(&dir.join("dispatch.json"), &serde_json::to_vec(&b)?)?;
        crate::view_continuation::initialize_for_start(&b.root, sid, true)?;
        return Ok(());
    }
    let same_target = match &b.target {
        Some(original) => location
            .record
            .canonicalize()
            .is_ok_and(|current| &current == original),
        None => true,
    };
    crate::require(
        b.root == location.workspace && b.record == location.record && same_target,
        "the record selected for this session changed; inspect the binding and start a fresh session to select the new record",
    )
}

fn open(
    cwd: &Path,
    sid: &str,
    payload: &Value,
    location: &public_workspace::Location,
) -> Result<String> {
    let root = crate::view_continuation::session_start_root(cwd, sid)?
        .unwrap_or_else(|| location.workspace.clone());
    crate::require(
        root == location.workspace,
        "the previous workspace binding has changed",
    )?;
    let managed = location.status == "found";
    // A read-only or unavailable private cache cannot hide the public reader.
    let setup = || -> Result<()> {
        let dir = crate::view_continuation::home(sid, true)?;
        let target = if managed {
            Some(location.record.canonicalize()?)
        } else {
            None
        };
        let same = binding(&dir)?
            .is_some_and(|b| b.root == root && b.record == location.record && b.target == target);
        if !same {
            let b = Binding {
                root: root.clone(),
                record: location.record.clone(),
                target,
                epoch: uuid::Uuid::new_v4().to_string(),
            };
            save_private(&dir.join("dispatch.json"), &serde_json::to_vec(&b)?)?;
        }
        if !same
            || !dir.join("state.json").is_file()
            || matches!(payload["source"].as_str(), Some("compact" | "resume"))
        {
            crate::view_continuation::initialize_for_start(&root, sid, managed)?;
        }
        Ok(())
    };
    let managed = setup().is_ok() && managed;
    let mut context = json!({
        "command": [std::env::current_exe()?, "--workspace", root],
        "environment": {"KPOPPER_AGENT_SESSION": sid},
        "profile": "native-public/v1", "workspace": root,
    });
    if managed && crate::view_continuation::context_binding(&root, sid).is_ok() {
        context["view_args"] = json!(["session", "view", "--context-session", sid]);
    }
    let fallback = std::env::var("KPOPPER_FOREGROUND_FALLBACK").as_deref() != Ok("0");
    let observer_disabled = location.status == "found"
        && crate::observer_store::Store::existing(&location.record, None, &root)
            .ok()
            .flatten()
            .and_then(|store| store.status(sid).ok())
            .is_some_and(|status| !status.enabled);
    context["foreground_fallback"] = json!(fallback && !observer_disabled);
    if observer_disabled {
        context["observer"] = json!("disabled");
    }
    let note = match location.status.as_str() {
        "found" if observer_disabled => {
            "Observer is disabled for this record. Use the checked reader for stored decisions. Explicitly authorized writes use the ordinary writer. Continue directly for file or conversation tasks."
        }
        "found" => {
            "For a stored fact or decision, use search then context with the command below. Use pull if the checked reader is unavailable. Use current conversation or file evidence directly when sufficient."
        }
        "missing" => "An authorized first write can create the project record.",
        _ => {
            "The project record is unavailable. Check its binding before relying on stored knowledge."
        }
    };
    Ok(format!("{note}\nKPOPPER_AGENT_CONTEXT {context}"))
}

/// Held by an explicit primary write to keep a competing Observer out of the
/// canonical writer. Scope is confined to sessions started by this dispatcher.
pub struct ForegroundWrite {
    _lock: crate::observer_store::WriterLock,
}

pub fn foreground_write(
    workspace: Option<&Path>,
    record: Option<&Path>,
    state_dir: Option<&Path>,
) -> Result<Option<ForegroundWrite>> {
    let sid = std::env::var("KPOPPER_AGENT_SESSION")
        .ok()
        .or_else(|| std::env::var("CODEX_THREAD_ID").ok());
    let Some(sid) = sid.filter(|s| public_session::valid_session(s)) else {
        return Ok(None);
    };
    let Ok(dir) = crate::view_continuation::home(&sid, false) else {
        return Ok(None);
    };
    let Some(b) = binding(&dir)? else {
        return Ok(None);
    };
    let cwd = workspace
        .map(Path::to_path_buf)
        .map(Ok)
        .unwrap_or_else(std::env::current_dir)?;
    if !cwd.canonicalize()?.starts_with(&b.root) {
        return Ok(None);
    }
    let selected = crate::ingestion_orchestration::inbox_record(record, &cwd)?;
    if !selected.is_file() {
        return Ok(None);
    }
    let Some(store) = crate::observer_store::Store::existing(&selected, state_dir, &cwd)? else {
        return Ok(None);
    };
    if !store.status(&sid)?.enabled {
        return Ok(None);
    }
    Ok(Some(ForegroundWrite {
        _lock: store.foreground_writer()?,
    }))
}

// Publication already produced authoritative receipts. Comparing their
// fingerprints avoids evaluating the entire record on a later prompt.
fn diagnostics(sid: &str, location: &public_workspace::Location) -> Result<String> {
    let Ok(dir) = crate::view_continuation::home(sid, false) else {
        return Ok(String::new());
    };
    let Some(b) = binding(&dir)? else {
        return Ok(String::new());
    };
    if b.root != location.workspace {
        return Ok(String::new());
    }
    let Some(receipt_path) =
        crate::session_activity::publication_receipt_path(sid, &location.record)?
    else {
        return Ok(String::new());
    };
    let lock_path = dir.join("diagnostics.lock");
    if let Ok(meta) = fs::symlink_metadata(&lock_path) {
        crate::require(
            meta.is_file() && !meta.file_type().is_symlink(),
            "invalid diagnostics lock",
        )?;
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    if let Err(error) = lock.try_lock_exclusive() {
        if error.kind() == std::io::ErrorKind::WouldBlock
            || error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
        {
            return Ok(String::new());
        }
        return Err(error.into());
    }
    let current = crate::session_activity::publication_subjects(&receipt_path);
    let marker = dir.join(format!("diagnosed-{}.json", b.epoch));
    let prior = match fs::symlink_metadata(&marker) {
        Ok(meta) if meta.is_file() && meta.len() <= 1024 * 1024 => {
            serde_json::from_slice::<serde_json::Map<String, Value>>(&fs::read(&marker)?)?
        }
        Ok(_) => return Err(Error("invalid publication marker".into())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
        Err(e) => return Err(e.into()),
    };
    let mut changed = current
        .iter()
        .filter(|(id, digest)| prior.get(*id) != Some(*digest))
        .map(|(id, _)| id);
    let ids: Vec<_> = changed.by_ref().take(4).collect();
    let more = changed.next().is_some();
    if current != prior {
        save_private(&marker, &serde_json::to_vec(&current)?)?;
    }
    if ids.is_empty() || std::env::var("KPOPPER_FOREGROUND_FALLBACK").as_deref() == Ok("0") {
        return Ok(String::new());
    }
    if let Some(store) =
        crate::observer_store::Store::existing(&location.record, None, &location.workspace)?
        && store.owns_routine_retention(sid)?
    {
        return Ok(String::new());
    }
    Ok(format!(
        "KPOPPER_WRITE_RECEIPT {}\nThese subjects changed in a write by this session. Use the checked reader if the task relies on their current value or its source.",
        json!({"subjects":ids,"more":more})
    ))
}

#[derive(Default)]
struct Reply {
    context: Vec<String>,
    errors: Vec<String>,
}
impl Reply {
    fn add(&mut self, part: Result<String>) {
        match part {
            Ok(s) if !s.trim().is_empty() => self.context.push(s.trim_end().into()),
            Ok(_) => (),
            Err(error) => self.errors.push(error.to_string()),
        }
    }

    fn add_envelope(&mut self, stdout: String, stderr: String, event: &str) {
        if !stderr.trim().is_empty() {
            self.errors.push(stderr.trim_end().into());
        }
        if stdout.trim().is_empty() {
            return;
        }
        self.add((|| {
            let v: Value = serde_json::from_str(&stdout)?;
            let out = &v["hookSpecificOutput"];
            crate::require(
                out["hookEventName"] == event,
                "unexpected hook result event",
            )?;
            Ok(out["additionalContext"].as_str().unwrap_or_default().into())
        })());
    }

    fn finish(self, event: &str) -> Output {
        let mut context = self.context.join("\n");
        if event == "SessionStart" && context.len() > 1800 {
            // Preserve whole protocol lines and keep a route to any deferred notice.
            const MAX: usize = 1800;
            const RECOVERY: &str = "Check the installed reader with kpop where. Consult observer status or watch status for deferred notices.";
            let reader = self
                .context
                .iter()
                .flat_map(|part| part.lines())
                .find(|line| line.starts_with("KPOPPER_AGENT_CONTEXT "));
            let bootstrap = self
                .context
                .iter()
                .find(|part| part.contains("spawn_agent tool"));
            let mut parts = Vec::new();
            if let Some(reader) = reader.filter(|s| s.len() + RECOVERY.len() + 1 <= MAX) {
                parts.push(reader);
            }
            if let Some(bootstrap) = bootstrap {
                let used = parts.iter().map(|s| s.len() + 1).sum::<usize>() + RECOVERY.len() + 1;
                let short = bootstrap
                    .split_once(". In its message")
                    .map(|(head, _)| head)
                    .unwrap_or(
                        "Use the installed record skill for the authorized Observer handoff.",
                    );
                if used + bootstrap.len() <= MAX {
                    parts.push(bootstrap);
                } else if used + short.len() <= MAX {
                    parts.push(short);
                } else {
                    parts.clear();
                    parts.push(short);
                }
            }
            parts.push(RECOVERY);
            context = parts.join("\n");
        }
        let stdout = if context.is_empty() {
            String::new()
        } else {
            format!(
                "{}\n",
                json!({"hookSpecificOutput":{"hookEventName":event, "additionalContext":context}})
            )
        };
        let stderr = if self.errors.is_empty() {
            String::new()
        } else {
            format!("kpopper {event}: {}\n", self.errors.join("\n"))
        };
        Output {
            stdout,
            stderr,
            code: 0,
        }
    }
}

fn watch(location: &public_workspace::Location, payload: &Value, event: &str, reply: &mut Reply) {
    if !location.record.starts_with(&location.workspace)
        || !location
            .workspace
            .ancestors()
            .any(|root| root.join(".git").exists())
    {
        return;
    }
    let configured = crate::project_modes::Project::open(&location.workspace).is_ok_and(|p| {
        p.common
            .is_some_and(|dir| dir.join("kpopper-watch").is_dir())
    });
    if configured {
        let phase = if event == "SessionStart" {
            "start"
        } else {
            "wait"
        };
        match crate::host_hooks::run("watch", Some("codex"), Some(phase), payload, 0.0) {
            Ok(out) => reply.add_envelope(out.stdout, out.stderr, event),
            Err(error) => reply.errors.push(error.to_string()),
        }
    }
}

pub fn dispatch(event: &str, payload: &Value) -> Result<Output> {
    let mut reply = Reply::default();
    let child = |v: &Value| !v.is_null() && v != false && v != "";
    if child(&payload["agent_id"]) || child(&payload["agent_type"]) {
        return Ok(reply.finish(event));
    }
    crate::require(
        payload.is_object() && payload["hook_event_name"].as_str() == Some(event),
        "hook event mismatch",
    )?;
    let Some(sid) = payload["session_id"]
        .as_str()
        .filter(|s| public_session::valid_session(s))
    else {
        return Ok(reply.finish(event));
    };
    let cwd = payload["cwd"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .map(Ok)
        .unwrap_or_else(std::env::current_dir)?;
    let mode = if std::env::var("KPOPPER_READ_MODE").as_deref() == Ok("frozen") {
        ReadMode::Frozen
    } else {
        ReadMode::Live
    };

    // Capture or fence evidence before any optional work, including passive
    // callbacks. PreToolUse is the one route that can carry a host decision.
    let location = match public_workspace::locate(&cwd, mode).and_then(|location| {
        check_bound_record(
            &cwd,
            sid,
            &location,
            event == "SessionStart" && payload["source"] == "startup",
        )?;
        Ok(location)
    }) {
        Ok(location) => location,
        Err(e) => {
            if event == "PreToolUse" && spawn::handle(payload).is_some() {
                return Ok(spawn::unavailable());
            }
            if event == "SessionStart" || event == "UserPromptSubmit" {
                let reader = json!({"command":[std::env::current_exe()?,"--workspace",cwd],"environment":{"KPOPPER_AGENT_SESSION":sid},"profile":"native-public/v1","workspace":cwd});
                reply.add(Ok(format!("The record binding is unavailable ({e}). Use where to inspect it before a checked read.\nKPOPPER_AGENT_CONTEXT {reader}")));
            }
            return Ok(reply.finish(event));
        }
    };
    if event == "PreToolUse"
        && let Some(name) = spawn::handle(payload)
    {
        return Ok(spawn::route(payload, name, sid, &cwd, &location)
            .unwrap_or_else(|_| spawn::unavailable()));
    }
    if location.status == "found" {
        let observer = crate::public_observer::dispatcher_hook(payload, &cwd, &location.record);
        if event == "PreToolUse" {
            return Ok(Output {
                stdout: observer.stdout,
                stderr: observer.stderr,
                code: observer.code,
            });
        }
        reply.add_envelope(observer.stdout, observer.stderr, event);
    } else if event == "PreToolUse" {
        return Ok(reply.finish(event));
    }

    match event {
        "SessionStart" => {
            reply.add(open(&cwd, sid, payload, &location));
            if location.status == "found" {
                watch(&location, payload, event, &mut reply);
            }
            if payload["source"] == "compact" {
                crate::session_activity::reset_handoff_context(
                    &crate::session_activity::temporary_directory(),
                    sid,
                )?;
            }
        }
        "UserPromptSubmit" | "PostToolUse" => {
            reply.add(
                crate::view_continuation::dispatch_boundary(event, payload)
                    .map(|s| s.unwrap_or_default()),
            );
            if location.status == "found" {
                if event == "UserPromptSubmit" {
                    reply.add(diagnostics(sid, &location));
                }
                reply.add(crate::ingestion_hooks::poll_codex(
                    &cwd,
                    &location.record,
                    sid,
                ));
                reply.add(crate::host_hooks::codex_followups(&location, sid));
                watch(&location, payload, event, &mut reply);
            }
        }
        "Stop" | "PreCompact" | "PostCompact" | "Interrupt" => {
            reply.add(
                crate::view_continuation::dispatch_boundary(event, payload)
                    .map(|s| s.unwrap_or_default()),
            );
            if event == "PostCompact" {
                crate::session_activity::reset_handoff_context(
                    &crate::session_activity::temporary_directory(),
                    sid,
                )?;
            }
        }
        "SessionEnd" => (),
        _ => return Err(Error("unsupported Codex event".into())),
    }
    Ok(reply.finish(event))
}
