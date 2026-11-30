//! Transfer routine retention to an explicitly enabled observer without duplicate writers.
use crate::observer_store::Store;
use std::path::Path;

/// Activation records delegation intent, not a claim that any event was retained.
/// The observer hook separately reports bootstrap, failed capture and attestation blockers.
pub fn owns_retention(cwd: &Path, primary: &str) -> bool {
    let Ok(Some(store)) = Store::for_workspace_hook(cwd) else {
        return false;
    };
    store.status_for_handoff(primary).is_ok_and(|state| {
        state.enabled
            && state
                .authority_ref
                .is_some_and(|reference| !reference.trim().is_empty())
            // Enablement and stale registration rows are not evidence of healthy
            // delivery. Keep the primary's ordinary reminder until this session
            // has captured and has an active, unblocked attested observer.
            && state.state == "active"
            && state.cursor.is_some()
            && state.registration.is_some()
            && state.blocker.is_none()
    })
}
