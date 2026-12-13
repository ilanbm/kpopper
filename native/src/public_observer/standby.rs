//! The native child can acknowledge a read-only assignment in its first response.
//! We trust only the attested child rollout and a matching reserved launch. No
//! user text, quoted output or parent-visible copy of the response is a receipt.
use super::*;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

const RECEIPT: &str = "KPOP_READY ";
const MAX_STARTUP_BYTES: u64 = 2 * 1024 * 1024;

/// Read a bounded, complete prefix. The host can be appending the next row.
fn rows(path: &Path, offset: u64) -> Result<impl Iterator<Item = Result<Value>>> {
    let mut file = fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut lines = BufReader::new(file.take(MAX_STARTUP_BYTES));
    Ok(std::iter::from_fn(move || {
        let mut line = Vec::new();
        match lines.read_until(b'\n', &mut line) {
            Err(e) => Some(Err(e.into())),
            Ok(_) if line.last() != Some(&b'\n') => None,
            Ok(_) => Some(serde_json::from_slice(&line).map_err(Into::into)),
        }
    }))
}

fn worker_id(path: &Path, primary: &str, handle: &str, offset: u64) -> Result<Option<String>> {
    let mut call = None;
    for row in rows(path, offset)? {
        let row = row?;
        let event = &row["payload"];
        if row["type"] == "response_item"
            && event["type"] == "function_call"
            && event["name"] == "spawn_agent"
            && let Some(args) = event["arguments"].as_str()
            && let Ok(args) = serde_json::from_str::<Value>(args)
            && args["task_name"] == handle
        {
            call = event["call_id"].as_str().map(str::to_owned);
        }
        let item = &event["item"];
        if row["type"] == "event_msg"
            && event["type"] == "item_completed"
            && event["thread_id"] == primary
            && item["type"] == "SubAgentActivity"
            && item["kind"] == "started"
            && item["agent_path"] == "/root/observer"
            && call.as_deref().is_some_and(|id| item["id"] == id)
        {
            return Ok(item["agent_thread_id"]
                .as_str()
                .filter(|id| C::valid_id(id))
                .map(str::to_owned));
        }
    }
    Ok(None)
}

pub(super) fn command_launch(
    store: &Store,
    primary: &str,
    observer: &str,
    path: &Path,
) -> Result<Option<String>> {
    let Some((handle, offset)) = store.reserved_launch(primary)? else {
        return Ok(None);
    };
    Ok((worker_id(path, primary, &handle, offset)?.as_deref() == Some(observer)).then_some(handle))
}

fn ready(path: &Path) -> Result<Option<(String, bool)>> {
    let mut turn = None;
    for row in rows(path, 0)? {
        let row = row?;
        let event = &row["payload"];
        if row["type"] == "response_item"
            && event["type"] == "agent_message"
            && event["author"] == "/root"
            && event["recipient"] == "/root/observer"
        {
            continue;
        }
        if row["type"] == "response_item"
            && !matches!(
                event["type"].as_str(),
                Some("message" | "additional_tools" | "reasoning")
            )
        {
            return Ok(None);
        }
        if row["type"] != "event_msg" {
            continue;
        }
        match event["type"].as_str() {
            Some("task_started") if turn.is_none() => {
                turn = event["turn_id"].as_str().map(str::to_owned)
            }
            Some("task_complete") if turn.as_deref().is_some_and(|id| event["turn_id"] == id) => {
                let Some(line) = event["last_agent_message"]
                    .as_str()
                    .and_then(|s| s.trim().strip_prefix(RECEIPT))
                else {
                    return Ok(None);
                };
                // The host's typed spawn event already links this exact
                // native worker to the reserved launch. Text cannot replace it.
                let mut fields = line.splitn(2, ' ');
                let since = match fields.next() {
                    Some("bootstrap") => true,
                    Some("now") => false,
                    _ => return Ok(None),
                };
                let Some(authority) = fields.next().map(str::trim).filter(|s| {
                    !s.is_empty()
                        && s.len() <= 512
                        && !s.chars().any(char::is_control)
                        && !s
                            .trim_matches(['<', '>', '{', '}', '$'])
                            .eq_ignore_ascii_case("AUTHORITY_REF")
                }) else {
                    return Ok(None);
                };
                return Ok(Some((authority.to_owned(), since)));
            }
            Some("task_started" | "task_complete" | "turn_aborted") => return Ok(None),
            _ => (),
        }
    }
    Ok(None)
}

pub(super) fn activate(
    store: &Store,
    primary: &str,
    path: &Path,
    cwd: &Path,
) -> Result<Option<C::Status>> {
    let Some((handle, offset)) = store.reserved_launch(primary)? else {
        return Ok(None);
    };
    let Some(child) = worker_id(path, primary, &handle, offset)? else {
        return Ok(None);
    };
    let (parent, worker) = crate::observer_attestation::registration_paths(
        Some(path.to_owned()),
        None,
        primary,
        &child,
    )?;
    let Some((authority, since)) = ready(&worker)? else {
        return Ok(None);
    };
    let args = Register {
        primary: primary.into(),
        observer: child,
        primary_rollout: Some(parent),
        observer_rollout: Some(worker),
        compact: true,
        effort: "high".into(),
        authority_ref: Some(authority),
        include_since_bootstrap: since,
    };
    let options = CommandOptions {
        record: Some(store.record.clone()),
        state_dir: None,
        test_state_dir: false,
        command: Command::Register(args.clone()),
    };
    register(&options, &args, cwd, Some(&handle)).map(Some)
}

/// A progress message is not a registration receipt. When an earlier launch
/// did not complete registration, give the primary one route back to that
/// same native worker. This path never enables capture or widens the scope.
pub(super) fn recover_unregistered(
    store: &Store,
    primary: &str,
    path: &Path,
) -> Result<Option<String>> {
    let Some((handle, offset)) = store.reserved_launch(primary)? else {
        return Ok(None);
    };
    let Some(child) = worker_id(path, primary, &handle, offset)? else {
        return Ok(None);
    };
    let (parent, worker) = crate::observer_attestation::registration_paths(
        Some(path.to_owned()),
        None,
        primary,
        &child,
    )?;
    let proof = crate::observer_attestation::inspect(&parent, &worker, primary, &child, "high")?;
    if proof.agent_path.as_deref() != Some("/root/observer") {
        return Ok(None);
    }
    let executable = std::env::current_exe()?;
    let guide = std::env::var("KPOPPER_OBSERVER_GUIDE").unwrap_or_else(|_| "OBSERVER.md".into());
    let key = crate::identity::sha256(format!("resume-unregistered:{handle}:{child}").as_bytes());
    if store.reserved_launch(primary)? != Some((handle, offset))
        || !store.offer_once(primary, &key)?
    {
        return Ok(None);
    }
    Ok(Some(format!(
        "The existing Observer has no verified registration. Only if authorized, use followup_task with target=\"/root/observer\". Supply primary {primary}, worker {child}, the actual grant and its start boundary, {executable:?} and {guide:?}. Tell it to use observer register and claim --drain per the guide. Include the opening only if the grant covers it. If unavailable, retain within existing foreground authority."
    )))
}

pub(super) fn filter(
    store: &Store,
    status: &C::Status,
    cwd: &Path,
    event: &str,
    payload: &Value,
) -> Result<Option<String>> {
    let Some(reg) = status.registration.as_ref() else {
        return Ok(None);
    };
    let primary = &status.primary_id;
    let mut fresh = store.status(primary)?;
    if fresh.bootstrap_required
        && fresh.registration == status.registration
        && fresh.generation == status.generation
        && store.is_standby(&fresh)?
        && matches!(event, "SessionStart" | "UserPromptSubmit" | "PostToolUse")
    {
        verify_live_attestation(store, cwd, primary, &reg.observer_id)?;
        if !store.renew_parked(&fresh)? {
            return Ok(Some("Observer renewal unavailable. Check the retained inbox and use foreground retention only within existing authority.".into()));
        }
        fresh = store.status(primary)?;
    }
    if fresh.state != "active"
        || fresh.generation != status.generation
        || !store.is_standby(&fresh)?
    {
        return Ok(None);
    }
    let prompt = if event == "UserPromptSubmit" {
        payload["prompt"].as_str()
    } else {
        None
    };
    if fresh.pending_events == fresh.deferred_progress_events
        && prompt.is_none_or(crate::observer_quiet::routine_prompt)
    {
        return Ok(None);
    }
    let activity = verify_live_attestation(store, cwd, primary, &reg.observer_id)?;
    let wake = store.filter_standby(
        &fresh,
        cwd,
        matches!(event, "Stop" | "SessionEnd" | "Interrupt"),
        prompt,
        payload["turn_id"].as_str(),
    )?;
    // The child may be reading its guide before it has acquired the first
    // claim. Do not interrupt it on each foreground message. A stale start
    // expires as a scheduling hint and never consumes the pending evidence.
    if activity.recent_turn_in_progress || !matches!(event, "UserPromptSubmit" | "PostToolUse") {
        return Ok(None);
    }
    if let Some(fingerprint) = wake
        && store.offer_notice(primary, &fingerprint, 60.0)?
    {
        let executable = std::env::current_exe()?;
        let guide =
            std::env::var("KPOPPER_OBSERVER_GUIDE").unwrap_or_else(|_| "OBSERVER.md".to_string());
        return Ok(Some(format!(
            "Invoke followup_task once with target=\"/root/observer\". Tell it: Already registered. Run {executable:?} observer claim --primary {primary} --observer {} --compact --preview-messages --drain. Review value.claim.events per {guide:?}. Finish and verify pending writes even after the primary replies. Use value.claim_file. Only for a fully reviewed all-quiet batch use complete --reviewed-batch with value.batch_ref when present. On standby end without release or polling. Continue foreground work immediately. If resuming fails use existing foreground authority.",
            reg.observer_id
        )));
    }
    Ok(None)
}

/// Some clients preserve the original requested name when resuming a child.
/// Only the alias in this primary's current, attested registration may resolve.
pub(super) fn resume_target(
    payload: &Value,
    primary: &str,
    cwd: &Path,
    record: &Path,
) -> Result<Option<Output>> {
    let Some(raw) = payload["tool_input"]["target"].as_str() else {
        return Ok(None);
    };
    let target = raw.strip_prefix("/root/").unwrap_or(raw);
    if !target.starts_with("kpopper_observer_") {
        return Ok(None);
    }
    let Some(store) = Store::existing(record, None, cwd)? else {
        return Ok(None);
    };
    let status = store.status(primary)?;
    let Some(reg) = &status.registration else {
        return Ok(None);
    };
    if !store.is_standby(&status)? || !store.standby_target_matches(&status, target)? {
        return Ok(None);
    }
    verify_live_attestation(&store, cwd, primary, &reg.observer_id)?;
    let mut input = payload["tool_input"].clone();
    input["target"] = json!("/root/observer");
    Ok(Some(Output {
        code: 0,
        stderr: String::new(),
        stdout: format!(
            "{}\n",
            json!({"hookSpecificOutput":{
                "hookEventName":"PreToolUse","permissionDecision":"allow","updatedInput":input
            }})
        ),
    }))
}
