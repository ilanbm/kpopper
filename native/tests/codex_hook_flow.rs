use kpop_native::ingestion_state as ingestion;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

struct Host {
    temp: TempDir,
    workspace: PathBuf,
}

impl Host {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("a workspace with spaces");
        for p in [
            &workspace,
            &temp.path().join("private"),
            &temp.path().join("tmp"),
        ] {
            fs::create_dir(p).unwrap();
        }
        fs::write(
            workspace.join("GROUNDING.yaml"),
            "sources:\n  s.fixture: {name: Fixture}\nknown:\n  p.pin: {v: 42, from: s.fixture}\n",
        )
        .unwrap();
        Self { temp, workspace }
    }
    fn call(&self, args: &[&str], payload: Option<Value>, session: &str) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kpop"));
        command.env_remove("KPOPPER_NATIVE_RESOURCES");
        let resources = self.temp.path().join("resources");
        if resources.is_dir() {
            command.env("KPOPPER_NATIVE_RESOURCES", resources);
        }
        let mut child = command
            .args(["--workspace", self.workspace.to_str().unwrap()])
            .args(args)
            .current_dir(&self.workspace)
            .env("CODEX_HOME", self.temp.path().join("host"))
            .env("KPOPPER_PROJECTS_DIR", self.temp.path().join("projects"))
            .env("KPOPPER_NATIVE_CACHE", self.temp.path().join("cache"))
            .env("XDG_STATE_HOME", self.temp.path().join("private"))
            .env("TMPDIR", self.temp.path().join("tmp"))
            .env("TEMP", self.temp.path().join("tmp"))
            .env("TMP", self.temp.path().join("tmp"))
            .env("CODEX_THREAD_ID", session)
            .env("KPOPPER_AGENT_SESSION", session)
            .env_remove("CODEX_SESSION_ID")
            .env_remove("KPOPPER_READ_MODE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(p) = payload {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(&serde_json::to_vec(&p).unwrap())
                .unwrap();
        }
        child.wait_with_output().unwrap()
    }
    fn ok(&self, args: &[&str], payload: Option<Value>, sid: &str) -> String {
        let out = self.call(args, payload, sid);
        assert!(
            out.status.success(),
            "{args:?} {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
    fn event(&self, event: &str, sid: &str, extra: Value) -> String {
        let mut body =
            json!({"hook_event_name":event,"session_id":sid,"cwd":self.workspace,"turn_id":"one"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let out = self.ok(&["_codex-event", event], Some(body), sid);
        if out.is_empty() {
            return out;
        }
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], event);
        v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .into()
    }
    fn disable(&self) {
        self.ok(&["observer", "disable"], None, "owner");
    }
    fn record(&self) -> PathBuf {
        self.workspace.join("GROUNDING.yaml")
    }
    fn install_runtime(&self) -> PathBuf {
        let resources = self.temp.path().join("resources");
        fs::create_dir_all(resources.join("reasoning")).unwrap();
        let platform = kpop_native::reasoning_runtime::target_name().unwrap();
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../scripts/reasoning/native")
            .join(format!("{platform}.kpopper-runtime"));
        fs::copy(
            source,
            resources.join("reasoning").join(format!("{platform}.zip")),
        )
        .unwrap();
        resources
    }
}

#[test]
fn quiet_tasks_have_no_retrieval_or_retention_prompt() {
    let h = Host::new();
    h.disable();
    let sid = "quiet";
    let before = fs::read(h.record()).unwrap();
    let opening = h.event("SessionStart", sid, json!({"source":"startup"}));
    assert!(opening.len() <= 1800 && opening.contains("KPOPPER_AGENT_CONTEXT"));
    assert!(!opening.contains("KPOPPER_CANONICAL_VIEW_ROUTE"));
    for prompt in [
        "Read the package.json test command",
        "Repeat the previous number",
        "Uppercase the runner name",
    ] {
        assert_eq!(
            h.event("UserPromptSubmit", sid, json!({"prompt":prompt})),
            ""
        );
        assert_eq!(
            h.event(
                "PostToolUse",
                sid,
                json!({"tool_name":"Read","tool_response":"jest"})
            ),
            ""
        );
        assert_eq!(h.event("Stop", sid, json!({})), "");
    }
    assert_eq!(fs::read(h.record()).unwrap(), before);
    assert!(h.ok(&["pull", "p.pin"], None, sid).contains("42"));
    assert!(!h.temp.path().join("tmp/kpopper-base-quiet").exists());
}
#[test]
fn real_publication_receipt_invalidates_the_prompt_once() {
    let h = Host::new();
    h.disable();
    let sid = "author";
    h.event("SessionStart", sid, json!({"source":"startup"}));
    h.ok(&["add", "p.measured", "v=19"], None, sid);
    let first = h.event(
        "UserPromptSubmit",
        sid,
        json!({"prompt":"Anything changed?"}),
    );
    assert!(first.contains("p.measured"), "{first}");
    assert_eq!(
        h.event("UserPromptSubmit", sid, json!({"prompt":"Repeat"})),
        ""
    );
}
#[test]
fn child_and_mismatched_events_cannot_create_a_workspace_binding() {
    let h = Host::new();
    let sid = "child";
    assert_eq!(
        h.event(
            "SessionStart",
            sid,
            json!({"agent_type":"worker","source":"startup"})
        ),
        ""
    );
    let other = h.call(
        &["_codex-event", "PostToolUse"],
        Some(json!({"cwd":h.workspace,"session_id":sid,"hook_event_name":"SessionStart"})),
        sid,
    );
    assert!(other.stdout.is_empty());
    assert!(!h.temp.path().join("tmp/kpopper-view-child").exists());
}

#[test]
fn native_spawn_profile_is_bound_to_the_issued_handoff() {
    let h = Host::new();
    let sid = "profile-session";
    let directory = h.temp.path().join("host/sessions");
    fs::create_dir_all(&directory).unwrap();
    let transcript = directory.join("rollout-profile-session.jsonl");
    fs::write(
        &transcript,
        format!(
            "{}\n",
            json!({"type":"session_meta","payload":
        {"id":sid,"source":"cli","model_provider":"fixture"}})
        ),
    )
    .unwrap();
    let opening = h.event(
        "SessionStart",
        sid,
        json!({"source":"startup","transcript_path":transcript}),
    );
    let name = opening
        .split_once("task_name=")
        .unwrap()
        .1
        .split(',')
        .next()
        .unwrap();
    assert!(name.starts_with("kpopper_observer_"), "{opening}");
    let call = |who: &str, input: Value, path: &std::path::Path| {
        let body = json!({"hook_event_name":"PreToolUse","session_id":who,"cwd":h.workspace,
            "tool_name":"collaborationspawn_agent","tool_input":input,"transcript_path":path});
        let out = h.ok(&["_codex-event", "PreToolUse"], Some(body), who);
        serde_json::from_str::<Value>(&out).unwrap_or(Value::Null)
    };
    let arguments = json!({"task_name":name,"message":"opaque host data","fork_turns":"none"});
    let key = kpop_native::identity::sha256(
        h.record()
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
            .as_bytes(),
    );
    let state_dir = h.temp.path().join("private/kpopper/ingestion").join(key);
    let store =
        kpop_native::observer_store::Store::existing(&h.record(), Some(&state_dir), &h.workspace)
            .unwrap()
            .unwrap();
    store
        .capture_blocker(sid, Some("unavailable fixture source"))
        .unwrap();
    assert_eq!(
        call(sid, arguments.clone(), &transcript)["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
    store.capture_blocker(sid, None).unwrap();
    let db = rusqlite::Connection::open(&store.path).unwrap();
    db.execute(
        "UPDATE sessions SET blocker='observer_attestation_failed' WHERE primary_id=?1",
        [sid],
    )
    .unwrap();
    assert_eq!(
        call(sid, arguments.clone(), &transcript)["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
    db.execute(
        "UPDATE sessions SET blocker=NULL WHERE primary_id=?1",
        [sid],
    )
    .unwrap();
    let mut other = arguments.clone();
    other["task_name"] = json!("observer");
    assert!(call(sid, other, &transcript).is_null());
    let mut conflict = arguments.clone();
    conflict["reasoning_effort"] = json!("low");
    assert_eq!(
        call(sid, conflict, &transcript)["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
    assert_eq!(
        call("other-session", arguments.clone(), &transcript)["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
    assert_eq!(
        call(sid, arguments.clone(), &h.record())["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
    let original = transcript.with_extension("retained");
    fs::rename(&transcript, &original).unwrap();
    fs::copy(&original, &transcript).unwrap();
    assert_eq!(
        call(sid, arguments.clone(), &transcript)["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
    fs::remove_file(&transcript).unwrap();
    fs::rename(original, &transcript).unwrap();
    let pair = std::thread::scope(|scope| {
        let first = scope.spawn(|| call(sid, arguments.clone(), &transcript));
        [
            call(sid, arguments.clone(), &transcript),
            first.join().unwrap(),
        ]
    });
    assert_eq!(
        pair.iter()
            .filter(|r| r["hookSpecificOutput"]["permissionDecision"] == "allow")
            .count(),
        1
    );
    assert_eq!(
        pair.iter()
            .filter(|r| r["hookSpecificOutput"]["permissionDecision"] == "deny")
            .count(),
        1
    );
    let routed = pair
        .iter()
        .find(|r| r["hookSpecificOutput"]["permissionDecision"] == "allow")
        .unwrap();
    let output = &routed["hookSpecificOutput"];
    assert_eq!(output["permissionDecision"], "allow");
    assert_eq!(
        output["updatedInput"],
        json!({"task_name":"observer","message":"opaque host data",
        "fork_turns":"none","model":"gpt-6-luna","agent_type":"worker","reasoning_effort":"high"})
    );

    h.ok(
        &[
            "observer",
            "release",
            "--primary",
            sid,
            "--observer",
            "observer",
        ],
        None,
        sid,
    );
    let retry = h.event(
        "UserPromptSubmit",
        sid,
        json!({"prompt":"continue","transcript_path":transcript}),
    );
    let new_name = retry
        .split_once("task_name=")
        .unwrap()
        .1
        .split(',')
        .next()
        .unwrap();
    assert_ne!(new_name, name);
    assert_eq!(
        call(sid, arguments.clone(), &transcript)["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
    let mut new_arguments = arguments.clone();
    new_arguments["task_name"] = json!(new_name);
    assert_eq!(
        call(sid, new_arguments, &transcript)["hookSpecificOutput"]["permissionDecision"],
        "allow"
    );
    h.disable();
    assert_eq!(
        call(sid, arguments, &transcript)["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
}
fn delivered_ids(notice: &str) -> (String, Vec<String>) {
    let first = notice
        .lines()
        .find_map(|s| s.strip_prefix("KPOPPER_NOTICE "))
        .unwrap();
    let batch: Value = serde_json::from_str(first).unwrap();
    (
        batch["epoch"].as_str().unwrap().into(),
        batch["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect(),
    )
}
#[test]
fn distinct_notices_survive_compaction_and_require_the_intended_recipient() {
    let h = Host::new();
    h.disable();
    let sid = "intended";
    h.event("SessionStart", sid, json!({"source":"startup"}));
    // Use the same record-bound private layout that the installed binary selects.
    let separate = h.temp.path().join("private/kpopper/ingestion");
    let key = kpop_native::identity::sha256(
        h.record()
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
            .as_bytes(),
    );
    let layout = ingestion::Layout::create(&h.record(), Some(&separate.join(key))).unwrap();
    let add = |n: usize| {
        let id = format!("{n:032x}");
        ingestion::save_json(
            &layout.path("signals", &id),
            &json!({"id":id,"event_id":id,"category":"question","reason":"same wording"}),
        )
        .unwrap();
    };
    let expected: std::collections::BTreeSet<_> = (0..100).map(|n| format!("{n:032x}")).collect();
    for n in 0..90 {
        add(n);
    }
    let mut got = std::collections::BTreeSet::new();
    let mut epoch = String::new();
    while got.len() < 100 {
        let message = h.event("UserPromptSubmit", sid, json!({"prompt":"Next"}));
        assert!(message.contains("KPOPPER_NOTICE"), "{message}");
        let (current, ids) = delivered_ids(&message);
        if got.is_empty() {
            // Arrive after the synchronous drain. Passive Stop must not consume them.
            for n in 90..100 {
                add(n);
            }
            assert_eq!(h.event("Stop", sid, json!({})), "");
        }
        if got.len() == 16 || got.len() == 32 {
            // Compact after offering this batch and before any recipient acknowledgement.
            h.event("PreCompact", sid, json!({}));
            h.event("PostCompact", sid, json!({}));
        }
        if epoch.is_empty() {
            epoch = current.clone()
        } else {
            assert_eq!(epoch, current)
        }
        for id in &ids {
            assert!(got.insert(id.clone()))
        }
        assert!(
            h.ok(
                &["ingest", "receipt", "--epoch", &epoch, &ids[0]],
                None,
                sid
            )
            .contains("attempted_unknown")
        );
        assert!(
            !h.call(
                &[
                    "ingest",
                    "receipt",
                    "--epoch",
                    &epoch,
                    "--acknowledge",
                    &ids[0]
                ],
                None,
                "another"
            )
            .status
            .success()
        );
        let mut args = vec!["ingest", "receipt", "--epoch", &epoch, "--acknowledge"];
        args.extend(ids.iter().map(String::as_str));
        let ack: Value = serde_json::from_str(&h.ok(&args, None, sid)).unwrap();
        assert!(ids.iter().all(|id| ack["notices"][id] == "delivered"));
        if got.len() == 48 {
            h.event("PreCompact", sid, json!({}));
            h.event("PostCompact", sid, json!({}));
        }
    }
    assert_eq!(got, expected);
    assert_eq!(h.event("PostToolUse", sid, json!({"tool_name":"Read"})), "");
    let id = got.first().unwrap();
    assert!(
        h.ok(&["ingest", "receipt", "--epoch", &epoch, id], None, sid)
            .contains("delivered")
    );
}

#[test]
fn a_missing_followup_task_still_reaches_the_primary() {
    use chrono::Utc;
    use kpop_native::followup_store::Store;
    let host = Host::new();
    host.disable();
    let sid = "followup";
    let state = host.temp.path().join("private");
    let store = Store::at_in_state(&host.workspace, &state, Utc::now()).unwrap();
    store.setup(None, "UTC", None, true).unwrap();
    let task = host.workspace.join("check.txt");
    fs::write(&task, "Read the fixture").unwrap();
    store
        .add(
            json!({"id":"keep","task":task,"title":"Check pin","why":"Keep the pin current.",
        "how":"Check the source.","scope":"Local fixture","related":["p.pin"],
        "when":{"changed":"p.pin"}}),
        )
        .unwrap();
    host.event("SessionStart", sid, json!({"source":"startup"}));
    host.event("UserPromptSubmit", sid, json!({"prompt":"First turn"}));
    fs::remove_file(&task).unwrap();
    let msg = host.event(
        "PostToolUse",
        sid,
        json!({"tool_name":"Read","tool_response":"19"}),
    );
    assert!(msg.contains("Task file is unavailable"), "{msg}");
}

#[test]
fn observer_configuration_and_delivery_need_no_git_policy_write_lock() {
    let host = Host::new();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&host.workspace)
            .status()
            .unwrap()
            .success()
    );
    // A directory at the lock pathname makes accidental lock acquisition fail
    // even in privileged CI and on Windows.
    fs::create_dir_all(host.workspace.join(".git/kpopper/project/project.lock")).unwrap();
    host.disable();
    let output = host.ok(&["observer", "status", "--primary", "local"], None, "local");
    assert_eq!(
        serde_json::from_str::<Value>(&output).unwrap()["value"]["enabled"],
        false
    );
    assert!(
        host.event("SessionStart", "local", json!({"source":"startup"}))
            .contains("KPOPPER_AGENT_CONTEXT")
    );
}

#[test]
fn an_explicit_write_reports_a_busy_observer_without_starting_a_second_write() {
    use fs2::FileExt;
    let h = Host::new();
    let sid = "foreground-save";
    h.ok(
        &[
            "observer",
            "enable",
            "--authority-ref",
            "disposable fixture",
        ],
        None,
        sid,
    );
    h.event("SessionStart", sid, json!({"source":"startup"}));
    let root = h
        .temp
        .path()
        .join("private/kpopper/ingestion")
        .join(kpop_native::identity::sha256(
            h.record()
                .canonicalize()
                .unwrap()
                .to_str()
                .unwrap()
                .as_bytes(),
        ));
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("observer/writer.lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();
    let before = fs::read(h.record()).unwrap();
    let start = std::time::Instant::now();
    let (out, fold) = std::thread::scope(|scope| {
        let other =
            scope.spawn(|| h.call(&["consolidate", h.record().to_str().unwrap()], None, sid));
        (
            h.call(&["add", "p.blocked", "v=1"], None, sid),
            other.join().unwrap(),
        )
    });
    assert!(String::from_utf8_lossy(&fold.stderr).contains("observer_writer_busy"));
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("observer_writer_busy"));
    assert!(start.elapsed() < std::time::Duration::from_secs(9));
    assert_eq!(fs::read(h.record()).unwrap(), before);
    FileExt::unlock(&lock).unwrap();
    h.ok(&["add", "p.blocked", "v=1"], None, sid);
}

#[test]
fn current_and_pinned_reads_handle_a_new_failing_collection_member_in_both_modes() {
    const ORIGINAL: &str = "meta:\n  name: Membership\n  reasoning: {version: 2, profile: core/v1, requires: [arithmetic/v1, query/v1]}\nroutes:\n  route.a: {permitted: true}\nscopes:\n  scope.routes:\n    collection_scope: {collection: routes, fields: [permitted]}\ncalculations:\n  m.all:\n    rule:\n      query: {version: 1, scope: scope.routes, op: all, where: {column: permitted}}\n";
    for with_observer in [false, true] {
        let host = Host::new();
        let sid = "membership";
        fs::write(host.record(), ORIGINAL).unwrap();
        let archive = host.workspace.join("retained-v1.yaml");
        fs::write(&archive, ORIGINAL).unwrap();
        let resources = host.install_runtime();
        let sessions = host.temp.path().join("host/sessions");
        fs::create_dir_all(&sessions).unwrap();
        let primary = sessions.join("rollout-membership.jsonl");
        let child = sessions.join("rollout-worker.jsonl");
        fs::write(&primary,format!("{}\n",json!({"type":"session_meta","payload":{"id":sid,"source":"cli","model_provider":"fixture"}}))).unwrap();
        if with_observer {
            fs::write(&child,format!("{}\n{}\n",json!({"type":"session_meta","payload":{"id":"worker","model_provider":"fixture","source":{"subagent":{"thread_spawn":{"parent_thread_id":sid,"agent_path":"/root/observer"}}}}}),json!({"type":"turn_context","payload":{"model":"gpt-6-luna","effort":"high"}}))).unwrap();
            host.ok(
                &[
                    "observer",
                    "enable",
                    "--authority-ref",
                    "synthetic regression fixture",
                ],
                None,
                sid,
            );
            let registered = host.ok(
                &[
                    "observer",
                    "register",
                    "--primary",
                    sid,
                    "--observer",
                    "worker",
                    "--primary-rollout",
                    primary.to_str().unwrap(),
                    "--observer-rollout",
                    child.to_str().unwrap(),
                    "--effort",
                    "high",
                ],
                None,
                sid,
            );
            assert_eq!(
                serde_json::from_str::<Value>(&registered).unwrap()["value"]["state"],
                "active"
            );
        } else {
            host.disable();
        }
        host.event(
            "SessionStart",
            sid,
            json!({"source":"startup","transcript_path":primary}),
        );
        let context = |file: &std::path::Path, ids: &[&str], revision: Option<&str>| {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_kpop"));
            cmd.current_dir(&host.workspace)
                .args([
                    "--workspace",
                    host.workspace.to_str().unwrap(),
                    "--frozen",
                    "context",
                    "--no-settings",
                    "--input",
                    file.to_str().unwrap(),
                    "--state",
                    if file == archive {
                        "retained-state"
                    } else {
                        "current-state"
                    },
                    "--tokens",
                    "3500",
                ])
                .args(ids)
                .env("KPOPPER_NATIVE_RESOURCES", &resources)
                .env("KPOPPER_NATIVE_CACHE", host.temp.path().join("cache"))
                .env("XDG_STATE_HOME", host.temp.path().join("private"));
            if let Some(rev) = revision {
                cmd.args(["--revision", rev]);
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            serde_json::from_slice::<Value>(&out.stdout).unwrap()
        };
        let result = |packet: &Value| {
            let row = packet["reads"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == "m.all")
                .unwrap();
            let value: Value = serde_json::from_str(
                row["value"]["status"]["computation"]["value_text"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap();
            value["result"].as_bool().unwrap()
        };
        let saved = context(&archive, &["m.all"], None);
        assert!(result(&saved));
        assert!(result(&context(&host.record(), &["m.all"], None)));
        fs::write(
            host.record(),
            ORIGINAL.replace("scopes:\n", "  route.b: {permitted: false}\nscopes:\n"),
        )
        .unwrap();
        host.event(
            "UserPromptSubmit",
            sid,
            json!({"prompt":"What is the current decision?","transcript_path":primary}),
        );
        let current = context(&host.record(), &["m.all", "route.b"], None);
        assert!(!result(&current));
        let member = current["reads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["id"] == "route.b")
            .unwrap();
        assert!(
            member["value"]["body"]["value"]
                .to_string()
                .contains(r#"["permitted",["bool",false]]"#)
        );
        let reference = Command::new(env!("CARGO_BIN_EXE_kpop"))
            .current_dir(&host.workspace)
            .args([
                "--frozen",
                "assess",
                "m.all",
                "--profile",
                "core/v1",
                "--record",
                host.record().to_str().unwrap(),
            ])
            .env("KPOPPER_NATIVE_RESOURCES", &resources)
            .env("KPOPPER_NATIVE_CACHE", host.temp.path().join("cache"))
            .output()
            .unwrap();
        assert!(
            reference.status.success(),
            "{}",
            String::from_utf8_lossy(&reference.stderr)
        );
        let evaluated: Value = serde_json::from_slice(&reference.stdout).unwrap();
        assert_eq!(
            evaluated["nodes"]["m.all"]["computation"]["value"]["fields"]["result"]["value"],
            result(&current)
        );
        assert!(result(&context(
            &archive,
            &["m.all"],
            Some(saved["revision"].as_str().unwrap())
        )));
    }
}

#[test]
fn an_unwritable_private_binding_does_not_hide_the_checked_reader() {
    let h = Host::new();
    h.disable();
    let sid = "unavailable";
    fs::write(
        h.temp.path().join("tmp/kpopper-view-unavailable"),
        "occupied",
    )
    .unwrap();
    let out = h.event("SessionStart", sid, json!({"source":"startup"}));
    assert!(out.contains("KPOPPER_AGENT_CONTEXT") && !out.contains("view_args"));
}

#[test]
fn a_resumed_session_cannot_inherit_an_ancestor_records_authority() {
    let h = Host::new();
    h.disable();
    let sid = "nested";
    h.event("SessionStart", sid, json!({"source":"startup"}));
    let binding = h.temp.path().join("tmp/kpopper-view-nested/dispatch.json");
    let before = fs::read(&binding).unwrap();
    fs::rename(h.record(), h.workspace.join("retired.yaml")).unwrap();
    fs::write(
        h.temp.path().join("GROUNDING.yaml"),
        "known:\n  p.other: {v: 9}\n",
    )
    .unwrap();
    for (event, payload) in [
        ("SessionStart", json!({"source":"resume"})),
        ("UserPromptSubmit", json!({"prompt":"Read the decision"})),
    ] {
        let notice = h.event(event, sid, payload);
        assert!(
            notice.contains("record selected for this session changed"),
            "{notice}"
        );
        assert!(!notice.contains("spawn_agent") && !notice.contains("view_args"));
    }
    assert_eq!(before, fs::read(binding).unwrap());
}

#[test]
fn a_fresh_workspace_can_complete_its_first_explicit_write() {
    let h = Host::new();
    h.install_runtime();
    fs::remove_file(h.record()).unwrap();
    let sid = "first-author";
    let intro = h.event("SessionStart", sid, json!({"source":"startup"}));
    assert!(intro.contains("first write"), "{intro}");
    h.ok(&["add", "p.first", "v=17"], None, sid);
    assert!(h.ok(&["pull", "p.first"], None, sid).contains("17"));
    let notice = h.event(
        "UserPromptSubmit",
        sid,
        json!({"prompt":"Inspect the new fact"}),
    );
    assert!(
        notice.contains("p.first") && !notice.contains("binding is unavailable"),
        "{notice}"
    );
}

fn append_event(path: &std::path::Path, kind: &str, payload: Value) {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(
        f,
        "{}",
        json!({"type":kind,"timestamp":"2026-11-01T11:00:00Z","payload":payload})
    )
    .unwrap();
}

fn standby_host(scope: &str, effort: &str, reserved: bool) -> (Host, PathBuf) {
    standby_transcript(scope, effort, reserved, "spawn", None)
}

fn standby_transcript(
    scope: &str,
    effort: &str,
    reserved: bool,
    activity_id: &str,
    tool: Option<&str>,
) -> (Host, PathBuf) {
    let h = Host::new();
    let dir = h.temp.path().join("host/sessions/2026/11/01");
    fs::create_dir_all(&dir).unwrap();
    let primary = dir.join("rollout-parent.jsonl");
    let worker = dir.join("rollout-child.jsonl");
    append_event(
        &primary,
        "session_meta",
        json!({"id":"parent","source":"cli","model_provider":"fixture"}),
    );
    let opening = h.event(
        "SessionStart",
        "parent",
        json!({"source":"startup","transcript_path":primary}),
    );
    assert!(opening.contains("KPOP_READY") && opening.len() <= 1800);
    let handle = opening
        .split_once("task_name=")
        .unwrap()
        .1
        .split(',')
        .next()
        .unwrap();
    fs::write(h.temp.path().join("launch-name"), handle).unwrap();
    let arguments = json!({"task_name":handle,"message":"opaque","fork_turns":"none"});
    append_event(
        &primary,
        "turn_context",
        json!({"model":"fixture","effort":"low"}),
    );
    append_event(
        &primary,
        "response_item",
        json!({"type":"message","role":"user","content":"Show name from package.json."}),
    );
    append_event(
        &primary,
        "response_item",
        json!({"type":"function_call","call_id":"spawn","name":"spawn_agent","arguments":arguments.to_string()}),
    );
    if reserved {
        let response=h.ok(&["_codex-event","PreToolUse"],Some(json!({
            "hook_event_name":"PreToolUse","session_id":"parent","cwd":h.workspace,
            "transcript_path":primary,"tool_name":"collaborationspawn_agent","tool_input":arguments})), "parent");
        assert_eq!(
            serde_json::from_str::<Value>(&response).unwrap()["hookSpecificOutput"]["permissionDecision"],
            "allow"
        );
    }
    append_event(
        &primary,
        "event_msg",
        json!({"type":"item_completed","thread_id":"parent","item":{"id":activity_id,"type":"SubAgentActivity","kind":"started","agent_path":"/root/observer","agent_thread_id":"child"}}),
    );
    append_event(
        &worker,
        "session_meta",
        json!({"id":"child","source":{"subagent":{"thread_spawn":{"parent_thread_id":"parent","agent_path":"/root/observer"}}},"model_provider":"fixture"}),
    );
    append_event(
        &worker,
        "event_msg",
        json!({"type":"task_started","turn_id":"one"}),
    );
    append_event(
        &worker,
        "turn_context",
        json!({"model":"gpt-6-luna","effort":effort}),
    );
    append_event(
        &worker,
        "response_item",
        json!({"type":"agent_message","author":"/root","recipient":"/root/observer"}),
    );
    if let Some(kind) = tool {
        append_event(
            &worker,
            "response_item",
            json!({"type":kind,"name":"exec_command","call_id":"unexpected"}),
        );
    }
    if scope == "command" {
        h.ok(
            &[
                "observer",
                "register",
                "--primary",
                "parent",
                "--observer",
                "child",
                "--effort",
                "high",
                "--authority-ref",
                "project instruction",
                "--include-since-bootstrap",
            ],
            None,
            "child",
        );
    } else {
        let reply_scope = match scope {
            "mid-turn" => "now",
            "placeholder" => "bootstrap",
            _ => scope,
        };
        let source = if scope == "placeholder" {
            "AUTHORITY_REF"
        } else {
            "project instruction"
        };
        append_event(
            &worker,
            "event_msg",
            json!({"type":"task_complete","turn_id":"one","last_agent_message":format!("KPOP_READY {reply_scope} {source}")}),
        );
    }
    append_event(
        &primary,
        "response_item",
        json!({"type":"function_call_output","call_id":"spawn","output":"registered"}),
    );
    if scope == "mid-turn" {
        h.event(
            "PostToolUse",
            "parent",
            json!({"transcript_path":primary,"tool_name":"spawn_agent"}),
        );
        assert_eq!(standby_status(&h)["state"], "active");
    }
    append_event(
        &primary,
        "response_item",
        json!({"type":"function_call","call_id":"file","name":"exec_command","arguments":json!({"cmd":"jq -r .name package.json"}).to_string()}),
    );
    fs::write(
        h.workspace.join("package.json"),
        r#"{"name":"fictional-app"}"#,
    )
    .unwrap();
    append_event(
        &primary,
        "response_item",
        json!({"type":"function_call_output","call_id":"file","output":"fictional-app"}),
    );
    append_event(
        &primary,
        "response_item",
        json!({"type":"message","role":"assistant","content":"fictional-app"}),
    );
    h.event("Stop", "parent", json!({"transcript_path":primary}));
    (h, primary)
}

fn standby_status(h: &Host) -> Value {
    let out = h.ok(
        &["observer", "status", "--primary", "parent"],
        None,
        "parent",
    );
    serde_json::from_str::<Value>(&out).unwrap()["value"].clone()
}

#[test]
fn a_reserved_standby_worker_can_skip_only_verified_quiet_content() {
    let (h, p) = standby_host("bootstrap", "high", true);
    let status = standby_status(&h);
    assert_eq!(status["state"], "active", "{status}");
    assert_eq!(status["pending_events"], 0, "{status}");
    assert_eq!(status["authority_ref"], "project instruction");
    append_event(
        &p,
        "response_item",
        json!({"type":"message","role":"user","content":"Repeat the previous answer."}),
    );
    append_event(
        &p,
        "response_item",
        json!({"type":"message","role":"assistant","content":"fictional-app"}),
    );
    h.event("Stop", "parent", json!({"transcript_path":p}));
    assert_eq!(standby_status(&h)["pending_events"], 0);
    append_event(
        &p,
        "response_item",
        json!({"type":"message","role":"user","content":"Repeat the previous answer. Correction: the approved budget is now 40."}),
    );
    let notice=h.event("UserPromptSubmit","parent",json!({"transcript_path":p,"prompt":"Repeat the previous answer. Correction: the approved budget is now 40."}));
    assert!(notice.contains("followup_task"), "{notice}");
    assert_eq!(standby_status(&h)["pending_events"], 1);
    let handle = fs::read_to_string(h.temp.path().join("launch-name")).unwrap();
    let resume = |target: &str| {
        h.ok(&["_codex-event","PreToolUse"],Some(json!({
        "hook_event_name":"PreToolUse","session_id":"parent","cwd":h.workspace,
        "transcript_path":p,"tool_name":"collaborationfollowup_task","tool_input":{"target":target,"message":"opaque"}})),"parent")
    };
    assert!(resume("unrelated").is_empty());
    assert!(resume("kpopper_observer_unissued").is_empty());
    let resumed: Value = serde_json::from_str(&resume(&handle)).unwrap();
    assert_eq!(
        resumed["hookSpecificOutput"]["updatedInput"],
        json!({"target":"/root/observer","message":"opaque"})
    );
    let claim = h.ok(
        &[
            "observer",
            "claim",
            "--primary",
            "parent",
            "--observer",
            "child",
            "--wait-seconds",
            "0",
        ],
        None,
        "child",
    );
    assert!(claim.contains("approved budget is now 40"));
    assert!(!claim.contains("fictional-app"));
}

#[test]
fn a_quiet_result_does_not_hide_an_unverified_call_or_replaced_evidence() {
    for cmd in [
        "jq -r .name package.json; touch changed",
        "jq -r .name package.json",
    ] {
        let (h, primary) = standby_host("bootstrap", "high", true);
        let scope = "parent";
        append_event(
            &primary,
            "response_item",
            json!({"type":"message","role":"user","content":"Read name from package.json."}),
        );
        append_event(
            &primary,
            "response_item",
            json!({"type":"function_call","call_id":"read","name":"exec_command","arguments":json!({"cmd":cmd}).to_string()}),
        );
        append_event(
            &primary,
            "response_item",
            json!({"type":"function_call_output","call_id":"read","output":"fictional-app"}),
        );
        append_event(
            &primary,
            "response_item",
            json!({"type":"message","role":"assistant","content":"fictional-app"}),
        );
        if !cmd.contains(';') {
            fs::write(h.workspace.join("package.json"), r#"{"name":"new-value"}"#).unwrap();
        }
        h.event("Stop", scope, json!({"transcript_path":primary}));
        assert_eq!(standby_status(&h)["pending_events"], 3);
        let hint = h.event(
            "UserPromptSubmit",
            scope,
            json!({"transcript_path":primary,"prompt":"Thanks"}),
        );
        assert!(hint.contains("followup_task"), "{hint}");
        let claim = h.ok(
            &[
                "observer",
                "claim",
                "--primary",
                "parent",
                "--observer",
                "child",
                "--wait-seconds",
                "0",
            ],
            None,
            "child",
        );
        assert!(claim.contains("fictional-app"));
    }
}

#[test]
fn a_resumed_standby_worker_can_repeat_registration_without_changing_authority() {
    let (h, primary) = standby_host("bootstrap", "high", true);
    let child = primary.with_file_name("rollout-child.jsonl");
    let status = standby_status(&h);
    append_event(
        &child,
        "turn_context",
        json!({"model":"gpt-6-luna","effort":"high","turn_id":"two"}),
    );
    h.ok(
        &[
            "observer",
            "register",
            "--primary",
            "parent",
            "--observer",
            "child",
            "--effort",
            "high",
        ],
        None,
        "child",
    );
    let renewed = standby_status(&h);
    for field in [
        "authority_ref",
        "registration",
        "generation",
        "registration_mode",
    ] {
        assert_eq!(status[field], renewed[field]);
    }
}

#[test]
fn standby_requires_current_scope_reservation_and_native_identity() {
    for (scope, effort, reserved) in [
        ("now", "low", true),
        ("unknown", "high", true),
        ("placeholder", "high", true),
        ("bootstrap", "high", false),
    ] {
        let (h, _) = standby_host(scope, effort, reserved);
        let status = standby_status(&h);
        assert!(
            status["registration"].is_null() && status["authority_ref"].is_null(),
            "{status}"
        );
        assert_eq!(status["pending_events"], 0);
    }
    let (h, p) = standby_host("now", "high", true);
    assert_eq!(standby_status(&h)["state"], "active");
    assert_eq!(standby_status(&h)["pending_events"], 0);
    h.disable();
    append_event(
        &p,
        "response_item",
        json!({"type":"message","role":"user","content":"Do not capture this message."}),
    );
    h.event("Stop", "parent", json!({"transcript_path":p}));
    assert_eq!(standby_status(&h)["state"], "disabled");
    assert_eq!(standby_status(&h)["pending_events"], 0);
}

#[test]
fn mismatched_activity_and_tool_using_acknowledgements_cannot_register() {
    for (id, tool) in [
        ("different", None),
        ("spawn", Some("function_call")),
        ("spawn", Some("local_shell_call")),
        ("spawn", Some("future_tool")),
    ] {
        let (h, _) = standby_transcript("bootstrap", "high", true, id, tool);
        let status = standby_status(&h);
        assert!(
            status["registration"].is_null() && status["authority_ref"].is_null(),
            "{status}"
        );
        assert_eq!(status["pending_events"], 0);
    }
}

fn drain(h: &Host, wait: &str) -> Value {
    let reply = h.ok(
        &[
            "observer",
            "claim",
            "--primary",
            "parent",
            "--observer",
            "child",
            "--compact",
            "--preview-messages",
            "--drain",
            "--wait-seconds",
            wait,
        ],
        None,
        "child",
    );
    serde_json::from_str::<Value>(&reply).unwrap()["value"].clone()
}

fn finish_review(h: &Host, batch: &Value, outcome: &str) -> Value {
    let ids = batch["claim"]["events"].as_array().unwrap();
    let mut args = vec![
        "observer",
        "complete",
        "--compact",
        "--claim-file",
        batch["claim_file"].as_str().unwrap(),
        "--event-ids",
    ];
    args.extend(ids.iter().map(|e| e["id"].as_str().unwrap()));
    args.extend(["--outcome", outcome, "--reason", "reviewed fixture"]);
    let reply = h.ok(&args, None, "child");
    serde_json::from_str::<Value>(&reply).unwrap()["value"].clone()
}

#[test]
fn drain_finishes_the_inflight_batch_after_stop_and_resumes_on_new_evidence() {
    let (h, path) = standby_host("bootstrap", "high", true);
    let initial = standby_status(&h);
    let prompt = "Do a private scratch calculation to check the example.";
    append_event(
        &path,
        "response_item",
        json!({"type":"message","role":"user","content":prompt}),
    );
    let wake = h.event(
        "UserPromptSubmit",
        "parent",
        json!({"transcript_path":path,"prompt":prompt}),
    );
    assert!(
        wake.contains("--drain") && wake.contains("followup_task"),
        "{wake}"
    );
    let first = drain(&h, "0");
    assert_eq!(first["next"], "review");
    assert_eq!(first["claim"]["events"].as_array().unwrap().len(), 1);
    append_event(
        &path,
        "response_item",
        json!({"type":"message","role":"assistant","content":"The example adds up."}),
    );
    h.event("Stop", "parent", json!({"transcript_path":path}));
    let more = finish_review(&h, &first, "quiet");
    assert_eq!(more["pending_events"], 1);
    assert_eq!(more["next"], "drain");
    let last = drain(&h, "0");
    assert_eq!(last["claim"]["events"][0]["text"], "The example adds up.");
    let done = finish_review(&h, &last, "quiet");
    assert_eq!(done["next"], "standby");
    let start = std::time::Instant::now();
    let empty = drain(&h, "8");
    assert!(start.elapsed() < std::time::Duration::from_secs(4));
    assert!(empty["claim"].is_null());
    assert_eq!(empty["next"], "standby");
    let state = standby_status(&h);
    assert_eq!(state["registration"], initial["registration"]);
    assert_eq!(state["generation"], initial["generation"]);
    let change = "Correction: the approved count is now 19.";
    append_event(
        &path,
        "response_item",
        json!({"type":"message","role":"user","content":change}),
    );
    let notice = h.event(
        "UserPromptSubmit",
        "parent",
        json!({"transcript_path":path,"prompt":change}),
    );
    assert!(notice.contains("followup_task"));
    let review = drain(&h, "0");
    assert_eq!(review["claim"]["events"][0]["text"], change);
    let blocked = finish_review(&h, &review, "needs_primary");
    assert_eq!(blocked["next"], "attention");
    assert_eq!(drain(&h, "0")["next"], "attention");
}

#[test]
fn drain_never_reports_standby_between_prompt_and_final_capture() {
    let (h, path) = standby_host("bootstrap", "high", true);
    let prompt = "Explain this temporary calculation.";
    append_event(
        &path,
        "response_item",
        json!({"type":"message","role":"user","content":prompt}),
    );
    h.event(
        "UserPromptSubmit",
        "parent",
        json!({"transcript_path":path,"prompt":prompt}),
    );
    let start = drain(&h, "0");
    assert_eq!(finish_review(&h, &start, "quiet")["next"], "drain");
    h.event(
        "Stop",
        "parent",
        json!({"transcript_path":path,"turn_id":"previous"}),
    );
    let waiting = drain(&h, "0");
    assert!(waiting["claim"].is_null());
    assert_eq!(waiting["next"], "deferred");
    append_event(
        &path,
        "response_item",
        json!({"type":"message","role":"assistant","content":"The scratch calculation is complete."}),
    );
    h.event("Stop", "parent", json!({"transcript_path":path}));
    assert_eq!(drain(&h, "0")["next"], "review");
}

#[test]
fn a_command_worker_only_parks_with_a_matching_resumable_launch() {
    let (h, _) = standby_host("command", "high", true);
    assert_eq!(standby_status(&h)["registration_mode"], "on_demand");
    assert_eq!(drain(&h, "0")["next"], "standby");
    let (plain, _) = standby_host("command", "high", false);
    assert!(standby_status(&plain)["registration_mode"].is_null());
    assert_ne!(drain(&plain, "0")["next"], "standby");
}

#[test]
fn a_late_start_never_backfills_a_prompt_or_silently_discards_its_tail() {
    let (h, path) = standby_host("mid-turn", "high", true);
    let notice = h.event(
        "UserPromptSubmit",
        "parent",
        json!({"transcript_path":path,"prompt":"Repeat the previous answer."}),
    );
    assert!(notice.contains("followup_task"), "{notice}");
    let batch = drain(&h, "0");
    assert_eq!(batch["next"], "review");
    assert!(!batch.to_string().contains("Show name from package.json"));
    assert!(batch.to_string().contains("fictional-app"));
}

fn expire_parked(h: &Host) {
    let key = kpop_native::identity::sha256(
        h.record()
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
            .as_bytes(),
    );
    let state = h.temp.path().join("private/kpopper/ingestion").join(key);
    let store =
        kpop_native::observer_store::Store::existing(&h.record(), Some(&state), &h.workspace)
            .unwrap()
            .unwrap();
    let db = rusqlite::Connection::open(&store.path).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE sessions SET registration_until=0 WHERE primary_id='parent'",
            [],
        )
        .unwrap(),
        1
    );
}

#[test]
fn the_next_eligible_hook_revalidates_the_parked_worker_after_an_idle_lease() {
    let (h, path) = standby_host("bootstrap", "high", true);
    let original = standby_status(&h);
    expire_parked(&h);
    assert_eq!(standby_status(&h)["bootstrap_required"], true);
    let text = "Correction: the owner chose 21 seats.";
    append_event(
        &path,
        "response_item",
        json!({"type":"message","role":"user","content":text}),
    );
    let notice = h.event(
        "UserPromptSubmit",
        "parent",
        json!({"transcript_path":path,"prompt":text}),
    );
    assert!(notice.contains("followup_task"), "{notice}");
    let renewed = standby_status(&h);
    assert_eq!(renewed["registration"], original["registration"]);
    assert_eq!(renewed["generation"], original["generation"]);
    assert_eq!(renewed["state"], "active");
    assert_eq!(drain(&h, "0")["claim"]["events"][0]["text"], text);
}

#[test]
fn a_changed_worker_cannot_regain_a_parked_lease() {
    let (h, path) = standby_host("bootstrap", "high", true);
    expire_parked(&h);
    append_event(
        &path.with_file_name("rollout-child.jsonl"),
        "turn_context",
        json!({"model":"wrong-model","effort":"high","turn_id":"two"}),
    );
    let text = "Record the new value.";
    let notice = h.event(
        "UserPromptSubmit",
        "parent",
        json!({"transcript_path":path,"prompt":text}),
    );
    assert!(!notice.contains("followup_task"));
    assert_ne!(standby_status(&h)["state"], "active");
}

#[test]
fn consecutive_wakes_before_the_host_appends_the_prompt_use_distinct_turns() {
    let (h, path) = standby_host("bootstrap", "high", true);
    let ask = |turn: &str| {
        h.event("UserPromptSubmit", "parent",
        json!({"turn_id":turn, "transcript_path":path, "prompt":"Please record the correction."}))
    };
    assert!(ask("two").contains("followup_task"));
    assert!(!ask("two").contains("followup_task"));
    h.event(
        "Stop",
        "parent",
        json!({"turn_id":"two", "transcript_path":path}),
    );
    assert!(ask("three").contains("followup_task"));
}

#[test]
fn an_unclaimed_review_can_wake_again_on_a_new_turn_but_not_twice_in_one_turn() {
    let (h, path) = standby_host("bootstrap", "high", true);
    append_event(
        &path,
        "response_item",
        json!({"type":"message","role":"user","content":"The owner corrected the count to 19."}),
    );
    let ask =
        |turn: &str| {
            h.event("UserPromptSubmit", "parent",
        json!({"turn_id":turn, "transcript_path":path, "prompt":"Repeat the previous answer."}))
        };
    assert!(ask("a").contains("followup_task"));
    assert!(!ask("a").contains("followup_task"));
    assert!(ask("b").contains("followup_task"));
    let c = drain(&h, "0");
    assert!(
        c["claim"]["events"][0]["text"]
            .as_str()
            .unwrap()
            .contains("19")
    );
    assert!(!ask("c").contains("followup_task"));
}

#[test]
fn a_missed_startup_gets_one_conditional_handoff_without_capturing_anything() {
    let h = Host::new();
    let dir = h.temp.path().join("host/sessions");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rollout-startup.jsonl");
    append_event(
        &path,
        "session_meta",
        json!({"id":"startup","source":"cli","model_provider":"fixture"}),
    );
    let start = h.event(
        "SessionStart",
        "startup",
        json!({"source":"startup","transcript_path":path}),
    );
    let handle = start
        .split_once("task_name=")
        .unwrap()
        .1
        .split(',')
        .next()
        .unwrap();
    let post = || {
        h.event(
            "PostToolUse",
            "startup",
            json!({"tool_name":"Read","transcript_path":path}),
        )
    };
    let reminder = post();
    assert!(
        reminder.contains(handle) && reminder.contains("authorized"),
        "{reminder}"
    );
    assert!(post().is_empty());
    let state: Value = serde_json::from_str(&h.ok(
        &["observer", "status", "--primary", "startup"],
        None,
        "startup",
    ))
    .unwrap();
    assert!(state["value"]["authority_ref"].is_null());
    assert_eq!(state["value"]["pending_events"], 0);
}

#[test]
fn a_verified_review_in_progress_does_not_receive_repeated_wake_requests() {
    let (h, path) = standby_host("bootstrap", "high", true);
    let worker = path.with_file_name("rollout-child.jsonl");
    let text = "Please retain the corrected value.";
    append_event(
        &path,
        "response_item",
        json!({"type":"message","role":"user","content":text}),
    );
    let prompt = |turn: &str| {
        h.event(
            "UserPromptSubmit",
            "parent",
            json!({"turn_id":turn, "transcript_path":path, "prompt":text}),
        )
    };
    assert!(prompt("first").contains("followup_task"));
    let started = |at: chrono::DateTime<chrono::Utc>| {
        let mut f = fs::OpenOptions::new().append(true).open(&worker).unwrap();
        writeln!(
            f,
            "{}",
            json!({"type":"event_msg","timestamp":at.to_rfc3339(),
            "payload":{"type":"task_started","turn_id":"review"}})
        )
        .unwrap();
    };
    started(chrono::Utc::now());
    assert!(!prompt("second").contains("followup_task"));
    assert_eq!(standby_status(&h)["pending_events"], 1);
    append_event(
        &worker,
        "event_msg",
        json!({"type":"task_complete","turn_id":"review"}),
    );
    assert!(prompt("third").contains("followup_task"));
    started(chrono::Utc::now() - chrono::Duration::minutes(2));
    assert!(prompt("fourth").contains("followup_task"));
}

#[test]
fn an_incomplete_receipt_recovers_only_the_original_verified_child_without_backfill() {
    let (h, path) = standby_transcript("bootstrap", "high", true, "spawn", Some("function_call"));
    let request = "Please record this correction.";
    let prompt = || {
        h.event(
            "UserPromptSubmit",
            "parent",
            json!({"turn_id":"second","transcript_path":path,"prompt":request}),
        )
    };
    let recovery = prompt();
    assert!(
        recovery.contains("followup_task")
            && recovery.contains("/root/observer")
            && recovery.contains("register")
            && recovery.contains("authorized"),
        "{recovery}"
    );
    assert!(!recovery.contains("task_name="));
    assert!(prompt().is_empty());
    let state = standby_status(&h);
    assert!(state["registration"].is_null() && state["authority_ref"].is_null());
    assert_eq!(state["pending_events"], 0);
    h.ok(
        &[
            "observer",
            "register",
            "--primary",
            "parent",
            "--observer",
            "child",
            "--effort",
            "high",
            "--authority-ref",
            "new grant",
        ],
        None,
        "child",
    );
    assert_eq!(standby_status(&h)["registration_mode"], "on_demand");
    assert_eq!(standby_status(&h)["pending_events"], 0);
    let (wrong, p) = standby_transcript("bootstrap", "low", true, "spawn", Some("function_call"));
    let denied = wrong.event(
        "UserPromptSubmit",
        "parent",
        json!({"turn_id":"second","transcript_path":p,"prompt":request}),
    );
    assert!(!denied.contains("followup_task"));
    assert!(standby_status(&wrong)["registration"].is_null());
}

#[test]
fn a_review_reference_covers_only_the_complete_batch_that_was_shown() {
    let (h, path) = standby_host("bootstrap", "high", true);
    for role in ["user", "assistant"] {
        append_event(
            &path,
            "response_item",
            json!({"type":"message","role":role,"content":"Temporary scratch exercise."}),
        );
    }
    h.event("Stop", "parent", json!({"transcript_path":path}));
    let batch = drain(&h, "0");
    let reference = batch["batch_ref"].as_str().expect("full, readable claim");
    let file = batch["claim_file"].as_str().unwrap();
    let complete = |key: &str, outcome: &str| {
        h.call(
            &[
                "observer",
                "complete",
                "--compact",
                "--claim-file",
                file,
                "--reviewed-batch",
                key,
                "--outcome",
                outcome,
                "--reason",
                "read the whole temporary exercise",
            ],
            None,
            "child",
        )
    };
    assert!(!complete("wrong", "quiet").status.success());
    assert!(!complete(reference, "needs_primary").status.success());
    assert_eq!(standby_status(&h)["pending_events"], 2);
    let first = batch["claim"]["events"][0]["id"].as_str().unwrap();
    h.ok(
        &[
            "observer",
            "complete",
            "--claim-file",
            file,
            "--event-ids",
            first,
            "--outcome",
            "quiet",
            "--reason",
            "read first",
        ],
        None,
        "child",
    );
    let remaining = drain(&h, "0");
    assert_eq!(batch["claim_file"], remaining["claim_file"]);
    assert_ne!(batch["batch_ref"], remaining["batch_ref"]);
    assert!(!complete(reference, "quiet").status.success());
    assert_eq!(standby_status(&h)["pending_events"], 1);
    append_event(
        &path,
        "response_item",
        json!({"type":"message","role":"user","content":"Correction that arrived after this claim."}),
    );
    h.event("Stop", "parent", json!({"transcript_path":path}));
    assert!(
        complete(remaining["batch_ref"].as_str().unwrap(), "quiet")
            .status
            .success()
    );
    assert_eq!(standby_status(&h)["pending_events"], 1);
    let later = drain(&h, "0");
    assert_eq!(
        later["claim"]["events"][0]["text"],
        "Correction that arrived after this claim."
    );
}

#[test]
fn a_preview_does_not_offer_a_batch_completion_reference() {
    let (h, path) = standby_host("bootstrap", "high", true);
    append_event(
        &path,
        "response_item",
        json!({"type":"message","role":"user","content":"evidence ".repeat(80)}),
    );
    h.event("Stop", "parent", json!({"transcript_path":path}));
    let batch = drain(&h, "0");
    assert!(batch["claim"]["events"][0]["preview"].is_string());
    assert!(batch.get("batch_ref").is_none());
    assert_eq!(standby_status(&h)["pending_events"], 1);
}

#[test]
fn every_event_bound_to_a_review_reference_is_visible_in_the_drain_reply() {
    let (h, path) = standby_host("bootstrap", "high", true);
    let texts = (0..16)
        .map(|i| format!("event-{i:02} {}", "x".repeat(490)))
        .collect::<Vec<_>>();
    for text in &texts {
        append_event(
            &path,
            "response_item",
            json!({"type":"message","role":"user","content":text}),
        );
    }
    h.event("Stop", "parent", json!({"transcript_path":path}));
    let batch = drain(&h, "0");
    assert!(batch["batch_ref"].is_string());
    let events = batch["claim"]["events"].as_array().unwrap();
    assert!(serde_json::to_vec(&events).unwrap().len() > 8192);
    assert_eq!(events.len(), texts.len());
    for (event, text) in events.iter().zip(texts) {
        assert_eq!(event["text"], text);
        assert!(event.get("preview").is_none());
    }
}

fn narrated_projection(path: &std::path::Path, note: &str, command: &str) {
    append_event(
        path,
        "response_item",
        json!({"type":"message","role":"user","content":"Read name from package.json."}),
    );
    append_event(
        path,
        "response_item",
        json!({"type":"message","role":"assistant","phase":"commentary","content":note}),
    );
    append_event(
        path,
        "response_item",
        json!({"type":"function_call","call_id":"lookup","name":"exec_command","arguments":json!({"cmd":command}).to_string()}),
    );
    append_event(
        path,
        "response_item",
        json!({"type":"function_call_output","call_id":"lookup","output":"fictional-app"}),
    );
}

fn final_projection(path: &std::path::Path, value: &str) {
    append_event(
        path,
        "response_item",
        json!({"type":"message","role":"assistant","phase":"final_answer","content":value}),
    );
}

#[test]
fn unfamiliar_progress_is_preserved_without_waking_and_reaches_the_next_review_once() {
    let (h, p) = standby_host("bootstrap", "high", true);
    let note = "אקרא את השדה בתיקיית העבודה ואציג את הערך.";
    narrated_projection(&p, note, "jq -r .name package.json");
    let interim = h.event(
        "PostToolUse",
        "parent",
        json!({"transcript_path":p,"tool_name":"exec_command"}),
    );
    assert!(!interim.contains("followup_task"), "{interim}");
    assert_eq!(standby_status(&h)["pending_events"], 3);
    final_projection(&p, "fictional-app");
    h.event("Stop", "parent", json!({"transcript_path":p}));
    h.event("Stop", "parent", json!({"transcript_path":p}));
    let held = standby_status(&h);
    assert_eq!(held["pending_events"], 1);
    assert_eq!(held["deferred_progress_events"], 1);
    assert_eq!(held["pending_bytes"], note.len());
    let repeat = "Repeat the previous answer.";
    let hint = h.event(
        "UserPromptSubmit",
        "parent",
        json!({"turn_id":"repeat","transcript_path":p,"prompt":repeat}),
    );
    assert!(!hint.contains("followup_task"), "{hint}");
    append_event(
        &p,
        "response_item",
        json!({"type":"message","role":"user","content":repeat}),
    );
    final_projection(&p, "fictional-app");
    h.event(
        "Stop",
        "parent",
        json!({"turn_id":"repeat","transcript_path":p}),
    );
    assert_eq!(standby_status(&h)["pending_events"], 1);
    let correction = "Correction: the signed number is now 19.";
    append_event(
        &p,
        "response_item",
        json!({"type":"message","role":"user","content":correction}),
    );
    let wake = h.event(
        "UserPromptSubmit",
        "parent",
        json!({"turn_id":"update","transcript_path":p,"prompt":correction}),
    );
    assert!(wake.contains("followup_task"), "{wake}");
    let b = drain(&h, "0");
    let events = b["claim"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["text"], note);
    assert_eq!(events[0]["kind"], "progress");
    assert_eq!(events[1]["text"], correction);
    assert_eq!(standby_status(&h)["deferred_progress_events"], 0);
    assert_eq!(drain(&h, "0")["claim"]["events"], b["claim"]["events"]);
    let first_id = events[0]["id"].as_str().unwrap();
    h.ok(
        &[
            "observer",
            "complete",
            "--compact",
            "--claim-file",
            b["claim_file"].as_str().unwrap(),
            "--event-ids",
            first_id,
            "--outcome",
            "quiet",
            "--reason",
            "reviewed narration only",
        ],
        None,
        "child",
    );
    let last = drain(&h, "0");
    assert_eq!(last["claim"]["events"].as_array().unwrap().len(), 1);
    assert_eq!(last["claim"]["events"][0]["text"], correction);
    assert_eq!(
        finish_review(&h, &last, "needs_primary")["next"],
        "attention"
    );
}

#[test]
fn progress_cannot_hide_an_unverified_command_wrong_value_or_incomplete_answer() {
    for (cmd, reply) in [
        (
            "jq -r .name package.json; touch changed",
            Some("fictional-app"),
        ),
        ("jq -r .name package.json", Some("different")),
        ("jq -r .name package.json", None),
    ] {
        let (h, p) = standby_host("bootstrap", "high", true);
        narrated_projection(&p, "An unexpected progress statement.", cmd);
        if let Some(value) = reply {
            final_projection(&p, value);
        }
        h.event("Stop", "parent", json!({"transcript_path":p}));
        let state = standby_status(&h);
        assert_eq!(state["deferred_progress_events"], 0);
        assert_eq!(state["pending_events"], if reply.is_some() { 4 } else { 3 });
        let notice = h.event(
            "UserPromptSubmit",
            "parent",
            json!({"transcript_path":p,"prompt":"Thanks"}),
        );
        assert!(
            notice.contains("followup_task"),
            "{cmd:?} {reply:?} {notice}"
        );
    }
}

#[test]
fn deferred_progress_never_fills_a_claim_ahead_of_a_fresh_correction() {
    let (h, p) = standby_host("bootstrap", "high", true);
    for i in 0..18 {
        narrated_projection(
            &p,
            &format!("מאתר את הערך במעבר {i}."),
            "jq -r .name package.json",
        );
        final_projection(&p, "fictional-app");
        h.event("Stop", "parent", json!({"transcript_path":p}));
    }
    let s = standby_status(&h);
    assert_eq!(s["pending_events"], 18);
    assert_eq!(s["deferred_progress_events"], 18);
    let text = "Correction from the owner: the number is now 23.";
    append_event(
        &p,
        "response_item",
        json!({"type":"message","role":"user","content":text}),
    );
    let notice = h.event(
        "UserPromptSubmit",
        "parent",
        json!({"transcript_path":p,"prompt":text}),
    );
    assert!(notice.contains("followup_task"));
    let claim = drain(&h, "0");
    let items = claim["claim"]["events"].as_array().unwrap();
    assert_eq!(items.len(), 16);
    assert_eq!(items.last().unwrap()["text"], text);
    assert!(
        items
            .windows(2)
            .all(|pair| pair[0]["start_byte"].as_u64() < pair[1]["start_byte"].as_u64())
    );
    assert_eq!(standby_status(&h)["deferred_progress_events"], 3);
}

#[test]
fn claim_byte_limit_is_applied_to_fresh_evidence_before_deferred_progress() {
    let (h, p) = standby_host("bootstrap", "high", true);
    narrated_projection(&p, &"progress ".repeat(90), "jq -r .name package.json");
    final_projection(&p, "fictional-app");
    h.event("Stop", "parent", json!({"transcript_path":p}));
    assert_eq!(standby_status(&h)["deferred_progress_events"], 1);
    for i in 1..=2 {
        let text = format!("Correction {i}. {}", "contents ".repeat(3620));
        assert!((32600 - 20..32768).contains(&text.len()));
        append_event(
            &p,
            "response_item",
            json!({"type":"message","role":"user","content":text}),
        );
    }
    h.event(
        "UserPromptSubmit",
        "parent",
        json!({"transcript_path":p,"prompt":"Correction."}),
    );
    let b = drain(&h, "0");
    let events = b["claim"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert!(
        events.iter().all(|e| e["role"] == "user"),
        "deferred context displaced a correction"
    );
    assert_eq!(standby_status(&h)["deferred_progress_events"], 1);
}
