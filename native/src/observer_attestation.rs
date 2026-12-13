//! Independent attestation of the native parent/child rollout relationship.
use crate::{Error, Result, observer_contract as C};
use serde_json::Value;
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct Attestation {
    pub registration: C::Registration,
    pub parent_provider: String,
    pub child_provider: String,
    pub agent_path: Option<String>,
    /// Immutable parent/child session metadata, excluding appended turn contexts.
    pub metadata_sha256: String,
    /// Scheduling hint only. This is never part of the identity or a claim.
    pub(crate) recent_turn_in_progress: bool,
}

fn read_rollout(path: &Path) -> Result<(Value, Vec<Value>, bool)> {
    let metadata = fs::symlink_metadata(path)?;
    C::check(
        metadata.file_type().is_file(),
        "rollout path must be a regular file, not a symlink",
    )?;
    const MAX_ROLLOUT_BYTES: u64 = 64 * 1024 * 1024;
    C::check(
        metadata.len() <= MAX_ROLLOUT_BYTES,
        "rollout exceeds attestation limit",
    )?;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_ROLLOUT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    C::check(
        bytes.len() as u64 <= MAX_ROLLOUT_BYTES,
        "rollout exceeds attestation limit",
    )?;
    // Native rollouts can still be appending. Attest only complete snapshots.
    let boundary = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    let text = std::str::from_utf8(&bytes[..boundary])
        .map_err(|_| Error("rollout is not UTF-8".into()))?;
    let mut metadata = None;
    let mut turns = Vec::new();
    let mut active_since = None;
    for (line_no, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let row: Value = serde_json::from_str(line).map_err(|e| {
            Error(format!(
                "invalid rollout JSONL at line {}: {e}",
                line_no + 1
            ))
        })?;
        if row.get("type").and_then(Value::as_str) == Some("session_meta") {
            let payload = row.get("payload").cloned().unwrap_or(row);
            if metadata.replace(payload).is_some() {
                return Err(Error("rollout contains multiple session_meta rows".into()));
            }
        } else if row.get("type").and_then(Value::as_str) == Some("turn_context") {
            turns.push(row.get("payload").cloned().unwrap_or(row));
        } else if row["type"] == "event_msg" {
            match row["payload"]["type"].as_str() {
                Some("task_started") => {
                    active_since = row["timestamp"]
                        .as_str()
                        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                        .map(|t| t.timestamp_millis());
                }
                Some("task_complete" | "turn_aborted") => active_since = None,
                _ => (),
            }
        }
    }
    Ok((
        metadata.ok_or_else(|| Error("rollout has no session_meta".into()))?,
        turns,
        active_since.is_some_and(|start| {
            (0..60_000).contains(&(chrono::Utc::now().timestamp_millis() - start))
        }),
    ))
}

fn account(meta: &Value) -> Option<String> {
    // Organization identity is not account identity. Only compare declared
    // native account fields; an absent identifier remains explicitly unknown.
    ["creator_account_id", "account_id", "accountId"]
        .iter()
        .find_map(|key| {
            meta.get(*key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
}

fn selected_codex_home() -> Result<PathBuf> {
    let home = match env::var_os("CODEX_HOME") {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(
            env::var_os("HOME")
                .ok_or_else(|| Error("CODEX_HOME and HOME are unavailable".into()))?,
        )
        .join(".codex"),
    };
    C::check(home.is_absolute(), "CODEX_HOME must be absolute")?;
    Ok(fs::canonicalize(home)?)
}

fn canonical_sessions_root(codex_home: &Path) -> Result<PathBuf> {
    let home = fs::canonicalize(codex_home)?;
    let sessions = fs::canonicalize(home.join("sessions"))?;
    C::check(
        sessions.starts_with(&home) && sessions.is_dir(),
        "invalid CODEX_HOME session root",
    )?;
    Ok(sessions)
}

fn pin_rollout(path: &Path, sessions_root: &Path, session_id: &str) -> Result<PathBuf> {
    let metadata = fs::symlink_metadata(path)?;
    C::check(
        metadata.file_type().is_file(),
        "rollout path must be a regular file, not a symlink",
    )?;
    let canonical = fs::canonicalize(path)?;
    C::check(
        canonical.starts_with(sessions_root),
        "rollout is outside the selected CODEX_HOME sessions root",
    )?;
    let name = canonical
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let suffix = format!("-{session_id}.jsonl");
    C::check(
        name.ends_with(suffix.as_str()),
        "rollout filename does not match its session ID",
    )?;
    Ok(canonical)
}

// Discover filenames only, in the native sessions/YYYY/MM/DD layout. Open a
// rollout for attestation only after its identity selects a unique file.
fn discover_rollout(root: &Path, session_id: &str) -> Result<PathBuf> {
    C::check(C::valid_id(session_id), "invalid rollout identity")?;
    let suffix = format!("-{session_id}.jsonl");
    let mut found = None;
    let mut pending = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let kind = entry.file_type()?;
            if kind.is_dir() && depth < 3 {
                let digits = if depth == 0 { 4 } else { 2 };
                if name.len() == digits && name.bytes().all(|c| c.is_ascii_digit()) {
                    pending.push((entry.path(), depth + 1));
                }
            } else if kind.is_file() && name.starts_with("rollout-") && name.ends_with(&suffix) {
                C::check(
                    found.is_none(),
                    "ambiguous native rollout; supply its explicit path",
                )?;
                found = Some(entry.path());
            }
        }
    }
    found.ok_or_else(|| {
        Error("native rollout unavailable; check the session ID and CODEX_HOME".into())
    })
}

pub fn registration_paths(
    primary: Option<PathBuf>,
    observer: Option<PathBuf>,
    primary_id: &str,
    observer_id: &str,
) -> Result<(PathBuf, PathBuf)> {
    let root = canonical_sessions_root(&selected_codex_home()?)?;
    let resolve = |path: Option<PathBuf>, id: &str| -> Result<PathBuf> {
        let selected = match path {
            Some(path) => path,
            None => discover_rollout(&root, id)?,
        };
        pin_rollout(&selected, &root, id)
    };
    Ok((
        resolve(primary, primary_id)?,
        resolve(observer, observer_id)?,
    ))
}

fn inspect_under_sessions_root(
    sessions_root: &Path,
    primary_path: &Path,
    observer_path: &Path,
    primary_id: &str,
    observer_id: &str,
    requested_effort: &str,
) -> Result<Attestation> {
    C::check(
        C::valid_id(primary_id) && C::valid_id(observer_id),
        "invalid rollout identity",
    )?;
    let sessions_root = fs::canonicalize(sessions_root)?;
    let primary_path = pin_rollout(primary_path, &sessions_root, primary_id)?;
    let observer_path = pin_rollout(observer_path, &sessions_root, observer_id)?;
    inspect_pinned(
        &primary_path,
        &observer_path,
        primary_id,
        observer_id,
        requested_effort,
    )
}

pub fn inspect(
    primary_path: &Path,
    observer_path: &Path,
    primary_id: &str,
    observer_id: &str,
    requested_effort: &str,
) -> Result<Attestation> {
    let root = canonical_sessions_root(&selected_codex_home()?)?;
    inspect_under_sessions_root(
        &root,
        primary_path,
        observer_path,
        primary_id,
        observer_id,
        requested_effort,
    )
}

fn inspect_pinned(
    primary_path: &Path,
    observer_path: &Path,
    primary_id: &str,
    observer_id: &str,
    requested_effort: &str,
) -> Result<Attestation> {
    C::check(
        C::valid_id(primary_id) && C::valid_id(observer_id),
        "invalid rollout identity",
    )?;
    let (parent, _, _) = read_rollout(primary_path)?;
    let (child, turns, recent_turn_in_progress) = read_rollout(observer_path)?;
    let observed_parent = parent
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error("primary rollout has no session id".into()))?;
    let observed_child = child
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error("observer rollout has no session id".into()))?;
    C::check(
        observed_parent == primary_id,
        "primary rollout session mismatch",
    )?;
    C::check(
        observed_child == observer_id,
        "observer rollout session mismatch",
    )?;
    let child_parent = child
        .pointer("/source/subagent/thread_spawn/parent_thread_id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error("observer rollout has no native parent relation".into()))?;
    C::check(
        child_parent == primary_id,
        "observer parent relation mismatch",
    )?;
    let parent_provider = parent
        .get("model_provider")
        .and_then(Value::as_str)
        .ok_or_else(|| Error("primary provider missing".into()))?;
    let child_provider = child
        .get("model_provider")
        .and_then(Value::as_str)
        .ok_or_else(|| Error("observer provider missing".into()))?;
    C::check(
        parent_provider == child_provider,
        "primary and observer providers differ",
    )?;
    C::check(
        requested_effort == "low"
            || requested_effort == "medium"
            || requested_effort == "high"
            || requested_effort == "xhigh"
            || requested_effort == "max",
        "unsupported requested effort",
    )?;
    C::check(!turns.is_empty(), "observer rollout has no turn_context")?;
    let mut model = None;
    let mut effort = None;
    for turn in &turns {
        let m = turn
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(|| Error("turn_context model missing".into()))?;
        let e = turn
            .get("effort")
            .and_then(Value::as_str)
            .ok_or_else(|| Error("turn_context effort missing".into()))?;
        C::check(m == "gpt-6-luna", "observer model is not gpt-6-luna")?;
        C::check(
            e == requested_effort,
            "actual observer effort differs from requested effort",
        )?;
        if model.replace(m.to_owned()).is_some_and(|prior| prior != m) {
            return Err(Error("observer model changed across turns".into()));
        }
        if effort.replace(e.to_owned()).is_some_and(|prior| prior != e) {
            return Err(Error("observer effort changed across turns".into()));
        }
    }
    let pa = account(&parent);
    let ca = account(&child);
    if let (Some(a), Some(b)) = (&pa, &ca) {
        C::check(a == b, "primary and observer account differ")?;
    }
    // Bind the exact metadata/turn snapshots we inspected, never a later reread.
    let attestation_sha256 =
        crate::identity::sha256(&serde_json::to_vec(&(&parent, &child, &turns))?);
    let spawn_path = child.pointer("/source/subagent/thread_spawn/agent_path")
        .and_then(Value::as_str);
    let session_path = child.get("agent_path").and_then(Value::as_str);
    let agent_path = match (spawn_path, session_path) {
        (Some(a), Some(b)) if a != b => None,
        (a, b) => a.or(b).map(str::to_owned),
    };
    Ok(Attestation {
        recent_turn_in_progress,
        agent_path,
        registration: C::Registration {
            observer_id: observer_id.into(),
            parent_id: primary_id.into(),
            model: model.unwrap_or_else(|| "gpt-6-luna".into()),
            effort: effort.unwrap_or_else(|| requested_effort.into()),
            provider: child_provider.into(),
            attestation_sha256,
            account_verified: pa.is_some() && ca.is_some(),
        },
        parent_provider: parent_provider.into(),
        child_provider: child_provider.into(),
        metadata_sha256: crate::identity::sha256(&serde_json::to_vec(&(&parent, &child))?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(home: &Path, parent_id: &str, child_id: &str) -> (PathBuf, PathBuf) {
        let day = home.join("sessions/2026/10/27");
        fs::create_dir_all(&day).unwrap();
        (
            day.join(format!("rollout-2026-10-27T00-00-00-{parent_id}.jsonl")),
            day.join(format!("rollout-2026-10-27T00-00-01-{child_id}.jsonl")),
        )
    }

    fn inspect_fixture(
        home: &Path,
        parent: &Path,
        child: &Path,
        parent_id: &str,
        child_id: &str,
    ) -> Result<Attestation> {
        let root = canonical_sessions_root(home)?;
        inspect_under_sessions_root(&root, parent, child, parent_id, child_id, "high")
    }

    fn valid_rows(
        parent_id: &str,
        child_id: &str,
        provider: &str,
        account: &str,
    ) -> (String, String) {
        let parent = serde_json::json!({
            "type":"session_meta",
            "payload":{"id":parent_id,"model_provider":provider,"creator_account_id":account}
        })
        .to_string()
            + "\n";
        let child_metadata = serde_json::json!({
            "type":"session_meta",
            "payload":{"id":child_id,"model_provider":provider,"creator_account_id":account,
                "source":{"subagent":{"thread_spawn":{"parent_thread_id":parent_id}}}}
        })
        .to_string();
        let turn_context = serde_json::json!({
            "type":"turn_context","payload":{"model":"gpt-6-luna","effort":"high"}
        })
        .to_string();
        let child = format!("{child_metadata}\n{turn_context}\n");
        (parent, child)
    }

    #[test]
    fn attests_native_parent_and_actual_luna_effort_from_pinned_files() {
        let home = tempfile::tempdir().unwrap();
        let (parent, child) = paths(home.path(), "parent", "child");
        let (p, c) = valid_rows("parent", "child", "openai", "same");
        fs::write(&parent, p).unwrap();
        fs::write(&child, c).unwrap();
        let proof = inspect_fixture(home.path(), &parent, &child, "parent", "child").unwrap();
        assert_eq!(proof.registration.model, "gpt-6-luna");
        assert_eq!(proof.registration.effort, "high");
        assert!(proof.registration.account_verified);
        let wrong_id_path = parent
            .parent()
            .unwrap()
            .join("rollout-2026-10-27T00-00-02-wrong.jsonl");
        fs::copy(&parent, &wrong_id_path).unwrap();
        assert!(inspect_fixture(home.path(), &wrong_id_path, &child, "wrong", "child").is_err());
    }

    #[test]
    fn defers_incomplete_tail_and_rejects_account_or_provider_mismatch() {
        let home = tempfile::tempdir().unwrap();
        let (parent, child) = paths(home.path(), "parent", "child");
        let (p, c) = valid_rows("parent", "child", "azureluna", "same");
        fs::write(&parent, p).unwrap();
        fs::write(&child, format!("{c}{{\"partial\":")).unwrap();
        assert!(
            inspect_fixture(home.path(), &parent, &child, "parent", "child")
                .unwrap()
                .registration
                .account_verified
        );
        let (_, different) = valid_rows("parent", "child", "azureluna", "different");
        fs::write(&child, different).unwrap();
        assert!(inspect_fixture(home.path(), &parent, &child, "parent", "child").is_err());
        let (_, other_provider) = valid_rows("parent", "child", "openai", "same");
        fs::write(&child, other_provider).unwrap();
        assert!(inspect_fixture(home.path(), &parent, &child, "parent", "child").is_err());
    }

    #[test]
    fn refuses_valid_looking_external_rollouts() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("sessions")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let parent = outside
            .path()
            .join("rollout-2026-10-27T00-00-00-parent.jsonl");
        let child = outside
            .path()
            .join("rollout-2026-10-27T00-00-01-child.jsonl");
        let (p, c) = valid_rows("parent", "child", "openai", "same");
        fs::write(&parent, p).unwrap();
        fs::write(&child, c).unwrap();
        assert!(inspect_fixture(home.path(), &parent, &child, "parent", "child").is_err());
    }
}
