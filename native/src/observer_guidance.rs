//! Transfer routine retention to an explicitly enabled observer without duplicate writers.
use crate::{ingestion_orchestration, observer_store::Store};
use std::path::Path;

/// Activation records delegation intent, not a claim that any event was retained.
/// The observer hook separately reports bootstrap, failed capture and attestation blockers.
pub fn owns_retention(cwd: &Path, primary: &str) -> bool {
    let Ok((record, _, _)) = ingestion_orchestration::selected_record(None, cwd) else {
        return false;
    };
    let Ok(Some(store)) = Store::existing(&record, None, cwd) else {
        return false;
    };
    store.status(primary).is_ok_and(|state| {
        state.enabled
            && state
                .authority_ref
                .is_some_and(|reference| !reference.trim().is_empty())
    })
}
