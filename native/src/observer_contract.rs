//! Bounded wire contracts for the native Codex observer.
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SCHEMA: &str = "observer/v1";
pub const MAX_EVENT_BYTES: usize = 32 * 1024;
pub const MAX_BATCH_EVENTS: usize = 16;
pub const MAX_BATCH_BYTES: usize = 64 * 1024;
pub const MAX_PENDING_EVENTS: usize = 1024;
pub const MAX_PENDING_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_WAIT_SECONDS: f64 = 50.0;
pub const CLAIM_SECONDS: f64 = 180.0;
pub const REGISTRATION_SECONDS: f64 = 900.0;
pub const RECOVERY_COOLDOWN: f64 = 1800.0;
pub const MAX_ATTEMPTS: u32 = 3;

pub(crate) fn bootstrap_notice_fingerprint() -> String {
    crate::identity::sha256(b"observer-bootstrap-required")
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
pub fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn check(ok: bool, message: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(Error(format!("observer: {message}")))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub source_path: String,
    pub source_identity: String,
    pub offset: u64,
    pub prefix_sha256: String,
    #[serde(default)]
    pub excluded_call_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub id: String,
    pub primary_id: String,
    pub source_path: String,
    pub source_identity: String,
    pub start_byte: u64,
    pub end_byte: u64,
    pub source_sha256: String,
    pub kind: String,
    pub role: String,
    pub text: String,
    pub truncated: bool,
    pub redacted: bool,
    pub chunk_index: u32,
    pub chunk_count: u32,
    pub timestamp: Option<String>,
}
impl Event {
    pub fn validate(&self, primary: &str) -> Result<()> {
        check(
            valid_id(primary) && self.primary_id == primary,
            "event primary mismatch",
        )?;
        check(valid_id(&self.id), "invalid event id")?;
        check(
            std::path::Path::new(&self.source_path).is_absolute(),
            "source path must be absolute",
        )?;
        check(!self.source_identity.is_empty(), "missing source identity")?;
        check(self.end_byte > self.start_byte, "invalid source range")?;
        check(valid_hash(&self.source_sha256), "invalid source digest")?;
        check(
            !self.text.is_empty() && self.text.len() <= MAX_EVENT_BYTES,
            "invalid event text size",
        )?;
        check(
            matches!(self.role.as_str(), "user" | "assistant" | "tool"),
            "unsupported event role",
        )?;
        check(
            self.chunk_count > 0 && self.chunk_index < self.chunk_count,
            "invalid chunk index",
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CaptureBatch {
    pub cursor: Cursor,
    pub events: Vec<Event>,
}
impl CaptureBatch {
    pub fn validate(&self, primary: &str) -> Result<()> {
        check(valid_id(primary), "invalid primary id")?;
        check(
            valid_hash(&self.cursor.prefix_sha256),
            "invalid cursor digest",
        )?;
        check(
            self.cursor.excluded_call_ids.len() <= MAX_PENDING_EVENTS,
            "too many excluded calls",
        )?;
        check(
            self.events.len() <= MAX_PENDING_EVENTS,
            "capture event limit",
        )?;
        check(
            self.events.iter().map(|v| v.text.len()).sum::<usize>() <= MAX_PENDING_BYTES,
            "capture byte limit",
        )?;
        let mut ids = std::collections::BTreeSet::new();
        for event in &self.events {
            event.validate(primary)?;
            check(ids.insert(&event.id), "duplicate event in capture")?;
            check(
                event.source_path == self.cursor.source_path
                    && event.source_identity == self.cursor.source_identity,
                "capture source mismatch",
            )?;
            check(event.end_byte <= self.cursor.offset, "event beyond cursor")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub observer_id: String,
    pub parent_id: String,
    pub model: String,
    pub effort: String,
    pub provider: String,
    pub attestation_sha256: String,
    pub account_verified: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub primary_id: String,
    pub observer_id: String,
    pub generation: u64,
    pub token: String,
    pub lease_until: f64,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Quiet,
    Applied,
    NeedsPrimary,
    ReconciliationRequired,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Completion {
    pub event_ids: Vec<String>,
    pub outcome: Outcome,
    pub receipt: Option<Value>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub enabled: bool,
    pub primary_id: String,
    pub authority_ref: Option<String>,
    pub generation: u64,
    pub registration: Option<Registration>,
    pub state: String,
    pub pending_events: u64,
    /// Subset of pending_events retained for the next independent review.
    #[serde(default)]
    pub deferred_progress_events: u64,
    pub pending_bytes: u64,
    pub cursor: Option<Cursor>,
    pub blocker: Option<String>,
    pub bootstrap_required: bool,
}

pub fn writer_event_id(primary: &str, events: &[String], attempt: u32) -> Result<String> {
    check(
        valid_id(primary) && !events.is_empty(),
        "missing submission identity",
    )?;
    check(attempt < MAX_ATTEMPTS, "submission attempt limit")?;
    let raw = serde_json::to_vec(&(SCHEMA, primary, events, attempt))?;
    Ok(crate::identity::sha256(&raw)[..32].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attempt_ids_are_stable_but_fenced_by_event_order_and_attempt() {
        let a = vec!["one".into(), "two".into()];
        let b = vec!["two".into(), "one".into()];
        let id = writer_event_id("parent", &a, 0).unwrap();
        assert_eq!(id, writer_event_id("parent", &a, 0).unwrap());
        assert_ne!(id, writer_event_id("parent", &a, 1).unwrap());
        assert_ne!(id, writer_event_id("parent", &b, 0).unwrap());
        assert_eq!(id.len(), 32);
        assert!(writer_event_id("parent", &a, MAX_ATTEMPTS).is_err());
    }
    #[test]
    fn wire_contract_refuses_unknown_fields_and_invalid_identities() {
        assert!(!valid_id("../../other"));
        assert!(!valid_hash(&"A".repeat(64)));
        let raw = r#"{"source_path":"/x","source_identity":"x","offset":0,"prefix_sha256":"x","authority":true}"#;
        assert!(serde_json::from_str::<Cursor>(raw).is_err());
    }
}
