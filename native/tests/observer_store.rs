#![cfg(unix)]
use kpop_native::{Error, observer_contract as C, observer_store::Store};
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn store() -> (tempfile::TempDir, PathBuf, Store) {
    let temp = tempfile::tempdir().unwrap();
    let record = temp.path().join("GROUNDING.yaml");
    fs::write(&record, "version: 1\n").unwrap();
    let state = temp.path().join("state");
    let store = Store::create(&record, Some(&state), temp.path()).unwrap();
    (temp, record, store)
}

fn event(id: &str, primary: &str, text: &str, at: u64) -> C::Event {
    C::Event {
        id: id.into(),
        primary_id: primary.into(),
        source_path: "/tmp/transcript.jsonl".into(),
        source_identity: "source-instance-1".into(),
        start_byte: at,
        end_byte: at + 10,
        source_sha256: "a".repeat(64),
        kind: "message".into(),
        role: "user".into(),
        text: text.into(),
        truncated: false,
        redacted: false,
        chunk_index: 0,
        chunk_count: 1,
        timestamp: None,
    }
}
fn batch(events: Vec<C::Event>, offset: u64) -> C::CaptureBatch {
    C::CaptureBatch {
        cursor: C::Cursor {
            source_path: "/tmp/transcript.jsonl".into(),
            source_identity: "source-instance-1".into(),
            offset,
            prefix_sha256: "b".repeat(64),
            excluded_call_ids: vec![],
        },
        events,
    }
}
fn register(s: &Store, primary: &str, observer: &str) {
    s.register(
        primary,
        C::Registration {
            observer_id: observer.into(),
            parent_id: primary.into(),
            model: "gpt-6-luna".into(),
            effort: "high".into(),
            provider: "openai".into(),
            attestation_sha256: "c".repeat(64),
            account_verified: true,
        },
    )
    .unwrap();
}
fn enabled_store(s: &Store) {
    s.enable("maintenance-authorization:test").unwrap();
}

#[test]
fn offered_bootstrap_owns_routine_retention_before_registration_and_after_release() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let first = batch(vec![event("one", "primary1", "First", 0)], 10);
    s.capture("primary1", None, &first).unwrap();
    assert!(!s.owns_routine_retention("primary1").unwrap());
    let bootstrap = kpop_native::identity::sha256(b"observer-bootstrap-required");
    s.offer_notice("primary1", &bootstrap, 1800.0).unwrap();
    assert!(s.owns_routine_retention("primary1").unwrap());
    assert!(!s.owns_routine_retention("other").unwrap());
    register(&s, "primary1", "child");
    s.release("primary1", "child").unwrap();
    assert!(s.owns_routine_retention("primary1").unwrap());
    s.disable().unwrap();
    assert!(!s.owns_routine_retention("primary1").unwrap());
}

#[test]
fn waiting_claim_collects_neighboring_hook_captures_under_one_lease() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    register(&s, "primary1", "child");
    let first = batch(vec![event("one", "primary1", "First", 0)], 10);
    s.capture("primary1", None, &first).unwrap();
    let reader = s.clone();
    let claim = std::thread::spawn(move || {
        reader.claim("primary1", "child", 2.0).unwrap().unwrap()
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    let second = batch(vec![event("two", "primary1", "Second", 10)], 20);
    s.capture("primary1", Some(&first.cursor), &second).unwrap();
    let claim = claim.join().unwrap();
    let ids: Vec<_> = claim.events.iter().map(|event| event.id.as_str()).collect();
    assert_eq!(ids, ["one", "two"]);
    let renewed = s.claim("primary1", "child", 0.0).unwrap().unwrap();
    assert_eq!(renewed.token, claim.token);
}

#[test]
fn upgrade_preserves_explicit_observer_preferences_and_pending_events() {
    for enabled in [true, false] {
        let (_temp, _record, s) = store();
        enabled_store(&s);
        s.capture(
            "primary1",
            None,
            &batch(vec![event("e1", "primary1", "Existing fact.", 0)], 20),
        )
        .unwrap();
        if !enabled {
            s.disable().unwrap();
        }
        rusqlite::Connection::open(&s.path)
            .unwrap()
            .execute_batch(
                "ALTER TABLE sessions DROP COLUMN session_authority_ref; PRAGMA user_version=4;",
            )
            .unwrap();
        let status = s.status("primary1").unwrap();
        assert_eq!(status.enabled, enabled);
        assert_eq!(
            status.authority_ref.as_deref(),
            Some("maintenance-authorization:test")
        );
        assert_eq!(status.pending_events, 1);
    }
}

#[test]
fn disabled_status_for_unseen_sessions_preserves_database_and_lockfiles() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.disable().unwrap();
    let before = std::fs::read(&s.path).unwrap();
    let lock = s.path.with_file_name("writer.lock");
    let had_lock = lock.exists();
    let status = s.status("new-off-session").unwrap();
    assert_eq!(status.state, "disabled");
    assert_eq!(status.pending_events, 0);
    assert_eq!(std::fs::read(&s.path).unwrap(), before);
    assert_eq!(lock.exists(), had_lock);
}

#[test]
fn capture_commits_cursor_and_events_atomically_and_deduplicates() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let first = batch(vec![event("event1", "primary1", "keep this", 0)], 20);
    let status = s.capture("primary1", None, &first).unwrap();
    assert_eq!(status.pending_events, 1);
    assert_eq!(s.cursor("primary1").unwrap(), Some(first.cursor.clone()));
    assert!(s.capture("primary1", None, &batch(vec![], 30)).is_err());
    assert_eq!(s.status("primary1").unwrap().pending_events, 1);
    let conflicting = batch(vec![event("event1", "primary1", "altered", 0)], 30);
    assert!(
        s.capture("primary1", Some(&first.cursor), &conflicting)
            .is_err()
    );
    assert_eq!(s.cursor("primary1").unwrap(), Some(first.cursor.clone()));
    let replay = s.capture("primary1", Some(&first.cursor), &first).unwrap();
    assert_eq!(replay.pending_events, 1);
}

#[test]
fn stale_claim_cannot_complete_after_registration_recovery() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(vec![event("event1", "primary1", "hello", 0)], 10),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    s.release("primary1", "observer1").unwrap();
    register(&s, "primary1", "observer2");
    let done = C::Completion {
        event_ids: vec!["event1".into()],
        outcome: C::Outcome::Quiet,
        receipt: None,
        reason: None,
    };
    assert!(s.complete(&claim, &done).is_err());
    assert_eq!(s.status("primary1").unwrap().pending_events, 1);
}

#[test]
fn submission_is_immutable_and_unknown_callback_outcome_requires_exact_retry() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(
            vec![event("event1", "primary1", "The count is four.", 0)],
            20,
        ),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let ids = vec!["event1".to_owned()];
    let report = json!({"report":{"event_id":"runtime-owned","target":"facts.count","value":4},"selections":[{"event_id":"event1","quote":"count is four"}]});
    let first = s
        .submit(&claim, &ids, 0, &report, |_| {
            Err(Error("writer outcome unknown".into()))
        })
        .unwrap();
    assert!(matches!(first.outcome, C::Outcome::ReconciliationRequired));
    let attention = s.attention("primary1").unwrap();
    assert_eq!(attention[0]["event_ids"], json!(["event1"]));
    assert_eq!(attention[0]["attempt"], 0);
    assert_eq!(attention[0]["reason"], "writer outcome unknown");
    assert!(!attention[0].as_object().unwrap().contains_key("report"));
    let prepared = s.prepared("primary1", &ids, 0).unwrap().unwrap();
    assert_eq!(prepared["report"]["value"], 4);
    let altered = json!({"report":{"target":"other"},"selections":[{"event_id":"event1","quote":"The count"}]});
    assert!(
        s.submit(&claim, &ids, 0, &altered, |_| Ok(
            json!({"state":"applied"})
        ))
        .is_err()
    );
    // A same-owner heartbeat returns the same claim; crash recovery gets a
    // replacement token only after the previous lease expires.
    let resumed = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    assert_eq!(resumed.token, claim.token);
    assert_eq!(resumed.events, claim.events);
    rusqlite::Connection::open(&s.path)
        .unwrap()
        .execute(
            "UPDATE sessions SET claim_until=0 WHERE primary_id='primary1'",
            [],
        )
        .unwrap();
    let retry_claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let retry = s
        .submit(&retry_claim, &ids, 0, &report, |_| {
            Ok(json!({"state":"applied","event_id":"runtime-owned"}))
        })
        .unwrap();
    assert!(matches!(retry.outcome, C::Outcome::Applied));
    assert_eq!(s.status("primary1").unwrap().pending_events, 0);
    assert!(
        s.submit(&claim, &ids, 1, &report, |_| Ok(json!({"state":"applied"})))
            .is_err()
    );
}

#[test]
fn submit_rejects_model_edited_claim_text_and_source_digest_before_callback() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(vec![event("event1", "primary1", "captured words", 0)], 20),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let report = json!({"report":{"target":"facts.count"},"selections":[{"event_id":"event1","quote":"forged source"}]});
    let invoked = Arc::new(AtomicBool::new(false));
    let callback_was_invoked = invoked.clone();
    let mut forged = claim.clone();
    forged.events[0].text = "forged source".into();
    assert!(s.validate_claim_input(&forged).is_err());
    assert!(
        s.submit(&forged, &["event1".into()], 0, &report, |_| {
            callback_was_invoked.store(true, Ordering::SeqCst);
            Ok(json!({"state":"applied"}))
        })
        .is_err()
    );
    assert!(!invoked.load(Ordering::SeqCst));
    let mut forged_digest = claim;
    forged_digest.events[0].source_sha256 = "d".repeat(64);
    assert!(
        s.submit(&forged_digest, &["event1".into()], 0, &report, |_| {
            invoked.store(true, Ordering::SeqCst);
            Ok(json!({"state":"applied"}))
        })
        .is_err()
    );
    assert!(!invoked.load(Ordering::SeqCst));
}

#[test]
fn backpressure_disable_and_confirmed_purge_preserve_session_fences() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let events = (0..C::MAX_PENDING_EVENTS)
        .map(|n| event(&format!("e{n}"), "primary1", "x", n as u64 * 10))
        .collect();
    let full = batch(events, 10_240);
    s.capture("primary1", None, &full).unwrap();
    let overflow = batch(vec![event("e1024", "primary1", "x", 10_240)], 10_250);
    assert!(
        s.capture("primary1", Some(&full.cursor), &overflow)
            .is_err()
    );
    assert_eq!(s.cursor("primary1").unwrap(), Some(full.cursor.clone()));
    assert!(s.purge("primary1", "wrong").is_err());
    s.disable().unwrap();
    assert_eq!(
        s.status("primary1").unwrap().pending_events,
        C::MAX_PENDING_EVENTS as u64
    );
    s.purge("primary1", "primary1").unwrap();
    assert_eq!(s.status("primary1").unwrap().pending_events, 0);
}

#[test]
fn writer_lock_makes_registration_and_purge_report_busy() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    register(&s, "primary1", "observer1");
    let path = s.path.clone();
    let lock = thread::spawn(move || {
        let f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.parent().unwrap().join("writer.lock"))
            .unwrap();
        use fs2::FileExt;
        f.lock_exclusive().unwrap();
        thread::sleep(Duration::from_millis(700));
    });
    thread::sleep(Duration::from_millis(40));
    let st = s
        .register(
            "primary1",
            C::Registration {
                observer_id: "observer1".into(),
                parent_id: "primary1".into(),
                model: "gpt-6-luna".into(),
                effort: "high".into(),
                provider: "openai".into(),
                attestation_sha256: "c".repeat(64),
                account_verified: true,
            },
        )
        .unwrap_err();
    assert_eq!(st.0, "observer_writer_busy");
    s.disable().unwrap();
    assert!(s.purge("primary1", "primary1").is_err());
    lock.join().unwrap();
}

#[test]
fn live_submit_lock_prevents_claim_replacement_and_suppresses_bootstrap() {
    use std::sync::mpsc;
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(
            vec![event("event1", "primary1", "The count is four.", 0)],
            20,
        ),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (continue_tx, continue_rx) = mpsc::channel();
    let writer_store = s.clone();
    let writer_claim = claim.clone();
    let report = json!({"report":{"target":"facts.count","value":4},"selections":[{"event_id":"event1","quote":"count is four"}]});
    let writer = thread::spawn(move || {
        writer_store
            .submit(&writer_claim, &["event1".into()], 0, &report, |_| {
                entered_tx.send(()).unwrap();
                continue_rx.recv().unwrap();
                Ok(json!({"state":"applied"}))
            })
            .unwrap()
    });
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(s.owns_routine_retention("primary1").unwrap());
    let db = rusqlite::Connection::open(&s.path).unwrap();
    db.execute(
        "UPDATE sessions SET claim_until=0,registration_until=0 WHERE primary_id=?1",
        ["primary1"],
    )
    .unwrap();
    drop(db);
    assert!(!s.owns_routine_retention("primary1").unwrap());
    let busy = s.status("primary1").unwrap();
    assert_eq!(busy.state, "busy");
    assert!(!busy.bootstrap_required);
    assert!(s.claim("primary1", "observer1", 0.0).unwrap().is_none());
    let replacement = C::Registration {
        observer_id: "observer2".into(),
        parent_id: "primary1".into(),
        model: "gpt-6-luna".into(),
        effort: "high".into(),
        provider: "openai".into(),
        attestation_sha256: "d".repeat(64),
        account_verified: true,
    };
    assert_eq!(
        s.register("primary1", replacement).unwrap_err().0,
        "observer_writer_busy"
    );
    continue_tx.send(()).unwrap();
    assert!(matches!(
        writer.join().unwrap().outcome,
        C::Outcome::Applied
    ));
}

#[test]
fn brief_status_lock_contention_does_not_fail_submit_or_complete() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(
            vec![
                event("a", "primary1", "source a", 0),
                event("b", "primary1", "source b", 20),
            ],
            40,
        ),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let lock_path = s.path.parent().unwrap().join("writer.lock");
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let lock = thread::spawn(move || {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path)
            .unwrap();
        use fs2::FileExt;
        file.lock_exclusive().unwrap();
        entered_tx.send(()).unwrap();
        thread::sleep(Duration::from_millis(100));
    });
    entered_rx.recv().unwrap();
    let started = Instant::now();
    s.complete(
        &claim,
        &C::Completion {
            event_ids: vec!["a".into()],
            outcome: C::Outcome::Quiet,
            receipt: None,
            reason: None,
        },
    )
    .unwrap();
    assert!(started.elapsed() >= Duration::from_millis(80));
    lock.join().unwrap();

    let lock_path = s.path.parent().unwrap().join("writer.lock");
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let lock = thread::spawn(move || {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path)
            .unwrap();
        use fs2::FileExt;
        file.lock_exclusive().unwrap();
        entered_tx.send(()).unwrap();
        thread::sleep(Duration::from_millis(100));
    });
    entered_rx.recv().unwrap();
    let report = json!({"report":{"target":"facts.count","value":1},"selections":[{"event_id":"b","quote":"source b"}]});
    let started = Instant::now();
    let result = s
        .submit(&claim, &["b".into()], 0, &report, |_| {
            Ok(json!({"state":"applied"}))
        })
        .unwrap();
    assert!(started.elapsed() >= Duration::from_millis(80));
    assert!(matches!(result.outcome, C::Outcome::Applied));
    lock.join().unwrap();
}

#[test]
fn existing_refuses_symlinked_database_and_wrong_record_identity() {
    let (temp, record, s) = store();
    let other = temp.path().join("other.yaml");
    fs::write(&other, "version: 1\n").unwrap();
    assert!(Store::existing(&other, Some(&temp.path().join("state")), temp.path()).is_err());
    let db = s.path.clone();
    fs::remove_file(&db).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&record, &db).unwrap();
    assert!(Store::existing(&record, Some(&temp.path().join("state")), temp.path()).is_err());
}

#[test]
fn notice_fingerprint_is_deduplicated_within_its_cooldown() {
    let (_temp, _record, s) = store();
    assert!(s.offer_notice("primary1", &"e".repeat(64), 1800.0).unwrap());
    assert!(!s.offer_notice("primary1", &"e".repeat(64), 1800.0).unwrap());
}

#[test]
fn missing_account_identifier_remains_unknown_without_discarding_native_route_attestation() {
    let (_temp, _record, s) = store();
    s.enable("fixture native parent delegation").unwrap();
    let registration = C::Registration {
        observer_id: "child".into(),
        parent_id: "parent".into(),
        model: "gpt-6-luna".into(),
        effort: "high".into(),
        provider: "azureluna".into(),
        attestation_sha256: "a".repeat(64),
        account_verified: false,
    };
    let status = s.register("parent", registration).unwrap();
    assert!(!status.registration.unwrap().account_verified);
}

#[test]
fn one_claim_can_process_separate_groups_without_revoking_remaining_events() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(
            vec![
                event("first", "primary1", "first source", 0),
                event("second", "primary1", "second source", 20),
            ],
            40,
        ),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let completed = C::Completion {
        event_ids: vec!["first".into()],
        outcome: C::Outcome::Quiet,
        receipt: None,
        reason: Some("transient".into()),
    };
    s.complete(&claim, &completed).unwrap();
    let report = json!({"report":{},"selections":[{"event_id":"second","quote":"second source"}]});
    assert!(matches!(
        s.submit(&claim, &["second".into()], 0, &report, |_| Ok(
            json!({"state":"applied"})
        ))
        .unwrap()
        .outcome,
        C::Outcome::Applied
    ));
    assert_eq!(s.status("primary1").unwrap().pending_events, 0);
}

#[test]
fn unknown_writer_outcome_cannot_be_discarded_with_a_quiet_completion() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(vec![event("first", "primary1", "source", 0)], 20),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let report = json!({"report":{},"selections":[{"event_id":"first","quote":"source"}]});
    s.submit(&claim, &["first".into()], 0, &report, |_| {
        Err(Error("unknown transport result".into()))
    })
    .unwrap();
    let completion = C::Completion {
        event_ids: vec!["first".into()],
        outcome: C::Outcome::Quiet,
        receipt: None,
        reason: None,
    };
    assert!(s.complete(&claim, &completion).is_err());
    assert_eq!(s.status("primary1").unwrap().pending_events, 1);
}

#[test]
fn successful_submit_keeps_the_remaining_group_claim_valid() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(
            vec![
                event("first", "primary1", "first source", 0),
                event("second", "primary1", "second source", 20),
            ],
            40,
        ),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let report = json!({"report":{},"selections":[{"event_id":"first","quote":"first source"}]});
    s.submit(&claim, &["first".into()], 0, &report, |_| {
        Ok(json!({"state":"applied"}))
    })
    .unwrap();
    let completed = C::Completion {
        event_ids: vec!["second".into()],
        outcome: C::Outcome::Quiet,
        receipt: None,
        reason: Some("transient".into()),
    };
    s.complete(&claim, &completed).unwrap();
    assert_eq!(s.status("primary1").unwrap().pending_events, 0);
}

#[test]
fn explicit_reenable_delivers_recovery_notice_without_waiting_for_cooldown() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let fingerprint = "e".repeat(64);
    assert!(s.offer_notice("primary1", &fingerprint, 1800.0).unwrap());
    s.enable("same explicit authority").unwrap();
    assert!(!s.offer_notice("primary1", &fingerprint, 1800.0).unwrap());
    s.disable().unwrap();
    enabled_store(&s);
    assert!(s.offer_notice("primary1", &fingerprint, 1800.0).unwrap());
}

#[test]
fn delegation_notice_is_once_per_epoch_even_after_error_cooldown() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let fingerprint = "e".repeat(64);
    assert!(s.offer_once("primary1", &fingerprint).unwrap());
    rusqlite::Connection::open(&s.path)
        .unwrap()
        .execute("UPDATE notices SET offered_at=0", [])
        .unwrap();
    assert!(!s.offer_once("primary1", &fingerprint).unwrap());
    s.disable().unwrap();
    enabled_store(&s);
    assert!(s.offer_once("primary1", &fingerprint).unwrap());
}

#[test]
fn unresolved_group_cannot_be_regrouped_into_a_new_writer_identity() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(
            vec![
                event("a", "primary1", "source a", 0),
                event("b", "primary1", "source b", 20),
                event("c", "primary1", "source c", 40),
            ],
            60,
        ),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let grouped = json!({"report":{"target":"facts.count","value":2},"selections":[{"event_id":"b","quote":"source b"}]});
    s.submit(&claim, &["b".into(), "c".into()], 0, &grouped, |_| {
        Err(Error("unknown transport outcome".into()))
    })
    .unwrap();

    let invoked = std::sync::atomic::AtomicBool::new(false);
    let regrouped = json!({"report":{"target":"facts.count","value":2},"selections":[{"event_id":"b","quote":"source b"}]});
    let result = s.submit(&claim, &["b".into()], 0, &regrouped, |_| {
        invoked.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(json!({"state":"applied"}))
    });
    assert!(
        result.is_err(),
        "overlapping unresolved event set must be fenced"
    );
    assert!(!invoked.load(std::sync::atomic::Ordering::SeqCst));
    let exact = s
        .submit(&claim, &["b".into(), "c".into()], 0, &grouped, |_| {
            Ok(json!({"state":"applied"}))
        })
        .unwrap();
    assert!(matches!(exact.outcome, C::Outcome::Applied));
}

#[test]
fn live_same_owner_claim_returns_remaining_events_and_other_owner_busy_waits() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let initial = batch(
        vec![
            event("a", "primary1", "source a", 0),
            event("b", "primary1", "source b", 20),
        ],
        40,
    );
    s.capture("primary1", None, &initial).unwrap();
    register(&s, "primary1", "observer1");
    let first = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    s.complete(
        &first,
        &C::Completion {
            event_ids: vec!["a".into()],
            outcome: C::Outcome::Quiet,
            receipt: None,
            reason: None,
        },
    )
    .unwrap();
    let remaining = s.claim("primary1", "observer1", 0.2).unwrap().unwrap();
    assert_eq!(remaining.token, first.token);
    assert_eq!(
        remaining
            .events
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        vec!["b"]
    );
    assert!(remaining.lease_until > first.lease_until);
    s.complete(
        &remaining,
        &C::Completion {
            event_ids: vec!["b".into()],
            outcome: C::Outcome::Quiet,
            receipt: None,
            reason: None,
        },
    )
    .unwrap();

    let third = event("c", "primary1", "source c", 40);
    let next = batch(vec![third], 60);
    s.capture("primary1", Some(&initial.cursor), &next).unwrap();
    let held = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    rusqlite::Connection::open(&s.path).unwrap().execute(
        "UPDATE sessions SET claim_observer='observer2',claim_until=?1 WHERE primary_id='primary1'",
        [SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() + 10.0],
    ).unwrap();
    let started = Instant::now();
    assert!(s.claim("primary1", "observer1", 0.2).unwrap().is_none());
    assert!(started.elapsed() >= Duration::from_millis(150));
    let _ = held;

    rusqlite::Connection::open(&s.path).unwrap().execute(
        "UPDATE sessions SET claim_observer=NULL,claim_generation=NULL,claim_token=NULL,claim_until=NULL,claim_events_json=NULL WHERE primary_id='primary1'",
        [],
    ).unwrap();
    let lock_path = s.path.parent().unwrap().join("writer.lock");
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let lock_thread = thread::spawn(move || {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path)
            .unwrap();
        use fs2::FileExt;
        file.lock_exclusive().unwrap();
        locked_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    });
    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let started = Instant::now();
    assert!(s.claim("primary1", "observer1", 0.2).unwrap().is_none());
    assert!(started.elapsed() >= Duration::from_millis(150));
    release_tx.send(()).unwrap();
    lock_thread.join().unwrap();
}

#[test]
fn complete_renews_live_claim_and_stale_expired_token_stays_fenced() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(
            vec![
                event("a", "primary1", "source a", 0),
                event("b", "primary1", "source b", 20),
            ],
            40,
        ),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let near_expiry = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
        + 1.0;
    rusqlite::Connection::open(&s.path)
        .unwrap()
        .execute(
            "UPDATE sessions SET claim_until=?1 WHERE primary_id='primary1'",
            [near_expiry],
        )
        .unwrap();
    s.complete(
        &claim,
        &C::Completion {
            event_ids: vec!["a".into()],
            outcome: C::Outcome::Quiet,
            receipt: None,
            reason: None,
        },
    )
    .unwrap();
    let (until, reg_until): (f64, f64) = rusqlite::Connection::open(&s.path)
        .unwrap()
        .query_row(
            "SELECT claim_until,registration_until FROM sessions WHERE primary_id='primary1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    assert!(until > now + 100.0);
    assert!(reg_until > now + 800.0);

    rusqlite::Connection::open(&s.path)
        .unwrap()
        .execute(
            "UPDATE sessions SET claim_until=0 WHERE primary_id='primary1'",
            [],
        )
        .unwrap();
    let recovered = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    assert_ne!(recovered.token, claim.token);
    assert!(
        s.complete(
            &claim,
            &C::Completion {
                event_ids: vec!["b".into()],
                outcome: C::Outcome::Quiet,
                receipt: None,
                reason: None,
            }
        )
        .is_err()
    );
    s.complete(
        &recovered,
        &C::Completion {
            event_ids: vec!["b".into()],
            outcome: C::Outcome::Quiet,
            receipt: None,
            reason: None,
        },
    )
    .unwrap();
}

#[test]
fn known_non_applied_events_drain_until_explicit_attempt_plus_one_retry() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(
            vec![
                event("a", "primary1", "source a", 0),
                event("b", "primary1", "source b", 20),
            ],
            40,
        ),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let original = json!({"report":{"target":"facts.count","value":1},"selections":[{"event_id":"a","quote":"source a"}]});
    let result = s
        .submit(&claim, &["a".into()], 0, &original, |_| {
            Ok(json!({"state":"needs_primary","reason":"retained privately"}))
        })
        .unwrap();
    assert!(matches!(result.outcome, C::Outcome::NeedsPrimary));
    let quiet_other = C::Completion {
        event_ids: vec!["b".into()],
        outcome: C::Outcome::Quiet,
        receipt: None,
        reason: None,
    };
    s.complete(&claim, &quiet_other).unwrap();
    assert_eq!(
        s.status("primary1").unwrap().blocker.as_deref(),
        Some("observer_needs_primary")
    );
    assert_eq!(s.status("primary1").unwrap().pending_events, 0);
    let started = Instant::now();
    assert!(s.claim("primary1", "observer1", 0.15).unwrap().is_none());
    assert!(started.elapsed() >= Duration::from_millis(100));

    s.retry_known_non_applied("primary1", &["a".into()], 0)
        .unwrap();
    let retry_claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let forbidden_quiet = C::Completion {
        event_ids: vec!["a".into()],
        outcome: C::Outcome::Quiet,
        receipt: None,
        reason: None,
    };
    assert!(s.complete(&retry_claim, &forbidden_quiet).is_err());
    let corrected = json!({"report":{"target":"facts.count","value":2},"selections":[{"event_id":"a","quote":"source a"}]});
    let applied = s
        .submit(&retry_claim, &["a".into()], 1, &corrected, |_| {
            Ok(json!({"state":"applied"}))
        })
        .unwrap();
    assert!(matches!(applied.outcome, C::Outcome::Applied));
}

#[test]
fn actual_writer_terminal_states_are_not_confused_with_canonical_application() {
    for writer_state in ["project_captured", "superseded", "error"] {
        let (_temp, _record, s) = store();
        enabled_store(&s);
        s.capture(
            "primary1",
            None,
            &batch(vec![event("a", "primary1", "source a", 0)], 20),
        )
        .unwrap();
        register(&s, "primary1", "observer1");
        let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
        let report = json!({"report":{"target":"facts.count","value":1},"selections":[{"event_id":"a","quote":"source a"}]});
        let result = s
            .submit(&claim, &["a".into()], 0, &report, |_| {
                Ok(json!({"state":writer_state}))
            })
            .unwrap();
        assert!(
            matches!(result.outcome, C::Outcome::NeedsPrimary),
            "writer state {writer_state}"
        );
        assert_eq!(s.status("primary1").unwrap().pending_events, 0);
        let blocker = s.status("primary1").unwrap().blocker;
        if writer_state == "project_captured" {
            assert_eq!(blocker.as_deref(), Some("observer_project_captured"));
            assert!(
                s.retry_known_non_applied("primary1", &["a".into()], 0)
                    .is_err()
            );
        } else {
            assert_eq!(blocker.as_deref(), Some("observer_needs_primary"));
        }
    }
}

#[test]
fn capture_blocker_is_bounded_and_clears_only_its_own_prefix() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture("primary1", None, &batch(vec![event("e1", "primary1", "A reading.", 0)], 20)).unwrap();
    register(&s, "primary1", "observer1");
    assert!(s.owns_routine_retention("primary1").unwrap());
    s.capture_blocker("primary1", Some(&"x".repeat(2000)))
        .unwrap();
    assert!(!s.owns_routine_retention("primary1").unwrap());
    let blocker = s.status("primary1").unwrap().blocker.unwrap();
    assert!(blocker.starts_with("observer_capture:"));
    assert!(blocker.len() <= 512);
    s.capture_blocker("primary1", None).unwrap();
    assert!(s.status("primary1").unwrap().blocker.is_none());
    assert!(s.owns_routine_retention("primary1").unwrap());
    rusqlite::Connection::open(&s.path)
        .unwrap()
        .execute(
            "UPDATE sessions SET blocker='observer_needs_primary' WHERE primary_id='primary1'",
            [],
        )
        .unwrap();
    s.capture_blocker("primary1", None).unwrap();
    assert_eq!(
        s.status("primary1").unwrap().blocker.as_deref(),
        Some("observer_needs_primary")
    );
    s.capture_blocker("primary1", Some("new parse error"))
        .unwrap();
    assert!(!s.owns_routine_retention("primary1").unwrap());
    assert_eq!(
        s.status("primary1").unwrap().blocker.as_deref(),
        Some("observer_needs_primary")
    );
}

#[test]
fn startup_marker_survives_missing_source_until_opening_prompt_capture_commits() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.note_startup("primary1").unwrap();
    assert!(s.startup_pending("primary1").unwrap());
    let generation = s.capture_generation("primary1").unwrap();
    let opening = batch(vec![event("opening", "primary1", "opening prompt", 0)], 20);
    let status = s
        .capture_epoch("primary1", generation, None, &opening, false)
        .unwrap();
    assert_eq!(status.pending_events, 1);
    assert!(!s.startup_pending("primary1").unwrap());

    let (_temp2, _record2, s2) = store();
    enabled_store(&s2);
    s2.note_startup("primary1").unwrap();
    s2.disable().unwrap();
    assert!(!s2.startup_pending("primary1").unwrap());
}

#[test]
fn activation_capture_is_generation_fenced_empty_and_can_repin_source() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let original = batch(vec![event("opening", "primary1", "opening prompt", 0)], 20);
    s.note_startup("primary1").unwrap();
    let old_capture_generation = s.capture_generation("primary1").unwrap();
    s.capture_epoch("primary1", old_capture_generation, None, &original, false)
        .unwrap();
    let old_cursor = s.cursor("primary1").unwrap().unwrap();
    s.disable().unwrap();
    s.enable("maintenance-authorization:test").unwrap();
    let status = s.status("primary1").unwrap();
    let new_capture_generation = s.capture_generation("primary1").unwrap();
    assert!(s.activation_required("primary1").unwrap());
    assert_eq!(status.generation, 1);
    let boundary = C::CaptureBatch {
        cursor: C::Cursor {
            source_path: "/tmp/replaced-transcript.jsonl".into(),
            source_identity: "replacement-identity".into(),
            offset: 500,
            prefix_sha256: "f".repeat(64),
            excluded_call_ids: vec![],
        },
        events: vec![],
    };
    assert!(
        s.capture_epoch(
            "primary1",
            old_capture_generation,
            Some(&old_cursor),
            &boundary,
            true
        )
        .is_err()
    );
    assert!(
        s.capture_epoch(
            "primary1",
            new_capture_generation,
            Some(&old_cursor),
            &original,
            true
        )
        .is_err()
    );
    let activated = s
        .capture_epoch(
            "primary1",
            new_capture_generation,
            Some(&old_cursor),
            &boundary,
            true,
        )
        .unwrap();
    assert_eq!(activated.pending_events, 1);
    assert_eq!(
        activated.cursor.unwrap().source_identity,
        "replacement-identity"
    );
    assert!(!s.activation_required("primary1").unwrap());
}

#[test]
fn capture_epoch_refuses_stale_regular_delta_after_disable_reenable() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let first = batch(vec![event("first", "primary1", "first", 0)], 20);
    s.note_startup("primary1").unwrap();
    let stale_generation = s.capture_generation("primary1").unwrap();
    s.capture_epoch("primary1", stale_generation, None, &first, false)
        .unwrap();
    let cursor = s.cursor("primary1").unwrap();
    s.disable().unwrap();
    s.enable("maintenance-authorization:test").unwrap();
    let stale = batch(
        vec![event(
            "disabled-window",
            "primary1",
            "must not backfill",
            20,
        )],
        40,
    );
    assert!(
        s.capture_epoch("primary1", stale_generation, cursor.as_ref(), &stale, false)
            .is_err()
    );
    assert_eq!(s.status("primary1").unwrap().pending_events, 1);
    assert!(s.activation_required("primary1").unwrap());
}

#[test]
fn observer_registration_does_not_fence_an_in_flight_capture_epoch() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let first = batch(vec![event("first", "primary1", "first", 0)], 20);
    s.capture("primary1", None, &first).unwrap();
    let cursor = s.cursor("primary1").unwrap();
    let capture_epoch = s.capture_generation("primary1").unwrap();
    register(&s, "primary1", "observer1");
    let delta = batch(vec![event("second", "primary1", "second", 20)], 40);
    let status = s
        .capture_epoch("primary1", capture_epoch, cursor.as_ref(), &delta, false)
        .unwrap();
    assert_eq!(status.pending_events, 2);
}

#[test]
fn capture_batch_already_covered_by_cursor_is_idempotent_success() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let first = batch(vec![event("first", "primary1", "first", 0)], 20);
    s.capture("primary1", None, &first).unwrap();
    let before = s.cursor("primary1").unwrap();
    let generation = s.capture_generation("primary1").unwrap();
    let delta = batch(vec![event("second", "primary1", "second", 20)], 40);
    s.capture_epoch("primary1", generation, before.as_ref(), &delta, false)
        .unwrap();
    let replay = s
        .capture_epoch("primary1", generation, before.as_ref(), &delta, false)
        .unwrap();
    assert_eq!(replay.pending_events, 2);
    assert_eq!(replay.cursor.unwrap(), delta.cursor);
}

#[test]
fn capture_gap_is_reported_for_reactivation_and_survives_later_parse() {
    for changed in [false, true] {
        let (_temp, _record, s) = store();
        enabled_store(&s);
        let first = batch(vec![event("first", "primary1", "first", 0)], 20);
        s.capture("primary1", None, &first).unwrap();
        let old_cursor = s.cursor("primary1").unwrap().unwrap();
        let generation = s.capture_generation("primary1").unwrap();
        s.capture_blocker("primary1", Some("blocked delta"))
            .unwrap();
        s.disable().unwrap();
        s.enable("maintenance-authorization:test").unwrap();
        let activation_epoch = s.capture_generation("primary1").unwrap();
        assert!(activation_epoch > generation);
        let boundary = C::CaptureBatch {
            cursor: C::Cursor {
                source_path: if changed {
                    "/tmp/replaced.jsonl"
                } else {
                    old_cursor.source_path.as_str()
                }
                .into(),
                source_identity: if changed {
                    "new-source-identity"
                } else {
                    old_cursor.source_identity.as_str()
                }
                .into(),
                offset: 100,
                prefix_sha256: "f".repeat(64),
                excluded_call_ids: vec![],
            },
            events: vec![],
        };
        let activated = s
            .capture_epoch(
                "primary1",
                activation_epoch,
                Some(&old_cursor),
                &boundary,
                true,
            )
            .unwrap();
        let duplicate_activation = s
            .capture_epoch(
                "primary1",
                activation_epoch,
                Some(&old_cursor),
                &boundary,
                true,
            )
            .unwrap();
        assert_eq!(duplicate_activation.cursor, activated.cursor);
        let gap = s
            .capture_gap("primary1")
            .unwrap()
            .expect("activation should retain loss evidence");
        let record = &gap["gaps"][0];
        assert_eq!(record["same_source"], !changed);
        assert_eq!(record["source_comparison_known"], true);
        assert_eq!(record["last_good_offset"], 20);
        assert_eq!(record["activation_offset"], 100);
        if !changed {
            assert_eq!(record["same_source_interval_may_include_disabled"], true);
            assert_eq!(record["old_source_end"], 100);
        }
        if changed {
            assert!(record["old_source_end"].is_null());
        }
        assert!(!gap.to_string().contains("/tmp/"));
        let checkpoint = activated.cursor.unwrap();
        let mut later = batch(
            vec![event("later", "primary1", "after activation", 100)],
            120,
        );
        later.cursor.source_path = checkpoint.source_path.clone();
        later.cursor.source_identity = checkpoint.source_identity.clone();
        for event in &mut later.events {
            event.source_path = checkpoint.source_path.clone();
            event.source_identity = checkpoint.source_identity.clone();
        }
        s.capture_epoch(
            "primary1",
            activation_epoch,
            Some(&checkpoint),
            &later,
            false,
        )
        .unwrap();
        assert_eq!(s.capture_gap("primary1").unwrap().unwrap(), gap);
        s.acknowledge_capture_gap("primary1", &gap).unwrap();
        assert!(s.capture_gap("primary1").unwrap().is_none());
    }
}

#[test]
fn clean_reactivation_reports_possible_uncaptured_rows_without_masking_live_blockers() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let first = batch(vec![event("first", "primary1", "first", 0)], 20);
    s.capture("primary1", None, &first).unwrap();
    s.disable().unwrap();
    s.enable("maintenance-authorization:test").unwrap();
    let epoch = s.capture_generation("primary1").unwrap();
    s.capture_epoch(
        "primary1",
        epoch,
        Some(&first.cursor),
        &batch(vec![], 100),
        true,
    )
    .unwrap();
    let gap = s.capture_gap("primary1").unwrap().unwrap();
    assert_eq!(gap["gaps"][0]["last_good_offset"], 20);
    assert_eq!(gap["gaps"][0]["activation_offset"], 100);
    register(&s, "primary1", "observer1");
    assert_eq!(s.status("primary1").unwrap().state, "active");
    s.capture_blocker("primary1", Some("unknown transcript record type"))
        .unwrap();
    assert!(
        s.status("primary1")
            .unwrap()
            .blocker
            .unwrap()
            .contains("unknown transcript")
    );
    s.capture_blocker("primary1", None).unwrap();
    assert_eq!(s.status("primary1").unwrap().state, "active");
    assert_eq!(s.capture_gap("primary1").unwrap().unwrap(), gap);
}

#[test]
fn captured_bundle_acknowledgment_clears_only_attention_and_never_allows_retry() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(vec![event("a", "primary1", "source a", 0)], 20),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let report = json!({"report":{"target":"facts.count","value":1},"selections":[{"event_id":"a","quote":"source a"}]});
    let result = s
        .submit(&claim, &["a".into()], 0, &report, |_| {
            Ok(json!({"state":"project_captured","pending":{"replay":true}}))
        })
        .unwrap();
    assert!(matches!(result.outcome, C::Outcome::NeedsPrimary));
    let prepared = s.prepared("primary1", &["a".into()], 0).unwrap();
    assert_eq!(
        s.status("primary1").unwrap().blocker.as_deref(),
        Some("observer_project_captured")
    );
    assert!(
        s.acknowledge_project_capture("primary1", &["a".into()], 1)
            .is_err()
    );
    assert!(
        s.acknowledge_project_capture("primary1", &["wrong".into()], 0)
            .is_err()
    );
    let status = s
        .acknowledge_project_capture("primary1", &["a".into()], 0)
        .unwrap();
    assert_eq!(status.state, "active");
    assert!(status.blocker.is_none());
    assert_eq!(status.pending_events, 0);
    assert_eq!(s.prepared("primary1", &["a".into()], 0).unwrap(), prepared);
    assert!(
        s.retry_known_non_applied("primary1", &["a".into()], 0)
            .is_err()
    );
    assert!(
        s.requeue_completed_needs_primary("primary1", &["a".into()])
            .is_err()
    );
    s.acknowledge_project_capture("primary1", &["a".into()], 0)
        .unwrap();
    assert!(s.claim("primary1", "observer1", 0.0).unwrap().is_none());
}

#[test]
fn retry_after_known_non_applied_receipt_keeps_exact_group_and_next_attempt() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(
            vec![
                event("a", "primary1", "source a", 0),
                event("b", "primary1", "source b", 20),
            ],
            40,
        ),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let report = json!({"report":{"target":"facts.count","value":1},"selections":[{"event_id":"a","quote":"source a"}]});
    s.submit(&claim, &["a".into(), "b".into()], 0, &report, |_| {
        Ok(json!({"state":"needs_primary"}))
    })
    .unwrap();
    assert!(
        s.requeue_completed_needs_primary("primary1", &["a".into(), "b".into()])
            .is_err()
    );
    s.retry_known_non_applied("primary1", &["a".into(), "b".into()], 0)
        .unwrap();
    let retry_claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let subset = json!({"report":{"target":"facts.count","value":2},"selections":[{"event_id":"a","quote":"source a"}]});
    assert!(
        s.submit(&retry_claim, &["a".into()], 0, &subset, |_| Ok(
            json!({"state":"applied"})
        ))
        .is_err()
    );
    let corrected = json!({"report":{"target":"facts.count","value":2},"selections":[{"event_id":"a","quote":"source a"}]});
    assert!(matches!(
        s.submit(
            &retry_claim,
            &["a".into(), "b".into()],
            1,
            &corrected,
            |_| Ok(json!({"state":"applied"}))
        )
        .unwrap()
        .outcome,
        C::Outcome::Applied
    ));
}

#[test]
fn completed_needs_primary_without_submission_has_explicit_requeue_path() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(vec![event("a", "primary1", "source a", 0)], 20),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let completion = C::Completion {
        event_ids: vec!["a".into()],
        outcome: C::Outcome::NeedsPrimary,
        receipt: None,
        reason: Some("explicit primary review".into()),
    };
    s.complete(&claim, &completion).unwrap();
    assert!(
        s.retry_known_non_applied("primary1", &["a".into()], 0)
            .is_err()
    );
    assert_eq!(s.status("primary1").unwrap().pending_events, 0);
    s.requeue_completed_needs_primary("primary1", &["a".into()])
        .unwrap();
    let retry_claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let report = json!({"report":{"target":"facts.count","value":1},"selections":[{"event_id":"a","quote":"source a"}]});
    assert!(matches!(
        s.submit(&retry_claim, &["a".into()], 0, &report, |_| Ok(
            json!({"state":"applied"})
        ))
        .unwrap()
        .outcome,
        C::Outcome::Applied
    ));
}

#[test]
fn claim_drained_is_token_specific_not_session_pending_count() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(
            vec![
                event("a", "primary1", "source a", 0),
                event("b", "primary1", "source b", 20),
            ],
            40,
        ),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let claim = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    assert!(!s.claim_drained(&claim).unwrap());
    s.complete(
        &claim,
        &C::Completion {
            event_ids: vec!["a".into()],
            outcome: C::Outcome::Quiet,
            receipt: None,
            reason: None,
        },
    )
    .unwrap();
    assert!(!s.claim_drained(&claim).unwrap());
    s.complete(
        &claim,
        &C::Completion {
            event_ids: vec!["b".into()],
            outcome: C::Outcome::Quiet,
            receipt: None,
            reason: None,
        },
    )
    .unwrap();
    assert!(s.claim_drained(&claim).unwrap());
    let next = batch(vec![event("c", "primary1", "new pending", 40)], 60);
    s.capture(
        "primary1",
        Some(
            &batch(
                vec![
                    event("a", "primary1", "source a", 0),
                    event("b", "primary1", "source b", 20),
                ],
                40,
            )
            .cursor,
        ),
        &next,
    )
    .unwrap();
    assert!(s.claim_drained(&claim).unwrap());
}

#[test]
fn registration_revocation_is_fenced_and_preserves_pending_events() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    s.capture(
        "primary1",
        None,
        &batch(vec![event("a", "primary1", "source a", 0)], 20),
    )
    .unwrap();
    register(&s, "primary1", "observer1");
    let status = s.status("primary1").unwrap();
    let registration = status.registration.unwrap();
    assert!(
        s.revoke_registration(
            "primary1",
            status.generation,
            "wrong-observer",
            &registration.attestation_sha256
        )
        .is_err()
    );
    assert_eq!(s.status("primary1").unwrap().state, "active");
    let revoked = s
        .revoke_registration(
            "primary1",
            status.generation,
            &registration.observer_id,
            &registration.attestation_sha256,
        )
        .unwrap();
    assert!(revoked.registration.is_none());
    assert!(revoked.bootstrap_required);
    assert_eq!(revoked.pending_events, 1);
    assert_eq!(
        revoked.blocker.as_deref(),
        Some("observer_attestation_failed")
    );
    let replacement = s
        .register(
            "primary1",
            C::Registration {
                observer_id: "observer2".into(),
                parent_id: "primary1".into(),
                model: "gpt-6-luna".into(),
                effort: "high".into(),
                provider: "openai".into(),
                attestation_sha256: "d".repeat(64),
                account_verified: true,
            },
        )
        .unwrap();
    assert_eq!(replacement.registration.unwrap().observer_id, "observer2");
    assert_eq!(s.status("primary1").unwrap().pending_events, 1);
    assert_eq!(s.status("primary1").unwrap().blocker, None);
}

#[test]
fn initial_mid_session_opt_in_requires_and_accepts_empty_epoch_boundary() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    let generation = s.capture_generation("primary1").unwrap();
    let pending = batch(
        vec![event("old", "primary1", "older private history", 0)],
        10,
    );
    assert!(
        s.capture_epoch("primary1", generation, None, &pending, false)
            .is_err()
    );
    let boundary = batch(vec![], 10);
    s.capture_epoch("primary1", generation, None, &boundary, true)
        .unwrap();
    assert_eq!(s.status("primary1").unwrap().pending_events, 0);
}

#[test]
fn idle_claim_polling_is_read_only_until_heartbeat_due_and_still_fenced() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    register(&s, "idleprimary", "idleobserver");
    let db = rusqlite::Connection::open(&s.path).unwrap();
    let version = || {
        db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    assert!(
        s.claim("idleprimary", "idleobserver", 0.25)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        version(),
        before,
        "empty polling must not commit heartbeat writes"
    );
    db.execute("UPDATE sessions SET registration_until=registration_until-61 WHERE primary_id='idleprimary'", []).unwrap();
    let before = version();
    assert!(
        s.claim("idleprimary", "idleobserver", 0.25)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        version(),
        before + 1,
        "one due heartbeat, then read-only polls"
    );
    db.execute(
        "UPDATE sessions SET registration_until=0 WHERE primary_id='idleprimary'",
        [],
    )
    .unwrap();
    assert!(
        s.claim("idleprimary", "idleobserver", 0.0)
            .unwrap_err()
            .0
            .contains("expired")
    );
    s.disable().unwrap();
    assert!(
        s.claim("idleprimary", "idleobserver", 0.0)
            .unwrap_err()
            .0
            .contains("disabled")
    );
}

fn hold_writer(s: &Store, duration: Duration) -> thread::JoinHandle<()> {
    let path = s.path.parent().unwrap().join("writer.lock");
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        use fs2::FileExt;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        file.lock_exclusive().unwrap();
        tx.send(()).unwrap();
        thread::sleep(duration);
    });
    rx.recv().unwrap();
    handle
}

#[test]
fn registration_release_and_revocation_survive_short_shared_writer_contention() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    register(&s, "primary1", "observer1");
    let lock = hold_writer(&s, Duration::from_millis(80));
    register(&s, "primary1", "observer1");
    lock.join().unwrap();
    let lock = hold_writer(&s, Duration::from_millis(80));
    let released = s.release("primary1", "observer1").unwrap();
    lock.join().unwrap();
    assert!(released.registration.is_none());
    register(&s, "primary1", "observer1");
    let current = s.status("primary1").unwrap();
    let lock = hold_writer(&s, Duration::from_millis(80));
    let revoked = s
        .revoke_registration("primary1", current.generation, "observer1", &"c".repeat(64))
        .unwrap();
    lock.join().unwrap();
    assert!(revoked.registration.is_none());
    assert_eq!(
        revoked.blocker.as_deref(),
        Some("observer_attestation_failed")
    );
}

#[test]
fn busy_mutations_fail_explicitly_without_changing_registration() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    register(&s, "primary1", "observer1");
    let before = s.status("primary1").unwrap();
    let lock = hold_writer(&s, Duration::from_millis(900));
    assert_eq!(
        s.release("primary1", "observer1").unwrap_err().0,
        "observer_writer_busy"
    );
    assert_eq!(
        s.revoke_registration("primary1", before.generation, "observer1", &"c".repeat(64))
            .unwrap_err()
            .0,
        "observer_writer_busy"
    );
    assert_eq!(
        s.retry_known_non_applied("primary1", &["event1".into()], 0)
            .unwrap_err()
            .0,
        "observer_writer_busy"
    );
    lock.join().unwrap();
    let after = s.status("primary1").unwrap();
    assert_eq!(after.generation, before.generation);
    assert_eq!(after.registration, before.registration);
}

#[test]
fn two_primary_workers_retry_contention_without_overlapping_real_writes() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    for (primary, observer, id) in [
        ("primary1", "observer1", "event1"),
        ("primary2", "observer2", "event2"),
    ] {
        s.capture(
            primary,
            None,
            &batch(vec![event(id, primary, "source fact", 0)], 20),
        )
        .unwrap();
        register(&s, primary, observer);
    }
    let first = s.claim("primary1", "observer1", 0.0).unwrap().unwrap();
    let second = s.claim("primary2", "observer2", 0.0).unwrap().unwrap();
    let report = |id| json!({"report":{"target":"facts.count","value":1},"selections":[{"event_id":id,"quote":"source fact"}]});
    let (tx, rx) = std::sync::mpsc::channel();
    let (finish_tx, finish_rx) = std::sync::mpsc::channel();
    let writer_store = s.clone();
    let writer = thread::spawn(move || {
        writer_store
            .submit(&first, &["event1".into()], 0, &report("event1"), |_| {
                tx.send(()).unwrap();
                finish_rx.recv().unwrap();
                Ok(json!({"state":"applied"}))
            })
            .unwrap()
    });
    rx.recv().unwrap();
    let mut calls = 0;
    assert_eq!(
        s.submit(&second, &["event2".into()], 0, &report("event2"), |_| {
            calls += 1;
            Ok(json!({"state":"applied"}))
        })
        .unwrap_err()
        .0,
        "observer_writer_busy"
    );
    assert_eq!(calls, 0);
    assert_eq!(s.status("primary2").unwrap().pending_events, 1);
    finish_tx.send(()).unwrap();
    assert!(matches!(
        writer.join().unwrap().outcome,
        C::Outcome::Applied
    ));
    let done = s
        .submit(&second, &["event2".into()], 0, &report("event2"), |_| {
            calls += 1;
            Ok(json!({"state":"applied"}))
        })
        .unwrap();
    assert_eq!(calls, 1);
    assert!(matches!(done.outcome, C::Outcome::Applied));
    assert_eq!(s.status("primary2").unwrap().pending_events, 0);
}

#[test]
fn idle_read_poll_observes_capture_arriving_during_wait() {
    let (_temp, _record, s) = store();
    enabled_store(&s);
    register(&s, "primary1", "observer1");
    let capture_store = s.clone();
    let capture = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        capture_store
            .capture(
                "primary1",
                None,
                &batch(vec![event("event1", "primary1", "new fact", 0)], 20),
            )
            .unwrap();
    });
    let claim = s.claim("primary1", "observer1", 2.0).unwrap().unwrap();
    capture.join().unwrap();
    assert_eq!(claim.events.len(), 1);
    assert_eq!(claim.events[0].id, "event1");
}
