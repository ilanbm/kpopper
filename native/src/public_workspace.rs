//! Shared public discovery and explicitly bundled computation runtime.
use crate::{
    Result,
    history_contract::error,
    project_modes::Project,
    reasoning_runtime::{OperationalBounds, Runtime},
};
use std::path::{Path, PathBuf};

/// Why a record's location cannot be read: an entry name that is no readable file, a
/// registered location that is not there, and a configured one that is no file.
pub const UNREADABLE_ENTRY: &str = "The record path exists but is not an accessible file.";
pub const UNAVAILABLE_REGISTERED: &str =
    "The registered record is unavailable. Restore its location before creating another.";
pub const UNAVAILABLE_CONFIGURED: &str = "The configured record is unavailable.";
/// The refusal every command prints for a record it cannot reach: the reason, then the
/// record's absolute path.
fn unavailable(reason: &str, record: &Path) -> crate::Error {
    error(&format!("{reason} {}", record.display()))
}
const RECORD_BEARING_MEMBERS: &[&str] = &[
    ".kpopper/hypotheses",
    ".kpopper/view.yaml",
    ".kpopper/measure.yaml",
    ".kpopper/replaced.yaml",
    ".kpopper/history",
    ".kpopper/history-commits",
    ".kpopper/history.yaml",
    ".kpopper/history-cancellations",
    "PROVENANCE.d",
    "PROVENANCE.view.yaml",
    "PROVENANCE.measure.yaml",
    "PROVENANCE.replaced.yaml",
    "PROVENANCE.history",
    "PROVENANCE.history-commits",
    "PROVENANCE.history.yaml",
    "PROVENANCE.history-cancellations",
];
fn orphan_member(directory: &Path) -> Option<PathBuf> {
    RECORD_BEARING_MEMBERS
        .iter()
        .map(|name| directory.join(name))
        .find(|path| path.symlink_metadata().is_ok())
}
pub(crate) fn require_fresh_workspace_state(project: &Project) -> Result<()> {
    for root in project.worktrees()? {
        for name in ["GROUNDING.yaml", "PROVENANCE.yaml"]
            .into_iter()
            .chain(RECORD_BEARING_MEMBERS.iter().copied())
        {
            let path = root.join(name);
            match path.symlink_metadata() {
                Ok(_) => {
                    return Err(unavailable(
                        "Workspace record-bearing state exists before a new central allocation.",
                        &path,
                    ));
                }
                Err(failure) if failure.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    return Err(unavailable(
                        "Workspace record-bearing state cannot be inspected before a new central allocation.",
                        &path,
                    ));
                }
            }
        }
    }
    Ok(())
}
fn empty_legacy_history_residue(path: &Path) -> bool {
    path.is_dir()
        && path.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
            matches!(name, "history" | "history-commits" | "history-cancellations")
        })
        && std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}
fn competing_generated_record(project: &Project, cwd: &Path) -> Result<Option<PathBuf>> {
    if !project.config_path.exists() || !project.generated_default(None)? {
        return Ok(None);
    }
    // A nested legacy record is independently selectable and must not be
    // treated as a competing root record for the generated project.
    let mut current = cwd.canonicalize()?;
    while current != project.root && current.starts_with(&project.root) {
        if ["GROUNDING.yaml", "PROVENANCE.yaml"]
            .iter()
            .any(|name| current.join(name).symlink_metadata().is_ok())
        {
            return Ok(None);
        }
        current = current
            .parent()
            .ok_or_else(|| error("project_directory_unavailable"))?
            .to_owned();
    }
    for root in project.worktrees()? {
        for name in ["GROUNDING.yaml", "PROVENANCE.yaml"] {
            let path = root.join(name);
            if path.symlink_metadata().is_ok() {
                return Ok(Some(path));
            }
        }
        if let Some(path) = orphan_member(&root) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}
/// Whether a failure is the refusal of a record whose location cannot be read.
pub fn refuses_unavailable(failure: &crate::Error) -> bool {
    [
        UNREADABLE_ENTRY,
        UNAVAILABLE_REGISTERED,
        UNAVAILABLE_CONFIGURED,
    ]
    .iter()
    .any(|reason| {
        failure
            .0
            .strip_prefix(reason)
            .is_some_and(|rest| rest.starts_with(' '))
    })
}

pub fn records(cwd: &Path) -> Result<Vec<PathBuf>> {
    let cwd = cwd.canonicalize()?;
    let project = Project::open(&cwd)?;
    if let Some(path) = competing_generated_record(&project, &cwd)? {
        return Err(unavailable(
            "A generated binding conflicts with this workspace record.",
            &path,
        ));
    }
    // A real nested record takes precedence over a generated root binding.
    // It is an independently selectable legacy record, not a root conflict.
    if project.generated_default(None)? && cwd.starts_with(&project.root) && cwd != project.root {
        let mut current = cwd.clone();
        while current != project.root {
            for name in ["GROUNDING.yaml", "PROVENANCE.yaml"] {
                let path = current.join(name);
                if path.is_file() {
                    return Ok(vec![path]);
                }
            }
            current = current
                .parent()
                .ok_or_else(|| error("project_directory_unavailable"))?
                .to_owned();
        }
    }
    if project.config_path.exists() {
        let record = project.record(None)?;
        if record.symlink_metadata().is_ok() && !record.is_file() {
            return Err(unavailable(UNAVAILABLE_CONFIGURED, &record));
        }
        return Ok(vec![record]);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .and_then(|p| p.canonicalize().ok());
    let mut current = cwd.clone();
    loop {
        for name in ["GROUNDING.yaml", "PROVENANCE.yaml"] {
            let path = current.join(name);
            if std::fs::symlink_metadata(&path).is_ok() {
                if !path.is_file() {
                    return Err(unavailable(UNREADABLE_ENTRY, &path));
                }
                return Ok(vec![path]);
            }
        }
        if let Some(path) = orphan_member(&current) {
            let other_orphan = [
                ".kpopper/hypotheses",
                ".kpopper/view.yaml",
                ".kpopper/measure.yaml",
                ".kpopper/replaced.yaml",
                ".kpopper/history.yaml",
                "PROVENANCE.d",
                "PROVENANCE.view.yaml",
                "PROVENANCE.measure.yaml",
                "PROVENANCE.replaced.yaml",
                "PROVENANCE.history",
                "PROVENANCE.history-commits",
                "PROVENANCE.history.yaml",
                "PROVENANCE.history-cancellations",
            ]
            .iter()
            .map(|name| current.join(name))
            .any(|candidate| candidate.symlink_metadata().is_ok());
            let legacy_birth = !project.config_path.exists()
                && project.is_git()
                && current == project.root
                && !crate::project_modes::git_has_head_any_record(&project.root)?
                && project.has_legacy_knowledge()?
                && !other_orphan
                && empty_legacy_history_residue(&path);
            if !legacy_birth {
                return Err(unavailable(
                    "A record-bearing sidecar exists without its primary record.",
                    &path,
                ));
            }
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if project.is_git() && current == project.root
            || home.as_ref() == Some(&current)
            || home.as_deref() == Some(parent)
            || parent.parent().is_none()
        {
            break;
        }
        current = parent.to_owned();
    }
    // Project defaults validate the registered external location, including a
    // refusal for competing in-tree records. Never invent a duplicate beside it.
    let record = project.record(None)?;
    if project.is_git()
        && !record.is_file()
        && crate::project_modes::git_has_head_any_record(&project.root)?
        && crate::history_contract::string_is(
            &crate::history_contract::map(&project.config()?)?["mode"],
            "advanced",
        )
    {
        return Err(unavailable(UNAVAILABLE_REGISTERED, &record));
    }
    if project
        .common
        .as_ref()
        .is_some_and(|p| p.join("kpopper-record").exists())
        && !record.is_file()
    {
        return Err(unavailable(UNAVAILABLE_REGISTERED, &record));
    }
    Ok(vec![record])
}

pub fn runtime() -> Result<Option<Runtime>> {
    load_runtime(true)
}
/// A core-only authoring route needs the core archive, independently of ordinary
/// computation. Full distribution bundles still include both programs.
pub fn core_runtime() -> Result<Option<Runtime>> {
    load_runtime(false)
}
/// Inspect only source declarations to select resources before the semantic
/// capture. No assessment is performed here; the command still captures and
/// verifies its own complete reading after resource selection.
pub fn runtime_for_paths(
    paths: &[PathBuf],
    cwd: &Path,
    profile: Option<&str>,
) -> Result<Option<Runtime>> {
    crate::require(!paths.is_empty(), "record_required")?;
    let paths = paths
        .iter()
        .map(|path| crate::source_inventory::absolute(&cwd.join(path)))
        .collect::<Result<Vec<_>>>()?;
    let mut inventory = crate::source_inventory::Inventory::default();
    let document = crate::ordinary_document::load(&paths, &mut inventory, true)?;
    let capabilities =
        crate::ordinary_fields::capabilities(&document.source.projected(), profile)?.try_typed()?;
    let ordinary = !document.members.is_empty()
        && !crate::history_contract::string_is(
            &crate::history_contract::map(&capabilities)?["profile"],
            "core/v1",
        );
    let runtime = load_runtime(ordinary)?;
    inventory.verify()?;
    Ok(runtime)
}
pub fn runtime_for_document(document: &crate::value::TypedValue) -> Result<Option<Runtime>> {
    let capabilities = crate::reasoning_fields::capabilities(document, None)?;
    if crate::history_contract::string_is(
        &crate::history_contract::map(&capabilities)?["profile"],
        "core/v1",
    ) {
        core_runtime()
    } else {
        runtime()
    }
}
/// One resource selection is shared by execution and native declarations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResourceSelection {
    pub root: Option<PathBuf>,
    pub target: String,
    pub core: Option<String>,
    pub ordinary: Option<String>,
}
pub(crate) fn select_resources(
    executable: &Path,
    configured: Option<&Path>,
    ordinary_required: bool,
) -> Result<ResourceSelection> {
    let root = match configured {
        Some(root) => root.to_path_buf(),
        None => executable
            .canonicalize()?
            .parent()
            .ok_or_else(|| error("native executable has no parent"))?
            .join("resources"),
    };
    let target = crate::reasoning_runtime::target_name()?;
    if configured.is_none()
        && std::fs::symlink_metadata(&root).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(ResourceSelection {
            root: None,
            target,
            core: None,
            ordinary: None,
        });
    }
    crate::require(root.is_dir(), "native resources directory is unavailable")?;
    let root = root.canonicalize()?;
    let paths = [
        format!("reasoning/{target}.kpopper-runtime"),
        format!("reasoning/{target}.zip"),
    ];
    let mut available = Vec::new();
    for name in &paths {
        let path = crate::reasoning_runtime::resource_path(&root, name)?;
        if path.try_exists()? {
            crate::require(path.is_file(), "invalid_runtime_resource")?;
            available.push(name.clone());
        }
    }
    crate::require(available.len() <= 1, "ambiguous_runtime_archive")?;
    let directory = format!("ordinary/{target}");
    let ordinary = if ordinary_required {
        let path = crate::reasoning_runtime::resource_path(&root, &directory)?;
        if path.try_exists()? {
            crate::require(path.is_dir(), "invalid_runtime_resource")?;
            Some(directory)
        } else {
            None
        }
    } else {
        None
    };
    Ok(ResourceSelection {
        root: Some(root),
        target,
        core: available.pop(),
        ordinary,
    })
}
pub(crate) fn runtime_cache() -> Result<PathBuf> {
    let cache = if let Some(path) = std::env::var_os("KPOPPER_NATIVE_CACHE") {
        PathBuf::from(path)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .map(|p| PathBuf::from(p).join(".cache"))
            })
            .ok_or_else(|| error("set KPOPPER_NATIVE_CACHE for the packaged runtime"))?
            .join("kpopper/native")
    };
    Ok(cache)
}

/// Explicit cache selections stay authoritative. Only storage I/O failures
/// can select a fallback; a failed runtime integrity check stays an error.
pub(crate) fn with_runtime_cache<T>(
    create: bool,
    use_cache: impl Fn(&Path) -> Result<T>,
) -> Result<T> {
    let failure = match runtime_cache() {
        Ok(path) => match use_cache(&path) {
            Err(err) if err.0.starts_with("io: ") => err,
            result => return result,
        },
        Err(err) => err,
    };
    let access = if create { crate::private_cache::Access::Create } else { crate::private_cache::Access::Inspect };
    match crate::private_cache::fallback(access) {
        Some(path) => use_cache(&path),
        None => Err(failure),
    }
}

fn load_runtime(ordinary: bool) -> Result<Option<Runtime>> {
    let configured = std::env::var_os("KPOPPER_NATIVE_RESOURCES").map(PathBuf::from);
    let selection = select_resources(&std::env::current_exe()?, configured.as_deref(), ordinary)?;
    let Some(root) = selection.root else {
        return Ok(None);
    };
    let core = selection
        .core
        .ok_or_else(|| error("native core archive is unavailable"))?;
    let archive = root.join(core);
    let runtime = with_runtime_cache(true, |cache| {
        Runtime::open(&archive, cache, OperationalBounds::default())
    })?;
    if ordinary {
        let directory = selection
            .ordinary
            .ok_or_else(|| error("native ordinary program is unavailable"))?;
        let program = crate::ordinary_runtime::Program::open(&root.join(directory))?;
        Ok(Some(runtime.with_ordinary_program(program)))
    } else {
        Ok(Some(runtime))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub workspace: PathBuf,
    pub record: PathBuf,
    pub status: String,
    pub reason: String,
    pub key: String,
}
/// Public orientation keeps the deliberate subproject boundary used for host state.
pub fn locate(cwd: &Path, mode: crate::source_capture::ReadMode) -> Result<Location> {
    locate_for_input(cwd, mode, None)
}
/// A named input needs no fresh default when the workspace has no selected record.
/// Keep its location honest, including missing-file diagnostics, without consulting
/// an unused central-store setting. Policy and discovered-primary checks stay live.
pub(crate) fn locate_for_input(
    cwd: &Path,
    mode: crate::source_capture::ReadMode,
    input: Option<&Path>,
) -> Result<Location> {
    let cwd = cwd.canonicalize()?;
    let project = Project::open(&cwd)?;
    if let Some(path) = competing_generated_record(&project, &cwd)? {
        return Err(unavailable(
            "A generated binding conflicts with this workspace record.",
            &path,
        ));
    }
    let mut workspace = if project.is_git() {
        project.root.clone()
    } else {
        cwd.clone()
    };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|p| p.canonicalize().ok());
    let mut current = cwd.clone();
    let mut record = None;
    let mut status = "missing";
    let mut reason = String::new();
    loop {
        if let Some(path) = ["GROUNDING.yaml", "PROVENANCE.yaml"]
            .iter()
            .map(|n| current.join(n))
            .find(|p| p.symlink_metadata().is_ok())
        {
            workspace = current.clone();
            status = if path.is_file() {
                "found"
            } else {
                "unavailable"
            };
            if status == "unavailable" {
                reason = UNREADABLE_ENTRY.into();
            }
            record = Some(path);
            break;
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if project.is_git() && current == project.root
            || home.as_ref() == Some(&current)
            || home.as_deref() == Some(parent)
            || parent.parent().is_none()
        {
            break;
        }
        current = parent.into();
    }
    if record.is_none()
        && let Some(common) = &project.common
    {
        let pointer = common.join("kpopper-record");
        if pointer.symlink_metadata().is_ok() {
            let path = project.record(None)?;
            status = if path.is_file() {
                "found"
            } else {
                "unavailable"
            };
            if status == "unavailable" {
                reason = UNAVAILABLE_REGISTERED.into();
            }
            record = Some(path);
        }
    }
    let independent_input = input.filter(|_| record.is_none() && !project.config_path.exists());
    let config = if independent_input.is_some() {
        None
    } else {
        Some(project.config()?)
    };
    if project.config_path.exists() {
        let path = project.record(config.as_ref())?;
        status = if path.is_file() {
            "found"
        } else if path.symlink_metadata().is_ok() {
            "unavailable"
        } else {
            "missing"
        };
        reason = if status == "unavailable" {
            UNAVAILABLE_CONFIGURED.into()
        } else {
            String::new()
        };
        record = Some(path);
    }
    if status == "missing"
        && mode == crate::source_capture::ReadMode::Live
        && project.is_git()
        && config.as_ref().is_some_and(|config| {
            crate::history_contract::map(config)
                .is_ok_and(|fields| crate::history_contract::string_is(&fields["mode"], "advanced"))
        })
        && crate::pending_state::Ledger::capture(&project)?
            .head
            .is_some()
    {
        record = Some(project.record(config.as_ref())?);
        status = "pending";
    }
    // A fresh project has no in-workspace primary. Keep orientation consistent
    // with records(): its read-only location is the clearly provisional central
    // proposal, never a checkout path that a caller might accidentally create.
    if record.is_none() {
        if let Some(input) = independent_input {
            let path = crate::source_inventory::absolute(input)?;
            status = if path.is_file() {
                "found"
            } else if path.symlink_metadata().is_ok() {
                reason = UNREADABLE_ENTRY.into();
                "unavailable"
            } else {
                "missing"
            };
            record = Some(path);
        } else {
            record = Some(project.record(config.as_ref())?);
        }
    }
    let identity = if let Some(common) = &project.common {
        let relative = workspace
            .strip_prefix(&project.root)
            .map_err(|_| error("workspace outside project"))?;
        format!(
            "{}\0{}",
            common.display(),
            if relative.as_os_str().is_empty() {
                ".".into()
            } else {
                relative.to_string_lossy().into_owned()
            }
        )
    } else {
        workspace.to_string_lossy().into_owned()
    };
    Ok(Location {
        record: record.unwrap_or_else(|| workspace.join("GROUNDING.yaml")),
        workspace,
        status: status.into(),
        reason,
        key: crate::identity::sha256(identity.as_bytes()),
    })
}

#[cfg(all(test, unix))]
mod installed_resource_tests {
    #[test]
    fn public_symlink_resolves_resources_beside_the_real_executable() {
        let temporary = tempfile::tempdir().unwrap();
        let payload = temporary.path().join("versioned/bin");
        let public = temporary.path().join("bin");
        let resources = payload.join("resources/reasoning");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::create_dir_all(&public).unwrap();
        std::fs::write(payload.join("kpop"), b"fixture").unwrap();
        let target = crate::reasoning_runtime::target_name().unwrap();
        std::fs::write(
            resources.join(format!("{target}.kpopper-runtime")),
            b"fixture",
        )
        .unwrap();
        std::os::unix::fs::symlink(payload.join("kpop"), public.join("kpop")).unwrap();
        let selection = super::select_resources(&public.join("kpop"), None, false).unwrap();
        assert_eq!(
            selection.root,
            Some(payload.join("resources").canonicalize().unwrap())
        );
        assert_eq!(
            selection.core,
            Some(format!("reasoning/{target}.kpopper-runtime"))
        );
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;

    #[test]
    fn record_bearing_sidecar_without_primary_is_not_treated_as_fresh() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".kpopper")).unwrap();
        std::fs::write(root.path().join(".kpopper/history.yaml"), b"version: 3\n").unwrap();
        let result = records(root.path());
        assert!(result.unwrap_err().0.contains("record-bearing sidecar"));
    }

    #[test]
    fn generated_binding_refuses_primary_added_after_binding() {
        let root = tempfile::tempdir().unwrap();
        let central = tempfile::tempdir().unwrap();
        let token = "00000000-0000-4000-8000-000000000001";
        let record = central.path().join(format!("repo-{token}/GROUNDING.yaml"));
        std::fs::create_dir_all(record.parent().unwrap().join(".kpopper")).unwrap();
        let anchor = root.path().canonicalize().unwrap();
        let config = serde_json::json!({
            "version": 1, "mode": "simple", "record": record,
            "publication": null, "generation": 0,
            "default_identity": {"version": 1, "token": token,
                "owner_anchor": anchor, "kind": "directory"}
        });
        std::fs::create_dir_all(root.path().join(".kpopper")).unwrap();
        std::fs::write(
            root.path().join(".kpopper/project.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        std::fs::write(root.path().join("GROUNDING.yaml"), b"known: {}\n").unwrap();
        let result = records(root.path());
        assert!(
            result
                .unwrap_err()
                .0
                .contains("generated binding conflicts")
        );
    }
}
