//! Fill the native profile only for the launch handle in this session's handoff.
use crate::{Result, host_hooks::Output, observer_store::Store, public_workspace::Location};
use serde_json::{Value, json};
use std::path::Path;

const PREFIX: &str = "kpopper_observer_";

pub(super) fn handle(payload: &Value) -> Option<&str> {
    if !matches!(
        payload["tool_name"].as_str(),
        Some("Agent" | "spawn_agent" | "collaborationspawn_agent" | "collaboration.spawn_agent")
    ) {
        return None;
    }
    let name = payload["tool_input"]["task_name"].as_str()?;
    let suffix = name.strip_prefix(PREFIX)?;
    (suffix.len() == 24
        && suffix
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some(name)
}

fn decision(mut fields: Value) -> Output {
    fields["hookEventName"] = json!("PreToolUse");
    Output {
        stdout: format!("{}\n", json!({"hookSpecificOutput":fields})),
        stderr: String::new(),
        code: 0,
    }
}

pub(super) fn unavailable() -> Output {
    decision(
        json!({"permissionDecision":"deny","permissionDecisionReason":
        "This kpopper launch is already reserved or the handoff is stale. Check the native child and observer status before retrying."}),
    )
}

pub(super) fn route(
    payload: &Value,
    name: &str,
    primary: &str,
    cwd: &Path,
    location: &Location,
) -> Result<Output> {
    if location.status != "found" {
        return Ok(unavailable());
    }
    let Some(store) = Store::existing(&location.record, None, cwd)? else {
        return Ok(unavailable());
    };
    let Some(transcript) = payload["transcript_path"].as_str() else {
        return Ok(unavailable());
    };
    let mut input = payload["tool_input"].clone();
    if input["message"].as_str().is_none_or(str::is_empty) {
        return Ok(unavailable());
    }
    for (key, expected) in [
        ("agent_type", "worker"),
        ("model", "gpt-6-luna"),
        ("reasoning_effort", "high"),
        ("fork_turns", "none"),
    ] {
        if !input[key].is_null() && input[key].as_str() != Some(expected) {
            return Ok(decision(
                json!({"permissionDecision":"deny","permissionDecisionReason":
                format!("The kpopper Observer handoff requires {key}={expected}. For a different task use its own task name.")}),
            ));
        }
        input[key] = json!(expected);
    }
    let Some(live) = crate::observer_capture::opening_cursor(Path::new(transcript), primary)?
    else {
        return Ok(unavailable());
    };
    if !store.reserve_bootstrap_launch(primary, name, &live)? {
        return Ok(unavailable());
    }
    input["task_name"] = json!("observer");
    Ok(decision(
        json!({"permissionDecision":"allow","updatedInput":input}),
    ))
}
