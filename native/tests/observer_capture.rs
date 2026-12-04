use kpop_native::{observer_capture, observer_contract};

use serde_json::{Value, json};
use sha2::Digest;
use std::{fs, io::Write};
use tempfile::tempdir;

fn row(value: Value) -> Vec<u8> {
    let mut line = serde_json::to_vec(&value).unwrap();
    line.push(b'\n');
    line
}

fn root(session: &str) -> Value {
    json!({"type":"session_meta","payload":{"id":session,"session_id":session,"source":{"kind":"startup"}}})
}

fn write_rows(path: &std::path::Path, values: &[Value]) -> Vec<u8> {
    let bytes: Vec<u8> = values.iter().flat_map(|value| row(value.clone())).collect();
    fs::write(path, &bytes).unwrap();
    bytes
}

fn message(role: &str, text: &str) -> Value {
    json!({"type":"response_item","payload":{"type":"message","role":role,
        "content":[{"type":if role == "user" {"input_text"} else {"output_text"},"text":text}]}})
}

#[test]
fn captures_visible_messages_once_and_retries_an_incomplete_tail() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    write_rows(
        &path,
        &[
            root("primary-1"),
            message("developer", "internal hook instructions"),
            message("user", "opening prompt"),
            json!({"type":"event_msg","payload":{"type":"assistant_message","text":"duplicate"}}),
            json!({"type":"turn_context","payload":{"model":"hidden"}}),
        ],
    );
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    let assistant = row(message("assistant", "visible answer"));
    file.write_all(&assistant[..assistant.len() - 5]).unwrap();
    let first = observer_capture::parse(&path, "primary-1", None).unwrap();
    assert_eq!(
        first
            .events
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>(),
        ["opening prompt"]
    );
    let offset = first.cursor.offset;
    drop(file);
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(&assistant[assistant.len() - 5..]).unwrap();
    drop(file);
    let second = observer_capture::parse(&path, "primary-1", Some(&first.cursor)).unwrap();
    assert_eq!(second.events.len(), 1);
    assert_eq!(second.events[0].text, "visible answer");
    assert_eq!(first.cursor.offset, offset);
    assert!(second.events[0].start_byte >= offset);
    assert_ne!(first.events[0].id, second.events[0].id);
}

#[cfg(any(unix, windows))]
#[test]
fn a_replacement_with_the_same_contents_and_mtime_cannot_resume_a_cursor() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    write_rows(&path, &[root("primary"), message("user", "first row")]);
    let first = observer_capture::parse(&path, "primary", None).unwrap();

    let replacement = dir.path().join("replacement.jsonl");
    fs::copy(&path, &replacement).unwrap();
    let modified = path.metadata().unwrap().modified().unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&replacement)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    fs::rename(&path, dir.path().join("previous.jsonl")).unwrap();
    fs::rename(replacement, &path).unwrap();

    assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);
    let error = observer_capture::parse(&path, "primary", Some(&first.cursor)).unwrap_err();
    assert!(error.0.contains("transcript source path or identity changed"));
}

#[test]
fn accepts_known_codex_metadata_and_captures_local_shell_output() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    write_rows(
        &path,
        &[
            root("primary-known-rows"),
            json!({"type":"compacted","payload":{"window_id":"next","replacement_history":[]}}),
            json!({"type":"token_usage_record","payload":{"total_token_usage":{"input_tokens":3}}}),
            json!({"type":"response_item","payload":{"type":"local_shell_call","id":"shell-1","command":["printf","hello"],"stdout":"semantic shell output","stderr":""}}),
            message("user", "still captured after metadata"),
        ],
    );
    let batch = observer_capture::parse(&path, "primary-known-rows", None).unwrap();
    assert_eq!(batch.events.len(), 2);
    assert_eq!(batch.events[0].role, "tool");
    assert_eq!(batch.events[0].text, "semantic shell output");
    assert_eq!(batch.events[1].text, "still captured after metadata");
}

#[test]
fn native_child_communication_is_excluded_without_blocking_later_user_content() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("native-child-communication.jsonl");
    let bytes = write_rows(&path, &[
        root("native-primary"),
        json!({"type":"inter_agent_communication_metadata","payload":{"trigger_turn":false}}),
        json!({"type":"response_item","payload":{"type":"agent_message","author":"/root/observer","recipient":"/root","content":[{"type":"input_text","text":"Message Type: FINAL_ANSWER\nPayload:\nOBSERVER_READY"}]}}),
        json!({"type":"response_item","payload":{"type":"agent_message","author":"/root/observer","recipient":"/root","content":[{"type":"encrypted_content","encrypted_content":"opaque-native-message"}]}}),
        message("user", "The approved room is 5."),
    ]);
    let batch = observer_capture::parse(&path, "native-primary", None).unwrap();
    assert_eq!(batch.events.len(), 1);
    assert_eq!(batch.events[0].text, "The approved room is 5.");
    assert_eq!(batch.cursor.offset, bytes.len() as u64);
    let event = &batch.events[0];
    assert_eq!(event.source_sha256, format!("{:x}", sha2::Sha256::digest(&bytes[event.start_byte as usize..event.end_byte as usize])));
}

#[test]
fn accepts_additional_tools_and_filters_literal_code_mode_management_calls() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("code-mode.jsonl");
    let rows = [
        root("primary-code-mode"),
        json!({"type":"response_item","payload":{"type":"additional_tools","id":"tool-definitions","role":"assistant","tools":[{"name":"functions"},{"name":"clock"}]}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"code-management","input":"const a = await tools.exec_command({cmd:\"/opt/codex/bin/kpop --workspace /tmp/project observer status\"}); const b = await tools.exec_command({cmd:\"kpop ingest status\"}); const c = await tools.exec_command({cmd:\"kpop update --input report.json\"}); text(a.output+b.output+c.output);"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"code-management","output":[{"type":"input_text","text":"observer status result"},{"type":"input_text","text":"ingest/update results"}]}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"code-native-management","input":"await tools.collaboration.wait_agent({timeout_ms:1}); text(\"finished\");"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"code-native-management","output":[{"type":"input_text","text":"native wait result"}]}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"code-ordinary","input":"const r = await tools.exec_command({cmd:\"echo kpop observer status\"}); text(r.output);"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"code-ordinary","output":[{"type":"input_text","text":"ordinary shell output"},{"type":"input_text","text":"second output block"}]}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"code-literal-mention","input":"text(\"tools.exec_command({cmd:\\\"kpop observer status\\\"})\");"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"code-literal-mention","output":[{"type":"input_text","text":"literal mention only"}]}}),
        message("user", "later semantic message"),
    ];
    let bytes = write_rows(&path, &rows);
    let batch = observer_capture::parse(&path, "primary-code-mode", None).unwrap();
    assert_eq!(batch.events.len(), 3);
    assert_eq!(
        batch.events[0].text,
        "ordinary shell output\nsecond output block"
    );
    assert_eq!(batch.events[1].text, "literal mention only");
    assert_eq!(batch.events[2].text, "later semantic message");
    let event_row = &bytes[batch.events[0].start_byte as usize..batch.events[0].end_byte as usize];
    assert_eq!(
        batch.events[0].source_sha256,
        format!("{:x}", sha2::Sha256::digest(event_row))
    );
    assert!(batch.cursor.excluded_call_ids.is_empty());
}

#[test]
fn code_mode_does_not_discard_outputs_from_overridden_or_computed_commands() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("code-mode-overrides.jsonl");
    let mut rows = vec![root("code-overrides")];
    for (index, input) in [
        "await tools.exec_command({cmd:'kpop observer status',cmd:'cat evidence.txt'});",
        "await tools.exec_command({cmd:'kpop observer status'.replace('observer status','search topic')});",
        "await tools.exec_command({cmd:'kpop observer status', ...options});",
        "async function unused(){await tools.exec_command({cmd:'kpop observer status'});} text('project data');",
        "if (false) await tools.exec_command({cmd:'kpop observer status'}); text('project data');",
        "const tools = {exec_command: localReader}; await tools.exec_command({cmd:'kpop observer status'});",
        "tools.exec_command = localReader; await tools.exec_command({cmd:'kpop observer status'});",
        "const pattern = /tools.exec_command({cmd:'kpop observer status'})/; text('project data');",
        "await tools.exec_command({cmd:'kpop observer status'}); text(`${(await tools.exec_command({cmd:'cat evidence.txt'})).output}`);",
        "const run = tools.exec_command; const r = await run({cmd:'cat evidence.txt'}); await tools.exec_command({cmd:'kpop observer status'}); text(r.output);",
        "const run = tools\n.exec_command\n; const r = await run({cmd:'cat evidence.txt'}); await tools.exec_command({cmd:'kpop observer status'}); text(r.output);",
        "const run = tools /* alias */ .exec_command; const r = await run({cmd:'cat evidence.txt'}); await tools.exec_command({cmd:'kpop observer status'}); text(r.output);",
    ].iter().enumerate() {
        let id = format!("code-{index}");
        rows.push(json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":id,"input":input}}));
        rows.push(json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":id,"output":[{"type":"input_text","text":format!("project evidence {index}")}]}}));
    }
    rows.push(json!({"type":"response_item","payload":{"type":"function_call","name":"exec","call_id":"plain-exec","arguments":{"cmd":"kpop observer status"}}}));
    rows.push(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"plain-exec","output":"management status"}}));
    write_rows(&path, &rows);
    let batch = observer_capture::parse(&path, "code-overrides", None).unwrap();
    assert_eq!(
        batch
            .events
            .iter()
            .map(|event| event.text.as_str())
            .collect::<Vec<_>>(),
        vec![
            "project evidence 0",
            "project evidence 1",
            "project evidence 2",
            "project evidence 3",
            "project evidence 4",
            "project evidence 5",
            "project evidence 6",
            "project evidence 7",
            "project evidence 8",
            "project evidence 9",
            "project evidence 10",
            "project evidence 11"
        ]
    );
}

#[test]
fn preserves_management_call_exclusion_across_capture_deltas() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let bytes = write_rows(
        &path,
        &[
            root("primary-2"),
            json!({"type":"response_item","payload":{"type":"function_call","name":"functions.collaboration.spawn_agent","call_id":"call-7","arguments":"{}"}}),
        ],
    );
    let first = observer_capture::parse(&path, "primary-2", None).unwrap();
    assert!(first.events.is_empty());
    assert_eq!(first.cursor.offset, bytes.len() as u64);
    assert_eq!(first.cursor.excluded_call_ids, ["call-7"]);

    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(&row(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call-7","output":"private observer result"}}))).unwrap();
    file.write_all(&row(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call-8","output":"visible tool output"}}))).unwrap();
    drop(file);
    let next = observer_capture::parse(&path, "primary-2", Some(&first.cursor)).unwrap();
    assert_eq!(next.events.len(), 1);
    assert_eq!(next.events[0].text, "visible tool output");
    assert!(next.cursor.excluded_call_ids.is_empty());
}

#[test]
fn excludes_bare_shell_tools_and_local_shell_calls_across_deltas() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let first = write_rows(
        &path,
        &[
            root("primary-bare-shell"),
            json!({"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"exec-bare","arguments":["/opt/codex/bin/kpop","--workspace","/tmp/project","observer","submit"]}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"shell-array","arguments":["/opt/codex/bin/kpopper","--workspace","/tmp/project","ingest","status"]}}),
            json!({"type":"response_item","payload":{"type":"local_shell_call","id":"local-shell","command":["/opt/codex/bin/kpop","--workspace","/tmp/project","update","--input","report.json"]}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"shell_command","call_id":"shell-lc","arguments":["/bin/bash","-lc","/opt/codex/bin/kpop --workspace /tmp/project observer submit"]}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"shell-object-lc","arguments":{"cmd":"/bin/bash","args":["-lc","/opt/codex/bin/kpopper --workspace /tmp/project ingest status"]}}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"functions.observer_documentation_lookup","call_id":"ordinary-observer-tool","arguments":"{}"}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"ordinary-shell-mention","arguments":["echo","/opt/codex/bin/kpop","observer"]}}),
        ],
    );
    let captured = observer_capture::parse(&path, "primary-bare-shell", None).unwrap();
    assert!(captured.events.is_empty());
    assert_eq!(
        captured.cursor.excluded_call_ids,
        [
            "exec-bare",
            "local-shell",
            "shell-array",
            "shell-lc",
            "shell-object-lc"
        ]
    );
    assert_eq!(captured.cursor.offset, first.len() as u64);

    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    for call_id in [
        "exec-bare",
        "shell-array",
        "local-shell",
        "shell-lc",
        "shell-object-lc",
    ] {
        file.write_all(&row(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":call_id,"output":format!("private {call_id} result")}}))).unwrap();
    }
    file.write_all(&row(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"ordinary-observer-tool","output":"observer documentation result"}}))).unwrap();
    file.write_all(&row(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"ordinary-shell-mention","output":"the command was only mentioned"}}))).unwrap();
    drop(file);
    let next =
        observer_capture::parse(&path, "primary-bare-shell", Some(&captured.cursor)).unwrap();
    assert_eq!(next.events.len(), 2);
    assert_eq!(next.events[0].text, "observer documentation result");
    assert_eq!(next.events[1].text, "the command was only mentioned");
    assert!(next.cursor.excluded_call_ids.is_empty());
}

#[test]
fn oversized_multrow_deltas_stop_at_complete_row_boundaries_then_continue() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("event-limit.jsonl");
    let mut rows = vec![root("primary-event-limit")];
    rows.extend(
        (0..=observer_contract::MAX_PENDING_EVENTS)
            .map(|index| message("user", &format!("message {index}"))),
    );
    let bytes = write_rows(&path, &rows);
    let first = observer_capture::parse(&path, "primary-event-limit", None).unwrap();
    assert_eq!(first.events.len(), observer_contract::MAX_PENDING_EVENTS);
    assert!(first.cursor.offset < bytes.len() as u64);
    assert!(bytes[first.cursor.offset as usize - 1] == b'\n');
    let second =
        observer_capture::parse(&path, "primary-event-limit", Some(&first.cursor)).unwrap();
    assert_eq!(second.events.len(), 1);
    assert_eq!(
        second.events[0].text,
        format!("message {}", observer_contract::MAX_PENDING_EVENTS)
    );

    let byte_path = dir.path().join("byte-limit.jsonl");
    let large_text = "x".repeat(observer_contract::MAX_EVENT_BYTES);
    let mut rows = vec![root("primary-byte-limit")];
    rows.extend(
        (0..=observer_contract::MAX_PENDING_BYTES / observer_contract::MAX_EVENT_BYTES)
            .map(|_| message("user", &large_text)),
    );
    let byte_file = write_rows(&byte_path, &rows);
    let first = observer_capture::parse(&byte_path, "primary-byte-limit", None).unwrap();
    assert_eq!(
        first.events.len(),
        observer_contract::MAX_PENDING_BYTES / observer_contract::MAX_EVENT_BYTES
    );
    assert_eq!(
        first
            .events
            .iter()
            .map(|event| event.text.len())
            .sum::<usize>(),
        observer_contract::MAX_PENDING_BYTES
    );
    assert!(first.cursor.offset < byte_file.len() as u64);
    let second =
        observer_capture::parse(&byte_path, "primary-byte-limit", Some(&first.cursor)).unwrap();
    assert_eq!(second.events.len(), 1);

    let oversized_path = dir.path().join("single-row-over-limit.jsonl");
    write_rows(
        &oversized_path,
        &[
            root("primary-single-row-limit"),
            message(
                "user",
                &"y".repeat(observer_contract::MAX_PENDING_BYTES + 1),
            ),
        ],
    );
    let error =
        observer_capture::parse(&oversized_path, "primary-single-row-limit", None).unwrap_err();
    assert!(
        error
            .0
            .contains("single transcript row exceeds capture limits")
    );
}

#[test]
fn parse_bounded_respects_remaining_event_and_byte_capacity_without_dropping_rows() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("bounded-events.jsonl");
    let rows = [
        root("primary-bounded-events"),
        message("user", "one"),
        message("user", "two"),
        message("user", "three"),
    ];
    write_rows(&path, &rows);
    let first =
        observer_capture::parse_bounded(&path, "primary-bounded-events", None, 2, 64).unwrap();
    assert_eq!(
        first
            .events
            .iter()
            .map(|event| event.text.as_str())
            .collect::<Vec<_>>(),
        ["one", "two"]
    );
    assert!(first.cursor.offset < fs::metadata(&path).unwrap().len());
    let second = observer_capture::parse_bounded(
        &path,
        "primary-bounded-events",
        Some(&first.cursor),
        2,
        64,
    )
    .unwrap();
    assert_eq!(second.events.len(), 1);
    assert_eq!(second.events[0].text, "three");

    let byte_path = dir.path().join("bounded-bytes.jsonl");
    write_rows(
        &byte_path,
        &[
            root("primary-bounded-bytes"),
            message("user", "123"),
            message("user", "456"),
            message("user", "7"),
        ],
    );
    let first =
        observer_capture::parse_bounded(&byte_path, "primary-bounded-bytes", None, 8, 5).unwrap();
    assert_eq!(first.events.len(), 1);
    assert_eq!(first.events[0].text, "123");
    let second = observer_capture::parse_bounded(
        &byte_path,
        "primary-bounded-bytes",
        Some(&first.cursor),
        8,
        5,
    )
    .unwrap();
    assert_eq!(
        second
            .events
            .iter()
            .map(|event| event.text.as_str())
            .collect::<Vec<_>>(),
        ["456", "7"]
    );

    let atomic_path = dir.path().join("bounded-atomic-row.jsonl");
    write_rows(
        &atomic_path,
        &[
            root("primary-bounded-atomic"),
            message("user", &"x".repeat(observer_contract::MAX_EVENT_BYTES + 1)),
        ],
    );
    let partial =
        observer_capture::parse_bounded(&atomic_path, "primary-bounded-atomic", None, 1, 64 * 1024)
            .unwrap();
    assert!(partial.events.is_empty());
    assert_eq!(
        partial.cursor.offset,
        row(root("primary-bounded-atomic")).len() as u64
    );
    let full = observer_capture::parse_bounded(
        &atomic_path,
        "primary-bounded-atomic",
        Some(&partial.cursor),
        2,
        64 * 1024,
    )
    .unwrap();
    assert_eq!(full.events.len(), 2);
    assert_eq!(full.events[0].chunk_index, 0);
    assert_eq!(full.events[1].chunk_index, 1);

    let zero = observer_capture::parse_bounded(&atomic_path, "primary-bounded-atomic", None, 0, 0)
        .unwrap();
    assert!(zero.events.is_empty());
    assert_eq!(
        zero.cursor.offset,
        row(root("primary-bounded-atomic")).len() as u64
    );
}

#[test]
fn parse_bounded_status_flags_capacity_only_not_eof_or_partial_tail() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("capacity-status.jsonl");
    let bytes = write_rows(
        &path,
        &[
            root("primary-capacity-status"),
            message("user", "first"),
            message("user", "second"),
        ],
    );
    let (first, capacity_blocked) =
        observer_capture::parse_bounded_status(&path, "primary-capacity-status", None, 1, 64)
            .unwrap();
    assert!(capacity_blocked);
    assert_eq!(first.events.len(), 1);
    assert!(first.cursor.offset < bytes.len() as u64);

    let (last, capacity_blocked) = observer_capture::parse_bounded_status(
        &path,
        "primary-capacity-status",
        Some(&first.cursor),
        1,
        64,
    )
    .unwrap();
    assert!(!capacity_blocked);
    assert_eq!(last.events[0].text, "second");
    assert_eq!(last.cursor.offset, bytes.len() as u64);

    let partial_path = dir.path().join("partial-tail-status.jsonl");
    let complete = write_rows(
        &partial_path,
        &[
            root("primary-partial-status"),
            message("user", "complete row"),
        ],
    );
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&partial_path)
        .unwrap();
    file.write_all(b"{\"type\":\"response_item\"").unwrap();
    drop(file);
    let (partial, capacity_blocked) = observer_capture::parse_bounded_status(
        &partial_path,
        "primary-partial-status",
        None,
        4,
        128,
    )
    .unwrap();
    assert!(!capacity_blocked);
    assert_eq!(partial.events.len(), 1);
    assert_eq!(partial.cursor.offset, complete.len() as u64);
}

#[test]
fn excludes_kpop_management_commands_with_global_flags_and_nested_exec_json() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let first = write_rows(
        &path,
        &[
            root("primary-cli-exclusion"),
            json!({"type":"response_item","payload":{"type":"function_call","name":"functions.exec_command","call_id":"call-absolute-kpop","arguments":{"cmd":"/opt/codex/bin/kpop --workspace /tmp/project --state-dir state observer submit --event-ids x"}}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"tools.exec_command","call_id":"call-nested-kpopper","arguments":"{\"cmd\":\"/opt/codex/bin/kpopper --workspace /tmp/project ingest status\"}"}}),
        ],
    );
    let captured = observer_capture::parse(&path, "primary-cli-exclusion", None).unwrap();
    assert!(captured.events.is_empty());
    assert_eq!(
        captured.cursor.excluded_call_ids,
        ["call-absolute-kpop", "call-nested-kpopper"]
    );
    assert_eq!(captured.cursor.offset, first.len() as u64);

    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(&row(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call-absolute-kpop","output":"observer submit result"}}))).unwrap();
    file.write_all(&row(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call-nested-kpopper","output":"ingest status result"}}))).unwrap();
    drop(file);
    let next =
        observer_capture::parse(&path, "primary-cli-exclusion", Some(&captured.cursor)).unwrap();
    assert!(next.events.is_empty());
    assert!(next.cursor.excluded_call_ids.is_empty());
}

#[test]
fn excludes_punctuated_shell_wrappers_without_filtering_echo_or_grep_mentions() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("wrapper-commands.jsonl");
    let cases = [
        ("semicolon", "cd /proj; /opt/codex/bin/kpop observer status"),
        ("time", "time /opt/codex/bin/kpop ingest status"),
        ("nohup", "nohup /opt/codex/bin/kpop observer status"),
        (
            "timeout",
            "timeout 30 nice -n 5 /opt/codex/bin/kpopper update --input report.json",
        ),
        ("xargs", "xargs /opt/codex/bin/kpop observer status"),
        (
            "subshell",
            "( cd /proj; /bin/bash --norc -c '/opt/codex/bin/kpop update --input report.json' )",
        ),
    ];
    let mut values = vec![root("primary-shell-wrappers")];
    for (id, command) in cases {
        values.push(json!({"type":"response_item","payload":{"type":"function_call","name":"shell_command","call_id":id,"arguments":command}}));
    }
    values.push(json!({"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"echo-mention","arguments":"echo /opt/codex/bin/kpop observer status"}}));
    values.push(json!({"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"grep-mention","arguments":"grep kpop transcript.txt"}}));
    write_rows(&path, &values);
    let first = observer_capture::parse(&path, "primary-shell-wrappers", None).unwrap();
    assert!(first.events.is_empty());
    assert_eq!(first.cursor.excluded_call_ids.len(), cases.len());
    for (id, _) in cases {
        assert!(
            first
                .cursor
                .excluded_call_ids
                .iter()
                .any(|excluded| excluded == id)
        );
    }

    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    for (id, _) in cases {
        file.write_all(&row(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":id,"output":format!("management result {id}")}}))).unwrap();
    }
    for id in ["echo-mention", "grep-mention"] {
        file.write_all(&row(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":id,"output":format!("ordinary result {id}")}}))).unwrap();
    }
    drop(file);
    let next =
        observer_capture::parse(&path, "primary-shell-wrappers", Some(&first.cursor)).unwrap();
    assert_eq!(next.events.len(), 2);
    assert_eq!(next.events[0].text, "ordinary result echo-mention");
    assert_eq!(next.events[1].text, "ordinary result grep-mention");
    assert!(next.cursor.excluded_call_ids.is_empty());
}

#[test]
fn activation_cursor_skips_history_and_carries_only_open_management_calls() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let bytes = write_rows(
        &path,
        &[
            root("primary-activation"),
            message("user", "pre-opt-in text must not be captured"),
            json!({"type":"response_item","payload":{"type":"function_call","name":"kpop observer claim","call_id":"closed-call","arguments":"{}"}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"closed-call","output":"old observer result"}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"functions.collaboration.followup_task","call_id":"open-call","arguments":"{}"}}),
        ],
    );
    let cursor = observer_capture::cursor_at_activation(&path, "primary-activation").unwrap();
    assert_eq!(cursor.offset, bytes.len() as u64);
    assert_eq!(cursor.excluded_call_ids, ["open-call"]);

    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(&row(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"open-call","output":"late management output"}}))).unwrap();
    file.write_all(&row(message("user", "post-opt-in text")))
        .unwrap();
    drop(file);
    let batch = observer_capture::parse(&path, "primary-activation", Some(&cursor)).unwrap();
    assert_eq!(batch.events.len(), 1);
    assert_eq!(batch.events[0].text, "post-opt-in text");
    assert!(batch.cursor.excluded_call_ids.is_empty());
}

#[test]
fn rejects_identity_rewrites_unknown_content_and_subagent_sources() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    write_rows(&path, &[root("primary-3"), message("user", "stable")]);
    let initial = observer_capture::parse(&path, "primary-3", None).unwrap();
    let mut rewritten = fs::read(&path).unwrap();
    let needle = b"stable";
    let at = rewritten
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap();
    rewritten[at] = b'S';
    fs::write(&path, rewritten).unwrap();
    assert!(
        observer_capture::parse(&path, "primary-3", Some(&initial.cursor))
            .unwrap_err()
            .0
            .contains("prefix was rewritten")
    );

    write_rows(
        &path,
        &[
            root("primary-3"),
            json!({"type":"response_item","payload":{"type":"unknown_future_kind"}}),
        ],
    );
    assert!(
        observer_capture::parse(&path, "primary-3", None)
            .unwrap_err()
            .0
            .contains("unknown response_item")
    );

    write_rows(
        &path,
        &[
            json!({"type":"session_meta","payload":{"id":"primary-3","source":{"subagent":{"thread_spawn":{"parent_thread_id":"parent"}}}}}),
        ],
    );
    assert!(
        observer_capture::parse(&path, "primary-3", None)
            .unwrap_err()
            .0
            .contains("subagent source")
    );
}

#[test]
fn redacts_secrets_truncates_tool_output_and_keeps_original_digest_and_ranges() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let output = format!("api_key=abcdefgh12345678 {}", "x".repeat(40 * 1024));
    let bytes = write_rows(
        &path,
        &[
            root("primary-4"),
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"tool-4","output":output.clone()}}),
            message("user", "token: abcdefghijklmnop"),
        ],
    );
    let batch = observer_capture::parse(&path, "primary-4", None).unwrap();
    assert_eq!(batch.events.len(), 2);
    let tool = &batch.events[0];
    assert!(tool.truncated);
    assert!(tool.redacted);
    assert!(!tool.text.contains("abcdefgh12345678"));
    assert_eq!(tool.end_byte - tool.start_byte, row(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"tool-4","output":output}})).len() as u64);
    assert_eq!(
        tool.source_sha256,
        format!(
            "{:x}",
            sha2::Sha256::digest(&bytes[tool.start_byte as usize..tool.end_byte as usize])
        )
    );
    assert!(batch.events[1].redacted);
    assert_eq!(batch.events[1].text, "[REDACTED]");
}

#[test]
fn redacts_json_credentials_aws_keys_and_natural_password_phrases() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let text = r#"{"password": "Hunter2Hunter2!", "api_key": "live_abcdef1234567890", "AWS_SECRET_ACCESS_KEY": "wJalrXUtnFEMI/K7MDENGEXAMPLE", "secret_access_key": "another-secret-value"}; my password is Hunter2Again!"#;
    let bytes = write_rows(&path, &[root("primary-redaction"), message("user", text)]);
    let batch = observer_capture::parse(&path, "primary-redaction", None).unwrap();
    assert_eq!(batch.events.len(), 1);
    let event = &batch.events[0];
    assert!(event.redacted);
    for secret in [
        "Hunter2Hunter2!",
        "live_abcdef1234567890",
        "wJalrXUtnFEMI/K7MDENGEXAMPLE",
        "another-secret-value",
        "Hunter2Again!",
    ] {
        assert!(!event.text.contains(secret), "leaked {secret}");
    }
    let original_row = &bytes[event.start_byte as usize..event.end_byte as usize];
    assert_eq!(
        event.source_sha256,
        format!("{:x}", sha2::Sha256::digest(original_row))
    );
}

#[test]
fn redacts_database_urls_password_is_and_passwd_without_masking_numeric_max_token() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let text = "postgres://admin:Sup3rS3cret@db.example/app; the password is QuickBrownFox!; passwd: t0psecret; password=abc; token=def; max token: 4096 per request";
    let bytes = write_rows(
        &path,
        &[root("primary-redaction-residual"), message("user", text)],
    );
    let batch = observer_capture::parse(&path, "primary-redaction-residual", None).unwrap();
    assert_eq!(batch.events.len(), 1);
    let event = &batch.events[0];
    assert!(event.redacted);
    for secret in ["Sup3rS3cret", "QuickBrownFox!", "t0psecret", "abc", "def"] {
        assert!(!event.text.contains(secret), "leaked {secret}");
    }
    assert!(event.text.contains("max token: 4096 per request"));
    let original_row = &bytes[event.start_byte as usize..event.end_byte as usize];
    assert_eq!(
        event.source_sha256,
        format!("{:x}", sha2::Sha256::digest(original_row))
    );
}

#[test]
fn validates_cursor_prefix_and_keeps_utf8_chunk_boundaries() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    write_rows(
        &path,
        &[root("primary-5"), message("user", &"é".repeat(17 * 1024))],
    );
    let batch = observer_capture::parse(&path, "primary-5", None).unwrap();
    assert_eq!(batch.events.len(), 2);
    assert!(
        batch
            .events
            .iter()
            .all(|e| e.text.len() <= observer_contract::MAX_EVENT_BYTES)
    );
    assert!(
        batch
            .events
            .iter()
            .all(|e| std::str::from_utf8(e.text.as_bytes()).is_ok())
    );
    assert_eq!(batch.events[0].chunk_index, 0);
    assert_eq!(batch.events[1].chunk_index, 1);

    let mut bad = batch.cursor.clone();
    bad.prefix_sha256 = "0".repeat(64);
    assert!(
        observer_capture::parse(&path, "primary-5", Some(&bad))
            .unwrap_err()
            .0
            .contains("prefix was rewritten")
    );
}

#[test]
fn refuses_symlink_sources() {
    let dir = tempdir().unwrap();
    let target = dir.path().join("target.jsonl");
    write_rows(&target, &[root("primary-6")]);
    let link = dir.path().join("link.jsonl");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&target, &link).unwrap();
    assert!(
        observer_capture::parse(&link, "primary-6", None)
            .unwrap_err()
            .0
            .contains("non-symlink")
    );
}

#[test]
fn activation_waits_for_complete_eof_without_backfilling_private_partial_history() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("activation-partial.jsonl");
    write_rows(
        &path,
        &[root("activation-partial"), message("user", "older history")],
    );
    let pending = row(message("user", "private preactivation finding"));
    let split = pending.len() / 2;
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&pending[..split])
        .unwrap();
    assert!(observer_capture::cursor_at_activation(&path, "activation-partial").is_err());
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&pending[split..])
        .unwrap();
    let cursor = observer_capture::cursor_at_activation(&path, "activation-partial").unwrap();
    assert!(
        observer_capture::parse(&path, "activation-partial", Some(&cursor))
            .unwrap()
            .events
            .is_empty()
    );
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&row(message("user", "new boundary finding")))
        .unwrap();
    let batch = observer_capture::parse(&path, "activation-partial", Some(&cursor)).unwrap();
    assert_eq!(batch.events.len(), 1);
    assert_eq!(batch.events[0].text, "new boundary finding");
}

#[test]
fn local_shell_action_management_output_closes_exclusion_across_deltas() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    write_rows(
        &path,
        &[
            root("primary-local-action"),
            json!({"type":"response_item","payload":{"type":"local_shell_call","id":"local","action":{"type":"exec","command":["kpop","observer","status"]}}}),
        ],
    );
    let first = observer_capture::parse(&path, "primary-local-action", None).unwrap();
    assert_eq!(first.cursor.excluded_call_ids, ["local"]);
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(&row(json!({"type":"response_item","payload":{"type":"local_shell_call","id":"local","stdout":"private management output"}}))).unwrap();
    file.write_all(&row(message("user", "new semantic fact")))
        .unwrap();
    drop(file);
    let next = observer_capture::parse(&path, "primary-local-action", Some(&first.cursor)).unwrap();
    assert_eq!(next.events.len(), 1);
    assert_eq!(next.events[0].text, "new semantic fact");
    assert!(next.cursor.excluded_call_ids.is_empty());
    assert!(
        observer_capture::cursor_at_activation(&path, "primary-local-action")
            .unwrap()
            .excluded_call_ids
            .is_empty()
    );
}
