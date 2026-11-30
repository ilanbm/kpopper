//! Transfer authorized Codex retention while keeping a primary fallback.
use crate::observer_store::{RetentionRoute, Store};
use std::path::Path;

pub(crate) fn route(cwd: &Path, primary: &str) -> RetentionRoute {
    let Ok(Some(store)) = Store::for_workspace_hook(cwd) else {
        return RetentionRoute::Primary;
    };
    store.retention_route(primary).unwrap_or(RetentionRoute::Primary)
}

pub fn owns_retention(cwd: &Path, primary: &str) -> bool {
    route(cwd, primary) == RetentionRoute::Observer
}
