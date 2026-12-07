//! Durable workspace-local followups, independent of the canonical task store.
use crate::{
    Error, Result, followup_triggers as triggers, history_contract as H, identity::sha256,
    ordinary_reader::Reader, require, source_capture::ReadMode, value::TypedValue as V,
};
use chrono::{DateTime, Duration, SubsecRound, TimeZone, Utc};
use fs2::FileExt;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Component, Path, PathBuf},
    process::Command,
};
use tempfile::NamedTempFile;
use uuid::Uuid;

pub const MAX_BYTES: usize = 8 * 1024 * 1024;
const OBSERVATION_BYTES: usize = 64 * 1024;
const MAINTENANCE_HOT_ATTEMPTS: usize = 32;
const MAINTENANCE_REFERENCE_BYTES: usize = 512;
const MAX_CONSECUTIVE_MAINTENANCE_FAILURES: usize = 3;

#[derive(Clone, Debug)]
struct Location {
    key: String,
    workspace: PathBuf,
    record: PathBuf,
}

#[derive(Clone, Debug, Default)]
struct Graph {
    values: Map<String, Value>,
    core: BTreeSet<String>,
    maintenance: Vec<Value>,
    nodes: BTreeMap<String, crate::maintenance_assessment::Node>,
    record_identity: String,
}

/// One immutable continuity capture shared by a reader's presentation passes.
pub(crate) struct ReadContinuity {
    nodes: BTreeMap<String, crate::maintenance_assessment::Node>,
    obligations: Vec<Value>,
    captured_identity: String,
    live_identity: String,
    assessed_at: String,
}
impl ReadContinuity {
    pub(crate) fn for_subjects(&self, subjects: &[String]) -> Option<Value> {
        if subjects.is_empty() { return None; }
        let mut closure: BTreeSet<String> = subjects.iter().cloned().collect();
        let mut pending = subjects.to_vec();
        let mut complete = true;
        while let Some(subject) = pending.pop() {
            if closure.len() >= 1000 { complete = false; break; }
            if let Some(node) = self.nodes.get(&subject) {
                for dependency in &node.dependencies {
                    if closure.insert(dependency.clone()) { pending.push(dependency.clone()); }
                }
            }
        }
        let rows = self.obligations.iter().filter(|row| row["related"].as_array().is_some_and(|ids|
            ids.iter().filter_map(Value::as_str).any(|id| closure.contains(id)))).cloned().collect::<Vec<_>>();
        if rows.is_empty() && complete { return None; }
        let matches = self.live_identity == self.captured_identity;
        Some(json!({"schema":"kpopper.scoped-read-continuity/v1", "subjects":subjects,"assessed_at":self.assessed_at,
            "captured_record_identity":self.captured_identity,"live_record_identity":self.live_identity,
            "record_identity_match":matches,"declared_closure_complete":complete,
            "scope_issue":if complete {Value::Null} else {json!("declared_closure_limit")},
            "current_use_adequacy":"unassessed",
            "captured_record_current_health":if !matches {"unknown_record_identity_mismatch"} else if !complete {"unknown_declared_closure"} else {"unassessed"},
            "obligations":rows,"disclosure":"For every answer about these covered subjects, including recorded values, disclose the actual failed check or overdue/due state and known failure. Name last_successful_observation_at as the preserved successful source observation; latest_attempt_at/failure_at are reported inspection times and may be unknown; latest_attempt_recorded_at/failure_recorded_at are local receipt times, not source observation or inspection proof. next_check_due_at is cadence due, while evidence_expires_at is the independent evidence age limit. Never date a failed check from observed_at or call cadence due the evidence expiry. Preserve historical recorded values. Live continuity does not refresh or bless the captured record; current adequacy, source truth and authority remain separate."}))
    }
}

/// Advisory decision data; never a declaration, consent or an invalidity verdict.
pub(crate) struct ReadDiscovery {
    declared: BTreeSet<String>,
    nodes: BTreeMap<String, crate::maintenance_assessment::Node>,
    captured_identity: String,
    input: PathBuf,
}
impl ReadDiscovery {
    pub(crate) fn for_subjects(&self, subjects: &[String]) -> Option<Value> {
        let mut uncovered = Vec::new();
        for subject in subjects {
            let mut closure = BTreeSet::from([subject.clone()]);
            let mut pending = vec![subject.clone()];
            let mut complete = true;
            while let Some(id) = pending.pop() {
                if closure.len() >= 1000 {complete = false; break;}
                if let Some(node) = self.nodes.get(&id) {
                    if node.dependency_error.is_some() {complete = false; break;}
                    for dependency in &node.dependencies {
                        if closure.insert(dependency.clone()) {pending.push(dependency.clone());}
                    }
                }
            }
            // Unknown coverage and retired policies must not become a new offer.
            if complete && closure.is_disjoint(&self.declared) {uncovered.push(subject.clone());}
        }
        if uncovered.is_empty() {return None;}
        Some(json!({"schema":"kpopper.scoped-maintenance-discovery/v1",
            "state":"advisory_gap_decision","subjects":uncovered,"captured_record_identity":self.captured_identity,
            "record_input":self.input,"record_refs":uncovered.iter().map(|id|format!("node:{id}#")).collect::<Vec<_>>(),
            "provenance":"actual delivered record_refs; inspect authored source fields there, no source provenance is invented",
            "kind":"unestablished","applicability":"agent_task_assessment_required",
            "policy_coverage":"no_applicable_local_native_declared_or_retired_policy_in_captured_subject_scope",
            "unresolved":["matching_subject_and_input_scope","kind","cadence","timezone_and_date_semantics","use_policy","evidence_requirement","recurring_authority"],
            "response_obligation":{"decision":"resolve_applicability_before_finishing",
                "ongoing_scope":"requested_ongoing_check_or_concrete_continuing_commitment",
                "when":"The user requests ongoing checking or a concrete continuing commitment has an uncovered time/source dependency. Retention, recommendations and possible-booking confirmations alone do not qualify.",
                "assessment_scope":"Use actual task evidence already authorized. This advisory grants no mapping, investigation, artifacts or extra writes. Preserve the user's request and existing knowledge-maintenance authority; unresolved maintenance choices do not block the task.",
                "then":crate::onboarding::MAINTENANCE_PROMOTION_POLICY.trim(),
                "matching_kind":{"pending_clock":"clock-only time reevaluation using native time; do not invent a source or source fetch, and do not substitute a source-check offer",
                    "changing_named_source":"actual named-source inspection for the input used; a time-only reminder is not a substitute"},
                "otherwise":"Keep stable/historical knowledge, closed work, genuine one-off tasks, unrelated subjects and saved suppression quiet. Do not infer a need, volatility, policy or authority merely from entry names or source prose."},
            "declaration":"none","consent":"none","execution":"none","record_invalidity":"not_established",
            "boundary":"This is advisory decision data beside an actual read, not executable policy, source truth, permission or a claim that the recorded fact is invalid. Propose only; do not add, schedule or activate without actual user authorization."}))
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct HookStamp {
    ledger: String,
    tasks: BTreeMap<String, Option<String>>,
    checked_at: i64,
    wake: Option<i64>,
    inputs: Option<crate::source_capture::HookInputs>,
}

impl HookStamp {
    fn tasks(data: &Value) -> Result<BTreeMap<String, Option<String>>> {
        data["items"]
            .as_object()
            .into_iter()
            .flat_map(|items| items.values())
            .filter_map(|item| item["task"].as_str())
            .map(|task| Ok((task.to_owned(), fingerprint(task)?)))
            .collect()
    }
    fn new(data: &Value, now: DateTime<Utc>) -> Result<Self> {
        let mut stamp = Self {
            ledger: digest(data)?,
            tasks: Self::tasks(data)?,
            checked_at: now.timestamp_micros(),
            wake: None,
            inputs: None,
        };
        for item in data["items"]
            .as_object()
            .into_iter()
            .flat_map(|items| items.values())
        {
            stamp.observe_deadline(&item["claim"]["expires_at"], now)?;
            stamp.observe_deadline(&item["lease"]["expires_at"], now)?;
        }
        Ok(stamp)
    }
    fn observe_deadline(&mut self, value: &Value, now: DateTime<Utc>) -> Result<()> {
        if let Some(v) = value.as_str() {
            let due = triggers::parse_time(v, "UTC")?;
            if due > now {
                let micros = due.timestamp_micros();
                self.wake = Some(self.wake.map_or(micros, |old| old.min(micros)));
            }
        }
        Ok(())
    }
    pub(crate) fn current(&self, store: &Store, data: &Value) -> Result<bool> {
        let now = store.now().timestamp_micros();
        Ok(now >= self.checked_at
            && self.wake.is_none_or(|due| now < due)
            && self.ledger == digest(data)?
            && self.tasks == Self::tasks(data)?
            && self
                .inputs
                .as_ref()
                .is_some_and(|i| i.current(store.record(), store.workspace())))
    }
}

pub struct Store {
    location: Location,
    pub root: PathBuf,
    pub path: PathBuf,
    registered: bool,
    now: Box<dyn Fn() -> DateTime<Utc> + Send + Sync>,
}

fn error(message: impl Into<String>) -> Error {
    Error(message.into())
}

fn maintenance_retry_at(now: DateTime<Utc>, timezone: &str, check_time: &str) -> Option<String> {
    let timezone = timezone.parse::<chrono_tz::Tz>().ok()?;
    let check_time = chrono::NaiveTime::parse_from_str(check_time, "%H:%M").ok()?;
    let local_date = now.with_timezone(&timezone).date_naive();
    for days in 1..=3 {
        let date = local_date.checked_add_signed(Duration::days(days))?;
        let retry = maintenance_local_instant(&timezone, date.and_time(check_time))?;
        if retry > now {
            return Some(triggers::stamp(retry));
        }
    }
    None
}

fn maintenance_local_instant(
    timezone: &chrono_tz::Tz,
    local: chrono::NaiveDateTime,
) -> Option<DateTime<Utc>> {
    let mut candidate = local;
    for _ in 0..=86_400 {
        match timezone.from_local_datetime(&candidate) {
            chrono::LocalResult::Single(instant) => return Some(instant.with_timezone(&Utc)),
            chrono::LocalResult::Ambiguous(first, second) => {
                return Some(first.min(second).with_timezone(&Utc));
            }
            chrono::LocalResult::None => {
                candidate = candidate.checked_add_signed(Duration::seconds(1))?;
            }
        }
    }
    None
}

pub(crate) fn state_home() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(path);
        require(path.is_absolute(), "XDG_STATE_HOME must be absolute")?;
        return Ok(path);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".local/state"))
        .ok_or_else(|| error("home_directory_unavailable"))
}

pub(crate) fn typed_json(value: &V) -> Result<Value> {
    Ok(match value {
        V::Null => Value::Null,
        V::Bool(value) => json!(value),
        V::Integer(value) => Value::Number(value.as_str().parse()?),
        V::Float(value) => Value::Number(crate::identity::python_float(value.get()).parse()?),
        V::Text(value) => json!(value),
        V::Date(value) => json!(value.as_str()),
        V::DateTime(value) => json!(triggers::stamp(triggers::parse_time(
            value.as_str(),
            "UTC"
        )?)),
        V::List(values) => Value::Array(values.iter().map(typed_json).collect::<Result<_>>()?),
        V::Map(values) => Value::Object(
            values
                .iter()
                .map(|(key, value)| Ok((key.clone(), typed_json(value)?)))
                .collect::<Result<_>>()?,
        ),
    })
}

fn read_value(path: &Path) -> Result<Value> {
    let metadata = path
        .symlink_metadata()
        .map_err(|e| error(format!("Unreadable YAML at {}: {e}", path.display())))?;
    require(
        metadata.is_file(),
        &format!("Unreadable YAML at {}", path.display()),
    )?;
    require(
        metadata.len() <= MAX_BYTES as u64,
        &format!("File is too large: {}", path.display()),
    )?;
    let raw = fs::read(path)?;
    parse_input(&raw).map_err(|e| error(format!("Unreadable YAML at {}: {e}", path.display())))
}

pub fn parse_input(raw: &[u8]) -> Result<Value> {
    require(raw.len() <= MAX_BYTES, "byte_limit")?;
    let first = raw.iter().copied().find(|byte| !byte.is_ascii_whitespace());
    if matches!(first, Some(b'{' | b'[')) {
        let value = crate::json_ingress::parse_slice_bounded(
            raw,
            crate::json_ingress::DuplicateKeys::Reject,
            128,
        )
        .map_err(|e| error(format!("invalid_json: {e}")))?;
        return canonical(&value);
    }
    typed_json(&crate::history_yaml::decode_document(raw)?)
}

fn canonical(value: &Value) -> Result<Value> {
    fn visit(value: &Value, depth: usize, count: &mut usize) -> Result<Value> {
        *count += 1;
        require(
            depth <= 100 && *count <= 100_000,
            "value exceeds normalization bounds",
        )?;
        Ok(match value {
            Value::Number(number) => {
                let spelling = number.to_string();
                let normalized = if spelling.contains(['.', 'e', 'E']) {
                    let float = spelling
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .ok_or_else(|| error("nonfinite numbers are not supported"))?;
                    crate::identity::python_float(float)
                } else {
                    require(
                        spelling.trim_start_matches('-').len() <= 4300,
                        "integer exceeds 4300 digits",
                    )?;
                    spelling
                        .parse::<num_bigint::BigInt>()
                        .map_err(|_| error("invalid integer"))?
                        .to_string()
                };
                Value::Number(normalized.parse()?)
            }
            Value::Array(values) => Value::Array(
                values
                    .iter()
                    .map(|v| visit(v, depth + 1, count))
                    .collect::<Result<_>>()?,
            ),
            Value::Object(values) => Value::Object(
                values
                    .iter()
                    .map(|(key, v)| Ok((key.clone(), visit(v, depth + 1, count)?)))
                    .collect::<Result<_>>()?,
            ),
            value => value.clone(),
        })
    }
    visit(value, 0, &mut 0)
}

pub fn digest(value: &Value) -> Result<String> {
    Ok(sha256(&serde_json::to_vec(&canonical(value)?)?))
}

pub(crate) fn text(value: Option<&Value>, field: &str) -> Result<String> {
    let value = value
        .and_then(Value::as_str)
        .filter(|value| value.chars().count() <= 12_000)
        .map(|value| {
            value.trim_matches(|character: char| {
                character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
            })
        })
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            error(format!(
                "{field} must be nonempty text (at most 12000 characters)"
            ))
        })?;
    Ok(value.to_owned())
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

fn git(path: &Path, argument: &str) -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["-C", path.to_str()?, "rev-parse", argument])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let found = PathBuf::from(String::from_utf8(output.stdout).ok()?.trim());
    let found = if found.is_absolute() {
        found
    } else {
        path.join(found)
    };
    found.canonicalize().ok()
}

fn local_absolute(value: &str) -> Result<PathBuf> {
    let expanded = value.strip_prefix("~/").map_or_else(
        || PathBuf::from(value),
        |suffix| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join(suffix)
        },
    );
    require(expanded.is_absolute(), "Task files must use absolute paths")?;
    if expanded.exists() {
        return expanded.canonicalize().map_err(Error::from);
    }
    if let Some(parent) = expanded.parent()
        && let Ok(parent) = parent.canonicalize()
    {
        return Ok(parent.join(
            expanded
                .file_name()
                .ok_or_else(|| error("invalid task path"))?,
        ));
    }
    let mut normalized = PathBuf::new();
    for component in expanded.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

pub(crate) fn task_reference(value: &str) -> Result<String> {
    let value = text(Some(&json!(value)), "task reference")?;
    if let Some(authority) = value.strip_prefix("https://") {
        let host = authority.split('/').next().unwrap_or("");
        require(
            !host.is_empty() && !host.contains('@'),
            "External task reference must be an HTTPS URL without credentials",
        )?;
        return Ok(value);
    }
    Ok(local_absolute(&value)?.to_string_lossy().into_owned())
}

fn fingerprint(reference: &str) -> Result<Option<String>> {
    if reference.starts_with("https://") {
        return Ok(None);
    }
    let path = Path::new(reference);
    let metadata = path
        .metadata()
        .map_err(|_| error(format!("Task file is unavailable: {reference}")))?;
    require(
        metadata.is_file() && metadata.len() <= MAX_BYTES as u64,
        &format!("Task file is unavailable: {reference}"),
    )?;
    Ok(Some(sha256(&fs::read(path)?)))
}

fn atomic(path: &Path, raw: &[u8]) -> Result<()> {
    require(
        raw.len() <= MAX_BYTES,
        "Followups ledger is too large; retain a backup before reducing history",
    )?;
    let parent = path
        .parent()
        .ok_or_else(|| error("invalid followups path"))?;
    if parent.exists() {
        require(
            parent.symlink_metadata()?.file_type().is_dir(),
            "followups state directory must not be a symlink",
        )?;
    }
    fs::create_dir_all(parent)?;

    // tempfile 3.27 passes paths directly to MoveFileExW on Windows. Use the
    // canonical extended-length form for both names so long retained-evidence
    // quarantine names can be atomically replaced beyond MAX_PATH.
    #[cfg(windows)]
    let (parent, destination) = {
        let parent = fs::canonicalize(parent)?;
        let file_name = path
            .file_name()
            .ok_or_else(|| error("invalid followups destination"))?;
        let destination = parent.join(file_name);
        (parent, destination)
    };
    #[cfg(not(windows))]
    let (parent, destination) = (parent.to_path_buf(), path.to_path_buf());

    let mut temporary = NamedTempFile::new_in(&parent)?;
    temporary.write_all(raw)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(destination)
        .map_err(|e| Error::from(e.error))?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn atomic_value(path: &Path, value: &Value) -> Result<()> {
    atomic(path, &serialized_value(value)?)
}

fn serialized_value(value: &Value) -> Result<Vec<u8>> {
    // This shared ledger is also read as YAML 1.1. JSON exponent tokens without
    // a decimal point would be read as strings by the Python reader.
    let raw = serde_json::to_string_pretty(&canonical(value)?)?;
    let mut safe = String::with_capacity(raw.len());
    let mut quoted = false;
    let mut escaped = false;
    let bytes = raw.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let ch = raw[at..].chars().next().unwrap();
        if !quoted && (ch == '-' || ch.is_ascii_digit()) {
            let end = at
                + bytes[at..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit() || b"-+.eE".contains(b))
                    .count();
            let token = &raw[at..end];
            if let Some(exp) = token.find(['e', 'E'])
                && !token[..exp].contains('.')
            {
                safe.push_str(&token[..exp]);
                safe.push_str(".0");
                safe.push_str(&token[exp..]);
            } else {
                safe.push_str(token);
            }
            at = end;
            continue;
        }
        safe.push(ch);
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
        } else if ch == '"' {
            quoted = true;
        }
        at += ch.len_utf8();
    }
    let mut raw = safe.into_bytes();
    raw.push(b'\n');
    require(
        raw.len() <= MAX_BYTES,
        "Followups ledger is too large; retain a backup before reducing history",
    )?;
    Ok(raw)
}

pub(crate) fn python_json(value: &Value) -> Result<String> {
    let compact = serde_json::to_string(value)?;
    let mut output = String::with_capacity(compact.len() + compact.len() / 8);
    let mut quoted = false;
    let mut escaped = false;
    for character in compact.chars() {
        output.push(character);
        if quoted {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
        } else if character == '"' {
            quoted = true;
        } else if character == ',' || character == ':' {
            output.push(' ');
        }
    }
    Ok(output)
}

impl Store {
    pub fn open(workspace: &Path) -> Result<Self> {
        Self::with_clock(workspace, Utc::now)
    }

    pub fn at(workspace: &Path, now: DateTime<Utc>) -> Result<Self> {
        Self::with_clock(workspace, move || now)
    }

    pub fn at_in_state(workspace: &Path, state: &Path, now: DateTime<Utc>) -> Result<Self> {
        Self::with_clock_and_state(workspace, state.to_path_buf(), move || now)
    }

    pub fn with_clock(
        workspace: &Path,
        now: impl Fn() -> DateTime<Utc> + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::with_clock_and_state(workspace, state_home()?, now)
    }

    fn with_clock_and_state(
        workspace: &Path,
        state: PathBuf,
        now: impl Fn() -> DateTime<Utc> + Send + Sync + 'static,
    ) -> Result<Self> {
        let requested = workspace.canonicalize()?;
        let located = crate::public_workspace::locate(&requested, ReadMode::Live)?;
        let base = state.join("kpopper/followups");
        let git_root = git(&requested, "--show-toplevel");
        let common = git(&requested, "--git-common-dir");
        let mut candidates = vec![];
        if base.is_dir() {
            for entry in fs::read_dir(&base)? {
                let entry = entry?;
                let path = entry.path().join("location.yaml");
                if !path.is_file() {
                    continue;
                }
                let hint = read_value(&path)?;
                let object = hint.as_object().ok_or_else(|| {
                    error(format!(
                        "Invalid followup location index: {}",
                        path.display()
                    ))
                })?;
                let key = object.get("key").and_then(Value::as_str).unwrap_or("");
                require(
                    key == entry.file_name().to_string_lossy(),
                    &format!("Invalid followup location index: {}", path.display()),
                )?;
                let anchor = if common.as_ref().is_some_and(|path| {
                    object.get("git_common").and_then(Value::as_str)
                        == Some(path.to_string_lossy().as_ref())
                }) {
                    let relative = object
                        .get("relative")
                        .and_then(Value::as_str)
                        .ok_or_else(|| error("invalid followup location index"))?;
                    git_root.as_ref().unwrap().join(relative)
                } else if common.is_none() && object.get("git_common").is_none_or(Value::is_null) {
                    PathBuf::from(
                        object
                            .get("workspace")
                            .and_then(Value::as_str)
                            .ok_or_else(|| error("invalid followup location index"))?,
                    )
                } else {
                    continue;
                };
                if requested == anchor || requested.starts_with(&anchor) {
                    candidates.push((anchor.components().count(), key.to_owned(), anchor));
                }
            }
        }
        candidates.sort_by(|a, b| b.cmp(a));
        if candidates
            .get(1)
            .is_some_and(|other| other.0 == candidates[0].0)
        {
            return Err(error(
                "More than one followup store owns this workspace; reconcile its location indexes",
            ));
        }
        let registered = !candidates.is_empty();
        let (key, workspace) = candidates
            .into_iter()
            .next()
            .map(|(_, key, workspace)| (key, workspace))
            .unwrap_or((located.key, located.workspace));
        let root = base.join(&key);
        Ok(Self {
            location: Location {
                key,
                workspace,
                record: located.record,
            },
            path: root.join("followups.yaml"),
            root,
            registered,
            // The local store clock has the legacy persisted microsecond resolution.
            // External report timestamps retain their separately supplied precision.
            now: Box::new(move || now().trunc_subsecs(6)),
        })
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        (self.now)()
    }

    pub(crate) fn workspace_key(&self) -> &str {
        &self.location.key
    }
    pub(crate) fn workspace(&self) -> &Path {
        &self.location.workspace
    }
    pub(crate) fn record(&self) -> &Path {
        &self.location.record
    }
    pub(crate) fn state_home(&self) -> Result<&Path> {
        self.root
            .ancestors()
            .nth(3)
            .ok_or_else(|| error("invalid followups state path"))
    }

    fn lock(&self) -> Result<File> {
        if self.root.exists() {
            require(
                self.root.symlink_metadata()?.file_type().is_dir(),
                "followups state directory must not be a symlink",
            )?;
        }
        fs::create_dir_all(&self.root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.root, fs::Permissions::from_mode(0o700))?;
        }
        let lock_path = self.root.join("ledger.lock");
        if lock_path.exists() {
            require(
                lock_path.symlink_metadata()?.file_type().is_file(),
                "followups lock must be a regular file",
            )?;
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path)?;
        FileExt::lock_exclusive(&lock)?;
        Ok(lock)
    }

    fn register(&self) -> Result<()> {
        let git_root = git(&self.location.workspace, "--show-toplevel");
        let common = git(&self.location.workspace, "--git-common-dir");
        let relative = git_root
            .as_ref()
            .and_then(|root| self.location.workspace.strip_prefix(root).ok())
            .map(|path| {
                if path.as_os_str().is_empty() {
                    ".".to_owned()
                } else {
                    path.to_string_lossy().into_owned()
                }
            });
        atomic_value(
            &self.root.join("location.yaml"),
            &json!({
                "key":self.location.key,
                "workspace":self.location.workspace,
                "git_common":common,
                "relative":relative,
            }),
        )
    }

    pub fn load(&self, required: bool) -> Result<Option<Value>> {
        self.load_path(required, &self.path)
    }

    fn load_path(&self, required: bool, path: &Path) -> Result<Option<Value>> {
        if !path.exists() {
            if self.registered {
                return Err(error(format!(
                    "Registered followups ledger is unavailable: {}; restore it from backup",
                    self.path.display()
                )));
            }
            if required {
                return Err(error(
                    "Followups are not configured. Run `kpop followups setup`.",
                ));
            }
            return Ok(None);
        }
        let data = read_value(path)?;
        self.validate_ledger(&data)?;
        Ok(Some(data))
    }

    fn validate_ledger(&self, data: &Value) -> Result<()> {
        let object = data.as_object().ok_or_else(|| error("Unknown or mismatched followups ledger; restore it instead of creating a replacement"))?;
        require(
            matches!(object.get("version").and_then(Value::as_u64), Some(1 | 2))
                && object.get("workspace_key") == Some(&json!(self.location.key)),
            "Unknown or mismatched followups ledger; restore it instead of creating a replacement",
        )?;
        for section in ["config", "items", "observations", "daily"] {
            require(
                object.get(section).is_some_and(Value::is_object),
                &format!("Invalid ledger section: {section}"),
            )?;
        }
        let config = object["config"].as_object().unwrap();
        for field in ["record", "workspace", "timezone", "store"] {
            text(config.get(field), field)?;
        }
        config["timezone"]
            .as_str()
            .unwrap()
            .parse::<chrono_tz::Tz>()
            .map_err(|e| error(format!("invalid time or timezone: {e}")))?;
        require(
            object["version"] == 2
                || !object["items"]
                    .as_object()
                    .unwrap()
                    .values()
                    .any(|item| item["spec"].get("maintenance").is_some()),
            "Maintenance declarations require the version 2 followup capability boundary",
        )?;
        require(
            data["version"] == 2
                || (data["daily"].get("maintenance_mode").is_none()
                    && data["daily"].get("adoption").is_none()),
            "Maintenance execution/choice metadata requires the version2 capability boundary",
        )?;
        if let Some(mode) = data["daily"].get("maintenance_mode") {
            require(
                matches!(
                    mode["mode"].as_str(),
                    Some("manual" | "paused" | "daily_fallback" | "native")
                ) && mode["authorization_reference"]
                    .as_str()
                    .is_some_and(|r| !r.trim().is_empty() && r.len() <= 512),
                "Invalid local maintenance execution intent",
            )?;
            triggers::parse_time(mode["selected_at"].as_str().unwrap_or(""), "UTC")?;
        }

        for (key, item) in object["items"].as_object().unwrap() {
            let item = item
                .as_object()
                .ok_or_else(|| error(format!("Invalid followup: {key}")))?;
            require(
                identifier(key)
                    && item.get("id") == Some(&json!(key))
                    && matches!(
                        item.get("state").and_then(Value::as_str),
                        Some("waiting" | "needs_user" | "done" | "cancelled")
                    )
                    && item.get("attempts").is_some_and(Value::is_array),
                &format!("Invalid followup: {key}"),
            )?;
            self.validate_spec(&item["spec"], data, Some(key))?;
            if let Some(refs) = item.get("protected_source_refs") {
                require(
                    refs.as_array().is_some_and(|refs| {
                        refs.iter()
                            .all(|r| r.as_str().is_some_and(|r| !r.is_empty() && r.len() <= 512))
                    }),
                    "Invalid protected maintenance source references",
                )?;
            }
            if let Some(head) = item.get("attempt_archive") {
                let hash = head
                    .as_str()
                    .ok_or_else(|| error("Invalid attempt archive reference"))?;
                require(
                    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                    "Invalid attempt archive reference",
                )?;
                let segment = read_value(
                    &self
                        .root
                        .join("attempt-history")
                        .join(format!("{hash}.json")),
                )?;
                require(
                    digest(&segment)? == hash
                        && segment["schema"] == "kpopper.followup-attempts/v1"
                        && segment["workspace_key"] == self.location.key
                        && segment["id"] == *key,
                    "Retained attempt history is unavailable or corrupt; restore its exact evidence",
                )?;
            }
            for attempt in item["attempts"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|attempt| attempt["type"] == "maintenance_inspection")
            {
                require(
                    matches!(
                        attempt["outcome"].as_str(),
                        Some("observed" | "unavailable")
                    ),
                    "Invalid maintenance attempt outcome",
                )?;
                for field in ["policy_digest", "source_ref", "evidence", "attestation"] {
                    text(attempt.get(field), field)?;
                }
                triggers::parse_time(attempt["receipt_at"].as_str().unwrap_or(""), "UTC")?;
                if let Some(time) = attempt.get("inspected_at").filter(|time| !time.is_null()) {
                    triggers::parse_time(time.as_str().unwrap_or(""), "UTC")?;
                }
                require(
                    attempt["reason"].as_str().is_some_and(|reason| {
                        reason.chars().count() <= 2000
                            && (attempt["outcome"] == "observed" || !reason.is_empty())
                    }),
                    "Invalid maintenance attempt reason",
                )?;
                if attempt["outcome"] == "observed" {
                    require(
                        attempt["observation_digest"].as_str().is_some_and(|hash| {
                            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                        }),
                        "Invalid maintenance observation digest",
                    )?;
                }
            }
            require(
                item.get("baseline").is_some_and(Value::is_object),
                &format!("Invalid followup: {key}"),
            )?;
            require(
                item.get("task").is_some_and(Value::is_string)
                    && item.get("executor").is_some_and(Value::is_string)
                    && item.get("generation").is_some_and(Value::is_u64),
                &format!("Invalid followup: {key}"),
            )?;
            if let Some(next_at) = item.get("next_at").filter(|value| !value.is_null()) {
                triggers::parse_time(
                    next_at
                        .as_str()
                        .ok_or_else(|| error(format!("Invalid followup: {key}")))?,
                    "UTC",
                )?;
            }
            if let Some(marked) = item.get("core_baseline") {
                let marked = marked
                    .as_array()
                    .ok_or_else(|| error("invalid core followup baseline marker"))?;
                let baseline = item["baseline"].as_object().unwrap();
                require(
                    marked
                        .iter()
                        .all(|id| id.as_str().is_some_and(|id| baseline.contains_key(id)))
                        && marked
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<BTreeSet<_>>()
                            .len()
                            == marked.len(),
                    "invalid core followup baseline marker",
                )?;
            }
            if let Some(claim) = item.get("claim").filter(|value| !value.is_null()) {
                let claim = claim
                    .as_object()
                    .ok_or_else(|| error(format!("Invalid followup claim: {key}")))?;
                for field in ["token", "owner", "started_at", "expires_at", "occurrence"] {
                    text(claim.get(field), field)?;
                }
                triggers::parse_time(claim["started_at"].as_str().unwrap(), "UTC")?;
                triggers::parse_time(claim["expires_at"].as_str().unwrap(), "UTC")?;
                require(
                    claim.get("baseline").is_some_and(Value::is_object)
                        && claim.get("baseline_events").is_some_and(Value::is_object),
                    &format!("Invalid followup claim: {key}"),
                )?;
            }
        }
        for (reference, observation) in object["observations"].as_object().unwrap() {
            text(Some(&json!(reference)), "ref")?;
            let observation = observation
                .as_object()
                .ok_or_else(|| error("Invalid followup observation"))?;
            require(
                ["value", "observed_at", "evidence"]
                    .iter()
                    .all(|field| observation.contains_key(*field)),
                "Invalid followup observation",
            )?;
            text(observation.get("evidence"), "evidence")?;
            triggers::parse_time(
                observation
                    .get("observed_at")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                "UTC",
            )?;
        }
        require(
            object["daily"].get("receipts").is_some_and(Value::is_array),
            "Invalid ledger section: daily",
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn with_test_clock(
        mut self,
        clock: impl Fn() -> DateTime<Utc> + Send + Sync + 'static,
    ) -> Self {
        self.now = Box::new(move || clock().trunc_subsecs(6));
        self
    }

    pub(crate) fn transaction<T>(
        &self,
        mutation: impl FnOnce(&mut Value) -> Result<T>,
    ) -> Result<T> {
        self.load(true)?;
        let _lock = self.lock()?;
        let mut data = self.load(true)?.unwrap();
        for item in data["items"].as_object_mut().unwrap().values_mut() {
            if let Some(reference) = item["spec"]["maintenance"]["source_ref"]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
            {
                let refs = item
                    .as_object_mut()
                    .unwrap()
                    .entry("protected_source_refs")
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .unwrap();
                if !refs.contains(&json!(reference)) {
                    refs.push(json!(reference));
                }
            }
        }
        let before = digest(&data)?;
        let result = mutation(&mut data)?;
        if digest(&data)? != before {
            Self::promote_timestamp_precision(&mut data);
            self.retain_maintenance_history(&mut data)?;
            let serialized = serialized_value(&data)?;
            atomic(
                &self.root.join("followups.previous.yaml"),
                &fs::read(&self.path)?,
            )?;
            atomic(&self.path, &serialized)?;
        }
        Ok(result)
    }

    // Only typed protocol times are inspected, never arbitrary source values,
    // titles, notes or evidence prose. Wider external times are retained exactly.
    fn promote_timestamp_precision(data: &mut Value) {
        if data["version"] != 1 { return; }
        fn row(value: &Value) -> bool {
            ["at", "created_at", "started_at", "finished_at", "expires_at", "next_at",
                "observed_at", "executed_at", "phase_observed_at", "epoch_started_at",
                "updated_at", "shown_at", "authorized_at", "declined_at", "snoozed_at",
                "until", "selected_at", "anchor_at"].iter()
                .any(|field| triggers::extended_timestamp(&value[*field]))
        }
        fn claim(value: &Value) -> bool { row(value) || row(&value["host_execution"]) }
        let observations = data["observations"].as_object().into_iter().flatten()
            .any(|(_, observation)| row(observation));
        let items = data["items"].as_object().into_iter().flatten().any(|(_, item)| {
            row(item) || claim(&item["claim"])
                || triggers::extended_trigger_timestamps(&item["spec"]["when"])
                || item["attempts"].as_array().into_iter().flatten().any(|attempt| {
                    row(attempt) || claim(&attempt["run"]) || row(&attempt["request"])
                        || triggers::extended_trigger_timestamps(&attempt["previous_spec"]["when"])
                })
        });
        let daily = &data["daily"];
        let daily_times = claim(&daily["claim"]) || row(&daily["binding"])
            || row(&daily["adoption"]) || row(&daily["maintenance_mode"])
            || row(&daily["maintenance_mode"]["native_readback"])
            || row(&daily["installation"]) || row(&daily["installation"]["reconciliation"])
            || daily["binding_history"].as_array().into_iter().flatten().any(row)
            || daily["receipts"].as_array().into_iter().flatten().any(claim);
        if observations || items || daily_times { data["version"] = json!(2); }
    }

    // Immutable segments live beside the existing ledger, not in a receipt database.
    // Write and sync evidence before replacing the ledger; a crash can leave an
    // unreferenced segment, but cannot lose a referenced attempt.
    fn retain_maintenance_history(&self, data: &mut Value) -> Result<()> {
        for (id, item) in data["items"].as_object_mut().unwrap() {
            if let Some(reference) = item["spec"]["maintenance"]["source_ref"]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
            {
                let refs = item
                    .as_object_mut()
                    .unwrap()
                    .entry("protected_source_refs")
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .unwrap();
                if !refs.contains(&json!(reference)) {
                    refs.push(json!(reference));
                }
            }
            if item["spec"].get("maintenance").is_none()
                && item.get("attempt_archive").is_none()
                && item.get("protected_source_refs").is_none()
            {
                continue;
            }
            let attempts = item["attempts"].as_array().unwrap();
            if attempts.len() <= MAINTENANCE_HOT_ATTEMPTS * 2 + 2 {
                continue;
            }
            let latest_observed = attempts
                .iter()
                .rposition(|a| a["type"] == "maintenance_inspection" && a["outcome"] == "observed");
            let latest_refresh = attempts.iter().rposition(|a| a["outcome"] == "refreshed");
            let cutoff = attempts.len() - MAINTENANCE_HOT_ATTEMPTS;
            let (archived, hot): (Vec<_>, Vec<_>) =
                attempts.iter().enumerate().partition(|(i, _)| {
                    *i < cutoff && Some(*i) != latest_observed && Some(*i) != latest_refresh
                });
            let segment = json!({"schema":"kpopper.followup-attempts/v1", "workspace_key":self.location.key,
                "id":id, "previous":item.get("attempt_archive").cloned().unwrap_or(Value::Null),
                "attempts":archived.into_iter().map(|(_, a)|a.clone()).collect::<Vec<_>>()});
            let hash = self.retain_digest_value("attempt-history", &segment)?;
            let hot = hot.into_iter().map(|(_, a)| a.clone()).collect::<Vec<_>>();
            item["attempts"] = json!(hot);
            item["attempt_archive"] = json!(hash);
        }
        Ok(())
    }

    fn retain_digest_value(&self, directory_name: &str, value: &Value) -> Result<String> {
        let hash = digest(value)?;
        let directory = self.root.join(directory_name);
        fs::create_dir_all(&directory)?;
        require(
            directory.symlink_metadata()?.file_type().is_dir(),
            "Retained evidence directory must not be a symlink",
        )?;
        let path = directory.join(format!("{hash}.json"));
        let raw = serialized_value(value)?;
        if let Ok(metadata) = path.symlink_metadata() {
            require(
                metadata.file_type().is_file() && metadata.len() <= MAX_BYTES as u64,
                "Retained evidence is not a bounded regular file; preserve and restore its exact evidence",
            )?;
            let prior = fs::read(&path)?;
            if parse_input(&prior).is_ok_and(|old| digest(&old).is_ok_and(|actual| actual == hash))
            {
                return Ok(hash);
            }
            // A previous interrupted write or damaged, unreferenced file may be
            // reconstructed from the complete value still held by the ledger/report.
            // Preserve every damaged byte before restoring the exact named digest.
            atomic(
                &directory.join(format!("{hash}.corrupt-{}.json", Uuid::new_v4())),
                &prior,
            )?;
        }
        atomic(&path, &raw)?;
        Ok(hash)
    }

    fn retain_observation(&self, observation: &Value) -> Result<()> {
        self.retain_digest_value("observation-history", observation)
            .map(|_| ())
    }

    fn has_recorded_request(&self, item: &Value, request: &Value) -> Result<bool> {
        if item["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a.get("request") == Some(request))
        {
            return Ok(true);
        }
        // An admitted active claim token cannot also belong to a completed request.
        // Keep normal recurring finishes bounded; archive traversal is for retries.
        if item["claim"]["token"] == request["token"] {
            return Ok(false);
        }
        let mut head = item.get("attempt_archive").cloned().unwrap_or(Value::Null);
        let mut seen = BTreeSet::new();
        while !head.is_null() {
            let hash = head
                .as_str()
                .ok_or_else(|| error("Invalid attempt archive reference"))?;
            require(
                hash.len() == 64
                    && hash.bytes().all(|b| b.is_ascii_hexdigit())
                    && seen.insert(hash.to_owned()),
                "Invalid or cyclic attempt archive",
            )?;
            let segment = read_value(
                &self
                    .root
                    .join("attempt-history")
                    .join(format!("{hash}.json")),
            ).map_err(|reason| error(format!("Retained attempt history is unavailable or corrupt; restore its exact evidence ({reason})")))?;
            require(
                digest(&segment)? == hash
                    && segment["schema"] == "kpopper.followup-attempts/v1"
                    && segment["workspace_key"] == self.location.key
                    && segment["id"] == item["id"],
                "Retained attempt history is unavailable or corrupt; restore its exact evidence",
            )?;
            let attempts = segment["attempts"]
                .as_array()
                .ok_or_else(|| error("Invalid archived attempts"))?;
            if attempts.iter().any(|a| a.get("request") == Some(request)) {
                return Ok(true);
            }
            head = segment["previous"].clone();
        }
        Ok(false)
    }

    pub fn suggested_store(&self) -> Option<PathBuf> {
        let main = git(&self.location.workspace, "--git-common-dir")
            .and_then(|common| {
                (common.file_name().is_some_and(|name| name == ".git"))
                    .then(|| common.parent().unwrap().to_path_buf())
            })
            .unwrap_or_else(|| self.location.workspace.clone());
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| {
                home.join("docs")
                    .join(main.file_name().unwrap_or_default())
                    .join("followups")
            })
            .filter(|path| path.is_dir())
    }

    pub fn setup(
        &self,
        store: Option<&Path>,
        timezone: &str,
        record: Option<&Path>,
        private: bool,
    ) -> Result<Value> {
        timezone
            .parse::<chrono_tz::Tz>()
            .map_err(|e| error(format!("invalid time or timezone: {e}")))?;
        let record = record.unwrap_or(&self.location.record);
        let record = record.canonicalize().map_err(|_| {
            error("Create or locate the knowledge record before enabling followups")
        })?;
        require(
            record.is_file(),
            "Create or locate the knowledge record before enabling followups",
        )?;
        require(
            !(private && store.is_some()),
            "Choose either an existing store or the private fallback",
        )?;
        if store.is_none() && !private && self.suggested_store().is_some() && !self.path.exists() {
            return Err(error(format!(
                "An existing followups directory was found: {}. Confirm its project identity with --store, or deliberately choose --private.",
                self.suggested_store().unwrap().display()
            )));
        }
        let destination = if let Some(store) = store {
            require(
                store.is_absolute() && store.is_dir(),
                "An existing task directory must already exist",
            )?;
            store.canonicalize()?
        } else {
            self.root.join("items")
        };
        require(
            destination != self.location.workspace
                && !destination.starts_with(&self.location.workspace),
            "Choose a followups store outside the product workspace",
        )?;
        let config = json!({"workspace":self.location.workspace,"record":record,"store":destination,"timezone":timezone});
        let _lock = self.lock()?;
        if let Some(existing) = self.load(false)? {
            require(
                existing["config"] == config,
                "Already configured; preserve the existing store and record. Use `status` to inspect them.",
            )?;
            self.register()?;
            return Ok(existing["config"].clone());
        }
        let data = json!({"version":1,"workspace_key":self.location.key,"config":config,"items":{},"observations":{},"daily":{"binding":null,"claim":null,"receipts":[]}});
        atomic_value(&self.path, &data)?;
        self.register()?;
        Ok(data["config"].clone())
    }

    fn validate_spec(&self, spec: &Value, data: &Value, item_id: Option<&str>) -> Result<String> {
        let spec = spec
            .as_object()
            .ok_or_else(|| error("A followup specification must be a mapping"))?;
        let allowed = [
            "id",
            "title",
            "why",
            "how",
            "task",
            "related",
            "when",
            "scope",
            "executor",
            "maintenance",
        ];
        let unknown = spec
            .keys()
            .filter(|key| !allowed.contains(&key.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        require(
            unknown.is_empty(),
            &format!("Unknown followup fields: {}", unknown.join(", ")),
        )?;
        let key = spec.get("id").and_then(Value::as_str).unwrap_or("");
        require(
            identifier(key),
            "id must contain 1–100 letters, numbers, underscores or dashes",
        )?;
        text(spec.get("scope"), "authorized scope")?;
        let executor = text(spec.get("executor").or(Some(&json!("kpopper"))), "executor")?;
        let related = spec
            .get("related")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                error("related must be a nonempty unique list of at most 100 graph ids")
            })?;
        let ids = related
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        require(
            !ids.is_empty()
                && ids.len() <= 100
                && ids.len() == related.len()
                && ids.iter().all(|id| !id.is_empty() && id.len() <= 200)
                && ids.iter().collect::<BTreeSet<_>>().len() == ids.len(),
            "related must be a nonempty unique list of at most 100 graph ids",
        )?;
        triggers::validate(spec.get("when").unwrap_or(&Value::Null), &ids)?;
        if let Some(task) = spec.get("task") {
            task_reference(task.as_str().unwrap_or(""))?;
        } else {
            for field in ["title", "why", "how"] {
                text(spec.get(field), field)?;
            }
        }
        if spec.contains_key("maintenance") {
            crate::maintenance_contract::validate_spec(&Value::Object(spec.clone()))?;
            let maintenance = &spec["maintenance"];
            require(
                maintenance["consent_digest"]
                    == json!(crate::maintenance_contract::consent_digest(
                        maintenance["policy_digest"].as_str().unwrap(),
                        spec["scope"].as_str().unwrap(),
                        &self.location.key,
                        data["config"]["record"].as_str().unwrap()
                    )?),
                "Maintenance registration belongs to a different workspace, record or scope",
            )?;
        }
        let references = triggers::referenced_tasks(&spec["when"])?;
        let items = data["items"].as_object().unwrap();
        let missing = references
            .iter()
            .filter(|key| !items.contains_key(*key))
            .cloned()
            .collect::<Vec<_>>();
        require(
            missing.is_empty(),
            &format!("Unknown prerequisite followups: {}", missing.join(", ")),
        )?;
        let mut done = BTreeSet::new();
        let mut active = BTreeSet::new();
        let mut stack = references
            .into_iter()
            .map(|id| (id, false))
            .collect::<Vec<_>>();
        while let Some((node, leaving)) = stack.pop() {
            if leaving {
                active.remove(&node);
                done.insert(node);
                continue;
            }
            require(
                item_id != Some(&node) && !active.contains(&node),
                "Followup prerequisites cannot contain a cycle",
            )?;
            if done.contains(&node) {
                continue;
            }
            active.insert(node.clone());
            stack.push((node.clone(), true));
            stack.extend(
                triggers::referenced_tasks(&items[&node]["spec"]["when"])?
                    .into_iter()
                    .map(|id| (id, false)),
            );
        }
        Ok(executor)
    }

    fn graph(&self, data: &Value) -> Result<Graph> {
        self.graph_inner(data, None)
            .map_err(|reason| error(format!("Knowledge record unavailable: {reason}")))
    }

    fn use_node(body: &V, fields: &V, unavailable: bool) -> crate::maintenance_assessment::Node {
        let projected = || -> Result<_> {
            let fields_map = H::map(fields)?;
            let body_map = H::map(body)?;
            let dependency_field = fields_map.get("deps").and_then(|v| H::text(v).ok());
            let dependencies = if let Some(key) = dependency_field {
                crate::public_ordinary_readers::iterable(body_map.get(key).unwrap_or(&V::Null))?
            } else {
                Vec::new()
            };
            let identity = digest(&json!({"body":typed_json(body)?,"fields":typed_json(fields)?}))?;
            Ok((dependencies, identity))
        };
        match projected() {
            Ok((dependencies, identity)) => crate::maintenance_assessment::Node {
                dependencies,
                identity,
                dependency_error: unavailable
                    .then(|| "knowledge reading or attention is unresolved".into()),
            },
            Err(reason) => crate::maintenance_assessment::Node {
                dependency_error: Some(reason.to_string()),
                ..Default::default()
            },
        }
    }

    fn graph_inner(&self, data: &Value, guard: Option<&mut Option<crate::source_capture::HookInputs>>) -> Result<Graph> {
        let record = PathBuf::from(data["config"]["record"].as_str().unwrap());
        let workspace = PathBuf::from(data["config"]["workspace"].as_str().unwrap());
        let paths = vec![record];
        let runtime = crate::public_workspace::runtime_for_paths(&paths, &workspace, None)?;
        let capture = crate::source_capture::capture_source_with_runtime(
            &paths,
            &workspace,
            ReadMode::Live,
            None,
            runtime.as_ref(),
        )?;
        let capabilities =
            crate::reasoning_fields::capabilities(capture.ordinary_document(), None)?;
        let core = H::string_is(&H::map(&capabilities)?["profile"], "core/v1");
        if !core && let Some(out) = guard { *out = capture.hook_inputs(); }
        if core {
            let context = crate::reasoning_context::CapturedAssessment::from_snapshot(
                capture.snapshot()?.clone(),
                None,
                "focused-review/v1",
                runtime.as_ref(),
                crate::reasoning_runtime::OperationalBounds::default(),
                None,
            )?;
            let projected = crate::followup_core::project(
                context.assessment(),
                context.snapshot_id(),
                context.findings_revision(),
            )?;
            let mut graph = Graph {
                core: projected.values.keys().cloned().collect(),
                values: projected.values,
                maintenance: projected.maintenance,
                nodes: BTreeMap::new(),
                record_identity: context.snapshot_id().to_owned(),
            };
            for (id, node) in H::map(&H::map(context.assessment())?["nodes"])? {
                let node = H::map(node)?;
                let unresolved = graph.maintenance.iter().any(|item| item["id"] == *id);
                graph.nodes.insert(
                    id.clone(),
                    Self::use_node(&node["body"], &node["fields"], unresolved),
                );
            }
            capture.verify()?;
            return Ok(graph);
        }
        let reader = Reader::for_followups(capture.ordinary_document(), runtime.as_ref())?;
        let mut graph = Graph {
            record_identity: digest(&typed_json(capture.ordinary_document())?)?,
            ..Graph::default()
        };
        for id in &reader.ids {
            let Some(body) = reader.raw().get(id) else {
                continue;
            };
            let value = if id.starts_with("page.")
                && crate::reasoning_fields::BUILTINS.contains(&id.as_str())
            {
                Err(error(
                    "page inputs are unavailable; build the canonical page again",
                ))
            } else {
                crate::ordinary_assessment::snapshot_value(&reader, id)
                    .and_then(|value| crate::history_yaml::strict_ordinary_projection(&value))
                    .and_then(|value| typed_json(&value))
            };
            graph.values.insert(
                id.clone(),
                match value {
                    Ok(value) => value,
                    Err(reason) => json!({"unavailable":reason.to_string()}),
                },
            );
            if H::map(body).is_ok_and(|body| {
                H::text(&reader.fields()["deps"]).is_ok_and(|key| body.contains_key(key))
            }) {
                let reasons = crate::ordinary_counts::flags(&reader, body)?
                    .into_iter()
                    .collect::<Vec<_>>();
                if !reasons.is_empty() {
                    graph.maintenance.push(json!({"id":id,"reasons":reasons}));
                }
            }
        }
        for id in &reader.ids {
            if let Some(body) = reader.raw().get(id) {
                let unresolved = graph.values[id].get("unavailable").is_some()
                    || graph.maintenance.iter().any(|item| item["id"] == *id);
                graph.nodes.insert(
                    id.clone(),
                    Self::use_node(body, &V::Map(reader.fields().clone()), unresolved),
                );
            }
        }
        capture.verify()?;
        Ok(graph)
    }

    fn event_values(spec: &Value, data: &Value) -> Result<Value> {
        let external = triggers::referenced_external(&spec["when"])?.into_iter().map(|reference| {
            let observation = data["observations"].get(&reference);
            (reference, json!({"available":observation.is_some(),"value":observation.and_then(|v|v.get("value")).cloned()}))
        }).collect::<Map<_,_>>();
        let completed = triggers::referenced_tasks(&spec["when"])?
            .into_iter()
            .map(|key| {
                let done = data["items"]
                    .get(&key)
                    .and_then(|v| v.get("state"))
                    .and_then(Value::as_str)
                    == Some("done");
                (key, json!(done))
            })
            .collect::<Map<_, _>>();
        Ok(json!({"external":external,"completed":completed}))
    }

    fn baseline(spec: &Value, graph: &Graph) -> Value {
        Value::Object(
            spec["related"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .map(|key| {
                    (
                        key.to_owned(),
                        graph.values.get(key).cloned().unwrap_or(Value::Null),
                    )
                })
                .collect(),
        )
    }

    fn mark_core(holder: &mut Map<String, Value>, spec: &Value, graph: &Graph) {
        let marked = spec["related"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .filter(|key| graph.core.contains(*key))
            .map(|key| json!(key))
            .collect::<Vec<_>>();
        if marked.is_empty() {
            holder.remove("core_baseline");
        } else {
            holder.insert("core_baseline".into(), Value::Array(marked));
        }
    }

    fn last_admitted(item: &Value) -> Option<String> {
        item["attempts"]
            .as_array()?
            .iter()
            .filter_map(|attempt| {
                if attempt["type"] == "maintenance_inspection" {
                    matches!(
                        attempt["outcome"].as_str(),
                        Some("observed" | "unavailable")
                    )
                    .then(|| attempt["receipt_at"].as_str().map(str::to_owned))
                    .flatten()
                } else {
                    matches!(
                        attempt["outcome"].as_str(),
                        Some("checked" | "done" | "released")
                    )
                    .then(|| attempt["finished_at"].as_str().map(str::to_owned))
                    .flatten()
                }
            })
            .max()
    }

    fn fairness_order(item: &Value) -> (bool, String, String) {
        let served = Self::last_admitted(item);
        (
            served.is_some(),
            served.unwrap_or_default(),
            item["id"].as_str().unwrap_or_default().to_owned(),
        )
    }

    fn maintenance_advisory(item: &Value) -> Result<Value> {
        if item["spec"].get("maintenance").is_some()
            || matches!(
                item["state"].as_str(),
                Some("done" | "cancelled" | "needs_user")
            )
            || item["next_at"].is_null()
        {
            return Ok(Value::Null);
        }
        let spec = &item["spec"];
        let external = triggers::referenced_external(&spec["when"])?;
        if !external.is_empty() {
            return Ok(json!({
                "kind":"source",
                "source_refs":external,
                "state":"advisory_only",
                "unresolved":["source_id","publisher","selection","inspection adapter","evidence format","tool policy","allowed roots","cadence_days","timezone","check_time","use_policy","evidence_requirement","authorization"]
            }));
        }
        if spec["when"].get("at").and_then(Value::as_str).is_some() {
            return Ok(json!({
                "kind":"clock",
                "due_at":spec["when"]["at"],
                "next_at":item["next_at"],
                "state":"advisory_only",
                "unresolved":["cadence_days","timezone","check_time","deadline meaning","evidence_requirement","authorization"]
            }));
        }
        Ok(Value::Null)
    }

    fn admit_maintenance_reference(data: &Value, spec: &Value) -> Result<()> {
        let Some(reference) = spec["maintenance"]["source_ref"]
            .as_str()
            .filter(|r| !r.is_empty())
        else {
            return Ok(());
        };
        let Some(observation) = data["observations"].get(reference) else {
            return Ok(());
        };
        let hash = digest(observation)?;
        let guarded = observation["maintenance_observation"] == true
            || data["items"].as_object().unwrap().values().any(|item| {
                item["spec"]["maintenance"]["source_ref"] == reference
                    && item["attempts"].as_array().is_some_and(|attempts| {
                        attempts.iter().any(|a| {
                            a["type"] == "maintenance_inspection"
                                && a["outcome"] == "observed"
                                && a["source_ref"] == reference
                                && a["observation_digest"] == hash
                        })
                    })
            });
        require(
            guarded,
            "Existing legacy observation conflicts with the maintenance source reference; retain its evidence and select a distinct source identity or explicitly reconcile it before registration",
        )
    }

    pub fn add(&self, supplied: Value) -> Result<Value> {
        let mut supplied = canonical(&supplied)?;
        self.transaction(|data| {
            if supplied.get("maintenance").is_some() {
                let scope = supplied
                    .get("scope")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let maintenance = supplied["maintenance"]
                    .as_object()
                    .ok_or_else(|| error("maintenance metadata must be a mapping"))?;
                require(
                    maintenance
                        .get("consent_digest")
                        .is_none_or(Value::is_null),
                    "Maintenance consent is local and cannot be copied; compile the declaration and explicitly add its proposal",
                )?;
                let policy = maintenance
                    .get("policy_digest")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                supplied["maintenance"]["consent_digest"] = json!(
                    crate::maintenance_contract::consent_digest(policy, &scope, &self.location.key, data["config"]["record"].as_str().unwrap())?
                );
            }
            Self::admit_maintenance_reference(data, &supplied)?;
            let executor = self.validate_spec(&supplied, data, None)?;
            if supplied.get("maintenance").is_some() { data["version"] = json!(2); }
            let key = supplied["id"].as_str().unwrap().to_owned();
            if let Some(existing) = data["items"].get(&key) {
                if existing["spec"] == supplied {
                    return Ok(existing.clone());
                }
                return Err(error("Followup id already exists; use refresh to change it"));
            }
            let graph = self.graph(data)?;
            let related = supplied["related"].as_array().unwrap();
            require(related.iter().all(|key| key.as_str().is_some_and(|key| graph.values.contains_key(key))), "Some related graph ids do not exist")?;
            let reference = if let Some(task) = supplied.get("task") {
                let reference = task_reference(task.as_str().unwrap_or(""))?;
                let duplicate = data["items"].as_object().unwrap().values().any(|item| item["task"] == reference);
                require(!duplicate, "This canonical task is already linked; refresh its existing followup")?;
                reference
            } else {
                let destination = data["config"]["store"].as_str().unwrap();
                require(!destination.starts_with("https://"), "Create the task through the existing task-system connector, then add its task URL")?;
                let root = PathBuf::from(destination);
                if root == self.root.join("items") {
                    fs::create_dir_all(&root)?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
                    }
                } else {
                    require(root.is_dir(), &format!("The configured task store is unavailable; restore its location: {destination}"))?;
                }
                let target = root.join(format!("kp-{key}.md"));
                let mut content = format!(
                    "# {}\n\n- **When**: {}\n- **Why**: {}\n- **How**: {}\n- **Routine**: Managed by kpop followups {}; use its scan/claim/finish commands.\n",
                    supplied["title"].as_str().unwrap(), python_json(&supplied["when"])? ,
                    supplied["why"].as_str().unwrap(), supplied["how"].as_str().unwrap(), key,
                );
                if let Some(maintenance) = supplied.get("maintenance") {
                    content.push_str(&format!("\n## Maintenance intent snapshot at registration\n\n```json\n{}\n```\n\nRead the claimed ledger specification for current intent. Local registration does not grant source access or host execution permission.\n", serde_json::to_string_pretty(maintenance)?));
                }
                if target.exists() {
                    require(
                        target.symlink_metadata()?.file_type().is_file(),
                        &format!("Task filename is already occupied: {}", target.display()),
                    )?;
                    require(fs::read_to_string(&target)? == content, &format!("Task filename is already occupied: {}", target.display()))?;
                } else {
                    let mut file = OpenOptions::new().write(true).create_new(true).open(&target)?;
                    file.write_all(content.as_bytes())?;
                    file.sync_all()?;
                }
                target.to_string_lossy().into_owned()
            };
            let mut item = json!({
                "id":key,"spec":supplied,"task":reference,"task_fingerprint":fingerprint(&reference)?,
                "executor":executor,"state":"waiting","created_at":triggers::stamp(self.now()),
                "baseline":Self::baseline(&supplied,&graph),"next_at":null,
                "baseline_events":Self::event_values(&supplied,data)?,"claim":null,"attempts":[],"generation":1,
            });
            Self::mark_core(item.as_object_mut().unwrap(), &supplied, &graph);
            data["items"].as_object_mut().unwrap().insert(key, item.clone());
            Ok(item)
        })
    }

    fn item<'a>(data: &'a Value, key: &str) -> Result<&'a Value> {
        data["items"]
            .get(key)
            .ok_or_else(|| error(format!("Unknown followup: {key}")))
    }

    fn row(
        &self,
        item: &Value,
        data: &Value,
        graph: &Graph,
        graph_error: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let spec = &item["spec"];
        let completed = data["items"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, item)| item["state"] == "done")
            .map(|(key, _)| key.clone())
            .collect::<BTreeSet<_>>();
        let baseline = item["baseline"]
            .as_object()
            .ok_or_else(|| error("invalid followup baseline"))?;
        let baseline_core = item
            .get("core_baseline")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        let mut assessment = triggers::evaluate(
            &spec["when"],
            &graph.values,
            baseline,
            &completed,
            data["observations"].as_object().unwrap(),
            now,
            data["config"]["timezone"].as_str().unwrap(),
            &graph.core,
            &baseline_core,
        )?;
        let mut state = match assessment.value {
            Some(true) => "ready",
            Some(false) => "waiting",
            None => "unknown",
        }
        .to_owned();
        if let Some(next_at) = item["next_at"].as_str() {
            if triggers::parse_time(next_at, "UTC")? <= now {
                if assessment.value.is_some() {
                    state = "ready".into();
                }
                assessment
                    .reasons
                    .push("The explicitly requested followup check is due".into());
            } else {
                let related = Value::Object(
                    spec["related"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|key| {
                            (
                                key.to_owned(),
                                graph.values.get(key).cloned().unwrap_or(Value::Null),
                            )
                        })
                        .collect(),
                );
                if digest(&related)? == digest(&item["baseline"])?
                    && digest(&Self::event_values(spec, data)?)?
                        == digest(item.get("baseline_events").unwrap_or(&json!({})))?
                {
                    if state != "unknown" {
                        state = "waiting".into();
                    }
                    assessment
                        .reasons
                        .push(format!("Next justified check: {next_at}"));
                }
            }
        }
        let fp = match fingerprint(item["task"].as_str().unwrap()) {
            Ok(value) => {
                if value.as_ref().map_or(Value::Null, |value| json!(value))
                    != item["task_fingerprint"]
                {
                    state = "unknown".into();
                    assessment.reasons.push(
                        "Task content changed; reread it and explicitly refresh the followup"
                            .into(),
                    );
                }
                value.map_or(Value::Null, |value| json!(value))
            }
            Err(reason) => {
                state = "unknown".into();
                assessment.reasons.push(reason.to_string());
                json!("unavailable")
            }
        };
        if item["task"].as_str().unwrap().starts_with("https://") {
            let remote =
                json!({"external":{"ref":item["task"],"equals":"open","max_age_hours":24}});
            let availability = triggers::evaluate(
                &remote,
                &graph.values,
                &Map::new(),
                &completed,
                data["observations"].as_object().unwrap(),
                now,
                "UTC",
                &graph.core,
                &BTreeSet::new(),
            )?;
            if availability.value != Some(true) {
                state = "unknown".into();
                assessment.reasons.push("Reread the canonical remote task and observe its current open status before acting".into());
            }
            assessment.inputs.insert(
                "task_observation".into(),
                Value::Object(availability.inputs),
            );
        }
        if let Some(reason) = graph_error {
            state = "unknown".into();
            assessment.reasons.push(reason.into());
        } else if spec["related"].as_array().unwrap().iter().any(|key| {
            key.as_str()
                .is_some_and(|key| !graph.values.contains_key(key))
        }) {
            state = "unknown".into();
            assessment
                .reasons
                .push("A related graph entry is missing".into());
        }
        let unavailable = spec["related"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .filter(|key| triggers::unavailable(graph.values.get(*key), graph.core.contains(*key)))
            .collect::<Vec<_>>();
        if !unavailable.is_empty() {
            assessment.reasons.push(format!(
                "Related values are unavailable: {}",
                unavailable.join(", ")
            ));
        }
        if let Some(claim) = item.get("claim").filter(|claim| !claim.is_null()) {
            state = if triggers::parse_time(claim["expires_at"].as_str().unwrap(), "UTC")? > now {
                "claimed"
            } else {
                "interrupted"
            }
            .into();
        } else if matches!(
            item["state"].as_str(),
            Some("done" | "cancelled" | "needs_user")
        ) {
            state = item["state"].as_str().unwrap().into();
        } else if item["executor"] != "kpopper" {
            state = "delegated".into();
            assessment.reasons.push(format!(
                "Execution belongs to {}",
                item["executor"].as_str().unwrap()
            ));
        }
        let mut external = triggers::referenced_external(&spec["when"])?;
        if item["task"].as_str().unwrap().starts_with("https://") {
            external.insert(item["task"].as_str().unwrap().into());
        }
        let inputs = json!({
            "generation":item["generation"],"task":fp,
            "related":spec["related"].as_array().unwrap().iter().filter_map(Value::as_str).map(|key|(key.to_owned(),graph.values.get(key).cloned().unwrap_or(Value::Null))).collect::<Map<_,_>>(),
            "completed":triggers::referenced_tasks(&spec["when"])?.into_iter().map(|key|{let done=completed.contains(&key);(key,json!(done))}).collect::<Map<_,_>>(),
            "external":external.into_iter().map(|reference|{let observation=data["observations"].get(&reference);(reference,json!({"available":observation.is_some(),"value":observation.and_then(|v|v.get("value")).cloned()}))}).collect::<Map<_,_>>(),
            "next_at":item["next_at"],
        });
        let mut row = json!({
            "id":item["id"],"task":item["task"],"state":state,"executor":item["executor"],
            "title":spec.get("title").and_then(Value::as_str).unwrap_or(item["id"].as_str().unwrap()).chars().take(160).collect::<String>(),
            "reasons":assessment.reasons.into_iter().take(5).map(|reason|reason.chars().take(400).collect::<String>()).collect::<Vec<_>>(),
            "occurrence":digest(&inputs)?,"next_at":item["next_at"],"wake_hint":assessment.next_at.map(triggers::stamp),
            "scope":spec["scope"].as_str().unwrap().chars().take(600).collect::<String>(),
            "related":spec["related"],
        });
        let advisory = Self::maintenance_advisory(item)?;
        if !advisory.is_null() {
            row["maintenance_advisory"] = advisory;
        }
        Ok(row)
    }

    pub fn scan(&self, limit: usize) -> Result<Value> {
        require(
            (1..=100).contains(&limit),
            "limit must be between 1 and 100",
        )?;
        let data = self.load(true)?.unwrap();
        self.scan_data(limit, &data)
    }

    pub(crate) fn scan_data(&self, limit: usize, data: &Value) -> Result<Value> {
        self.scan_inner(limit, data, None)
    }

    pub(crate) fn scan_for_hook(&self, data: &Value) -> Result<(Value, Option<HookStamp>)> {
        let Ok(mut stamp) = HookStamp::new(data, self.now()) else {
            // A missing task is itself a reportable finding. Only the cache is optional.
            return self.scan_data(3, data).map(|report| (report, None));
        };
        let result = self.scan_inner(3, data, Some(&mut stamp))?;
        // Remote task status has a separate observation-expiry clock. Keep its
        // full checked scan until that clock is represented in the hook stamp.
        let local_tasks = data["items"].as_object().is_some_and(|items| {
            items.values().all(|item| {
                item["task"]
                    .as_str()
                    .is_some_and(|task| !task.starts_with("https://"))
                    && item["spec"]["maintenance"].is_null()
            })
        });
        let cacheable = local_tasks
            && stamp.inputs.is_some()
            && result["degraded"] != true
            && result["maintenance_health"].is_null();
        Ok((result, cacheable.then_some(stamp)))
    }

    fn scan_inner(&self, limit: usize, data: &Value, mut hook: Option<&mut HookStamp>) -> Result<Value> {
        require(
            (1..=100).contains(&limit),
            "limit must be between 1 and 100",
        )?;
        let (graph, graph_error) = match self.graph_inner(data, hook.as_deref_mut().map(|h| &mut h.inputs)).map_err(|reason| error(format!("Knowledge record unavailable: {reason}"))) {
            Ok(graph) => (graph, None),
            Err(reason) => (Graph::default(), Some(reason.to_string())),
        };
        let now = self.now();
        let mut rows = data["items"]
            .as_object()
            .unwrap()
            .values()
            .map(|item| self.row(item, data, &graph, graph_error.as_deref(), now))
            .collect::<Result<Vec<_>>>()?;
        let order = [
            "interrupted",
            "unknown",
            "needs_user",
            "ready",
            "claimed",
            "delegated",
            "waiting",
            "done",
            "cancelled",
        ];
        rows.sort_by_key(|row| {
            let item = &data["items"][row["id"].as_str().unwrap()];
            let ready = row["state"] == "ready";
            let (served, served_at, fairness_id) = if ready {
                Self::fairness_order(item)
            } else {
                (false, String::new(), String::new())
            };
            (
                order
                    .iter()
                    .position(|state| row["state"] == *state)
                    .unwrap(),
                served,
                served_at,
                if ready {
                    String::new()
                } else {
                    row["next_at"].as_str().unwrap_or("").to_owned()
                },
                fairness_id,
                row["id"].as_str().unwrap().to_owned(),
            )
        });
        let counts = order
            .into_iter()
            .map(|state| {
                (
                    state.to_owned(),
                    json!(rows.iter().filter(|row| row["state"] == state).count()),
                )
            })
            .collect::<Map<_, _>>();
        if let Some(stamp) = hook {
            for row in &rows {
                for date in [&row["wake_hint"], &row["next_at"]] {
                    stamp.observe_deadline(date, now)?;
                }
            }
        }
        let omitted = rows.len().saturating_sub(limit);
        let maintenance_omitted = graph.maintenance.len().saturating_sub(1);
        let maintenance_health = crate::followup_daily::maintenance_health(data, now)?;
        let degraded = graph_error.is_some() || maintenance_health["degraded"] == true;
        let mut report = json!({
            "workspace":data["config"]["workspace"],"record":data["config"]["record"],"ledger":self.path,
            "counts":counts,"items":rows.into_iter().take(limit).collect::<Vec<_>>(),"omitted":omitted,
            "maintenance":graph.maintenance.into_iter().take(1).collect::<Vec<_>>(),"maintenance_omitted":maintenance_omitted,
            "graph_error":graph_error,"daily":data["daily"]["binding"],
            "notification":degraded || ["interrupted","unknown","needs_user","ready"].iter().any(|state|counts[*state].as_u64().unwrap_or(0)>0),
        });
        if maintenance_health["obligations"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            report["maintenance_health"] = maintenance_health;
        }
        if degraded {
            report["degraded"] = json!(true);
        }
        Ok(report)
    }

    pub fn observe(&self, report: Value) -> Result<Value> {
        let report = canonical(&report)?;
        let object = report
            .as_object()
            .ok_or_else(|| error("An observation needs ref, value, observed_at and evidence"))?;
        require(
            object.len() == 4
                && ["ref", "value", "observed_at", "evidence"]
                    .iter()
                    .all(|key| object.contains_key(*key)),
            "An observation needs ref, value, observed_at and evidence",
        )?;
        let reference = text(object.get("ref"), "ref")?;
        let evidence = text(object.get("evidence"), "evidence")?;
        let observed_text = object["observed_at"]
            .as_str()
            .filter(|value| value.contains(['T', 't', ' ']))
            .ok_or_else(|| error("Observation time must be a timestamp with an explicit offset"))?;
        let observed = triggers::parse_time(observed_text, "UTC")?;
        require(
            observed <= self.now(),
            "An observation cannot come from the future",
        )?;
        require(
            serde_json::to_vec(&object["value"])?.len() <= OBSERVATION_BYTES,
            "Observation value exceeds 64 KiB; retain a small state or reading and link the full evidence",
        )?;
        let value = json!({"value":object["value"],"observed_at":triggers::stamp(observed),"evidence":evidence});
        digest(&value)?;
        self.transaction(|data| {
            require(!data["items"].as_object().unwrap().values().any(|item|
                item["spec"]["maintenance"]["source_ref"].as_str() == Some(&reference)
                || item["protected_source_refs"].as_array().is_some_and(|refs| refs.iter().any(|v| v.as_str() == Some(&reference))))
                && data["observations"][&reference]["maintenance_observation"] != true,
                "Maintenance source references require guarded followups inspect")?;
            if let Some(old) = data["observations"].get(&reference) {
                let old_time = triggers::parse_time(old["observed_at"].as_str().unwrap(),"UTC")?;
                require(old_time <= observed && (old_time != observed || old == &value), "Observation is older than, or conflicts with, the retained observation")?;
            }
            data["observations"].as_object_mut().unwrap().insert(reference.clone(),value.clone());
            Ok(json!({"ref":reference,"value":value["value"],"observed_at":value["observed_at"],"evidence":value["evidence"]}))
        })
    }

    // Supplied inspection times and selection are host attestations. Receipt time is
    // generated only inside the local transaction; this path never fetches a source.
    fn maintenance_report(&self, supplied: Value, allow_value: bool) -> Result<Value> {
        let report = canonical(&supplied)?;
        let object = report
            .as_object()
            .ok_or_else(|| error("A maintenance inspection report must be a mapping"))?;
        require(
            object.keys().all(|key| {
                [
                    "id",
                    "policy_digest",
                    "source_ref",
                    "inspected_at",
                    "inspection",
                    "evidence",
                    "reason",
                    "value",
                ]
                .contains(&key.as_str())
            }),
            "Unknown maintenance report fields",
        )?;
        for field in ["id", "policy_digest", "source_ref", "evidence"] {
            text(object.get(field), field)?;
        }
        require(
            allow_value || !object.contains_key("value"),
            "Unavailable maintenance attempts cannot contain a value",
        )?;
        let id = object["id"].as_str().unwrap().to_owned();
        let reason = object
            .get("reason")
            .filter(|v| !v.is_null())
            .map(|v| text(Some(v), "failure reason"))
            .transpose()?
            .unwrap_or_default();
        require(
            reason.len() <= MAINTENANCE_REFERENCE_BYTES,
            "maintenance failure reason exceeds 512 bytes; link full diagnostics",
        )?;
        require(
            allow_value || !reason.is_empty(),
            "An unavailable maintenance attempt needs a failure reason",
        )?;
        require(
            object["evidence"].as_str().unwrap().len() <= MAINTENANCE_REFERENCE_BYTES,
            "maintenance evidence reference exceeds 512 bytes; link full evidence",
        )?;
        let inspected_at = object
            .get("inspected_at")
            .filter(|v| !v.is_null())
            .map(|v| {
                let time = v
                    .as_str()
                    .filter(|v| v.contains(['T', 't', ' ']))
                    .ok_or_else(|| error("inspected_at needs a timestamp with explicit offset"))?;
                triggers::parse_time(time, "UTC")
            })
            .transpose()?;
        self.transaction(|data| {
            let receipt_at = self.now();
            let item = Self::item(data, &id)?;
            let maintenance = item["spec"]["maintenance"].clone();
            require(maintenance["kind"] == "source" && maintenance["policy_digest"] == report["policy_digest"] && maintenance["source_ref"] == report["source_ref"], "Maintenance report no longer matches the current policy and source reference")?;
            require(!matches!(item["state"].as_str(), Some("done" | "cancelled" | "needs_user")), "A parked or closed maintenance obligation needs explicit resume before inspection")?;
            require(fingerprint(item["task"].as_str().unwrap())?.map(|v| json!(v)).unwrap_or(Value::Null) == item["task_fingerprint"], "Task content changed; explicitly refresh its declaration before inspection")?;
            let requirement = maintenance["evidence_requirement"].clone();
            let use_policy = maintenance["use_policy"].clone();
            let attempts = item["attempts"].as_array().unwrap().clone();
            let claim_token = item["claim"]["token"].clone();
            let prior_alignment = item["model_alignment"].clone();
            let source_ref = maintenance["source_ref"].as_str().unwrap().to_owned();
            let usable = report.get("value").is_some_and(|value| match value {
                Value::Null => false,
                Value::String(text) => !text.trim().is_empty(),
                Value::Array(values) => !values.is_empty(),
                Value::Object(values) => !values.is_empty(),
                _ => true,
            });
            let mut failure = if inspected_at.is_some_and(|time| time > receipt_at) { "Attested inspection time is in the future".into() }
                else if !allow_value || !reason.is_empty() { reason.clone() }
                else if !usable { "Inspection did not produce a usable value".into() }
                else if inspected_at.is_none() { "Inspection supplied no attested inspection time".into() }
                else if report.get("inspection") != maintenance.get("inspection") { "Attested inspection selection does not match the declared locator/tool semantics".into() }
                else { String::new() };
            let evidence = text(report.get("evidence"), "evidence")?;
            let mut observation = Value::Null;
            let mut carried_alignment = Value::Null;
            if failure.is_empty() {
                require(serde_json::to_vec(&report["value"])?.len() <= OBSERVATION_BYTES, "Observation value exceeds 64 KiB")?;
                let value = json!({"value":report["value"], "observed_at":triggers::stamp(inspected_at.unwrap()), "evidence":evidence, "maintenance_observation":true});
                if let Some(old) = data["observations"].get(&source_ref) {
                    let old_time = triggers::parse_time(old["observed_at"].as_str().unwrap(), "UTC")?;
                    let mut old_reading = old.clone();
                    let mut new_reading = value.clone();
                    old_reading.as_object_mut().unwrap().remove("maintenance_observation");
                    new_reading.as_object_mut().unwrap().remove("maintenance_observation");
                    if old_time > inspected_at.unwrap() || (old_time == inspected_at.unwrap() && old_reading != new_reading) {
                        failure = "Observation is older than, or conflicts with, the retained observation".into();
                    }
                }
                if failure.is_empty() {
                    if let Some(old) = data["observations"].get(&source_ref) { self.retain_observation(old)?; }
                    self.retain_observation(&value)?;
                    if let Some(old) = data["observations"].get(&source_ref)
                        && prior_alignment["source_ref"] == source_ref && prior_alignment["observation_digest"] == digest(old)?
                        && matches!(prior_alignment["outcome"].as_str(),Some("no_model_change_needed"|"reviewed_model_update"))
                        && digest(&old["value"])? == digest(&value["value"])?
                        && let Ok(graph) = self.graph(data)
                        && crate::maintenance_assessment::scope_identity(&Self::item(data,&id)?["spec"],&graph.nodes).is_ok_and(|scope|prior_alignment["scope_identity"] == scope) {
                        carried_alignment = prior_alignment.clone();
                        carried_alignment["carried_from_observation"] = prior_alignment["observation_digest"].clone();
                        carried_alignment["observation_digest"] = json!(digest(&value)?);
                        carried_alignment["carried_at"] = json!(triggers::stamp(receipt_at));
                    }
                    data["observations"].as_object_mut().unwrap().insert(source_ref.clone(), value.clone());
                    observation = value;
                }
            }
            let outcome = if failure.is_empty() { "observed" } else { "unavailable" };
            let consecutive_failures = attempts.iter().rev()
                .take_while(|attempt| !matches!(attempt["outcome"].as_str(), Some("resumed" | "refreshed"))
                    && !(attempt["type"] == "maintenance_inspection" && attempt["source_ref"] == source_ref && attempt["outcome"] == "observed"))
                .filter(|attempt| attempt["type"] == "maintenance_inspection" && attempt["source_ref"] == source_ref && attempt["outcome"] == "unavailable")
                .count() + usize::from(outcome == "unavailable");
            let retry_at = if outcome == "unavailable" && consecutive_failures < MAX_CONSECUTIVE_MAINTENANCE_FAILURES {
                maintenance_retry_at(
                    receipt_at,
                    maintenance["timezone"].as_str().unwrap_or(""),
                    maintenance["check_time"].as_str().unwrap_or(""),
                )
            } else {
                None
            };
            let attempt = json!({"type":"maintenance_inspection", "outcome":outcome,
                "policy_digest":report["policy_digest"], "source_ref":source_ref,
                "receipt_at":triggers::stamp(receipt_at), "inspected_at":inspected_at.map(triggers::stamp),
                "evidence":evidence, "reason":failure,"retry_at":retry_at.clone(), "claim_token":claim_token,
                "observation_digest":if observation.is_null() { Value::Null } else { json!(digest(&observation)?) },
                "attestation":"host-supplied inspection; no transport/origin authentication",
                "assurance":{"recording":"host_attested", "evidence_requirement":requirement,
                    "requirement_met":if outcome == "observed" && requirement == "host_attested" { json!(true) } else { json!(false) },
                    "use_policy":use_policy, "current_use_adequacy":"unassessed"}});
            require(serde_json::to_vec(&attempt)?.len() <= OBSERVATION_BYTES, "Maintenance attempt metadata exceeds 64 KiB")?;
            data["items"][&id]["attempts"].as_array_mut().unwrap().push(attempt.clone());
            if !carried_alignment.is_null() { data["items"][&id]["model_alignment"] = carried_alignment; }
            if outcome == "unavailable" {
                if consecutive_failures >= MAX_CONSECUTIVE_MAINTENANCE_FAILURES || retry_at.is_none() {
                    data["items"][&id]["state"] = json!("needs_user");
                } else if data["items"][&id]["claim"].is_null() {
                    data["items"][&id]["next_at"] = json!(retry_at);
                }
            }
            Ok(json!({"id":id, "outcome":outcome, "attempt":attempt,
                "policy_digest":report["policy_digest"], "source_ref":source_ref,
                "receipt_at":triggers::stamp(receipt_at), "observation":observation}))
        })
    }

    pub fn record_model_alignment(
        &self,
        key: &str,
        outcome: &str,
        evidence: &str,
        authority: &str,
    ) -> Result<Value> {
        require(
            [
                "no_model_change_needed",
                "candidate_pending",
                "reviewed_model_update",
            ]
            .contains(&outcome),
            "Unknown source/model review outcome",
        )?;
        text(
            Some(&json!(evidence)),
            "actual source-to-model review evidence",
        )?;
        text(
            Some(&json!(authority)),
            "existing or new user review authorization reference",
        )?;
        require(
            evidence.len() <= 512 && authority.len() <= 512,
            "Model review evidence and authority must be references of at most 512 bytes",
        )?;
        self.transaction(|data| {
            let item = Self::item(data,key)?.clone();
            require(item["spec"]["maintenance"]["kind"] == "source", "Model alignment needs a declared source check")?;
            let reference = item["spec"]["maintenance"]["source_ref"].as_str().unwrap();
            let observation = data["observations"].get(reference).ok_or_else(||error("No guarded source observation to review"))?;
            let hash = digest(observation)?;
            require(item["attempts"].as_array().unwrap().iter().any(|a|a["type"] == "maintenance_inspection" && a["source_ref"] == reference && a["outcome"] == "observed" && a["observation_digest"] == hash), "The retained source reading has no guarded inspection receipt")?;
            require(fingerprint(item["task"].as_str().unwrap())?.map(|v|json!(v)).unwrap_or(Value::Null) == item["task_fingerprint"], "Task changed; refresh its declaration before model alignment")?;
            let graph = self.graph(data)?;
            let scope = crate::maintenance_assessment::scope_identity(&item["spec"], &graph.nodes)?;
            let review = json!({"type":"maintenance_model_review","outcome":outcome,"source_ref":reference,"observation_digest":hash,"scope_identity":scope,
                "record_identity":graph.record_identity,"recorded_at":triggers::stamp(self.now()),"evidence":evidence,"authorization_reference":authority,
                "assurance":"host-attested review correlation; no semantic acceptance, permission or source truth is created"});
            data["items"][key]["attempts"].as_array_mut().unwrap().push(review.clone());
            data["items"][key]["model_alignment"] = review.clone();
            Ok(review)
        })
    }

    /// Live continuity scoped to the bodies actually delivered by a captured reader.
    /// It does not establish adequacy or refresh that reader's record identity.
    pub(crate) fn read_continuity_snapshot(&self, captured_identity: &str, input: &Path) -> Result<Option<ReadContinuity>> {
        let Some(data) = self.load(false)? else { return Ok(None); };
        let configured = PathBuf::from(data["config"]["record"].as_str().ok_or_else(|| error("Continuity record identity is unavailable"))?);
        if input.canonicalize()? != configured.canonicalize()? { return Ok(None); }
        let active = data["items"].as_object().into_iter().flatten().any(|(_, item)|
            item["spec"]["maintenance"].is_object() && !matches!(item["state"].as_str(), Some("done" | "cancelled")));
        if !active { return Ok(None); }
        let graph = self.graph(&data)?;
        let health = crate::followup_daily::maintenance_health(&data, self.now())?;
        let obligations = health["obligations"].as_array().unwrap().iter()
            .filter(|row| row["check_state"] != "closed").cloned().collect();
        Ok(Some(ReadContinuity {nodes:graph.nodes, obligations, captured_identity:captured_identity.into(),
            live_identity:graph.record_identity, assessed_at:triggers::stamp(self.now())}))
    }

    pub(crate) fn scoped_read_continuity(&self, subjects: &[String], captured_identity: &str, input: &Path) -> Result<Option<Value>> {
        Ok(self.read_continuity_snapshot(captured_identity, input)?.and_then(|snapshot| snapshot.for_subjects(subjects)))
    }

    pub(crate) fn read_discovery_snapshot(&self, captured_identity: &str, input: &Path) -> Result<Option<ReadDiscovery>> {
        let location = crate::public_workspace::locate(input.parent().unwrap_or(self.workspace()), ReadMode::Live)?;
        if location.status != "found" || location.record.canonicalize()? != input.canonicalize()? {return Ok(None);}
        let loaded = self.load(false)?;
        let data = loaded.as_ref().filter(|data| data["config"]["record"].as_str()
            .and_then(|record| Path::new(record).canonicalize().ok()).as_ref() == input.canonicalize().ok().as_ref());
        // Preference/mode ownership is the same as followups write commands.
        // Canonical input equality gates policy coverage, not suppression.
        let mode = loaded.as_ref().and_then(|data| data["daily"]["maintenance_mode"]["mode"].as_str());
        if !crate::onboarding::read_discovery_allowed(self.workspace(), mode) {return Ok(None);}
        let mut declared = BTreeSet::new();
        let mut nodes = BTreeMap::new();
        if let Some(data) = data {
            for (_, item) in data["items"].as_object().into_iter().flatten() {
                if item["spec"]["maintenance"].is_object() {
                    declared.extend(item["spec"]["related"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
                }
            }
            if !declared.is_empty() {
                let graph = self.graph(data)?;
                if graph.record_identity != captured_identity {return Ok(None);}
                nodes = graph.nodes;
            }
        }
        Ok(Some(ReadDiscovery {declared,nodes,captured_identity:captured_identity.into(),input:input.to_owned()}))
    }
    pub(crate) fn scoped_read_discovery(&self, subjects: &[String], captured_identity: &str, input: &Path) -> Result<Option<Value>> {
        Ok(self.read_discovery_snapshot(captured_identity, input)?.and_then(|snapshot| snapshot.for_subjects(subjects)))
    }

    pub fn assess_use(&self, subjects: &[String], claim_tokens: &[String]) -> Result<Value> {
        let data = self.load(true)?.unwrap();
        let graph = self.graph(&data)?;
        let mut current = BTreeSet::new();
        let mut active = BTreeMap::new();
        for (id, item) in data["items"].as_object().unwrap() {
            if item["spec"].get("maintenance").is_none() {
                continue;
            }
            if fingerprint(item["task"].as_str().unwrap())
                .ok()
                .flatten()
                .map(|v| json!(v))
                .unwrap_or(Value::Null)
                == item["task_fingerprint"]
            {
                current.insert(id.clone());
            }
            if let Some(token) = item["claim"]["token"]
                .as_str()
                .filter(|token| claim_tokens.iter().any(|t| t == token))
                && let Ok(claim) = self.owned_claim(item, token, true)
            {
                active.insert(
                    id.clone(),
                    crate::maintenance_assessment::ActiveUse {
                        started_at: triggers::parse_time(
                            claim["started_at"].as_str().unwrap(),
                            "UTC",
                        )?,
                        expires_at: triggers::parse_time(
                            claim["expires_at"].as_str().unwrap(),
                            "UTC",
                        )?,
                    },
                );
            }
        }
        crate::maintenance_assessment::assess(
            subjects,
            &graph.nodes,
            &data["items"],
            &data["observations"],
            &current,
            &active,
            self.now(),
            &graph.record_identity,
        )
    }

    pub fn record_maintenance_attempt(&self, report: Value) -> Result<Value> {
        self.maintenance_report(report, false)
    }

    pub fn inspect_maintenance(&self, report: Value) -> Result<Value> {
        self.maintenance_report(report, true)
    }

    pub fn claim(
        &self,
        key: &str,
        occurrence: &str,
        owner: &str,
        daily_token: Option<&str>,
    ) -> Result<Value> {
        self.claim_for_use(key, occurrence, owner, daily_token, None)
    }

    pub fn claim_for_use(
        &self,
        key: &str,
        occurrence: &str,
        owner: &str,
        daily_token: Option<&str>,
        current_use_authority: Option<&str>,
    ) -> Result<Value> {
        if let Some(reference) = current_use_authority {
            text(
                Some(&json!(reference)),
                "current-use user authorization reference",
            )?;
        }
        text(Some(&json!(owner)), "session owner")?;
        self.transaction(|data| {
            let graph = self.graph(data)?;
            let row = self.row(Self::item(data,key)?,data,&graph,None,self.now())?;
            let manual_use = current_use_authority.is_some() && daily_token.is_none() && Self::item(data,key)?["spec"]["maintenance"]["kind"] == "source" && row["state"] == "waiting";
            require((row["state"]=="ready" || manual_use) && row["occurrence"]==occurrence, &format!("Followup is not eligible or the scan is stale; scan again ({})",row["state"].as_str().unwrap()))?;
            if let Some(token)=daily_token {
                let daily=&data["daily"]["claim"];
                require(!daily.is_null() && daily["token"]==token && triggers::parse_time(daily["expires_at"].as_str().unwrap(),"UTC")?>self.now(), "The daily review is not live or owned by this token")?;
                require(daily["actions"].as_array().is_some_and(|a|a.len()<3), "Daily review's three-action budget is exhausted")?;
                let mut ready = data["items"].as_object().unwrap().values()
                    .map(|item| self.row(item,data,&graph,None,self.now()))
                    .collect::<Result<Vec<_>>>()?
                    .into_iter().filter(|candidate| candidate["state"] == "ready")
                    .collect::<Vec<_>>();
                ready.sort_by_key(|candidate| Self::fairness_order(&data["items"][candidate["id"].as_str().unwrap()]));
                require(ready.first().is_some_and(|candidate| candidate["id"] == key), "Claim the oldest-served ready followup first; rescan for the fair order")?;
                data["daily"]["claim"]["actions"].as_array_mut().unwrap().push(json!(key));
            }
            let spec=Self::item(data,key)?["spec"].clone();
            let mut claim=json!({"token":Uuid::new_v4().simple().to_string(),"owner":owner,"started_at":triggers::stamp(self.now()),"expires_at":triggers::stamp(self.now()+Duration::minutes(30)),"occurrence":occurrence,"baseline":Self::baseline(&spec,&graph),"daily_token":daily_token,"baseline_events":Self::event_values(&spec,data)?});
            if let Some(reference) = current_use_authority { claim["current_use_authorization_reference"] = json!(reference); }
            Self::mark_core(claim.as_object_mut().unwrap(),&spec,&graph);
            data["items"][key]["claim"]=claim.clone();
            let mut result=row;
            result["claim"]=claim;
            result["spec"]=spec;
            result["record"]=data["config"]["record"].clone();
            Ok(result)
        })
    }

    fn owned_claim<'a>(&self, item: &'a Value, token: &str, live: bool) -> Result<&'a Value> {
        let claim = item
            .get("claim")
            .filter(|v| !v.is_null())
            .ok_or_else(|| error("This run token does not own the followup"))?;
        require(
            claim["token"] == token,
            "This run token does not own the followup",
        )?;
        if live {
            require(
                triggers::parse_time(claim["expires_at"].as_str().unwrap(), "UTC")? > self.now(),
                "Run expired; reconcile its effects and use recover",
            )?;
        }
        Ok(claim)
    }

    pub fn renew(&self, key: &str, token: &str) -> Result<Value> {
        self.transaction(|data| {
            self.owned_claim(Self::item(data, key)?, token, true)?;
            data["items"][key]["claim"]["expires_at"] =
                json!(triggers::stamp(self.now() + Duration::minutes(30)));
            Ok(data["items"][key]["claim"].clone())
        })
    }

    pub fn finish(
        &self,
        key: &str,
        token: &str,
        outcome: &str,
        evidence: &str,
        next_at: Option<&str>,
    ) -> Result<Value> {
        self.finish_with_authority(key, token, outcome, evidence, next_at, None)
    }

    pub fn finish_with_authority(
        &self,
        key: &str,
        token: &str,
        outcome: &str,
        evidence: &str,
        next_at: Option<&str>,
        authorization_evidence: Option<&str>,
    ) -> Result<Value> {
        if let Some(reference) = authorization_evidence {
            text(
                Some(&json!(reference)),
                "existing or new user authorization reference",
            )?;
        }
        text(Some(&json!(evidence)), "outcome evidence")?;
        require(
            ["checked", "done", "cancelled", "needs_user", "released"].contains(&outcome),
            "Unknown outcome",
        )?;
        self.transaction(|data|{
            let mut request=json!({"token":token,"outcome":outcome,"evidence":evidence,"next_at":next_at});
            if let Some(reference) = authorization_evidence { request["authorization_reference"] = json!(reference); }
            let item=Self::item(data,key)?;
            if self.has_recorded_request(item, &request)? {
                return Ok(json!({"id":key,"state":item["state"],"already_recorded":true}));
            }
            require(outcome != "cancelled" || item["spec"].get("maintenance").is_none() || authorization_evidence.is_some(), "Cancelling maintenance requires an existing or new user authorization reference")?;
            let claim=self.owned_claim(item,token,true)?.clone();
            require(
                !(item["spec"].get("maintenance").is_some() && outcome == "done"),
                "A periodic maintenance check cannot be finished as done",
            )?;
            require(outcome != "checked" || claim["current_use_authorization_reference"].is_null(), "Manual current-use inspections release their lease; they cannot silently advance the periodic schedule")?;
            let normalized_next=if outcome=="checked" {
                let next=next_at.ok_or_else(||error("A completed check needs a justified future next_at"))?;
                let parsed=triggers::parse_time(next,data["config"]["timezone"].as_str().unwrap())?;
                if let Some(maintenance) = item["spec"].get("maintenance") {
                    let days = maintenance["cadence_days"].as_u64().ok_or_else(|| error("Maintenance cadence is unavailable"))?;
                    let timezone = maintenance["timezone"].as_str().unwrap_or("").parse::<chrono_tz::Tz>().map_err(|e| error(format!("invalid maintenance timezone: {e}")))?;
                    let check_time = chrono::NaiveTime::parse_from_str(maintenance["check_time"].as_str().unwrap_or(""), "%H:%M").map_err(|_| error("Maintenance check_time is invalid"))?;
                    let started_at = triggers::parse_time(claim["started_at"].as_str().unwrap(), "UTC")?;
                    let date = started_at.with_timezone(&timezone).date_naive()
                        .checked_add_signed(Duration::days(i64::try_from(days).map_err(|_| error("Maintenance cadence is out of range"))?))
                        .ok_or_else(|| error("Maintenance next check date is out of range"))?;
                    let local = date.and_time(check_time);
                    let expected = maintenance_local_instant(&timezone, local)
                        .ok_or_else(|| error("Maintenance next check time cannot be resolved"))?;
                    require(parsed == expected, "Maintenance next_at must be cadence_days calendar days after this admitted check at check_time")?;
                }
                if item["spec"].get("maintenance").is_none() {
                    require(parsed>self.now(),"A completed check needs a justified future next_at")?;
                }
                Some(triggers::stamp(parsed))
            } else { require(next_at.is_none(),"Only checked outcomes take next_at")?; None };
            let graph_result=self.graph(data);
            let stale=match graph_result {
                Ok(ref graph)=>self.row(Self::item(data,key)?,data,graph,None,self.now())?["occurrence"]!=claim["occurrence"],
                Err(_)=>true,
            };
            let parked = item["spec"].get("maintenance").is_some() && item["state"] == "needs_user";
            let last_inspection = item["attempts"].as_array().unwrap().iter().rev().find(|a| a["type"] == "maintenance_inspection" && a["claim_token"] == token);
            require(!(outcome == "checked" && last_inspection.is_some_and(|a| a["outcome"] == "unavailable")), "Unavailable inspection cannot finish checked; release it for its bounded retry or park it for reconciliation")?;
            if outcome == "checked" && item["spec"]["maintenance"]["kind"] == "source" {
                let started = triggers::parse_time(claim["started_at"].as_str().unwrap(),"UTC")?;
                require(last_inspection.is_some_and(|a|a["outcome"] == "observed" && a["policy_digest"] == item["spec"]["maintenance"]["policy_digest"]
                    && a["inspected_at"].as_str().is_some_and(|t|triggers::parse_time(t,"UTC").is_ok_and(|t|t>=started&&t<=self.now()))),
                    "A source check needs a guarded successful current-claim inspection; historical/cache evidence cannot advance its schedule")?;
            }
            let retry = last_inspection.filter(|a| a["outcome"] == "unavailable").and_then(|a| a.get("retry_at")).cloned();
            let effective=if parked || (stale && outcome!="released"){"needs_user"}else{outcome};
            let mut attempt=json!({"run":claim,"finished_at":triggers::stamp(self.now()),"request":request,"outcome":effective,"evidence":evidence,"inputs_changed":stale});
            if item["spec"].get("maintenance").is_some() { attempt["authorization_reference"] = json!(authorization_evidence); }
            let item=data["items"][key].as_object_mut().unwrap();
            item["attempts"].as_array_mut().unwrap().push(attempt);
            item.insert("claim".into(),Value::Null);
            item.insert("state".into(),json!(if ["checked","released"].contains(&effective){"waiting"}else{effective}));
            if effective == "released" && claim["current_use_authorization_reference"].is_null() && let Some(retry) = retry.filter(|v| !v.is_null()) { item.insert("next_at".into(), retry); }
            if effective=="checked" {
                item.insert("baseline".into(),claim["baseline"].clone());
                if let Some(core)=claim.get("core_baseline"){item.insert("core_baseline".into(),core.clone());}else{item.remove("core_baseline");}
                item.insert("baseline_events".into(),claim["baseline_events"].clone());
                item.insert("next_at".into(),json!(normalized_next));
            }
            Ok(json!({"id":key,"state":item["state"],"outcome":effective,"inputs_changed":stale}))
        })
    }

    pub fn recover(&self, key: &str, evidence: &str) -> Result<Value> {
        text(Some(&json!(evidence)), "reconciliation evidence")?;
        self.transaction(|data|{
            let item=Self::item(data,key)?;
            let claim=item.get("claim").filter(|v|!v.is_null()).ok_or_else(||error("Only an interrupted run can be recovered"))?.clone();
            require(triggers::parse_time(claim["expires_at"].as_str().unwrap(),"UTC")?<=self.now(),"Only an interrupted run can be recovered")?;
            let parked = item["spec"].get("maintenance").is_some() && item["state"] == "needs_user";
            let item=data["items"][key].as_object_mut().unwrap();
            item["attempts"].as_array_mut().unwrap().push(json!({"run":claim,"finished_at":triggers::stamp(self.now()),"outcome":"recovered","evidence":evidence}));
            item.insert("claim".into(),Value::Null); item.insert("state".into(),json!(if parked {"needs_user"} else {"waiting"}));
            Ok(json!({"id":key,"state":item["state"]}))
        })
    }

    pub fn refresh(&self, key: &str, supplied: Value, evidence: &str) -> Result<Value> {
        self.refresh_with_authority(key, supplied, evidence, None)
    }

    pub fn refresh_with_authority(
        &self,
        key: &str,
        supplied: Value,
        evidence: &str,
        authorization_evidence: Option<&str>,
    ) -> Result<Value> {
        let mut supplied = canonical(&supplied)?;
        if let Some(reference) = authorization_evidence {
            text(
                Some(&json!(reference)),
                "existing user authorization reference",
            )?;
        }
        text(Some(&json!(evidence)), "reread evidence")?;
        self.transaction(|data|{
            let old=Self::item(data,key)?.clone();
            require(old["claim"].is_null() && !matches!(old["state"].as_str(),Some("done"|"cancelled")),"An active or closed followup cannot be refreshed")?;
            require(supplied["id"]==key,"Refresh must preserve the followup id")?;
            if supplied.get("maintenance").is_some() {
                require(supplied["maintenance"].is_object(), "maintenance metadata must be a mapping")?;
                let same_subjects = |spec: &Value| spec["related"].as_array().map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect::<BTreeSet<_>>());
                let no_delay = if old["spec"].get("maintenance").is_some() {
                    triggers::parse_time(supplied["maintenance"]["due_at"].as_str().unwrap_or(""), "UTC")? <= triggers::parse_time(old["spec"]["maintenance"]["due_at"].as_str().unwrap_or(""), "UTC")?
                } else { false };
                let compatible = no_delay && old["spec"].get("maintenance").is_some()
                    && old["spec"]["scope"] == supplied["scope"] && same_subjects(&old["spec"]) == same_subjects(&supplied)
                    && old["executor"].as_str().unwrap_or("kpopper") == supplied["executor"].as_str().unwrap_or("kpopper")
                    && ["kind", "inspection", "source_id", "timezone", "check_time"].iter().all(|field| old["spec"]["maintenance"][*field] == supplied["maintenance"][*field])
                    && (old["spec"]["maintenance"]["use_policy"] == supplied["maintenance"]["use_policy"] || (old["spec"]["maintenance"]["use_policy"] == "allow_cached_until_expiry" && supplied["maintenance"]["use_policy"] == "require_live"))
                    && (old["spec"]["maintenance"]["evidence_requirement"] == supplied["maintenance"]["evidence_requirement"] || (old["spec"]["maintenance"]["evidence_requirement"] == "host_attested" && supplied["maintenance"]["evidence_requirement"] == "trusted_origin"))
                    && supplied["maintenance"]["cadence_days"].as_u64() <= old["spec"]["maintenance"]["cadence_days"].as_u64()
                    && (old["spec"]["maintenance"]["kind"] == "clock" || supplied["maintenance"]["max_age_hours"].as_f64() <= old["spec"]["maintenance"]["max_age_hours"].as_f64());
                require(compatible || authorization_evidence.is_some(), "Maintenance scope, identity, ownership or evidence policy changed: supply an existing or new user authorization reference; declaration text is not permission")?;
                supplied["maintenance"]["consent_digest"] = json!(crate::maintenance_contract::consent_digest(
                    supplied["maintenance"]["policy_digest"].as_str().unwrap_or(""), supplied["scope"].as_str().unwrap_or(""),
                    &self.location.key, data["config"]["record"].as_str().unwrap())?);
            } else if old["spec"].get("maintenance").is_some() {
                require(authorization_evidence.is_some(), "Removing maintenance requires an existing or new user authorization reference")?;
            }

            Self::admit_maintenance_reference(data, &supplied)?;
            let executor=self.validate_spec(&supplied,data,Some(key))?;
            if supplied.get("maintenance").is_some() { data["version"] = json!(2); }
            let reference=task_reference(supplied.get("task").unwrap_or(&old["task"]).as_str().unwrap_or(""))?;
            require(!data["items"].as_object().unwrap().iter().any(|(other_id,item)|other_id!=key && item["task"]==reference),"This canonical task is already linked")?;
            let graph=self.graph(data)?;
            require(supplied["related"].as_array().unwrap().iter().all(|id|id.as_str().is_some_and(|id|graph.values.contains_key(id))),"Some related graph ids do not exist")?;
            let mut updated=old.clone();
            let item=updated.as_object_mut().unwrap();
            let mut refresh_attempt = json!({"outcome":"refreshed","finished_at":triggers::stamp(self.now()),"evidence":evidence,"previous_spec":old["spec"]});
            if supplied.get("maintenance").is_some() || old["spec"].get("maintenance").is_some() { refresh_attempt["authorization_reference"] = json!(authorization_evidence); }
            item["attempts"].as_array_mut().unwrap().push(refresh_attempt);
            item.insert("spec".into(),supplied.clone()); item.insert("executor".into(),json!(executor)); item.insert("task".into(),json!(reference)); item.insert("task_fingerprint".into(),json!(fingerprint(&reference)?)); item.insert("state".into(),json!("waiting")); item.insert("next_at".into(),Value::Null); item.insert("baseline".into(),Self::baseline(&supplied,&graph)); item.insert("baseline_events".into(),Self::event_values(&supplied,data)?); item.insert("generation".into(),json!(old["generation"].as_u64().unwrap()+1));
            Self::mark_core(item,&supplied,&graph);
            data["items"][key]=updated.clone(); Ok(updated)
        })
    }

    pub fn resolve(&self, key: &str, outcome: &str, evidence: &str) -> Result<Value> {
        self.resolve_with_authority(key, outcome, evidence, None)
    }

    pub fn resolve_with_authority(
        &self,
        key: &str,
        outcome: &str,
        evidence: &str,
        authorization_evidence: Option<&str>,
    ) -> Result<Value> {
        if let Some(reference) = authorization_evidence {
            text(
                Some(&json!(reference)),
                "existing or new user authorization reference",
            )?;
        }
        text(Some(&json!(evidence)), "external outcome evidence")?;
        require(
            ["done", "cancelled"].contains(&outcome),
            "Resolution must be done or cancelled",
        )?;
        self.transaction(|data|{
            let item=Self::item(data,key)?;
            require(item["claim"].is_null(),"Reconcile the active or interrupted run before resolving its task")?;
            if matches!(item["state"].as_str(),Some("done"|"cancelled")) {
                require(item["state"]==outcome,"The obligation is already closed with another outcome")?;
                return Ok(json!({"id":key,"state":outcome,"already_recorded":true}));
            }
            let maintenance = item["spec"].get("maintenance").is_some();
            require(!maintenance || authorization_evidence.is_some(), "Closing maintenance requires an existing or new user authorization reference")?;
            let item=data["items"][key].as_object_mut().unwrap();
            let mut attempt = json!({"outcome":outcome,"evidence":evidence,"finished_at":triggers::stamp(self.now()),"reconciled_external":true});
            if maintenance { attempt["authorization_reference"] = json!(authorization_evidence); }
            item["attempts"].as_array_mut().unwrap().push(attempt);
            item.insert("state".into(),json!(outcome)); Ok(json!({"id":key,"state":outcome}))
        })
    }

    pub fn resume(&self, key: &str, evidence: &str) -> Result<Value> {
        text(Some(&json!(evidence)), "resume evidence")?;
        self.transaction(|data| {
            let item = Self::item(data, key)?;
            require(
                item["claim"].is_null() && item["state"] == "needs_user",
                "Only parked, unclaimed work can be resumed",
            )?;
            let item = data["items"][key].as_object_mut().unwrap();
            item["attempts"].as_array_mut().unwrap().push(
                json!({"outcome":"resumed","evidence":evidence,"at":triggers::stamp(self.now())}),
            );
            item.insert("state".into(), json!("waiting"));
            Ok(json!({"id":key,"state":"waiting","next_at":item["next_at"]}))
        })
    }

    pub fn relocate(&self, record: &Path, evidence: &str) -> Result<Value> {
        self.relocate_with_authority(record, evidence, None)
    }

    pub fn relocate_with_authority(
        &self,
        record: &Path,
        evidence: &str,
        authorization_evidence: Option<&str>,
    ) -> Result<Value> {
        if let Some(reference) = authorization_evidence {
            text(
                Some(&json!(reference)),
                "existing or new user authorization reference",
            )?;
        }
        text(Some(&json!(evidence)), "relocation evidence")?;
        let record = record.canonicalize()?;
        let _lock = self.lock()?;
        let mut data = self.load(true)?.unwrap();
        require(
            !data["items"]
                .as_object()
                .unwrap()
                .values()
                .any(|item| item["spec"].get("maintenance").is_some())
                || authorization_evidence.is_some(),
            "Relocating maintenance requires an existing or new user authorization reference",
        )?;
        let mut probe = data.clone();
        probe["config"]["record"] = json!(record);
        let graph = self.graph(&probe)?;
        require(
            data["daily"]["claim"].is_null()
                && data["items"]
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|item| item["claim"].is_null()),
            "Reconcile all active/interrupted runs before relocating the record",
        )?;
        let related = data["items"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|item| item["spec"]["related"].as_array().unwrap())
            .filter_map(Value::as_str)
            .collect::<BTreeSet<_>>();
        require(
            related.iter().all(|id| graph.values.contains_key(*id)),
            "The new record does not contain the existing related graph ids",
        )?;
        let previous = data["config"].clone();
        data.as_object_mut()
            .unwrap()
            .entry("relocations")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap()
            .push(
                json!({"previous":previous,"at":triggers::stamp(self.now()),"evidence":evidence,"authorization_reference":authorization_evidence}),
            );
        data["config"]["record"] = json!(record);
        data["config"]["workspace"] = json!(self.location.workspace);
        for item in data["items"].as_object_mut().unwrap().values_mut() {
            if item["spec"].get("maintenance").is_some() {
                item["spec"]["maintenance"]["consent_digest"] =
                    json!(crate::maintenance_contract::consent_digest(
                        item["spec"]["maintenance"]["policy_digest"]
                            .as_str()
                            .unwrap(),
                        item["spec"]["scope"].as_str().unwrap(),
                        &self.location.key,
                        record
                            .to_str()
                            .ok_or_else(|| error("record path must be UTF-8"))?
                    )?);
            }
        }
        atomic(
            &self.root.join("followups.previous.yaml"),
            &fs::read(&self.path)?,
        )?;
        Self::promote_timestamp_precision(&mut data);
        atomic_value(&self.path, &data)?;
        self.register()?;
        Ok(data["config"].clone())
    }

    pub fn restore(&self, backup: &Path, evidence: &str) -> Result<Value> {
        text(Some(&json!(evidence)), "restore evidence")?;
        let _lock = self.lock()?;
        let mut recovered = self.load_path(true, backup)?.unwrap();
        let past = triggers::stamp(self.now() - Duration::seconds(1));
        for item in recovered["items"].as_object_mut().unwrap().values_mut() {
            if !item["claim"].is_null() {
                item["claim"]["expires_at"] = json!(past);
            } else if !matches!(item["state"].as_str(), Some("done" | "cancelled")) {
                item["state"] = json!("needs_user");
            }
        }
        if !recovered["daily"]["claim"].is_null() {
            recovered["daily"]["claim"]["expires_at"] = json!(past);
        }
        let quarantine = if self.path.exists() {
            let path = self
                .root
                .join(format!("quarantine-{}.yaml", Uuid::new_v4().simple()));
            atomic(&path, &fs::read(&self.path)?)?;
            Some(path)
        } else {
            None
        };
        recovered.as_object_mut().unwrap().entry("restorations").or_insert_with(||json!([])).as_array_mut().unwrap().push(json!({"at":triggers::stamp(self.now()),"backup":backup.canonicalize()?,"evidence":evidence,"quarantine":quarantine}));
        Self::promote_timestamp_precision(&mut recovered);
        atomic_value(&self.path, &recovered)?;
        self.register()?;
        Ok(
            json!({"restored":self.path,"quarantine":quarantine,"message":"Unfinished work requires reconciliation; interrupted claims remain interrupted."}),
        )
    }

    pub fn status(&self) -> Result<Value> {
        let data = self.load(false)?;
        if let Some(data) = data {
            let daily = &data["daily"];
            let run = if let Some(claim) = daily.get("claim").filter(|v| !v.is_null()) {
                if triggers::parse_time(claim["expires_at"].as_str().unwrap(), "UTC")? > self.now()
                {
                    "running"
                } else {
                    "interrupted"
                }
            } else {
                "idle"
            };
            Ok(
                json!({"configured":true,"ledger":self.path,"suggested_store":null,"config":data["config"],"daily":{"state":if daily["binding"].is_null(){"proposed"}else{daily["binding"]["state"].as_str().unwrap_or("unknown")},"timezone":data["config"]["timezone"],"binding":daily["binding"],"run":run,"claim":daily["claim"],"last_review":daily["receipts"].as_array().and_then(|a|a.last()).cloned()}}),
            )
        } else {
            Ok(
                json!({"configured":false,"ledger":self.path,"suggested_store":self.suggested_store()}),
            )
        }
    }

    pub fn list(&self) -> Result<Value> {
        let data = self.load(true)?.unwrap();
        Ok(
            json!({"items":data["items"].as_object().unwrap().values().map(|item|json!({"id":item["id"],"task":item["task"],"state":item["state"]})).collect::<Vec<_>>()}),
        )
    }
    pub fn show(&self, key: &str) -> Result<Value> {
        Ok(Self::item(&self.load(true)?.unwrap(), key)?.clone())
    }
}

#[cfg(test)]
mod text_contract_tests {
    use super::text;
    use serde_json::json;

    #[test]
    fn raw_length_is_checked_before_python_whitespace_is_stripped() {
        assert!(text(Some(&json!(format!("{}x", " ".repeat(12_000)))), "value").is_err());
        assert!(text(Some(&json!("\u{1c}\u{1d}\u{1e}\u{1f}")), "value").is_err());
        assert_eq!(
            text(Some(&json!("\u{1c}  retained\u{1f}")), "value").unwrap(),
            "retained"
        );
    }

    #[test]
    fn text_limit_counts_unicode_characters_not_encoded_bytes() {
        let value = "日".repeat(12_000);
        assert_eq!(text(Some(&json!(value)), "value").unwrap(), value);
        assert!(text(Some(&json!("日".repeat(12_001))), "value").is_err());
    }
}

#[cfg(test)]
mod fresh_clock_tests {
    use super::Store;
    use chrono::{TimeZone, Utc};
    use serde_json::json;
    use std::{
        fs,
        sync::{Arc, Mutex},
    };

    #[test]
    fn production_open_does_not_freeze_the_clock() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("GROUNDING.yaml"),
            "meta: {name: Current clock}\nknown: {facts.count: {v: 1}}\n",
        )
        .unwrap();
        let store = Store::open(temp.path()).unwrap();
        let before = store.now();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_ne!(
            store.now(),
            before,
            "a retained production store must reread trusted time"
        );
    }

    #[test]
    fn injected_clock_is_reread_for_each_observation() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(
            workspace.join("PROVENANCE.yaml"),
            "meta: {name: Clock fixture, updated: 2026-09-10}\nknown: {facts.count: {v: 1}}\n",
        )
        .unwrap();
        let state = temp.path().join("state");
        let initial = Utc.with_ymd_and_hms(2026, 9, 10, 12, 0, 0).unwrap();
        let now = Arc::new(Mutex::new(initial));
        let injected = now.clone();
        let store =
            Store::with_clock_and_state(&workspace, state, move || *injected.lock().unwrap())
                .unwrap();
        store.setup(None, "UTC", None, true).unwrap();
        let report = json!({
            "ref":"clock-fixture@inspection",
            "value":{"revision":"current"},
            "observed_at":"2026-09-10T12:00:01Z",
            "evidence":"evidence://clock-fixture"
        });
        assert!(store.observe(report.clone()).is_err());

        *now.lock().unwrap() = Utc.with_ymd_and_hms(2026, 9, 10, 12, 0, 2).unwrap();
        assert_eq!(
            store.observe(report).unwrap()["observed_at"],
            "2026-09-10T12:00:01Z"
        );
    }
}

#[cfg(test)]
mod maintenance_calendar_tests {
    use super::maintenance_retry_at;
    use chrono::{TimeZone, Utc};

    #[test]
    fn retry_times_resolve_prague_overlap_and_gap_consistently() {
        let overlap_eve = Utc.with_ymd_and_hms(2026, 10, 24, 21, 55, 0).unwrap();
        let gap_eve = Utc.with_ymd_and_hms(2026, 3, 28, 22, 55, 0).unwrap();

        assert_eq!(
            maintenance_retry_at(overlap_eve, "Europe/Prague", "02:30").as_deref(),
            Some("2026-10-25T00:30:00Z")
        );
        assert_eq!(
            maintenance_retry_at(gap_eve, "Europe/Prague", "02:30").as_deref(),
            Some("2026-03-29T01:00:00Z")
        );
    }
}

#[cfg(test)]
mod scoped_continuity_tests {
    use super::*;
    use chrono::TimeZone;
    #[test]
    fn closure_limit_is_explicit_unknown_even_when_a_policy_cannot_be_reached() {
        let dependencies = (0..1001).map(|i| format!("fact.{i}")).collect::<Vec<_>>();
        let snapshot = ReadContinuity {nodes:BTreeMap::from([("consumer".into(), crate::maintenance_assessment::Node {dependencies, ..Default::default()})]),
            obligations:vec![],captured_identity:"record".into(),live_identity:"record".into(),assessed_at:"2026-10-06T12:00:00Z".into()};
        let result = snapshot.for_subjects(&["consumer".into()]).unwrap();
        assert_eq!(result["declared_closure_complete"], false);
        assert_eq!(result["scope_issue"], "declared_closure_limit");
        assert_eq!(result["captured_record_current_health"], "unknown_declared_closure");
    }

    #[test]
    fn live_health_cannot_bless_an_old_capture_and_unrelated_or_retired_reads_are_quiet() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("GROUNDING.yaml"), "meta:\n  name: Continuity scope\nknown:\n  fact.value: {v: 1}\n  fact.other: {v: 2}\n").unwrap();
        let now = Utc.with_ymd_and_hms(2026, 10, 6, 12, 0, 0).unwrap();
        let store = Store::at_in_state(&workspace, &temp.path().join("state"), now).unwrap();
        store.setup(None, "UTC", None, true).unwrap();
        let declaration = json!({"schema":"kpopper.maintenance-declaration/v1","kind":"clock","id":"clock-check","title":"Clock check","why":"Current clock","how":"Read clock","scope":"Read only","related":["fact.value"],"cadence_days":1,"timezone":"UTC","check_time":"09:00","use_policy":"require_live","evidence_requirement":"trusted_clock","deadline":{"utc":"2026-10-05T09:00:00Z"}});
        store.add(crate::maintenance_contract::compile(&declaration).unwrap()["spec"].clone()).unwrap();
        let captured = store.graph(&store.load(true).unwrap().unwrap()).unwrap().record_identity;
        assert_eq!(store.scoped_read_continuity(&["fact.value".into()], &captured, &workspace.join("GROUNDING.yaml")).unwrap().unwrap()["record_identity_match"], true);
        fs::write(workspace.join("GROUNDING.yaml"), "meta:\n  name: Continuity scope\nknown:\n  fact.value: {v: 3}\n  fact.other: {v: 2}\n").unwrap();
        let stale = store.scoped_read_continuity(&["fact.value".into()], &captured, &workspace.join("GROUNDING.yaml")).unwrap().unwrap();
        assert_eq!(stale["record_identity_match"], false);
        assert_eq!(stale["captured_record_current_health"], "unknown_record_identity_mismatch");
        assert!(store.scoped_read_continuity(&["fact.other".into()], &captured, &workspace.join("GROUNDING.yaml")).unwrap().is_none());
        store.resolve_with_authority("clock-check", "cancelled", "fixture://closed", Some("fixture://user-closed")).unwrap();
        assert!(store.scoped_read_continuity(&["fact.value".into()], &captured, &workspace.join("GROUNDING.yaml")).unwrap().is_none());
    }
}

#[cfg(test)]
mod codex_hook_stamp_tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn quiet_stamp_expires_on_time_task_or_source_change() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("project");
        fs::create_dir(&work).unwrap();
        let record = work.join("GROUNDING.yaml");
        fs::write(&record, "known:\n  p.pin: {v: 42}\n").unwrap();
        let state = dir.path().join("private");
        let now = Utc.with_ymd_and_hms(2026, 12, 7, 12, 0, 0).unwrap();
        let store = Store::at_in_state(&work, &state, now).unwrap();
        store.setup(None, "UTC", None, true).unwrap();
        let file = work.join("check.txt");
        fs::write(&file, "check pin").unwrap();
        store
            .add(
                json!({"id":"schedule","task":file,"title":"Check pin","why":"Review pin.",
            "how":"Inspect source.","scope":"fixture","related":["p.pin"],
            "when":{"at":"2026-12-07T12:01:00Z"}}),
            )
            .unwrap();
        let data = store.load(true).unwrap().unwrap();
        let (_, stamp) = store.scan_for_hook(&data).unwrap();
        let stamp = stamp.expect("simple watched source is cacheable");
        assert!(stamp.current(&store, &data).unwrap());
        let later = Store::at_in_state(&work, &state, now + Duration::minutes(1)).unwrap();
        assert!(!stamp.current(&later, &data).unwrap());
        fs::write(&file, "new action").unwrap();
        assert!(!stamp.current(&store, &data).unwrap());
        fs::write(&file, "check pin").unwrap();
        fs::write(&record, "known:\n  p.pin: {v: 43}\n").unwrap();
        assert!(!stamp.current(&store, &data).unwrap());
    }
}
