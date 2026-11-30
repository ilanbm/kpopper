//! Transfer routine retention to an explicitly enabled observer without duplicate writers.
use crate::observer_store::Store;
use std::path::Path;

/// Activation records delegation intent, not a claim that any event was retained.
/// The observer hook separately reports bootstrap, failed capture and attestation blockers.
pub fn owns_retention(cwd: &Path, primary: &str) -> bool {
    let Ok(Some(store)) = Store::for_workspace_hook(cwd) else {
        return false;
    };
    store.owns_routine_retention(primary).unwrap_or(false)
}
