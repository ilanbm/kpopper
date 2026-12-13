//! Public runtime adapter for the native Codex observer inbox.
mod claim_view;
mod standby;

use crate::{
    Error, Result, observer_contract as C,
    observer_store::{CAPACITY_BLOCKER, FirstCapture, RetentionRoute, Store},
};
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Args)]
pub struct CommandOptions {
    #[arg(long, global = true)]
    pub record: Option<PathBuf>,
    #[arg(long, global = true)]
    pub state_dir: Option<PathBuf>,
    #[arg(long, global = true, hide = true)]
    pub test_state_dir: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Clone, Debug, Subcommand)]
pub enum Command {
    Enable(Enable),
    Disable,
    Status(Status),
    Register(Register),
    Claim(ClaimArgs),
    Read(ReadArgs),
    Complete(Complete),
    Submit(Submit),
    Prepared(Prepared),
    Retry(Retry),
    Requeue(Requeue),
    AcknowledgeCaptured(Prepared),
    Release(Release),
    Purge(Purge),
    #[command(hide = true)]
    Hook(HookOptions),
}
#[derive(Clone, Debug, Args)]
pub struct HookOptions {}
#[derive(Clone, Debug, Args)]
pub struct Enable {
    #[arg(long)]
    pub authority_ref: String,
}
#[derive(Clone, Debug, Args)]
pub struct Status {
    #[arg(long)]
    pub primary: String,
}
#[derive(Clone, Debug, Args)]
pub struct Register {
    /// Return the verified registration, generation and state.
    #[arg(long)]
    pub compact: bool,
    /// Existing user or project maintenance authority delegated to this primary session.
    #[arg(long)]
    pub authority_ref: Option<String>,
    /// Include the pinned opening or resume interval when existing authority covers it.
    #[arg(long, requires = "authority_ref")]
    pub include_since_bootstrap: bool,
    #[arg(long)]
    pub primary: String,
    #[arg(long)]
    pub observer: String,
    #[arg(long)]
    pub primary_rollout: Option<PathBuf>,
    #[arg(long)]
    pub observer_rollout: Option<PathBuf>,
    #[arg(long)]
    pub effort: String,
}
#[derive(Clone, Debug, Args)]
pub struct ClaimArgs {
    #[arg(long)]
    pub primary: String,
    #[arg(long)]
    pub observer: String,
    #[arg(long, default_value_t = 50.0)]
    pub wait_seconds: f64,
    /// Finish an event-driven review as soon as the primary and inbox have drained.
    #[arg(long)]
    pub drain: bool,
    /// Preview long tool results. The private claim retains their complete captured text.
    #[arg(long)]
    pub compact: bool,
    /// Also preview long user and assistant messages in a compact claim.
    #[arg(long, requires = "compact")]
    pub preview_messages: bool,
}
#[derive(Clone, Debug, Args)]
pub struct ReadArgs {
    #[arg(long)]
    pub claim_file: PathBuf,
    #[arg(long)]
    pub event_id: String,
    /// Starting byte in the captured UTF-8 event text.
    #[arg(long, default_value_t = 0)]
    pub offset: usize,
    /// Maximum returned UTF-8 bytes.
    #[arg(long, default_value_t = 2048)]
    pub limit: usize,
    /// Find a literal substring in the captured text at or after the offset.
    #[arg(long)]
    pub find: Option<String>,
}
#[derive(Clone, Debug, Args)]
pub struct Complete {
    #[arg(long)]
    pub claim_file: PathBuf,
    /// Return the remaining work and next action without the full cursor.
    #[arg(long)]
    pub compact: bool,
    /// Confirm that every event shown with this batch reference was reviewed as quiet.
    #[arg(long, conflicts_with = "event_ids")]
    pub reviewed_batch: Option<String>,
    #[arg(long = "event-ids", required_unless_present = "reviewed_batch", num_args = 1..)]
    pub event_ids: Vec<String>,
    #[arg(long, value_parser = ["quiet", "needs_primary"])]
    pub outcome: String,
    #[arg(long)]
    pub reason: String,
}
#[derive(Clone, Debug, Args)]
pub struct Submit {
    #[arg(long)]
    pub claim_file: PathBuf,
    #[arg(long = "event-ids", required = true, num_args = 1..)]
    pub event_ids: Vec<String>,
    #[arg(long)]
    pub report: PathBuf,
    #[arg(long)]
    pub attempt: u32,
    /// Omit the embedded proof body from an applied reply. The full receipt stays on disk.
    #[arg(long)]
    pub compact: bool,
}
#[derive(Clone, Debug, Args)]
pub struct Prepared {
    #[arg(long)]
    pub primary: String,
    #[arg(long = "event-ids", required = true, num_args = 1..)]
    pub event_ids: Vec<String>,
    #[arg(long)]
    pub attempt: u32,
}
#[derive(Clone, Debug, Args)]
pub struct Retry {
    #[arg(long)]
    pub primary: String,
    #[arg(long = "event-ids", required = true, num_args = 1..)]
    pub event_ids: Vec<String>,
    #[arg(long)]
    pub prior_attempt: u32,
}
#[derive(Clone, Debug, Args)]
pub struct Requeue {
    #[arg(long)]
    pub primary: String,
    #[arg(long = "event-ids", required = true, num_args = 1..)]
    pub event_ids: Vec<String>,
}
#[derive(Clone, Debug, Args)]
pub struct Release {
    #[arg(long)]
    pub primary: String,
    #[arg(long)]
    pub observer: String,
}
#[derive(Clone, Debug, Args)]
pub struct Purge {
    #[arg(long)]
    pub primary: String,
    #[arg(long)]
    pub confirm_session: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}
fn json_out(value: &Value) -> Result<Output> {
    Ok(Output {
        stdout: format!(
            "{}\n",
            serde_json::to_string(&json!({"schema": C::SCHEMA, "value": value}))?
        ),
        stderr: String::new(),
        code: 0,
    })
}
fn failure(error: impl ToString) -> Output {
    Output {
        stdout: format!(
            "{}\n",
            json!({"schema":C::SCHEMA,"error":error.to_string()})
        ),
        stderr: String::new(),
        code: 2,
    }
}

fn submit_reply(mut completion: C::Completion, compact: bool) -> Result<Value> {
    if compact
        && completion.outcome == C::Outcome::Applied
        && let Some(receipt) = completion.receipt.as_mut()
        && receipt.get("state").and_then(Value::as_str) == Some("applied")
        && let Some(mutation) = receipt.get_mut("mutation").and_then(Value::as_object_mut)
    {
        mutation.remove("receipt");
    }
    Ok(serde_json::to_value(completion)?)
}
fn selected_record(options: &CommandOptions, cwd: &Path) -> Result<PathBuf> {
    crate::ingestion_orchestration::inbox_record(options.record.as_deref(), cwd)
}

fn diagnostic_status(options: &CommandOptions, cwd: &Path, primary: &str) -> Result<Value> {
    C::check(C::valid_id(primary), "invalid primary id")?;
    let records = match options.record.as_deref() {
        Some(path) => crate::project_modes::write_paths(&[absolute(cwd, path)], cwd)?,
        None => crate::public_workspace::records(cwd)?,
    };
    let [record] = records.as_slice() else {
        return Err(Error("observer requires one record path".into()));
    };
    let existing = Store::existing(record, options.state_dir.as_deref(), cwd)?;
    let (status, attention, gap) = match &existing {
        Some(store) => (
            store.status(primary)?,
            store.attention(primary)?,
            store.capture_gap(primary)?,
        ),
        None => (
            C::Status {
                enabled: true,
                primary_id: primary.to_owned(),
                authority_ref: None,
                generation: 0,
                registration: None,
                state: "missing".into(),
                pending_events: 0,
                deferred_progress_events: 0,
                pending_bytes: 0,
                cursor: None,
                blocker: None,
                bootstrap_required: true,
            },
            Vec::new(),
            None,
        ),
    };
    let mode = match existing {
        Some(store) if status.registration.is_some() && store.is_standby(&status)? => {
            Some(if store.command_registration(&status)? {
                "on_demand"
            } else {
                "standby"
            })
        }
        _ => None,
    };
    let mut value = serde_json::to_value(status)?;
    if let Some(mode) = mode {
        value["registration_mode"] = json!(mode);
    }
    value["attention"] = serde_json::to_value(attention)?;
    value["capture_gap"] = serde_json::to_value(gap)?;
    Ok(value)
}
fn store(options: &CommandOptions, cwd: &Path) -> Result<Store> {
    Store::create(
        &selected_record(options, cwd)?,
        options.state_dir.as_deref(),
        cwd,
    )
}
fn absolute(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}
fn read_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn private_read(store: &Store, cwd: &Path, path: &Path) -> Result<Value> {
    let path = absolute(cwd, path);
    let root = store
        .path
        .parent()
        .ok_or_else(|| Error("observer state has no parent".into()))?
        .canonicalize()?;
    let parent = path
        .parent()
        .ok_or_else(|| Error("private input needs a parent".into()))?
        .canonicalize()?;
    C::check(
        parent.starts_with(&root),
        "claim and report files must be inside private observer state",
    )?;
    let meta = fs::symlink_metadata(&path)?;
    C::check(
        meta.file_type().is_file(),
        "claim and report inputs must be regular files, not symlinks",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        C::check(
            meta.permissions().mode() & 0o077 == 0,
            "claim and report files must be private",
        )?;
    }
    read_json(&path)
}
fn private_json(path: &Path, value: &Value) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error("state file needs a parent directory".into()))?;
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let _ = fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(parent);
    }
    if let Ok(metadata) = fs::symlink_metadata(path) {
        C::check(
            metadata.file_type().is_file(),
            "private state output must be a regular file, not a symlink",
        )?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
        serde_json::to_writer(&mut f, value)?;
    }
    #[cfg(not(unix))]
    {
        fs::write(path, serde_json::to_vec(value)?)?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LiveAttestation {
    primary_rollout: PathBuf,
    observer_rollout: PathBuf,
    metadata_sha256: String,
    registration_sha256: String,
}
fn attestation_path(store: &Store, primary: &str, hash: &str) -> Result<PathBuf> {
    C::check(
        C::valid_id(primary) && C::valid_hash(hash),
        "invalid attestation identity",
    )?;
    Ok(store
        .path
        .with_file_name(format!("attestation-{primary}-{hash}.json")))
}
fn verify_live_attestation(
    store: &Store,
    cwd: &Path,
    primary: &str,
    observer: &str,
) -> Result<crate::observer_attestation::Attestation> {
    let status = store.status(primary)?;
    let registration = status
        .registration
        .ok_or_else(|| Error("no observer registration".into()))?;
    C::check(
        registration.observer_id == observer,
        "observer registration identity mismatch",
    )?;
    let result = inspect_live_attestation(store, cwd, primary, observer, &registration);
    if let Err(error) = result {
        // A stale caller must never revoke a newer registration. The store
        // compares this exact generation and attestation under its writer lock.
        store.revoke_registration(
            primary,
            status.generation,
            observer,
            &registration.attestation_sha256,
        )?;
        return Err(error);
    }
    result
}
fn inspect_live_attestation(
    store: &Store,
    cwd: &Path,
    primary: &str,
    observer: &str,
    registration: &C::Registration,
) -> Result<crate::observer_attestation::Attestation> {
    let binding: LiveAttestation = serde_json::from_value(private_read(
        store,
        cwd,
        &attestation_path(store, primary, &registration.attestation_sha256)?,
    )?)?;
    C::check(
        binding.registration_sha256 == registration.attestation_sha256,
        "observer attestation binding differs from registration",
    )?;
    let current = crate::observer_attestation::inspect(
        &binding.primary_rollout,
        &binding.observer_rollout,
        primary,
        observer,
        &registration.effort,
    )?;
    C::check(
        current.metadata_sha256 == binding.metadata_sha256
            && current.registration.model == registration.model
            && current.registration.provider == registration.provider
            && current.registration.effort == registration.effort,
        "observer native metadata changed after registration",
    )?;
    Ok(current)
}

fn validate_submission(
    claim: &C::Claim,
    requested_ids: &[String],
    attempt: u32,
    envelope: &Value,
) -> Result<(Vec<String>, Value)> {
    let obj = envelope
        .as_object()
        .ok_or_else(|| Error("submission must be an object".into()))?;
    C::check(
        obj.len() == 2 && obj.contains_key("report") && obj.contains_key("selections"),
        "submission must contain only report and selections",
    )?;
    let sels = obj["selections"]
        .as_array()
        .ok_or_else(|| Error("selections must be an array".into()))?;
    C::check(
        !sels.is_empty(),
        "at least one exact-quote selection is required",
    )?;
    let mut selected = Vec::with_capacity(sels.len());
    let mut previous = 0usize;
    for s in sels {
        let id = s
            .get("event_id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error("each selection needs an event id".into()))?;
        let pos = claim
            .events
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| Error("selection event is not in this claim".into()))?;
        let repeated = selected.last().is_some_and(|e: &&C::Event| e.id == id);
        if repeated {
            C::check(
                pos == previous,
                "repeated selections must refer to the same claimed event",
            )?;
        } else {
            C::check(
                id == requested_ids
                    .get(selected.len())
                    .map(String::as_str)
                    .unwrap_or(""),
                "unique selection IDs must match --event-ids in order",
            )?;
            C::check(
                selected.is_empty() || pos > previous,
                "selected events must preserve claim order",
            )?;
        }
        let e = &claim.events[pos];
        let quote = s
            .get("quote")
            .and_then(Value::as_str)
            .ok_or_else(|| Error("each selection needs an exact quote".into()))?;
        C::check(
            !quote.is_empty() && e.text.contains(quote),
            "selection quote must be a non-empty exact event substring",
        )?;
        if !repeated {
            selected.push(e);
        }
        previous = pos;
    }
    C::check(
        selected.len() == requested_ids.len(),
        "--event-ids must list every uniquely selected event exactly once",
    )?;
    let mut report = obj["report"].clone();
    C::check(report.is_object(), "report must be an object")?;
    let r = report
        .as_object_mut()
        .ok_or_else(|| Error("report must be an object".into()))?;
    for field in ["privacy", "shareability"] {
        C::check(
            r.contains_key(field),
            &format!("report must set {field} explicitly"),
        )?;
    }
    C::check(
        r.get("privacy").and_then(Value::as_bool).is_some(),
        "privacy must be boolean",
    )?;
    C::check(
        matches!(
            r.get("shareability").and_then(Value::as_str),
            Some("private" | "project")
        ),
        "shareability must be private or project",
    )?;
    let quote = sels
        .iter()
        .filter_map(|s| s.get("quote").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    r.insert("source_quote".into(), json!(quote));
    let event_ids = selected.iter().map(|e| e.id.clone()).collect::<Vec<_>>();
    r.insert(
        "event_id".into(),
        json!(C::writer_event_id(&claim.primary_id, &event_ids, attempt)?),
    );
    r.insert("session_id".into(), json!(claim.primary_id));
    let source_date = selected.iter().find_map(|event| {
        event
            .timestamp
            .as_deref()
            .and_then(|timestamp| chrono::DateTime::parse_from_rfc3339(timestamp).ok())
            .map(|timestamp| timestamp.format("%Y-%m-%d").to_string())
    });
    if let Some(date) = source_date {
        // The captured observation date is runtime evidence, not a child override.
        r.insert("date".into(), json!(date));
    } else {
        C::check(
            r.contains_key("date"),
            "report requires an explicit date when captured events have no valid timestamp",
        )?;
    }
    let citations = selected
        .iter()
        .map(|e| {
            format!(
                "event {} [{}]:{}..{}#{}",
                e.id, e.source_identity, e.start_byte, e.end_byte, e.source_sha256
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    // The adapter attaches fresh transcript evidence, not an existing record
    // source. Refuse this unsupported link rather than silently discarding it.
    C::check(
        !r.contains_key("source"),
        "observer submit cannot retain a prior record source link; omit source only when no such link is needed, otherwise request primary handling",
    )?;
    r.insert(
        "at".into(),
        json!(format!(
            "Codex session {}; transcript {citations}",
            claim.primary_id
        )),
    );
    // Per-operation locations take precedence in the public writer. They must
    // carry the same runtime-verified source locator, never a child-supplied one.
    let location = r["at"].clone();
    if let Some(updates) = r.get_mut("updates").and_then(Value::as_array_mut) {
        for update in updates {
            if let Some(operation) = update.as_object_mut() {
                operation.insert("at".into(), location.clone());
            }
        }
    }
    // Parsing has no side effects. Reject malformed child reports before the
    // durable in-flight fence, so deterministic refusals cannot poison recovery.
    crate::public_update::validate_report(&serde_json::to_vec(&report)?)?;
    Ok((event_ids, report))
}

fn apply_observer_report(
    store: &Store,
    cwd: &Path,
    claim: &C::Claim,
    options: &CommandOptions,
    payload: &Value,
) -> Result<Value> {
    let bytes = serde_json::to_vec(payload)?;
    let opts = crate::public_update::Options {
        file: "-".into(),
        record: Some(store.record.clone()),
        state_dir: options.state_dir.clone(),
    };
    let mut fence = None;
    let mut checkpoint = |phase: &str| -> Result<()> {
        match phase {
            "will_publish" | "prepared" => {
                if fence.is_none() {
                    let registration = store
                        .status(&claim.primary_id)?
                        .registration
                        .filter(|r| r.observer_id == claim.observer_id)
                        .ok_or_else(|| {
                            Error("observer registration changed before publication".into())
                        })?;
                    inspect_live_attestation(
                        store,
                        cwd,
                        &claim.primary_id,
                        &claim.observer_id,
                        &registration,
                    )?;
                    let guard = store.publication_fence()?;
                    fence = Some((guard, std::time::Instant::now()));
                }
                C::check(
                    selected_record(options, cwd)? == store.record,
                    "observer record destination changed",
                )?;
                store.validate_claim_input(claim)?;
                if fence
                    .as_ref()
                    .is_some_and(|(_, start)| start.elapsed() >= std::time::Duration::from_secs(5))
                {
                    return Err(Error("observer final publication deadline elapsed; reconcile the original attempt".into()));
                }
            }
            "committed" | "advanced_captured" | "recovered" => {
                fence.take();
            }
            _ => (),
        }
        Ok(())
    };
    let output = crate::public_update::run_guarded(&opts, cwd, Some(&bytes), &mut checkpoint)?;
    Ok(serde_json::from_str(&output.text)?)
}

fn register(options: &CommandOptions, a: &Register, cwd: &Path, standby_handle: Option<&str>) -> Result<C::Status> {
    let (primary_rollout, observer_rollout) =
        crate::observer_attestation::registration_paths(
            a.primary_rollout.as_deref().map(|p| absolute(cwd, p)),
            a.observer_rollout.as_deref().map(|p| absolute(cwd, p)),
            &a.primary,
            &a.observer,
        )?;
    let proof = crate::observer_attestation::inspect(
        &primary_rollout,
        &observer_rollout,
        &a.primary,
        &a.observer,
        &a.effort,
    )?;
    let selected = store(options, cwd)?;
    let store = &selected;
    let named_worker = proof.agent_path.as_deref() == Some("/root/observer");
    if standby_handle.is_some() {
        C::check(named_worker, "standby requires the native observer")?;
    } else {
        // A follow-up appends a turn_context and changes the snapshot hash.
        // Renew the original binding only after validating both the live child
        // and its exact immutable parent/child metadata.
        let prior = store.status(&a.primary)?;
        if !prior.bootstrap_required && store.is_standby(&prior)?
            && let Some(registration) = prior.registration.as_ref()
            && registration.observer_id == a.observer
        {
            let live = inspect_live_attestation(store, cwd, &a.primary, &a.observer, registration)?;
            C::check(named_worker && live.metadata_sha256 == proof.metadata_sha256,
                     "standby observer identity changed")?;
            return store.register_with_authority(&a.primary, registration.clone(), None, None, true, None);
        }
    }
    // A working child can register by command before its first task is done.
    // Only a host-correlated launch supports resuming it when new work arrives.
    let command_handle = if standby_handle.is_none() && named_worker && a.effort == "high" {
        standby::command_launch(store, &a.primary, &a.observer, &primary_rollout)?
    } else {
        None
    };
    let initial = initial_default_capture(store, a, &primary_rollout, named_worker)?;
    // Stage an immutable, registration-keyed binding before publishing the
    // registration. A refused registration cannot replace an active binding.
    let binding_path =
        attestation_path(store, &a.primary, &proof.registration.attestation_sha256)?;
    private_json(
        &binding_path,
        &serde_json::to_value(LiveAttestation {
            primary_rollout,
            observer_rollout,
            metadata_sha256: proof.metadata_sha256,
            registration_sha256: proof.registration.attestation_sha256.clone(),
        })?,
    )?;
    crate::observer_private_files::remember_attestation(
        store
            .path
            .parent()
            .ok_or_else(|| Error("observer state has no directory".into()))?,
        &a.primary,
        &binding_path,
    )?;
    let status = store.register_with_authority(
        &a.primary,
        proof.registration,
        a.authority_ref.as_deref(),
        initial.as_ref(),
        named_worker,
        standby_handle
            .map(|name| (name, true))
            .or_else(|| command_handle.as_deref().map(|name| (name, false))),
    )?;
    Ok(status)
}

fn execute(options: &CommandOptions, cwd: &Path, stdin: Option<&[u8]>) -> Result<Output> {
    let value = match &options.command {
        Command::Enable(a) => {
            C::check(
                options.state_dir.is_none() || options.test_state_dir,
                "custom --state-dir on enable requires --test-state-dir",
            )?;
            store(options, cwd)?.enable(&a.authority_ref)?;
            json!({"enabled":true})
        }
        Command::Disable => {
            store(options, cwd)?.disable()?;
            json!({"enabled":false})
        }
        Command::Status(a) => diagnostic_status(options, cwd, &a.primary)?,
        Command::Register(a) => {
            let status = register(options, a, cwd, None)?;
            if a.compact {
                json!({"state":status.state, "generation":status.generation, "registration":status.registration})
            } else {
                serde_json::to_value(status)?
            }
        }
        Command::Claim(a) => {
            C::check(
                a.wait_seconds.is_finite() && (0.0..=C::MAX_WAIT_SECONDS).contains(&a.wait_seconds),
                "wait must be between 0 and 50 seconds",
            )?;
            let selected = store(options, cwd)?;
            verify_live_attestation(&selected, cwd, &a.primary, &a.observer)?;
            let claim = selected.claim_batch(&a.primary, &a.observer, a.wait_seconds, a.drain)?;
            if let Some(ref c) = claim {
                let mut path = selected.path.clone();
                path.set_file_name(format!("claim-{}.json", c.token));
                private_json(&path, &serde_json::to_value(c)?)?;
                let mut reply = json!({"claim":claim_view::render(c, a.compact, a.preview_messages)?,"claim_file":path});
                if a.drain {
                    reply["next"] = json!("review");
                    if let Some(reference) = claim_view::batch_ref(c)? {
                        reply["batch_ref"] = json!(reference);
                    }
                }
                reply
            } else if a.drain {
                let next = selected.after_batch(&a.primary, &a.observer)?;
                json!({"claim":null, "next": if next == "drain" { "deferred" } else { next }})
            } else {
                json!({"claim":null})
            }
        }
        Command::Read(a) => {
            let existing = if options.record.is_none() && options.state_dir.is_none() {
                Store::for_workspace_hook(cwd)?
            } else {
                Store::existing(&selected_record(options, cwd)?, options.state_dir.as_deref(), cwd)?
            };
            let s = existing.ok_or_else(|| Error("no existing observer inbox".into()))?;
            let claim: C::Claim = serde_json::from_value(private_read(&s, cwd, &a.claim_file)?)?;
            verify_live_attestation(&s, cwd, &claim.primary_id, &claim.observer_id)?;
            let event = s.pending_claim_event(&claim, &a.event_id)?;
            claim_view::read(event, a.offset, a.limit, a.find.as_deref())?
        }
        Command::Complete(a) => {
            let s = store(options, cwd)?;
            let claim: C::Claim = serde_json::from_value(private_read(&s, cwd, &a.claim_file)?)?;
            verify_live_attestation(&s, cwd, &claim.primary_id, &claim.observer_id)?;
            let event_ids = if let Some(reference) = &a.reviewed_batch {
                C::check(
                    a.outcome == "quiet"
                        && a.event_ids.is_empty()
                        && claim_view::batch_ref(&claim)?.as_ref() == Some(reference),
                    "reviewed batch must match this complete quiet claim",
                )?;
                claim.events.iter().map(|event| event.id.clone()).collect()
            } else {
                a.event_ids.clone()
            };
            C::check(!event_ids.is_empty(), "at least one event id is required")?;
            let positions = event_ids
                .iter()
                .map(|id| {
                    claim
                        .events
                        .iter()
                        .position(|e| e.id == *id)
                        .ok_or_else(|| Error("event is not in this claim".into()))
                })
                .collect::<Result<Vec<_>>>()?;
            C::check(
                positions.windows(2).all(|w| w[0] < w[1]),
                "completion event IDs must preserve claim order",
            )?;
            let completion = C::Completion {
                event_ids,
                outcome: if a.outcome == "quiet" {
                    C::Outcome::Quiet
                } else {
                    C::Outcome::NeedsPrimary
                },
                receipt: None,
                reason: Some(a.reason.clone()),
            };
            let status = s.complete(&claim, &completion)?;
            if s.claim_drained(&claim)? {
                crate::observer_private_files::cleanup_claim(
                    s.path
                        .parent()
                        .ok_or_else(|| Error("observer state has no directory".into()))?,
                    &claim.primary_id,
                    &claim.token,
                )?;
            }
            if a.compact {
                json!({"state":status.state,"pending_events":status.pending_events,
                    "deferred_progress_events": status.deferred_progress_events,
                    "blocker":status.blocker,"next":s.after_batch(&claim.primary_id, &claim.observer_id)?})
            } else {
                serde_json::to_value(status)?
            }
        }
        Command::Submit(a) => {
            let s = store(options, cwd)?;
            let attempt = a.attempt;
            let claim: C::Claim = serde_json::from_value(private_read(&s, cwd, &a.claim_file)?)?;
            verify_live_attestation(&s, cwd, &claim.primary_id, &claim.observer_id)?;
            let envelope = private_read(&s, cwd, &a.report)?;
            s.validate_claim_input(&claim)?;
            crate::observer_private_files::remember_report(
                s.path
                    .parent()
                    .ok_or_else(|| Error("observer state has no directory".into()))?,
                &claim.primary_id,
                &absolute(cwd, &a.report),
            )?;
            let (ids, report) = validate_submission(&claim, &a.event_ids, attempt, &envelope)?;
            let result = s.submit(
                &claim,
                &ids,
                attempt,
                &json!({"report":report,"selections":envelope["selections"]}),
                |payload| apply_observer_report(&s, cwd, &claim, options, payload),
            )?;
            if s.claim_drained(&claim)? {
                crate::observer_private_files::cleanup_claim(
                    s.path
                        .parent()
                        .ok_or_else(|| Error("observer state has no directory".into()))?,
                    &claim.primary_id,
                    &claim.token,
                )?;
            }
            submit_reply(result, a.compact)?
        }
        Command::Prepared(a) => serde_json::to_value(store(options, cwd)?.prepared(
            &a.primary,
            &a.event_ids,
            a.attempt,
        )?)?,
        Command::Retry(a) => serde_json::to_value(store(options, cwd)?.retry_known_non_applied(
            &a.primary,
            &a.event_ids,
            a.prior_attempt,
        )?)?,
        Command::Requeue(a) => serde_json::to_value(
            store(options, cwd)?.requeue_completed_needs_primary(&a.primary, &a.event_ids)?,
        )?,
        Command::AcknowledgeCaptured(a) => {
            serde_json::to_value(store(options, cwd)?.acknowledge_project_capture(
                &a.primary,
                &a.event_ids,
                a.attempt,
            )?)?
        }
        Command::Release(a) => {
            serde_json::to_value(store(options, cwd)?.release(&a.primary, &a.observer)?)?
        }
        Command::Purge(a) => {
            let store = store(options, cwd)?;
            let directory = store
                .path
                .parent()
                .ok_or_else(|| Error("observer state has no directory".into()))?;
            let cleanup = crate::observer_private_files::snapshot_cleanup(directory, &a.primary)?;
            store.purge(&a.primary, &a.confirm_session)?;
            let cleanup = crate::observer_private_files::cleanup(cleanup)?;
            json!({"purged":true,"cleanup_complete":cleanup.complete,"cleanup":cleanup})
        }
        Command::Hook(_) => {
            let raw = stdin.ok_or_else(|| Error("hook requires JSON stdin".into()))?;
            let payload: Value = serde_json::from_slice(raw)?;
            return Ok(hook(&payload, cwd));
        }
    };
    json_out(&value)
}

pub fn dispatch(options: &CommandOptions, cwd: &Path, stdin: Option<&[u8]>) -> Output {
    execute(options, cwd, stdin).unwrap_or_else(failure)
}

/// Root-only hook entry point. Agent payloads are rejected before transcript path access.
pub fn hook(payload: &Value, cwd: &Path) -> Output {
    hook_impl(payload, cwd, None)
}

pub(crate) fn dispatcher_hook(payload: &Value, cwd: &Path, record: &Path) -> Output {
    hook_impl(payload, cwd, Some(record))
}

fn hook_impl(payload: &Value, cwd: &Path, bound_record: Option<&Path>) -> Output {
    let silent = || Output {
        stdout: String::new(),
        stderr: String::new(),
        code: 0,
    };
    let Some(o) = payload.as_object() else {
        return silent();
    };
    if o.get("agent_id").is_some_and(truthy) || o.get("agent_type").is_some_and(truthy) {
        return silent();
    }
    let Some(primary) = o
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|s| C::valid_id(s))
    else {
        return silent();
    };
    let hook_event = o
        .get("hook_event_name")
        .or_else(|| o.get("event"))
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty() && e.len() <= 64 && e.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or("SessionStart");
    let active_event = matches!(hook_event, "SessionStart" | "UserPromptSubmit" | "PostToolUse");
    if hook_event == "PreToolUse" {
        if let Some(record)=bound_record
            && matches!(payload["tool_name"].as_str(),Some("followup_task"|"collaboration.followup_task"|"collaborationfollowup_task"))
            && let Ok(Some(route))=standby::resume_target(payload,primary,cwd,record) {
            return route;
        }
        return if healthy_observer_message(payload, cwd, primary, bound_record).unwrap_or(false) {
            Output {
                stdout: format!("{}\n", json!({"hookSpecificOutput":{
                    "hookEventName":"PreToolUse", "permissionDecision":"deny",
                    "permissionDecisionReason":"The active observer receives the user conversation and tool evidence automatically. Continue the foreground task. The observer will request your input if needed."
                }})),
                stderr: String::new(),
                code: 0,
            }
        } else {
            silent()
        };
    }
    let fresh_start =
        hook_event == "SessionStart" && o.get("source").and_then(Value::as_str) == Some("startup");
    let path = o
        .get("transcript_path")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(Path::new);
    let selected = if active_event {
        inbox_for_primary(cwd, path, primary, fresh_start, bound_record)
    } else {
        Store::for_workspace_hook(cwd)
    };
    let Ok(Some(store)) = selected else {
        return silent();
    };
    if bound_record.is_some_and(|path| path.canonicalize().as_ref().ok() != Some(&store.record)) {
        return silent();
    }
    let Ok(mut status) = store.status(primary) else {
        return silent();
    };
    if !status.enabled {
        return silent();
    }
    if hook_event == "SessionStart"
        && !fresh_start
        && status.authority_ref.is_none()
        && let Err(error) = store.resume_undecided(primary)
    {
        return notice(
            hook_event,
            &format!("Native observer resume boundary unavailable: {error}"),
        );
    }
    let capture_generation = match store.capture_generation(primary) {
        Ok(generation) => generation,
        Err(error) => {
            if !active_event { return silent(); }
            return notice(
                hook_event,
                &format!("Native observer capture epoch is unavailable: {error}"),
            );
        }
    };
    if fresh_start {
        if let Err(error) = store.note_startup(primary) {
            if !active_event { return silent(); }
            return notice(
                hook_event,
                &format!("Native observer startup capture state is unavailable: {error}"),
            );
        }
    }
    let Some(transcript) = path else {
        if fresh_start && status.authority_ref.is_none() {
            return silent();
        }
        let _ = store.capture_blocker(primary, Some("hook supplied no root transcript path"));
        if active_event && store
            .offer_notice(
                primary,
                &crate::identity::sha256(b"observer-transcript-path-missing"),
                1800.0,
            )
            .unwrap_or(false)
        {
            return notice(
                hook_event,
                "Native observer capture is blocked because this hook supplied no root transcript path.",
            );
        }
        return silent();
    };
    let mut cursor = match store.cursor(primary) {
        Ok(cursor) => cursor,
        Err(error) => {
            if !active_event { return silent(); }
            return notice(
                hook_event,
                &format!("Native observer cursor is unavailable: {error}"),
            );
        }
    };
    let reactivation = match store.activation_required(primary) {
        Ok(required) => required,
        Err(error) => {
            if !active_event { return silent(); }
            return notice(
                hook_event,
                &format!("Native observer activation state is unavailable: {error}"),
            );
        }
    };
    let startup_pending = match store.startup_pending(primary) {
        Ok(pending) => pending,
        Err(error) => {
            return notice(
                hook_event,
                &format!("Native observer startup capture state is unavailable: {error}"),
            );
        }
    };
    let opening = !reactivation && (fresh_start || startup_pending);
    if reactivation || (cursor.is_none() && (!opening || status.authority_ref.is_none())) {
        if opening
            && fs::symlink_metadata(transcript)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return silent();
        }
        let initial = if opening {
            match crate::observer_capture::opening_cursor(transcript, primary) {
                Ok(Some(header)) => Ok(header),
                Ok(None) => return silent(),
                Err(error) => Err(error),
            }
        } else {
            crate::observer_capture::cursor_at_activation(transcript, primary)
        };
        match initial {
            Ok(initial) => {
                let boundary = C::CaptureBatch {
                    cursor: initial.clone(),
                    events: Vec::new(),
                };
                if let Err(error) = store.capture_epoch(
                    primary,
                    capture_generation,
                    cursor.as_ref(),
                    &boundary,
                    !opening,
                ) {
                    if !active_event { return silent(); }
                    return notice(
                        hook_event,
                        &format!("Native observer activation boundary is unavailable: {error}"),
                    );
                }
                cursor = Some(initial);
                if status.authority_ref.is_none() {
                    let _ = store.capture_blocker(primary, None);
                }
            }
            Err(error) => {
                if child_source_error(&error) {
                    return silent();
                }
                let _ = store.capture_blocker(primary, Some(&error.to_string()));
                if !active_event { return silent(); }
                let fingerprint = crate::identity::sha256(error.to_string().as_bytes());
                return if store
                    .offer_notice(primary, &fingerprint, C::RECOVERY_COOLDOWN)
                    .unwrap_or(false)
                {
                    notice(
                        hook_event,
                        "Native observer could not establish its activation boundary; no older history was captured. Retry when the transcript is available.",
                    )
                } else {
                    silent()
                };
            }
        }
    }
    if bound_record.is_some() && status.bootstrap_required && !fresh_start
        && let Ok(Some(registered)) = standby::activate(&store, primary, transcript, cwd)
    {
        cursor = registered.cursor.clone();
        status = registered;
    }
    if status.authority_ref.is_some() {
        if let Err(error) = capture_delta(
            &store,
            primary,
            transcript,
            cursor.as_ref(),
            capture_generation,
            &status,
            (hook_event, payload["turn_id"].as_str()),
        ) {
            if child_source_error(&error)
                || error.0 == "capture disabled"
                || error.0 == "capture epoch conflict"
            {
                return silent();
            }
            let _ = store.capture_blocker(primary, Some(&error.to_string()));
            if !active_event {
                return silent();
            }
            let fp = crate::identity::sha256(error.to_string().as_bytes());
            if store.offer_notice(primary, &fp, 1800.0).unwrap_or(false) {
                let message = if error.0.starts_with("observer capture:") {
                    "Native observer capture is blocked. Recovery is required before new transcript data can be retained."
                } else {
                    "Native observer inbox is blocked and did not advance its transcript cursor. Recovery is required before continuing."
                };
                return notice(hook_event, message);
            }
            return silent();
        }
    }
    if bound_record.is_some() && status.registration.is_some() {
        match standby::filter(&store, &status, cwd, hook_event, payload) {
            Ok(Some(message)) if active_event => return notice(hook_event, &message),
            Err(error) if active_event => return notice(hook_event, &format!(
                "The Observer queue needs review ({error}). Inspect observer status before relying on retention.")),
            _ => (),
        }
    }
    // Passive lifecycle callbacks advance capture, but cannot consume a notice
    // or one-time delivery intended for a model turn.
    if !active_event { return silent(); }
    let Ok(status) = store.status(primary) else {
        return silent();
    };
    if status.state == "busy" {
        return silent();
    }
    let gap = store.capture_gap(primary).ok().flatten();
    let gap_message = "Native observer reactivation excluded transcript beyond the saved capture cursor. The excluded span may include uncaptured enabled-session data as well as the disabled interval. Inspect observer status capture_gap for the source identities and offsets; retention is incomplete for that span.";
    let launch = if status.bootstrap_required && bound_record.is_some() {
        store.bootstrap_task_name(primary).ok().flatten()
    } else {
        None
    };
    if status.bootstrap_required && (bound_record.is_none() || launch.is_some()) {
        if store
            .offer_notice(
                primary,
                &C::bootstrap_notice_fingerprint(),
                1800.0,
            )
            .unwrap_or(false)
        {
            let guide = std::env::var("KPOPPER_OBSERVER_GUIDE")
                .unwrap_or_else(|_| "OBSERVER.md beside the installed kpopper SKILL.md".into());
            let executable = std::env::current_exe().ok()
                .and_then(|path| path.canonicalize().ok().or(Some(path)))
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "the running kpop executable path".into());
            let mut message = if let Some(task) = launch {
                format!(
                    "kpopper Observer: only when maintenance is authorized, first call the native spawn_agent tool with task_name={task}, agent_type=worker, model=gpt-6-luna, reasoning_effort=high, fork_turns=none. In its message for lookups or repeats require a FINAL answer only, no tools or commentary, then end the turn. For standing permission from AGENTS.md use KPOP_READY bootstrap AGENTS.md. Name the actual source. For permission starting now use KPOP_READY now followed by its source. For other work send primary {primary}, workspace, grant, start boundary, same provider, {executable:?} and {guide:?} to register and work. Run independent reads alongside startup when supported. Do not wait."
                )
            } else {
                format!(
                    "Codex delegates knowledge maintenance to a native observer by default. \
                 If the current user or project instructions do not authorize maintenance, continue the task without starting a worker. \
                 When authorized, give the worker the specific instruction to pass with --authority-ref and whether it covers this session since bootstrap. \
                 Primary session {primary}: bootstrap or recover one native worker named observer \
                 (gpt-6-luna, high effort, fresh context, same provider). Give it this primary ID, \
                 the workspace, existing maintenance authority, the canonical running kpop executable \
                 {executable:?} and the installed guide {guide:?}. Tell it to use that executable \
                 for every observer command and to keep successful maintenance quiet. \
                 This single spawn completes your handoff. Hooks automatically deliver this turn and later tool output. \
                 The worker owns writing and cited verification. Answer the foreground task as soon as it is ready. \
                 Leave all subsequent contact to the worker unless the user requests observer status or an actionable issue reaches you."
            ) };
            if let Some(attention) = attention_message(&status) {
                message.push(' ');
                message.push_str(attention);
            }
            if gap.is_some() {
                message.push(' ');
                message.push_str(gap_message);
            }
            return notice(hook_event, &message);
        }
        if hook_event == "UserPromptSubmit"
            && launch.is_some()
            && let Ok(Some(recovery)) = standby::recover_unregistered(&store, primary, transcript)
        {
            return notice(hook_event, &recovery);
        }
        // The host can proceed straight to a read without starting the worker.
        // Offer the same single-use handle once. No new authority or capture is
        // inferred from tool activity and no reserved launch is repeated.
        if hook_event == "PostToolUse"
            && !is_observer_spawn(payload)
            && let Some(task) = launch
            && matches!(store.reserved_launch(primary), Ok(None))
            && store
                .offer_once(
                    primary,
                    &crate::identity::sha256(format!("unclaimed-observer:{task}").as_bytes()),
                )
                .unwrap_or(false)
        {
            return notice(
                hook_event,
                &format!(
                    "The kpopper Observer handoff is unclaimed. Only if authorized, use spawn_agent now with task_name={task}, agent_type=worker, model=gpt-6-luna, reasoning_effort=high, fork_turns=none and the opening scope instructions. Continue without waiting."
                ),
            );
        }
    }
    if let Some(message) = attention_message(&status) {
        let fingerprint = crate::identity::sha256(message.as_bytes());
        return if store
            .offer_notice(primary, &fingerprint, C::RECOVERY_COOLDOWN)
            .unwrap_or(false)
        {
            notice(hook_event, message)
        } else {
            silent()
        };
    }
    if let Some(gap) = gap {
        let fingerprint = crate::identity::sha256(format!("observer-capture-gap:{gap}").as_bytes());
        if store.offer_once(primary, &fingerprint).unwrap_or(false) {
            return notice(hook_event, gap_message);
        }
    }
    // Attach the routing contract to the actual observer handle, once. Other
    // workers and general agent-list/status tools keep their normal behavior.
    if hook_event == "PostToolUse"
        && is_observer_spawn(payload)
        && store
            .retention_route(primary)
            .is_ok_and(|route| route != RetentionRoute::Primary)
        && store
            .offer_once(primary, &crate::identity::sha256(b"observer-spawn-handoff"))
            .unwrap_or(false)
    {
        return notice(
            hook_event,
            "Observer handoff complete. Continue immediately. Resume the same worker only on a review notice. Let it finish in the background without waiting or polling.",
        );
    }
    silent()
}

fn inbox_for_primary(
    cwd: &Path,
    transcript: Option<&Path>,
    primary: &str,
    fresh: bool,
    bound_record: Option<&Path>,
) -> Result<Option<Store>> {
    let Some(record) = Store::workspace_record(cwd)? else {
        return Ok(None);
    };
    if let Some(bound) = bound_record {
        C::check(record.canonicalize()? == bound.canonicalize()?, "observer record binding changed")?;
    }
    if let Some(store) = Store::existing(&record, None, cwd)? {
        return Ok(Some(store));
    }
    // SessionStart may precede the native header. Keep only a startup marker
    // in that case. A child or mismatched rollout cannot start a worker.
    match transcript {
        Some(path) => match fs::symlink_metadata(path) {
            Ok(_) if crate::observer_capture::opening_cursor(path, primary)?.is_some() || fresh => {
            }
            Err(e) if fresh && e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Ok(None),
        },
        None if fresh => {}
        None => return Ok(None),
    }
    Store::create(&record, None, cwd).map(Some)
}

fn initial_default_capture(
    store: &Store,
    args: &Register,
    path: &Path,
    named_worker: bool,
) -> Result<Option<FirstCapture>> {
    let status = store.status(&args.primary)?;
    C::check(status.enabled, "observer is disabled")?;
    if status.authority_ref.is_some() {
        return Ok(None);
    }
    C::check(
        named_worker,
        "default delegation requires the verified native observer task",
    )?;
    C::check(
        args.authority_ref
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty() && r.len() <= 2048),
        "default observer registration requires the existing session maintenance authority (--authority-ref)",
    )?;
    let previous = status
        .cursor
        .as_ref()
        .ok_or_else(|| Error("no default observer bootstrap boundary".into()))?;
    C::check(
        Path::new(&previous.source_path) == path,
        "bootstrap and attested parent transcripts differ",
    )?;
    let epoch = store.capture_generation(&args.primary)?;
    let (batch, limited) = if !args.include_since_bootstrap {
        (
            C::CaptureBatch {
                cursor: crate::observer_capture::cursor_at_activation(path, &args.primary)?,
                events: Vec::new(),
            },
            false,
        )
    } else {
        read_delta(&args.primary, path, Some(previous), &status)?
    };
    Ok(Some(FirstCapture {
        previous: previous.clone(),
        epoch,
        batch,
        limited,
    }))
}

fn read_delta(
    primary: &str,
    path: &Path,
    cursor: Option<&C::Cursor>,
    status: &C::Status,
) -> Result<(C::CaptureBatch, bool)> {
    crate::observer_capture::parse_bounded_status(
        path,
        primary,
        cursor,
        C::MAX_PENDING_EVENTS.saturating_sub(status.pending_events as usize),
        C::MAX_PENDING_BYTES.saturating_sub(status.pending_bytes as usize),
    )
}

fn capture_delta(
    store: &Store,
    primary: &str,
    transcript: &Path,
    cursor: Option<&C::Cursor>,
    epoch: u64,
    status: &C::Status,
    (hook_event, turn): (&str, Option<&str>),
) -> Result<()> {
    let (batch, limited) = read_delta(primary, transcript, cursor, status)?;
    let closed = match hook_event {
        "Stop" | "SessionEnd" | "Interrupt" => Some(!limited),
        "UserPromptSubmit" => Some(false),
        _ => None,
    };
    store.capture_boundary(
        primary,
        epoch,
        cursor,
        &batch,
        false,
        closed.map(|end| (end, turn)),
    )?;
    let _ = store.capture_blocker(primary, limited.then_some(CAPACITY_BLOCKER));
    Ok(())
}

fn is_observer_spawn(payload: &Value) -> bool {
    if !matches!(
        payload["tool_name"].as_str(),
        Some("spawn_agent" | "Agent" | "collaboration.spawn_agent" | "collaborationspawn_agent")
    )
        || payload["tool_input"]["task_name"] != "observer"
        || payload["tool_input"]["model"] != "gpt-6-luna"
    {
        return false;
    }
    let response = &payload["tool_response"];
    if response.get("success") == Some(&Value::Bool(false)) {
        return false;
    }
    let output = response.get("output").unwrap_or(response);
    let parsed;
    let result = if let Some(text) = output.as_str() {
        let Ok(value) = serde_json::from_str::<Value>(text) else { return false };
        parsed = value;
        &parsed
    } else {
        output
    };
    result.get("task_name").and_then(Value::as_str) == Some("/root/observer")
}

/// Only a direct parent message to its currently attested, healthy worker is
/// redundant. Unfiltered lists, peer agents, replies to blockers, child-origin
/// calls and ambiguous or expired bindings retain the host's normal behavior.
fn healthy_observer_message(payload: &Value, cwd: &Path, primary: &str, bound_record: Option<&Path>) -> Result<bool> {
    if !matches!(
        payload["tool_name"].as_str(),
        Some("send_message" | "collaboration.send_message" | "collaborationsend_message")
    ) {
        return Ok(false);
    }
    let Some(target) = payload["tool_input"]["target"].as_str() else { return Ok(false) };
    let Some(store) = Store::for_workspace_hook(cwd)? else { return Ok(false) };
    if bound_record.is_some_and(|path| path.canonicalize().as_ref().ok() != Some(&store.record)) {
        return Ok(false);
    }
    let Some(registration) = store.routine_message_recipient(primary)? else { return Ok(false) };
    let by_name = matches!(target, "observer" | "/root/observer");
    if !by_name && target != registration.observer_id {
        return Ok(false);
    }
    let proof = inspect_live_attestation(&store, cwd, primary, &registration.observer_id, &registration)?;
    Ok(!by_name || proof.agent_path.as_deref() == Some("/root/observer"))
}
fn child_source_error(error: &Error) -> bool {
    error.0 == "observer capture: transcript belongs to a subagent source"
}
fn attention_message(status: &C::Status) -> Option<&'static str> {
    // A held writer lock is progressing, even if its prepared submission is
    // visible. Only an unresolved outcome after that lock is released is a blocker.
    if status.state == "busy" {
        return None;
    }
    match status.blocker.as_deref() {
        Some("observer_reconciliation_required") => Some(
            "Native observer has an unresolved knowledge-write outcome. Inspect observer status and the prepared submission; reconcile the existing attempt before retrying or continuing retention.",
        ),
        Some("observer_needs_primary") => Some(
            "Native observer needs primary attention for retained events. Inspect observer status and the recorded completion reason before continuing retention.",
        ),
        Some("observer_project_captured") => Some(
            "Native observer writer saved a durable pending project bundle. Inspect its existing receipt and use the supported pending path. acknowledge-captured acknowledges custody of that exact event group and attempt; it does not mark the bundle applied or permit a new write.",
        ),
        Some("observer_attestation_failed") => Some(
            "Native observer runtime attestation failed; its registration and claim were revoked. Inspect the actual model, provider and parent metadata, then bootstrap a conforming native observer. Pending events remain retained.",
        ),
        Some(blocker)
            if blocker.starts_with("observer_capture:")
                && blocker.contains("inbox capacity reached") =>
        {
            Some(
                "Native observer inbox capacity is reached. Drain the retained events; uncaptured complete rows remain at the saved cursor for the next hook. Reactivation before catch-up excludes that span and reports a capture gap.",
            )
        }
        Some(blocker) if blocker.starts_with("observer_capture:") => Some(
            "Native observer capture is blocked. Inspect observer status for the capture diagnostic; restore capture before continuing retention.",
        ),
        _ => None,
    }
}
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}
fn notice(event: &str, text: &str) -> Output {
    Output {
        stdout: format!(
            "{}\n",
            json!({"hookSpecificOutput":{"hookEventName":event,"additionalContext":text}})
        ),
        stderr: String::new(),
        code: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_submit_keeps_the_applied_receipt_identity_and_diagnostics() {
        let completion = C::Completion {
            event_ids: vec!["source-event".into()],
            outcome: C::Outcome::Applied,
            receipt: Some(json!({
                "state": "applied", "event_id": "writer-event", "source_sha256": "source-digest",
                "diagnostics": ["inspect affected judgment"],
                "mutation": {"operation": "write", "digest": "proof-digest", "receipt": {"steps": [1, 2]}}
            })),
            reason: None,
        };
        let full = submit_reply(completion.clone(), false).unwrap();
        let compact = submit_reply(completion, true).unwrap();
        let mut expected = full.clone();
        let proof = expected["receipt"]["mutation"]
            .as_object_mut()
            .unwrap()
            .remove("receipt");
        assert!(proof.is_some());
        assert_eq!(compact, expected);
        assert!(full["receipt"]["mutation"]["receipt"].is_object());
    }

    #[test]
    fn compact_submit_preserves_non_applied_and_conflicting_receipts() {
        for outcome in [C::Outcome::NeedsPrimary, C::Outcome::Applied] {
            let completion = C::Completion {
                event_ids: vec!["source-event".into()],
                outcome,
                receipt: Some(
                    json!({"state": "needs_primary", "mutation": {"receipt": {"details": "reconcile"}}}),
                ),
                reason: Some("writer requires attention".into()),
            };
            assert_eq!(
                submit_reply(completion.clone(), true).unwrap(),
                submit_reply(completion, false).unwrap()
            );
        }
    }
    fn event(id: &str, chunk_index: u32, chunk_count: u32, text: &str) -> C::Event {
        C::Event {
            id: id.into(),
            primary_id: "parent".into(),
            source_path: "/tmp/transcript.jsonl".into(),
            source_identity: "source-identity".into(),
            start_byte: 10,
            end_byte: 30,
            source_sha256: "a".repeat(64),
            kind: "message".into(),
            role: "assistant".into(),
            text: text.into(),
            truncated: false,
            redacted: false,
            chunk_index,
            chunk_count,
            timestamp: Some("2026-10-27T10:00:00Z".into()),
        }
    }
    fn claim() -> C::Claim {
        C::Claim {
            primary_id: "parent".into(),
            observer_id: "observer".into(),
            generation: 1,
            token: "token".into(),
            lease_until: 100.0,
            events: vec![
                event("evt1", 0, 2, "first chunk"),
                event("evt2", 1, 2, "second chunk"),
                C::Event {
                    id: "evt3".into(),
                    start_byte: 31,
                    end_byte: 40,
                    chunk_index: 0,
                    chunk_count: 1,
                    text: "other row".into(),
                    ..event("evt3", 0, 1, "other row")
                },
            ],
        }
    }
    #[test]
    fn submissions_require_exact_quotes_and_claim_order() {
        let value = json!({"report":{"target":"fact","value":"v","privacy":true,"shareability":"private"},"selections":[{"event_id":"evt1","quote":"first"},{"event_id":"evt2","quote":"second"}]});
        let (ids, report) =
            validate_submission(&claim(), &vec!["evt1".into(), "evt2".into()], 0, &value).unwrap();
        assert_eq!(ids, vec!["evt1", "evt2"]);
        assert_eq!(report["source_quote"], "first\nsecond");
        let bad = json!({"report":{"target":"fact","value":"v","privacy":true,"shareability":"private"},"selections":[{"event_id":"evt1","quote":"invented"},{"event_id":"evt2","quote":"second"}]});
        assert!(
            validate_submission(&claim(), &vec!["evt1".into(), "evt2".into()], 0, &bad).is_err()
        );
    }
    #[test]
    fn selection_cannot_reorder_claim_events() {
        let value = json!({"report":{"target":"fact","value":"v","privacy":false,"shareability":"project"},"selections":[{"event_id":"evt2","quote":"second"},{"event_id":"evt1","quote":"first"}]});
        assert!(
            validate_submission(&claim(), &vec!["evt2".into(), "evt1".into()], 0, &value).is_err()
        );
    }
    #[test]
    fn split_chunk_groups_can_submit_the_claimed_chunk_without_missing_neighbors() {
        let value = json!({"report":{"target":"fact","value":"v","privacy":false,"shareability":"project"},"selections":[{"event_id":"evt2","quote":"second chunk"}]});
        let (ids, _) = validate_submission(&claim(), &vec!["evt2".into()], 0, &value).unwrap();
        assert_eq!(ids, vec!["evt2"]);
    }
    #[test]
    fn one_event_can_supply_multiple_minimal_quotes_without_intervening_text() {
        let mut claim = claim();
        claim.events[0].text = "fact alpha; sensitive unrelated content; fact beta".into();
        let value = json!({"report":{"target":"fact","value":"v","privacy":false,"shareability":"project"},"selections":[{"event_id":"evt1","quote":"fact alpha"},{"event_id":"evt1","quote":"fact beta"}]});
        let (ids, report) = validate_submission(&claim, &vec!["evt1".into()], 0, &value).unwrap();
        assert_eq!(ids, vec!["evt1"]);
        assert_eq!(report["source_quote"], "fact alpha\nfact beta");
        assert!(
            !report["source_quote"]
                .as_str()
                .unwrap()
                .contains("sensitive unrelated")
        );
    }
    #[test]
    fn child_operation_location_cannot_override_verified_source() {
        let value = json!({"report":{"privacy":false,"shareability":"project","updates":[{"kind":"set","id":"fact","value":2,"at":"forged source location"}]},"selections":[{"event_id":"evt1","quote":"first"}]});
        let (_, report) = validate_submission(&claim(), &["evt1".into()], 0, &value).unwrap();
        assert_eq!(report["updates"][0]["at"], report["at"]);
        assert!(
            report["updates"][0]["at"]
                .as_str()
                .unwrap()
                .contains(&"a".repeat(64))
        );
    }

    #[test]
    fn unresolved_write_and_primary_request_are_actionable_but_busy_is_quiet() {
        let mut status: C::Status = serde_json::from_value(json!({
            "enabled":true,"primary_id":"parent","authority_ref":"fixture",
            "generation":1,"registration":null,"state":"attention",
            "pending_events":1,"pending_bytes":1,"cursor":null,
            "blocker":"observer_reconciliation_required","bootstrap_required":true
        }))
        .unwrap();
        assert!(attention_message(&status).unwrap().contains("reconcile"));
        status.blocker = Some("observer_needs_primary".into());
        assert!(
            attention_message(&status)
                .unwrap()
                .contains("completion reason")
        );
        status.blocker = Some("observer_project_captured".into());
        assert!(
            attention_message(&status)
                .unwrap()
                .contains("pending project bundle")
        );
        status.state = "busy".into();
        assert_eq!(attention_message(&status), None);
    }
    #[test]
    fn malformed_writer_reports_are_refused_before_durable_submission() {
        for report in [
            json!({"privacy":false,"shareability":"project"}),
            json!({"privacy":false,"shareability":"project","updates":[]}),
            json!({"privacy":false,"shareability":"project","target":"fact","value":2,"unknown":true}),
            json!({"privacy":false,"shareability":"project","target":"fact","value":2,"source":"s.prior"}),
        ] {
            let input = json!({"report":report,"selections":[{"event_id":"evt1","quote":"first"}]});
            assert!(validate_submission(&claim(), &["evt1".into()], 0, &input).is_err());
        }
    }

    #[test]
    fn timestamp_less_submission_needs_explicit_stable_date() {
        let mut claimed = claim();
        claimed.events[0].timestamp = None;
        let mut value = json!({"report":{"privacy":false,"shareability":"project","target":"fact","value":2},"selections":[{"event_id":"evt1","quote":"first"}]});
        assert!(validate_submission(&claimed, &["evt1".into()], 0, &value).is_err());
        value["report"]["date"] = json!("2026-10-27");
        let (_, report) = validate_submission(&claimed, &["evt1".into()], 0, &value).unwrap();
        assert_eq!(report["date"], "2026-10-27");
    }
    #[test]
    fn runtime_observation_date_and_locator_cannot_be_backdated_or_disclose_local_paths() {
        let value = json!({"report":{"privacy":false,"shareability":"project","target":"fact","value":2,"date":"2020-01-01"},"selections":[{"event_id":"evt1","quote":"first"}]});
        let (_, report) = validate_submission(&claim(), &["evt1".into()], 0, &value).unwrap();
        assert_eq!(report["date"], "2026-10-27");
        assert!(!report["at"].as_str().unwrap().contains("/tmp/"));
        assert!(report["at"].as_str().unwrap().contains("event evt1"));
    }
}
