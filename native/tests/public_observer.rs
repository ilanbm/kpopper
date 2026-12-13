use kpop_native::public_observer;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

struct Fixture {
    work: tempfile::TempDir,
    transcript: PathBuf,
    child: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        Self::setup(false)
    }
    fn setup(registered: bool) -> Self {
        Self::setup_mode(registered, true)
    }
    fn setup_mode(registered: bool, capture_at_start: bool) -> Self {
        let f = Self::with_child_path(None);
        f.run(
            &[
                "enable",
                "--authority-ref",
                "disposable fixture authorization",
            ],
            None,
            true,
        );
        if registered {
            f.register();
        }
        if capture_at_start {
            f.hook();
        }
        f
    }
    fn unconfigured() -> Self {
        Self::with_child_path(Some("/root/observer"))
    }
    fn with_child_path(agent_path: Option<&str>) -> Self {
        let work = tempfile::tempdir().unwrap();
        fs::write(
            work.path().join("GROUNDING.yaml"),
            "known:\n  seed: {v: 1}\n",
        )
        .unwrap();
        let sessions = work.path().join("home/sessions");
        fs::create_dir_all(&sessions).unwrap();
        let transcript = sessions.join("rollout-primary.jsonl");
        let child = sessions.join("rollout-observer.jsonl");
        fs::write(&transcript, format!("{}\n", json!({"type":"session_meta","payload":{"id":"primary","model_provider":"openai","source":"cli"}}))).unwrap();
        let mut spawn = json!({"parent_thread_id":"primary"});
        if let Some(path) = agent_path {
            spawn["agent_path"] = json!(path);
        }
        fs::write(&child, format!("{}\n{}\n",
            json!({"type":"session_meta","payload":{"id":"observer","model_provider":"openai","source":{"subagent":{"thread_spawn":spawn}}}}),
            json!({"type":"turn_context","payload":{"model":"gpt-6-luna","effort":"high"}}))).unwrap();
        let f = Self {
            work,
            transcript,
            child,
        };
        f.append("First durable fixture fact.");
        f
    }
    fn append(&self, text: &str) {
        writeln!(fs::OpenOptions::new().append(true).open(&self.transcript).unwrap(), "{}",
            json!({"type":"response_item","timestamp":"2026-10-27T10:00:00Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}})).unwrap();
    }
    fn run(&self, args: &[&str], input: Option<Value>, success: bool) -> Value {
        let mut child = Command::new(env!("CARGO_BIN_EXE_kpop"))
            .arg("observer")
            .args(args)
            .current_dir(self.work.path())
            .env("CODEX_HOME", self.work.path().join("home"))
            .env("XDG_STATE_HOME", self.work.path().join("state"))
            .env("TMPDIR", self.work.path())
            .env_remove("CODEX_THREAD_ID")
            .env_remove("KPOPPER_AGENT_SESSION")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(input) = input {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.to_string().as_bytes())
                .unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert_eq!(
            out.status.success(),
            success,
            "{args:?}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if out.stdout.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&out.stdout).unwrap()
        }
    }
    fn hook(&self) -> Value {
        self.run(&["hook"], Some(json!({"session_id":"primary","transcript_path":self.transcript,"hook_event_name":"SessionStart","source":"startup"})), true)
    }
    fn status(&self) -> Value {
        self.run(&["status", "--primary", "primary"], None, true)["value"].clone()
    }
    fn handoff(&self, turn: &str) -> Vec<u8> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_kpop"))
            .args(["session-context", "--host", "codex", "--event", "PostToolUse"])
            .current_dir(self.work.path())
            .env("XDG_STATE_HOME", self.work.path().join("state"))
            .env("TMPDIR", self.work.path())
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().unwrap();
        child.stdin.take().unwrap().write_all(json!({"cwd":self.work.path(),
            "session_id":"primary", "turn_id":turn}).to_string().as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        output.stdout
    }
    fn register(&self) {
        self.register_as("observer");
    }
    fn register_as(&self, observer: &str) {
        self.run(
            &[
                "register",
                "--primary",
                "primary",
                "--observer",
                observer,
                "--primary-rollout",
                self.transcript.to_str().unwrap(),
                "--observer-rollout",
                self.child.to_str().unwrap(),
                "--effort",
                "high",
            ],
            None,
            true,
        );
    }
    fn claim(&self) -> Value {
        self.claim_for("observer")
    }
    fn claim_for(&self, observer: &str) -> Value {
        self.run(
            &[
                "claim",
                "--primary",
                "primary",
                "--observer",
                observer,
                "--wait-seconds",
                "0",
            ],
            None,
            true,
        )["value"]
            .clone()
    }
    fn complete(&self, claimed: &Value, outcome: &str) {
        let ids = claimed["claim"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        let mut args = vec![
            "complete",
            "--claim-file",
            claimed["claim_file"].as_str().unwrap(),
            "--outcome",
            outcome,
            "--reason",
            "fixture disposition",
            "--event-ids",
        ];
        args.extend(ids);
        self.run(&args, None, true);
    }
}

#[test]
fn status_of_unconfigured_record_reports_the_default_without_creating_state() {
    let work = tempfile::tempdir().unwrap();
    let record = work.path().join("GROUNDING.yaml");
    fs::write(&record, "known:\n  seed: {v: 1}\n").unwrap();
    for path in [None, Some(&record)] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_kpop"));
        cmd.args(["observer", "status", "--primary", "fresh"]);
        if let Some(record) = path {
            cmd.arg("--record").arg(record);
        }
        let output = cmd
            .current_dir(work.path())
            .env("XDG_STATE_HOME", work.path().join("state"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["value"]["enabled"], true);
        assert_eq!(value["value"]["state"], "missing");
        assert!(value["value"]["authority_ref"].is_null());
        assert_eq!(value["value"]["attention"], json!([]));
        assert!(value["value"]["capture_gap"].is_null());
        assert!(!work.path().join("state").exists());
        assert!(!work.path().join(".kpopper/project.lock").exists());
    }
}

#[test]
fn codex_default_hands_off_the_opening_fact_with_session_scoped_authority() {
    let f = Fixture::unconfigured();
    assert!(f.hook().to_string().contains("bootstrap or recover"));
    assert_eq!(f.status()["pending_events"], 0);
    let fallback = String::from_utf8(f.handoff("awaiting")).unwrap();
    assert!(
        fallback.contains("record skill") && fallback.contains("If no worker"),
        "{fallback}"
    );
    let args = [
        "register",
        "--primary",
        "primary",
        "--observer",
        "observer",
        "--effort",
        "high",
    ];
    let refused = f.run(&args, None, false);
    assert!(refused.to_string().contains("authority"), "{refused}");
    let mut authorized = args.to_vec();
    authorized.extend([
        "--authority-ref",
        "user instruction to maintain this fixture",
        "--include-since-bootstrap",
    ]);
    f.run(&authorized, None, true);
    assert!(
        f.claim()["claim"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["text"] == "First durable fixture fact.")
    );
    assert!(f.handoff("delegated").is_empty());
    let other = f.run(&["status", "--primary", "other"], None, true);
    assert!(other["value"]["authority_ref"].is_null());
}

#[test]
fn an_undecided_session_resumes_from_its_new_boundary_on_either_rollout() {
    for replacement in [false, true] {
        let f = Fixture::unconfigured();
        f.hook();
        f.append("Before resuming without delegated authority.");
        let transcript = if replacement {
            let day = f.child.parent().unwrap().join("2026/11/30");
            fs::create_dir_all(&day).unwrap();
            let path = day.join("rollout-resumed-primary.jsonl");
            fs::copy(&f.transcript, &path).unwrap();
            path
        } else {
            f.transcript.clone()
        };
        let resumed = json!({"session_id":"primary","transcript_path":transcript,
            "hook_event_name":"SessionStart","source":"resume"});
        assert!(
            f.run(&["hook"], Some(resumed), true)
                .to_string()
                .contains("bootstrap or recover")
        );
        writeln!(fs::OpenOptions::new().append(true).open(&transcript).unwrap(), "{}",
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"After the resumed boundary."}]}})).unwrap();
        f.run(
            &[
                "register",
                "--primary",
                "primary",
                "--observer",
                "observer",
                "--effort",
                "high",
                "--primary-rollout",
                transcript.to_str().unwrap(),
                "--authority-ref",
                "policy for the resumed work",
                "--include-since-bootstrap",
            ],
            None,
            true,
        );
        let claim = f.claim();
        let events = claim["claim"]["events"].as_array().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["text"], "After the resumed boundary.");
        assert!(f.status()["capture_gap"].is_null());
    }
}

#[test]
fn another_native_child_cannot_take_the_default_observers_delegation() {
    let f = Fixture::with_child_path(Some("/root/reviewer"));
    f.hook();
    let refused = f.run(
        &[
            "register",
            "--primary",
            "primary",
            "--observer",
            "observer",
            "--effort",
            "high",
            "--authority-ref",
            "fixture instructions",
            "--include-since-bootstrap",
        ],
        None,
        false,
    );
    assert!(
        refused
            .to_string()
            .contains("verified native observer task")
    );
    assert!(f.status()["registration"].is_null());
    assert!(f.status()["authority_ref"].is_null());
    assert_eq!(f.status()["pending_events"], 0);
}

#[test]
fn default_activation_on_resume_starts_at_the_current_boundary() {
    let f = Fixture::unconfigured();
    let resumed = json!({"session_id":"primary","transcript_path":f.transcript,
        "hook_event_name":"SessionStart","source":"resume"});
    assert!(
        f.run(&["hook"], Some(resumed), true)
            .to_string()
            .contains("bootstrap or recover")
    );
    f.append("New fact after resuming.");
    f.run(
        &[
            "register",
            "--primary",
            "primary",
            "--observer",
            "observer",
            "--effort",
            "high",
            "--include-since-bootstrap",
            "--authority-ref",
            "maintenance instructions",
        ],
        None,
        true,
    );
    let claim = f.claim();
    let texts: Vec<_> = claim["claim"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["New fact after resuming."]);
}

#[test]
fn default_startup_retries_an_unfinished_header_without_losing_the_opening_message() {
    let f = Fixture::unconfigured();
    let initial = fs::read(&f.transcript).unwrap();
    fs::write(&f.transcript, b"{").unwrap();
    assert!(f.hook().is_null());
    fs::write(&f.transcript, initial).unwrap();
    let prompt = json!({"session_id":"primary","transcript_path":f.transcript,"hook_event_name":"UserPromptSubmit"});
    assert!(
        f.run(&["hook"], Some(prompt), true)
            .to_string()
            .contains("bootstrap or recover")
    );
    assert_eq!(f.status()["pending_events"], 0);
    f.run(
        &[
            "register",
            "--primary",
            "primary",
            "--observer",
            "observer",
            "--effort",
            "high",
            "--include-since-bootstrap",
            "--authority-ref",
            "user maintenance instructions",
        ],
        None,
        true,
    );
    assert_eq!(
        f.claim()["claim"]["events"][0]["text"],
        "First durable fixture fact."
    );
}

#[test]
fn concurrent_default_sessions_open_separate_bootstraps_on_one_record() {
    let f = Fixture::unconfigured();
    let other = f.transcript.with_file_name("rollout-other.jsonl");
    fs::write(
        &other,
        format!(
            "{}\n",
            json!({"type":"session_meta","payload":{"id":"other","source":"cli"}})
        ),
    )
    .unwrap();
    let other_start = json!({"session_id":"other","transcript_path":other,"hook_event_name":"SessionStart","source":"startup"});
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| f.hook());
        let second = f.run(&["hook"], Some(other_start), true);
        (first.join().unwrap(), second)
    });
    assert!(
        first.to_string().contains("bootstrap or recover"),
        "{first}"
    );
    assert!(
        second.to_string().contains("bootstrap or recover"),
        "{second}"
    );
    f.run(
        &[
            "register",
            "--primary",
            "primary",
            "--observer",
            "observer",
            "--effort",
            "high",
            "--authority-ref",
            "instructions for primary",
        ],
        None,
        true,
    );
    let other_status = f.run(&["status", "--primary", "other"], None, true);
    assert_eq!(other_status["value"]["pending_events"], 0);
    assert!(other_status["value"]["authority_ref"].is_null());
    assert!(other_status["value"]["registration"].is_null());
}

#[test]
fn first_default_capture_must_match_the_attested_parent_before_publishing_authority() {
    let f = Fixture::unconfigured();
    f.hook();
    let copy = f.transcript.with_file_name("copy-primary.jsonl");
    fs::copy(&f.transcript, &copy).unwrap();
    let result = f.run(
        &[
            "register",
            "--primary",
            "primary",
            "--observer",
            "observer",
            "--effort",
            "high",
            "--authority-ref",
            "fixture project instructions",
            "--primary-rollout",
            copy.to_str().unwrap(),
        ],
        None,
        false,
    );
    assert!(
        result
            .to_string()
            .contains("bootstrap and attested parent transcripts differ")
    );
    assert!(f.status()["registration"].is_null());
    assert!(f.status()["authority_ref"].is_null());
    assert_eq!(f.status()["pending_events"], 0);
}

#[test]
fn a_late_authority_excludes_earlier_text_on_the_same_primary() {
    let f = Fixture::unconfigured();
    f.hook();
    f.append("Before limited permission.");
    let register = [
        "register",
        "--primary",
        "primary",
        "--observer",
        "observer",
        "--effort",
        "high",
        "--authority-ref",
        "user permits future observations",
    ];
    f.run(&register, None, true);
    assert!(f.claim()["claim"].is_null());
    f.append("After limited permission.");
    f.hook();
    let claim = f.claim();
    assert_eq!(
        claim["claim"]["events"][0]["text"],
        "After limited permission."
    );
    f.run(&register, None, true);
    assert_eq!(f.claim()["claim"]["token"], claim["claim"]["token"]);
}

#[test]
fn explicit_record_enable_does_not_capture_an_earlier_default_session() {
    let f = Fixture::unconfigured();
    f.hook();
    f.append("Before the record-wide grant.");
    f.run(
        &["enable", "--authority-ref", "new standing permission"],
        None,
        true,
    );
    f.run(
        &["hook"],
        Some(
            json!({"session_id":"primary","transcript_path":f.transcript,
        "hook_event_name":"UserPromptSubmit"}),
        ),
        true,
    );
    assert_eq!(f.status()["pending_events"], 0);
    assert!(f.status()["capture_gap"].is_null());
    f.register();
    f.append("After the record-wide grant.");
    f.hook();
    assert_eq!(
        f.claim()["claim"]["events"][0]["text"],
        "After the record-wide grant."
    );
}

#[test]
fn explicit_disable_before_first_codex_session_wins_over_the_default() {
    let f = Fixture::unconfigured();
    f.run(&["disable"], None, true);
    assert!(f.hook().is_null());
    assert_eq!(f.status()["enabled"], false);
    assert_eq!(f.status()["pending_events"], 0);
}

#[test]
fn registered_worker_can_page_long_messages_without_repeating_the_opening() {
    let f = Fixture::new();
    let registration = f.run(
        &[
            "register",
            "--compact",
            "--primary",
            "primary",
            "--observer",
            "observer",
            "--primary-rollout",
            f.transcript.to_str().unwrap(),
            "--observer-rollout",
            f.child.to_str().unwrap(),
            "--effort",
            "high",
        ],
        None,
        true,
    );
    let status = f.run(&["status", "--primary", "primary"], None, true);
    let value = &registration["value"];
    assert_eq!(value.as_object().unwrap().len(), 3);
    for field in ["registration", "generation", "state"] {
        assert_eq!(value[field], status["value"][field]);
    }
    let first = "# AGENTS.md instructions for the project\n".repeat(720);
    let correction = "Prior value superseded by the signed decision.";
    let message = format!("{first}{correction}");
    f.append(&message);
    writeln!(fs::OpenOptions::new().append(true).open(&f.transcript).unwrap(), "{}",
        json!({"type":"response_item","timestamp":"2026-11-30T10:00:00Z",
               "payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":message}]}})).unwrap();
    f.hook();
    let base = [
        "claim",
        "--compact",
        "--primary",
        "primary",
        "--observer",
        "observer",
        "--wait-seconds",
        "0",
    ];
    let plain = f.run(&base, None, true);
    let mut args = base.to_vec();
    args.push("--preview-messages");
    let bounded = f.run(&args, None, true);
    for role in ["user", "assistant"] {
        let original = plain["value"]["claim"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["role"] == role && e["text"] == message)
            .unwrap();
        let preview = bounded["value"]["claim"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == original["id"])
            .unwrap();
        assert!(preview.get("text").is_none());
        assert_eq!(preview["text_bytes"], message.len());
        assert!(preview["preview"].as_str().unwrap().len() <= 512);
        let read = f.run(
            &[
                "read",
                "--claim-file",
                bounded["value"]["claim_file"].as_str().unwrap(),
                "--event-id",
                preview["id"].as_str().unwrap(),
                "--find",
                correction,
            ],
            None,
            true,
        );
        assert_eq!(read["value"]["match_offset"], first.len());
        assert_eq!(read["value"]["source_sha256"], original["source_sha256"]);
        assert_eq!(read["value"]["text_sha256"], preview["text_sha256"]);
    }
}

#[test]
fn compact_claim_keeps_deep_tool_evidence_readable_with_its_original_provenance() {
    let f = Fixture::setup(true);
    let decision = "החלטה מאושרת: רציף שבע";
    let text = format!(
        "{}{}\n{}",
        "routine check\n".repeat(730),
        decision,
        "later note\n".repeat(190)
    );
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(&f.transcript)
            .unwrap(),
        "{}",
        json!({
            "type":"response_item", "timestamp":"2026-11-30T10:00:00Z",
            "payload":{"type":"function_call_output","call_id":"inspection","output":text}
        })
    )
    .unwrap();
    f.hook();
    let value = f.run(
        &[
            "claim",
            "--compact",
            "--primary",
            "primary",
            "--observer",
            "observer",
            "--wait-seconds",
            "0",
        ],
        None,
        true,
    )["value"]
        .clone();
    let claim_file = value["claim_file"].as_str().unwrap();
    let events = value["claim"]["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["text"] == "First durable fixture fact.")
    );
    let preview = events.iter().find(|event| event["role"] == "tool").unwrap();
    assert!(preview.get("text").is_none());
    assert!(preview["preview"].as_str().unwrap().len() <= 512);
    assert!(!preview.to_string().contains(decision));
    assert_eq!(preview["text_bytes"], text.len());
    let id = preview["id"].as_str().unwrap();
    let read = f.run(
        &[
            "read",
            "--claim-file",
            claim_file,
            "--event-id",
            id,
            "--find",
            decision,
            "--limit",
            "128",
        ],
        None,
        true,
    )["value"]
        .clone();
    assert_eq!(read["match_offset"], text.find(decision).unwrap());
    let start = read["offset"].as_u64().unwrap() as usize;
    let end = read["end_offset"].as_u64().unwrap() as usize;
    assert_eq!(read["text"], &text[start..end]);
    assert!(read["text"].as_str().unwrap().contains(decision));
    let short_match = f.run(
        &[
            "read",
            "--claim-file",
            claim_file,
            "--event-id",
            id,
            "--find",
            "החלטה",
            "--limit",
            "128",
        ],
        None,
        true,
    );
    assert!(
        short_match["value"]["text"]
            .as_str()
            .unwrap()
            .contains(decision)
    );
    for key in [
        "source_identity",
        "start_byte",
        "end_byte",
        "source_sha256",
        "text_sha256",
        "truncated",
        "redacted",
    ] {
        assert_eq!(read[key], preview[key], "{key}");
    }
    let full = f.claim();
    assert_eq!(
        full["claim"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id)
            .unwrap()["text"],
        text
    );
    let not_found = f.run(
        &[
            "read",
            "--claim-file",
            claim_file,
            "--event-id",
            id,
            "--find",
            "not an inspection row",
        ],
        None,
        true,
    );
    assert!(not_found["value"]["match_offset"].is_null());
    assert_eq!(not_found["value"]["searched_to"], text.len());
    let split_character = (text.find(decision).unwrap() + 1).to_string();
    f.run(
        &[
            "read",
            "--claim-file",
            claim_file,
            "--event-id",
            id,
            "--offset",
            &split_character,
        ],
        None,
        false,
    );
    f.run(
        &["read", "--claim-file", claim_file, "--event-id", "absent"],
        None,
        false,
    );
    f.run(
        &[
            "complete",
            "--claim-file",
            claim_file,
            "--event-ids",
            id,
            "--outcome",
            "quiet",
            "--reason",
            "fixture",
        ],
        None,
        true,
    );
    // The file still exists for the uncompleted message. A terminal event no longer has a detail read.
    assert!(std::path::Path::new(claim_file).is_file());
    f.run(
        &["read", "--claim-file", claim_file, "--event-id", id],
        None,
        false,
    );
}

#[test]
fn hook_in_a_never_enabled_workspace_creates_no_project_or_observer_state() {
    let fixture = Fixture::new();
    let work = tempfile::tempdir().unwrap();
    let state = fixture.work.path().join("state");
    assert!(state.join("kpopper/ingestion").is_dir());
    let mut child = Command::new(env!("CARGO_BIN_EXE_kpop"))
        .args(["observer", "hook"])
        .current_dir(work.path())
        .env("XDG_STATE_HOME", state)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"session_id":"new","hook_event_name":"SessionStart"}"#)
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success() && output.stdout.is_empty());
    assert_eq!(fs::read_dir(work.path()).unwrap().count(), 0);
}

#[test]
fn registration_finds_a_unique_native_rollout_for_each_session_id() {
    let f = Fixture::new();
    let day = f.work.path().join("home/sessions/2026/11/30");
    fs::create_dir_all(&day).unwrap();
    let child_path = day.join("rollout-2026-11-30T09-00-00-observer.jsonl");
    fs::rename(&f.child, &child_path).unwrap();
    let other = day.join("rollout-2026-11-30T10-00-00-observer.jsonl");
    fs::copy(&child_path, &other).unwrap();
    let args = [
        "register",
        "--primary",
        "primary",
        "--observer",
        "observer",
        "--effort",
        "high",
    ];
    let refused = f.run(&args, None, false);
    assert!(
        refused.to_string().contains("ambiguous native rollout"),
        "{refused}"
    );
    assert!(f.status()["registration"].is_null());
    fs::remove_file(other).unwrap();
    f.run(&args, None, true);
    assert_eq!(f.status()["registration"]["observer_id"], "observer");
    assert!(!f.claim()["claim"].is_null());
}

#[test]
fn live_attestation_failure_revokes_registration_and_offers_recovery() {
    let f = Fixture::setup(true);
    writeln!(
        fs::OpenOptions::new().append(true).open(&f.child).unwrap(),
        "{}",
        json!({"type":"turn_context","payload":{"model":"gpt-5-mini","effort":"high"}})
    )
    .unwrap();
    f.run(
        &[
            "claim",
            "--primary",
            "primary",
            "--observer",
            "observer",
            "--wait-seconds",
            "0",
        ],
        None,
        false,
    );
    let status = f.status();
    assert_eq!(status["registration"], Value::Null);
    assert_eq!(status["blocker"], "observer_attestation_failed");
    assert_eq!(status["bootstrap_required"], true);
    assert_eq!(status["pending_events"], 1);
    let text = f.hook().to_string();
    assert!(text.contains("attestation failed"), "{text}");
    assert!(!text.contains("delegated to the attested native observer"));
}

#[test]
fn passive_lifecycle_capture_does_not_consume_bootstrap_notice() {
    let f = Fixture::setup_mode(false, false);
    f.append("passive lifecycle capture fixture event");
    let payload = |event| json!({"session_id":"primary", "transcript_path":f.transcript,
        "cwd":f.work.path(), "hook_event_name":event});
    let passive = f.run(&["hook"], Some(payload("PostCompact")), true);
    assert!(passive.is_null());
    let active = f.run(&["hook"], Some(payload("UserPromptSubmit")), true);
    let message = active["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(message.contains("bootstrap or recover"), "{message}");
    let executable = fs::canonicalize(env!("CARGO_BIN_EXE_kpop")).unwrap();
    let expected = format!("canonical running kpop executable {:?}", executable.to_string_lossy());
    assert!(message.contains(&expected), "{message}");
}

#[test]
fn bootstrap_hands_off_verification_without_a_routine_success_notice() {
    let f = Fixture::setup_mode(false, false);
    let bootstrap = f.hook();
    assert!(bootstrap.to_string().contains("single spawn completes your handoff"));
    assert!(f.handoff("after-spawn-before-registration").is_empty());
    f.register();
    f.append("New source for the worker.");
    assert!(f.hook().is_null());
    assert!(f.handoff("after-registration").is_empty());
    f.run(&["disable"], None, true);
    assert!(!f.handoff("opted-out").is_empty());
}

#[test]
fn post_spawn_handoff_only_marks_the_successful_native_observer_handle_once() {
    let f = Fixture::setup_mode(false, false);
    f.hook();
    let after = |name: &str, target: &str, result: Value| {
        f.run(&["hook"], Some(json!({"cwd":f.work.path(),"transcript_path":f.transcript,
            "session_id":"primary","hook_event_name":"PostToolUse","tool_name":name,
            "tool_input":{"task_name":target,"model":"gpt-6-luna"},"tool_response":result})), true)
    };
    let handle = json!({"task_name":"/root/observer"});
    assert!(after("list_agents","observer",handle.clone()).is_null());
    assert!(after("spawn_agent","other",handle.clone()).is_null());
    assert!(after("spawn_agent","observer",json!({"error":"unavailable"})).is_null());
    assert!(after("spawn_agent","observer",json!({"task_name":"/root/other"})).is_null());
    let actual = after("collaborationspawn_agent","observer",Value::String(handle.to_string()));
    assert!(actual.to_string().contains("Observer handoff complete"), "{actual}");
    assert!(after("spawn_agent","observer",handle).is_null());
}

#[test]
fn direct_messages_are_scoped_to_the_healthy_observer_and_allow_replies_to_its_blocker() {
    use fs2::FileExt;
    use kpop_native::{observer_contract::Claim, observer_store::Store};
    let mut f = Fixture::setup_mode(false, false);
    let observer_id = "d5789a88-bfed-40b3-9242-af2684b11a66";
    let mut child: Vec<Value> = fs::read_to_string(&f.child).unwrap().lines()
        .map(|line| serde_json::from_str(line).unwrap()).collect();
    child[0]["payload"]["id"] = json!(observer_id);
    child[0]["payload"]["source"]["subagent"]["thread_spawn"]["agent_path"] = json!("/root/observer");
    let lines: Vec<_> = child.iter().map(Value::to_string).collect();
    let path = f.child.with_file_name(format!("rollout-{observer_id}.jsonl"));
    fs::rename(&f.child, &path).unwrap();
    f.child = path;
    fs::write(&f.child, format!("{}\n", lines.join("\n"))).unwrap();
    f.append("A second event can ask the primary for a decision.");
    f.hook();
    let before = |tool: &str, target: &str, child: bool| {
        let mut event = json!({"cwd": f.work.path(), "session_id":"primary",
            "hook_event_name":"PreToolUse","tool_name":tool,"tool_input":{"target":target}});
        if child { event["agent_id"]=json!("observer"); }
        f.run(&["hook"], Some(event), true)
    };
    let send = "collaborationsend_message";
    assert!(before(send,"observer",false).is_null());
    f.register_as(observer_id);
    assert_eq!(before(send,observer_id,false)["hookSpecificOutput"]["permissionDecision"],"deny");
    assert_eq!(before(send,"observer",false)["hookSpecificOutput"]["permissionDecision"],"deny");
    assert_eq!(before(send,"/root/observer",false)["hookSpecificOutput"]["permissionDecision"],"deny");
    assert!(before(send,"reviewer",false).is_null());
    assert!(before(send,"/root",true).is_null());
    assert!(before("collaborationlist_agents","observer",false).is_null());
    let leased = f.claim_for(observer_id);
    let claim: Claim = serde_json::from_value(leased["claim"].clone()).unwrap();
    let path = std::path::Path::new(leased["claim_file"].as_str().unwrap());
    let layout = path.parent().unwrap().parent().unwrap();
    let store = Store::existing(&f.work.path().join("GROUNDING.yaml"), Some(layout), f.work.path())
        .unwrap().unwrap();
    let event = &claim.events[0];
    let report = json!({"report":{},"selections":[{"event_id":event.id,"quote":event.text}]});
    store.submit(&claim, std::slice::from_ref(&event.id), 0, &report, |_| {
        assert_eq!(f.status()["state"], "busy");
        assert_eq!(before(send,observer_id,false)["hookSpecificOutput"]["permissionDecision"], "deny");
        Ok(json!({"state":"applied"}))
    }).unwrap();

    f.complete(&f.claim_for(observer_id), "needs_primary");
    let writer = fs::OpenOptions::new().read(true).write(true).open(path.with_file_name("writer.lock")).unwrap();
    writer.lock_exclusive().unwrap();
    assert_eq!(f.status()["state"], "busy");
    assert!(before(send,"observer",false).is_null());
    drop(writer);
    f.run(&["disable"],None,true);
    assert!(before(send,"observer",false).is_null());
}

#[test]
fn unverified_symbolic_worker_name_is_allowed() {
    let f = Fixture::setup(true);
    let event = json!({"cwd":f.work.path(),"session_id":"primary","hook_event_name":"PreToolUse",
        "tool_name":"send_message","tool_input":{"target":"observer"}});
    assert!(f.run(&["hook"],Some(event),true).is_null());
}

#[test]
fn an_event_handed_back_to_the_primary_does_not_end_routine_delegation() {
    let f = Fixture::setup(true);
    assert!(f.handoff("turn-after-capture").is_empty());
    f.complete(&f.claim(), "needs_primary");
    assert_eq!(f.status()["blocker"], "observer_needs_primary");
    f.append("Another authorized observation for the same worker.");
    f.hook();
    assert!(!f.claim()["claim"].is_null());
    assert!(f.handoff("turn-after-event-attention").is_empty());
}

#[test]
fn hook_uses_payload_workspace_when_process_starts_elsewhere() {
    let f = Fixture::new();
    f.append("capture via payload workspace");
    let other = tempfile::tempdir().unwrap();
    let payload = json!({"session_id":"primary", "transcript_path":f.transcript,
        "cwd":f.work.path(), "hook_event_name":"PostToolUse"});
    let mut child = Command::new(env!("CARGO_BIN_EXE_kpop"))
        .args(["observer", "hook"])
        .current_dir(other.path())
        .env("XDG_STATE_HOME", f.work.path().join("state"))
        .env("TMPDIR", f.work.path())
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(f.status()["pending_events"], 2);
}

#[test]
fn terminal_needs_primary_can_be_requeued_without_hiding_pending_bootstrap() {
    let f = Fixture::setup(true);
    let claimed = f.claim();
    f.complete(&claimed, "needs_primary");
    let id = claimed["claim"]["events"][0]["id"].as_str().unwrap();
    f.run(
        &["requeue", "--primary", "primary", "--event-ids", id],
        None,
        true,
    );
    assert_eq!(f.status()["pending_events"], 1);
    let claimed = f.claim();
    f.complete(&claimed, "needs_primary");
    f.run(
        &["release", "--primary", "primary", "--observer", "observer"],
        None,
        true,
    );
    f.append("Second independent fixture fact.");
    let text = f.hook().to_string();
    assert!(text.contains("bootstrap or recover"), "{text}");
    assert!(text.contains("completion reason"), "{text}");
}

#[test]
fn claims_are_cleaned_when_their_events_drain_even_with_new_pending_events() {
    let f = Fixture::setup(true);
    let claimed = f.claim();
    f.append("A later event outside the issued claim.");
    f.hook();
    f.complete(&claimed, "quiet");
    assert!(!std::path::Path::new(claimed["claim_file"].as_str().unwrap()).exists());
    assert_eq!(f.status()["pending_events"], 1);
}

#[test]
fn purge_cleans_unchanged_claims_and_reports_changed_inputs_without_wedging() {
    let f = Fixture::setup(true);
    let claimed = f.claim();
    let claim_path = PathBuf::from(claimed["claim_file"].as_str().unwrap());
    let report = claim_path.with_file_name("report.json");
    let id = claimed["claim"]["events"][0]["id"].as_str().unwrap();
    fs::write(&report, json!({"report":{"privacy":false,"shareability":"project"},"selections":[{"event_id":id,"quote":"First durable fixture fact."}]}).to_string()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&report, fs::Permissions::from_mode(0o600)).unwrap();
    }
    f.run(
        &[
            "submit",
            "--claim-file",
            claim_path.to_str().unwrap(),
            "--event-ids",
            id,
            "--attempt",
            "0",
            "--report",
            report.to_str().unwrap(),
        ],
        None,
        false,
    );
    fs::write(&report, "changed after the rejected submission").unwrap();
    f.run(&["disable"], None, true);
    let result = f.run(
        &[
            "purge",
            "--primary",
            "primary",
            "--confirm-session",
            "primary",
        ],
        None,
        true,
    );
    assert_eq!(result["value"]["purged"], true);
    assert_eq!(result["value"]["cleanup_complete"], false);
    assert_eq!(result["value"]["cleanup"]["preserved_changed"], 1);
    assert!(!claim_path.exists());
    assert!(report.exists());
    assert_eq!(f.status()["pending_events"], 0);
    f.run(
        &[
            "purge",
            "--primary",
            "primary",
            "--confirm-session",
            "primary",
        ],
        None,
        true,
    );
}

#[test]
fn capture_uses_remaining_capacity_instead_of_rejecting_a_large_batch() {
    let f = Fixture::new();
    let offset = f.status()["cursor"]["offset"].as_u64().unwrap();
    for n in 0..1100 {
        f.append(&format!("Bounded backlog fact {n}."));
    }
    f.hook();
    let status = f.status();
    assert_eq!(status["pending_events"], 1024);
    assert!(status["cursor"]["offset"].as_u64().unwrap() > offset);
    assert!(
        status["blocker"]
            .as_str()
            .unwrap()
            .contains("capacity reached")
    );
    f.run(&["disable"], None, true);
    f.append("Excluded disabled interval.");
    f.run(
        &[
            "enable",
            "--authority-ref",
            "disposable fixture authorization",
        ],
        None,
        true,
    );
    let warning = f.hook().to_string();
    assert!(warning.contains("excluded transcript"), "{warning}");
    let gap = f.status()["capture_gap"].clone();
    assert!(gap.is_object(), "{gap}");
    assert_eq!(f.status()["pending_events"], 1024);
    f.hook();
    assert_eq!(f.status()["capture_gap"], gap);
}

#[test]
fn agent_hook_is_rejected_before_bad_transcript_path_is_opened() {
    let payload = serde_json::json!({
        "session_id": "primary-session",
        "agent_id": "child",
        "transcript_path": "/this/path/must/not/be/opened"
    });
    let output = public_observer::hook(&payload, std::path::Path::new("/tmp"));
    assert_eq!(output.stdout, "");
    assert_eq!(output.code, 0);
}

#[test]
fn agent_type_hook_is_rejected_before_bad_transcript_path_is_opened() {
    let payload = serde_json::json!({
        "session_id": "primary-session",
        "agent_type": "worker",
        "transcript_path": "/this/path/must/not/be/opened"
    });
    let output = public_observer::hook(&payload, std::path::Path::new("/tmp"));
    assert_eq!(output.stdout, "");
}
