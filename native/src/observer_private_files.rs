//! Precise cleanup snapshots for observer-owned claim and report files.
use crate::{Error, Result, observer_contract as C};
use serde::{Deserialize, Serialize};
#[cfg(not(unix))]
use std::time::UNIX_EPOCH;
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

const VERSION: u32 = 1;
const MAX_REPORT_BYTES: u64 = 2 * 1024 * 1024;
// JSON can expand a captured control character to six ASCII bytes.
const MAX_CLAIM_BYTES: u64 = C::MAX_BATCH_BYTES as u64 * 6 + 1024 * 1024;
const MAX_ATTESTATION_BYTES: u64 = 64 * 1024;
const MAX_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TRACKED_REPORTS: usize = 2048;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSnapshot {
    path: PathBuf,
    identity: String,
    length: u64,
    sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReportManifest {
    version: u32,
    primary: String,
    reports: Vec<FileSnapshot>,
    #[serde(default)]
    attestations: Vec<FileSnapshot>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttestationBinding {
    primary_rollout: PathBuf,
    observer_rollout: PathBuf,
    metadata_sha256: String,
    registration_sha256: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Claim,
    Report,
    Attestation,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupStatus {
    Removed,
    AlreadyMissing,
    Preserved,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupReason {
    Changed,
    Symlink,
    SharedOwnership,
    Unreadable,
    InvalidCandidate,
    TrackedFilesPreserved,
}

#[derive(Clone, Serialize)]
pub struct CleanupItem {
    pub file: String,
    pub status: CleanupStatus,
    pub reason: Option<CleanupReason>,
}

struct OwnedFile {
    snapshot: FileSnapshot,
    kind: FileKind,
}

#[derive(Clone, Default, Serialize)]
pub struct CleanupResult {
    pub removed: usize,
    pub already_missing: usize,
    pub preserved_changed: usize,
    pub preserved_symlink: usize,
    pub preserved_shared: usize,
    pub preserved_error: usize,
    pub deferred_claim_candidates: usize,
    pub manifest_removed: bool,
    pub manifest_preserved: bool,
    pub complete: bool,
    pub items: Vec<CleanupItem>,
}

impl CleanupResult {
    fn set_complete(&mut self) {
        self.complete = self.preserved_changed == 0
            && self.preserved_symlink == 0
            && self.preserved_shared == 0
            && self.preserved_error == 0
            && self.deferred_claim_candidates == 0
            && !self.manifest_preserved;
    }
}

/// An immutable list of precisely owned files eligible for cleanup.
/// Fields stay private so callers cannot redirect cleanup to arbitrary paths.
pub struct CleanupPlan {
    dir: PathBuf,
    primary: String,
    owned: Vec<OwnedFile>,
    manifest: Option<FileSnapshot>,
    manifest_removable: bool,
    initial: CleanupResult,
}

fn fail(message: &str) -> Error {
    Error(format!("observer private-file cleanup: {message}"))
}

fn private_file(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o077 == 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

fn private_dir(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_dir() && meta.permissions().mode() & 0o077 == 0
    }
    #[cfg(not(unix))]
    {
        meta.is_dir()
    }
}

fn file_identity(meta: &fs::Metadata) -> Result<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(format!("{}:{}", meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let modified = meta
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_err(|_| fail("invalid file timestamp"))?;
        let created = meta
            .created()
            .unwrap_or(UNIX_EPOCH)
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Ok(format!(
            "{}:{}:{}:{}:{}",
            meta.len(),
            created.as_secs(),
            created.subsec_nanos(),
            modified.as_secs(),
            modified.subsec_nanos()
        ))
    }
}

fn state_dir(dir: &Path) -> Result<PathBuf> {
    let metadata = fs::symlink_metadata(dir)?;
    if !private_dir(&metadata) {
        return Err(fail("state directory is not private and regular"));
    }
    let root = fs::canonicalize(dir)?;
    if !root.is_absolute() {
        return Err(fail("state directory is not absolute"));
    }
    let database = root.join("observer.sqlite3");
    let database_meta = fs::symlink_metadata(database)?;
    if !database_meta.file_type().is_file() || !private_file(&database_meta) {
        return Err(fail("observer state database is not private and regular"));
    }
    Ok(root)
}

fn private_parent_chain(path: &Path, root: &Path) -> Result<()> {
    let mut parent = path.parent().ok_or_else(|| fail("file has no parent"))?;
    loop {
        let metadata = fs::symlink_metadata(parent)?;
        if !private_dir(&metadata) {
            return Err(fail("file parent directory is not private"));
        }
        if parent == root {
            return Ok(());
        }
        parent = parent
            .parent()
            .ok_or_else(|| fail("file parent escaped observer state"))?;
        if !parent.starts_with(root) {
            return Err(fail("file parent escaped observer state"));
        }
    }
}

fn read_bounded(path: &Path, limit: u64, private: bool) -> Result<(Vec<u8>, fs::Metadata)> {
    let before = fs::symlink_metadata(path)?;
    if !before.file_type().is_file() || (private && !private_file(&before)) {
        return Err(fail("file is not a private regular file"));
    }
    if before.len() > limit {
        return Err(fail("file exceeds cleanup size limit"));
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(fail("file exceeds cleanup size limit"));
    }
    let after = fs::symlink_metadata(path)?;
    if !after.file_type().is_file()
        || file_identity(&before)? != file_identity(&after)?
        || before.len() != after.len()
    {
        return Err(fail("file changed while being inspected"));
    }
    Ok((bytes, after))
}

fn snapshot_with_bytes(path: &Path, root: &Path, limit: u64) -> Result<(FileSnapshot, Vec<u8>)> {
    let original = fs::symlink_metadata(path)?;
    if !original.file_type().is_file() || !private_file(&original) {
        return Err(fail("file is not a private regular file"));
    }
    let canonical = fs::canonicalize(path)?;
    if !canonical.starts_with(root) {
        return Err(fail("owned file is outside observer state"));
    }
    private_parent_chain(&canonical, root)?;
    let (bytes, metadata) = read_bounded(&canonical, limit, true)?;
    Ok((
        FileSnapshot {
            path: canonical,
            identity: file_identity(&metadata)?,
            length: metadata.len(),
            sha256: crate::identity::sha256(&bytes),
        },
        bytes,
    ))
}

fn snapshot(path: &Path, root: &Path, limit: u64) -> Result<FileSnapshot> {
    Ok(snapshot_with_bytes(path, root, limit)?.0)
}

fn manifest_path(root: &Path, primary: &str) -> PathBuf {
    root.join(format!(".observer-reports-{primary}.json"))
}

fn empty_manifest(primary: &str) -> ReportManifest {
    ReportManifest {
        version: VERSION,
        primary: primary.to_owned(),
        reports: Vec::new(),
        attestations: Vec::new(),
    }
}

fn load_manifest(root: &Path, primary: &str) -> Result<ReportManifest> {
    let path = manifest_path(root, primary);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(empty_manifest(primary));
        }
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    let (bytes, _) = read_bounded(&path, MAX_MANIFEST_BYTES, true)?;
    let manifest: ReportManifest =
        serde_json::from_slice(&bytes).map_err(|_| fail("report manifest is invalid"))?;
    if manifest.version != VERSION
        || manifest.primary != primary
        || manifest.reports.len() + manifest.attestations.len() > MAX_TRACKED_REPORTS
    {
        return Err(fail("report manifest identity or size is invalid"));
    }
    for report in &manifest.reports {
        if !report.path.is_absolute() || !report.path.starts_with(root) {
            return Err(fail("report manifest contains an out-of-state path"));
        }
    }
    for attestation in &manifest.attestations {
        if !attestation.path.is_absolute() || !attestation.path.starts_with(root) {
            return Err(fail("attestation manifest contains an out-of-state path"));
        }
    }
    Ok(manifest)
}

fn tracked_by_other_primary(root: &Path, primary: &str, path: &Path) -> Result<bool> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(other) = name
            .strip_prefix(".observer-reports-")
            .and_then(|name| name.strip_suffix(".json"))
        else {
            continue;
        };
        if other == primary || !C::valid_id(other) {
            continue;
        }
        let metadata = fs::symlink_metadata(entry.path())?;
        if metadata.file_type().is_symlink() {
            return Err(fail("report manifest scan encountered a symlink"));
        }
        if !metadata.file_type().is_file() || !private_file(&metadata) {
            return Err(fail("report manifest is not private and regular"));
        }
        let manifest = load_manifest(root, other)?;
        if manifest
            .reports
            .iter()
            .chain(manifest.attestations.iter())
            .any(|file| file.path == path)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("[non-utf8-name]")
        .to_owned()
}

fn add_issue(result: &mut CleanupResult, path: &Path, reason: CleanupReason) {
    match reason {
        CleanupReason::Symlink => result.preserved_symlink += 1,
        CleanupReason::SharedOwnership => result.preserved_shared += 1,
        CleanupReason::Changed => result.preserved_changed += 1,
        _ => result.preserved_error += 1,
    }
    result.items.push(CleanupItem {
        file: file_name(path),
        status: CleanupStatus::Preserved,
        reason: Some(reason),
    });
}

fn attestation_hash<'a>(name: &'a str, primary: &str) -> Option<&'a str> {
    let prefix = format!("attestation-{primary}-");
    name.strip_prefix(prefix.as_str())
        .and_then(|value| value.strip_suffix(".json"))
        .filter(|hash| C::valid_hash(hash))
}

fn attestation_binding_valid(name: &str, primary: &str, bytes: &[u8]) -> bool {
    let Some(hash) = attestation_hash(name, primary) else {
        return false;
    };
    serde_json::from_slice::<AttestationBinding>(bytes).is_ok_and(|binding| {
        binding.registration_sha256 == hash
            && C::valid_hash(&binding.metadata_sha256)
            && binding.primary_rollout.is_absolute()
            && binding.observer_rollout.is_absolute()
    })
}

fn push_owned(
    owned: &mut Vec<OwnedFile>,
    seen: &mut HashSet<PathBuf>,
    snapshot: FileSnapshot,
    kind: FileKind,
    result: &mut CleanupResult,
) -> bool {
    if !seen.insert(snapshot.path.clone()) {
        add_issue(result, &snapshot.path, CleanupReason::InvalidCandidate);
        return false;
    }
    owned.push(OwnedFile { snapshot, kind });
    true
}

fn snapshot_manifest_for_cleanup(
    root: &Path,
    primary: &str,
    owned: &mut Vec<OwnedFile>,
    seen: &mut HashSet<PathBuf>,
    result: &mut CleanupResult,
) -> (Option<FileSnapshot>, bool) {
    let path = manifest_path(root, primary);
    let metadata = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (None, true),
        Err(_) => {
            add_issue(result, &path, CleanupReason::Unreadable);
            return (None, false);
        }
        Ok(metadata) => metadata,
    };
    if metadata.file_type().is_symlink() {
        add_issue(result, &path, CleanupReason::Symlink);
        return (None, false);
    }
    if !metadata.file_type().is_file() || !private_file(&metadata) {
        add_issue(result, &path, CleanupReason::Unreadable);
        return (None, false);
    }
    let (manifest_snapshot, bytes) = match snapshot_with_bytes(&path, root, MAX_MANIFEST_BYTES) {
        Ok(snapshot) => snapshot,
        Err(_) => {
            add_issue(result, &path, CleanupReason::Unreadable);
            return (None, false);
        }
    };
    let manifest = match serde_json::from_slice::<ReportManifest>(&bytes) {
        Ok(manifest)
            if manifest.version == VERSION
                && manifest.primary == primary
                && manifest.reports.len() + manifest.attestations.len() <= MAX_TRACKED_REPORTS =>
        {
            manifest
        }
        _ => {
            add_issue(result, &path, CleanupReason::InvalidCandidate);
            return (None, false);
        }
    };

    let mut valid = true;
    for (files, kind) in [
        (&manifest.reports, FileKind::Report),
        (&manifest.attestations, FileKind::Attestation),
    ] {
        for file in files {
            let name = file_name(&file.path);
            let path_is_owned = file.path.is_absolute()
                && file.path.starts_with(root)
                && match kind {
                    FileKind::Report => {
                        !name.starts_with("claim-")
                            && !name.starts_with("attestation-")
                            && !name.starts_with(".observer-reports-")
                            && name != "writer.lock"
                            && !name.starts_with("observer.sqlite3")
                    }
                    FileKind::Attestation => attestation_hash(&name, primary).is_some(),
                    FileKind::Claim => false,
                };
            if !path_is_owned {
                add_issue(result, &file.path, CleanupReason::InvalidCandidate);
                valid = false;
                continue;
            }
            let snapshot = file.clone();
            if !push_owned(owned, seen, snapshot, kind, result) {
                valid = false;
            }
        }
    }
    (Some(manifest_snapshot), valid)
}

fn atomic_manifest_write(root: &Path, primary: &str, manifest: &ReportManifest) -> Result<()> {
    let destination = manifest_path(root, primary);
    let temporary = root.join(format!(
        ".observer-reports-{primary}-{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    let bytes = serde_json::to_vec(manifest)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(fail("report manifest exceeds size limit"));
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let result = (|| -> Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, &destination)?;
        #[cfg(unix)]
        File::open(root)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Record a private report input that belongs to this observer state directory.
/// Only its path, stable file identity, length, and digest are retained.
pub fn remember_report(dir: &Path, primary: &str, path: &Path) -> Result<()> {
    if !C::valid_id(primary) {
        return Err(fail("invalid primary identity"));
    }
    let root = state_dir(dir)?;
    let report = snapshot(path, &root, MAX_REPORT_BYTES)?;
    let name = report
        .path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if name.starts_with("claim-")
        || name.starts_with("attestation-")
        || name.starts_with(".observer-reports-")
        || name == "writer.lock"
        || name.starts_with("observer.sqlite3")
        || report.path == manifest_path(&root, primary)
    {
        return Err(fail("file is not an eligible report input"));
    }
    let mut manifest = load_manifest(&root, primary)?;
    if let Some(existing) = manifest
        .reports
        .iter_mut()
        .find(|entry| entry.path == report.path)
    {
        if existing.identity == report.identity
            && existing.length == report.length
            && existing.sha256 == report.sha256
        {
            return Ok(());
        }
        // A new explicit submission by the same primary may reuse its input
        // path. Previously taken cleanup plans still bind their old snapshot.
        *existing = report;
        return atomic_manifest_write(&root, primary, &manifest);
    }
    if tracked_by_other_primary(&root, primary, &report.path)? {
        return Err(fail("report input is already owned by another primary"));
    }
    if manifest.reports.len() + manifest.attestations.len() >= MAX_TRACKED_REPORTS {
        return Err(fail("too many tracked report inputs"));
    }
    manifest.reports.push(report);
    atomic_manifest_write(&root, primary, &manifest)
}

/// Track a runtime-created live-attestation binding after validating its
/// deterministic primary/hash filename and the binding's registration digest.
pub fn remember_attestation(dir: &Path, primary: &str, path: &Path) -> Result<()> {
    if !C::valid_id(primary) {
        return Err(fail("invalid primary identity"));
    }
    let root = state_dir(dir)?;
    let (attestation, bytes) = snapshot_with_bytes(path, &root, MAX_ATTESTATION_BYTES)?;
    let name = attestation
        .path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let prefix = format!("attestation-{primary}-");
    let hash = name
        .strip_prefix(&prefix)
        .and_then(|name| name.strip_suffix(".json"))
        .ok_or_else(|| fail("attestation filename is not primary-bound"))?;
    if !C::valid_hash(hash) {
        return Err(fail("attestation filename hash is invalid"));
    }
    let binding: AttestationBinding =
        serde_json::from_slice(&bytes).map_err(|_| fail("attestation binding is invalid"))?;
    if binding.registration_sha256 != hash
        || !C::valid_hash(&binding.metadata_sha256)
        || !binding.primary_rollout.is_absolute()
        || !binding.observer_rollout.is_absolute()
    {
        return Err(fail("attestation binding identity is invalid"));
    }
    let mut manifest = load_manifest(&root, primary)?;
    if let Some(existing) = manifest
        .attestations
        .iter_mut()
        .find(|entry| entry.path == attestation.path)
    {
        *existing = attestation;
        return atomic_manifest_write(&root, primary, &manifest);
    }
    if tracked_by_other_primary(&root, primary, &attestation.path)? {
        return Err(fail(
            "attestation input is already owned by another primary",
        ));
    }
    if manifest.reports.len() + manifest.attestations.len() >= MAX_TRACKED_REPORTS {
        return Err(fail("too many tracked private inputs"));
    }
    manifest.attestations.push(attestation);
    atomic_manifest_write(&root, primary, &manifest)
}

/// Capture exact cleanup candidates before the record-bound Store purge.
pub fn snapshot_cleanup(dir: &Path, primary: &str) -> Result<CleanupPlan> {
    if !C::valid_id(primary) {
        return Err(fail("invalid primary identity"));
    }
    let root = state_dir(dir)?;
    let mut owned = Vec::new();
    let mut seen = HashSet::new();
    let mut initial = CleanupResult::default();
    let (manifest, manifest_removable) =
        snapshot_manifest_for_cleanup(&root, primary, &mut owned, &mut seen, &mut initial);
    let attestation_prefix = format!("attestation-{primary}-");
    for item in fs::read_dir(&root)? {
        let item = item?;
        let path = item.path();
        let name = item.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with("claim-") && name.ends_with(".json") {
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => {
                    add_issue(&mut initial, &path, CleanupReason::Unreadable);
                    continue;
                }
            };
            if metadata.file_type().is_symlink() {
                add_issue(&mut initial, &path, CleanupReason::Symlink);
                continue;
            }
            if !metadata.file_type().is_file() || !private_file(&metadata) {
                add_issue(&mut initial, &path, CleanupReason::Unreadable);
                continue;
            }
            if metadata.len() > MAX_CLAIM_BYTES {
                add_issue(&mut initial, &path, CleanupReason::Unreadable);
                continue;
            }
            let (claim_snapshot, bytes) = match snapshot_with_bytes(&path, &root, MAX_CLAIM_BYTES) {
                Ok(snapshot) => snapshot,
                Err(_) => {
                    add_issue(&mut initial, &path, CleanupReason::Unreadable);
                    continue;
                }
            };
            let claim = match serde_json::from_slice::<C::Claim>(&bytes) {
                Ok(claim) => claim,
                Err(_) => {
                    add_issue(&mut initial, &path, CleanupReason::InvalidCandidate);
                    continue;
                }
            };
            if claim.primary_id != primary {
                continue;
            }
            let expected_name = format!("claim-{}.json", claim.token);
            if name != expected_name.as_str() {
                add_issue(&mut initial, &path, CleanupReason::InvalidCandidate);
                continue;
            }
            push_owned(
                &mut owned,
                &mut seen,
                claim_snapshot,
                FileKind::Claim,
                &mut initial,
            );
        } else if name.starts_with(&attestation_prefix) && name.ends_with(".json") {
            if attestation_hash(name, primary).is_none() {
                add_issue(&mut initial, &path, CleanupReason::InvalidCandidate);
                continue;
            }
            if seen.contains(&path) {
                continue;
            }
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => {
                    add_issue(&mut initial, &path, CleanupReason::Unreadable);
                    continue;
                }
            };
            if metadata.file_type().is_symlink() {
                add_issue(&mut initial, &path, CleanupReason::Symlink);
                continue;
            }
            if !metadata.file_type().is_file()
                || !private_file(&metadata)
                || metadata.len() > MAX_ATTESTATION_BYTES
            {
                add_issue(&mut initial, &path, CleanupReason::Unreadable);
                continue;
            }
            let (attestation, bytes) =
                match snapshot_with_bytes(&path, &root, MAX_ATTESTATION_BYTES) {
                    Ok(snapshot) => snapshot,
                    Err(_) => {
                        add_issue(&mut initial, &path, CleanupReason::Unreadable);
                        continue;
                    }
                };
            if !attestation_binding_valid(name, primary, &bytes) {
                add_issue(&mut initial, &path, CleanupReason::InvalidCandidate);
                continue;
            }
            push_owned(
                &mut owned,
                &mut seen,
                attestation,
                FileKind::Attestation,
                &mut initial,
            );
        }
    }
    Ok(CleanupPlan {
        dir: root,
        primary: primary.to_owned(),
        owned,
        manifest,
        manifest_removable,
        initial,
    })
}

#[derive(Clone, Copy)]
enum SnapshotState {
    Match,
    Missing,
    Changed,
    Symlink,
    Error,
}

fn snapshot_state(entry: &FileSnapshot, root: &Path) -> SnapshotState {
    let metadata = match fs::symlink_metadata(&entry.path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return SnapshotState::Missing;
        }
        Err(_) => return SnapshotState::Error,
        Ok(meta) => meta,
    };
    if metadata.file_type().is_symlink() {
        return SnapshotState::Symlink;
    }
    if !metadata.file_type().is_file() || !private_file(&metadata) {
        return SnapshotState::Changed;
    }
    let canonical = match fs::canonicalize(&entry.path) {
        Ok(path) => path,
        Err(_) => return SnapshotState::Error,
    };
    if !canonical.starts_with(root) || canonical != entry.path {
        return SnapshotState::Changed;
    }
    if private_parent_chain(&canonical, root).is_err() {
        return SnapshotState::Error;
    }
    if metadata.len() != entry.length
        || !file_identity(&metadata).is_ok_and(|identity| identity == entry.identity)
    {
        return SnapshotState::Changed;
    }
    let (bytes, current) = match read_bounded(&entry.path, MAX_MANIFEST_BYTES, true) {
        Ok(value) => value,
        Err(_) => return SnapshotState::Error,
    };
    if current.len() == entry.length
        && file_identity(&current).is_ok_and(|identity| identity == entry.identity)
        && crate::identity::sha256(&bytes) == entry.sha256
    {
        SnapshotState::Match
    } else {
        SnapshotState::Changed
    }
}

fn outcome(
    result: &mut CleanupResult,
    path: &Path,
    status: CleanupStatus,
    reason: Option<CleanupReason>,
) {
    match (status, reason) {
        (CleanupStatus::Removed, _) => result.removed += 1,
        (CleanupStatus::AlreadyMissing, _) => result.already_missing += 1,
        (CleanupStatus::Preserved, Some(CleanupReason::Changed)) => result.preserved_changed += 1,
        (CleanupStatus::Preserved, Some(CleanupReason::Symlink)) => result.preserved_symlink += 1,
        (CleanupStatus::Preserved, Some(CleanupReason::SharedOwnership)) => {
            result.preserved_shared += 1
        }
        (CleanupStatus::Preserved, _) => result.preserved_error += 1,
    }
    result.items.push(CleanupItem {
        file: file_name(path),
        status,
        reason,
    });
}

fn remove_one(snapshot: &FileSnapshot, root: &Path, result: &mut CleanupResult) -> bool {
    match snapshot_state(snapshot, root) {
        SnapshotState::Missing => {
            outcome(result, &snapshot.path, CleanupStatus::AlreadyMissing, None);
            true
        }
        SnapshotState::Changed => {
            outcome(
                result,
                &snapshot.path,
                CleanupStatus::Preserved,
                Some(CleanupReason::Changed),
            );
            false
        }
        SnapshotState::Symlink => {
            outcome(
                result,
                &snapshot.path,
                CleanupStatus::Preserved,
                Some(CleanupReason::Symlink),
            );
            false
        }
        SnapshotState::Error => {
            outcome(
                result,
                &snapshot.path,
                CleanupStatus::Preserved,
                Some(CleanupReason::Unreadable),
            );
            false
        }
        SnapshotState::Match => match snapshot_state(snapshot, root) {
            SnapshotState::Match => match fs::remove_file(&snapshot.path) {
                Ok(()) => {
                    outcome(result, &snapshot.path, CleanupStatus::Removed, None);
                    true
                }
                Err(_) => {
                    outcome(
                        result,
                        &snapshot.path,
                        CleanupStatus::Preserved,
                        Some(CleanupReason::Unreadable),
                    );
                    false
                }
            },
            SnapshotState::Missing => {
                outcome(result, &snapshot.path, CleanupStatus::AlreadyMissing, None);
                true
            }
            SnapshotState::Changed => {
                outcome(
                    result,
                    &snapshot.path,
                    CleanupStatus::Preserved,
                    Some(CleanupReason::Changed),
                );
                false
            }
            SnapshotState::Symlink => {
                outcome(
                    result,
                    &snapshot.path,
                    CleanupStatus::Preserved,
                    Some(CleanupReason::Symlink),
                );
                false
            }
            SnapshotState::Error => {
                outcome(
                    result,
                    &snapshot.path,
                    CleanupStatus::Preserved,
                    Some(CleanupReason::Unreadable),
                );
                false
            }
        },
    }
}

/// Delete each still-owned snapshot independently; changed files do not block siblings.
pub fn cleanup(plan: CleanupPlan) -> Result<CleanupResult> {
    let root = state_dir(&plan.dir)?;
    if root != plan.dir {
        return Err(fail("observer state directory changed"));
    }
    let mut result = plan.initial;
    let mut preserve_manifest = !plan.manifest_removable;
    for owned in plan.owned {
        let shared = match owned.kind {
            FileKind::Report | FileKind::Attestation => {
                match tracked_by_other_primary(&root, &plan.primary, &owned.snapshot.path) {
                    Ok(shared) => shared,
                    Err(_) => {
                        outcome(
                            &mut result,
                            &owned.snapshot.path,
                            CleanupStatus::Preserved,
                            Some(CleanupReason::Unreadable),
                        );
                        preserve_manifest |= owned.kind != FileKind::Claim;
                        continue;
                    }
                }
            }
            FileKind::Claim => false,
        };
        if shared {
            outcome(
                &mut result,
                &owned.snapshot.path,
                CleanupStatus::Preserved,
                Some(CleanupReason::SharedOwnership),
            );
            preserve_manifest |= owned.kind != FileKind::Claim;
            continue;
        }
        let removed = remove_one(&owned.snapshot, &root, &mut result);
        if !removed && owned.kind != FileKind::Claim {
            preserve_manifest = true;
        }
    }

    if let Some(manifest) = plan.manifest {
        if preserve_manifest {
            result.manifest_preserved = true;
            result.items.push(CleanupItem {
                file: file_name(&manifest.path),
                status: CleanupStatus::Preserved,
                reason: Some(CleanupReason::TrackedFilesPreserved),
            });
        } else if remove_one(&manifest, &root, &mut result) {
            result.manifest_removed = true;
        } else {
            result.manifest_preserved = true;
        }
    } else if !plan.manifest_removable {
        result.manifest_preserved = true;
    }
    result.set_complete();
    Ok(result)
}

/// Remove one claim snapshot after a normal drain/release. Registered report
/// inputs stay tracked until explicit purge because they may be needed for replay.
pub fn cleanup_claim(dir: &Path, primary: &str, token: &str) -> Result<CleanupResult> {
    if !C::valid_id(primary) || !C::valid_id(token) {
        return Err(fail("invalid claim identity"));
    }
    let root = state_dir(dir)?;
    let path = root.join(format!("claim-{token}.json"));
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut result = CleanupResult::default();
            result.set_complete();
            return Ok(result);
        }
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    let (owned, bytes) = snapshot_with_bytes(&path, &root, MAX_CLAIM_BYTES)?;
    let claim: C::Claim =
        serde_json::from_slice(&bytes).map_err(|_| fail("claim file is invalid"))?;
    if claim.primary_id != primary || claim.token != token {
        return Err(fail("claim ownership does not match requested cleanup"));
    }
    cleanup(CleanupPlan {
        dir: root,
        primary: primary.to_owned(),
        owned: vec![OwnedFile {
            snapshot: owned,
            kind: FileKind::Claim,
        }],
        manifest: None,
        manifest_removable: true,
        initial: CleanupResult::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observer_contract::Claim;

    fn private_file(path: &Path, bytes: &[u8]) {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .unwrap();
        }
        file.write_all(bytes).unwrap();
    }

    fn claim_bytes(primary: &str, token: &str) -> Vec<u8> {
        serde_json::to_vec(&Claim {
            primary_id: primary.into(),
            observer_id: "observer".into(),
            generation: 1,
            token: token.into(),
            lease_until: 10.0,
            events: Vec::new(),
        })
        .unwrap()
    }

    fn state() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        private_file(
            &dir.path().join("observer.sqlite3"),
            b"test database marker",
        );
        dir
    }

    #[test]
    fn cleanup_removes_owned_claim_and_registered_report_only() {
        let dir = state();
        let claim = dir.path().join("claim-token-a.json");
        let unrelated_claim = dir.path().join("claim-token-b.json");
        let report = dir.path().join("report-token-a.json");
        let unrelated = dir.path().join("user-file.txt");
        private_file(&claim, &claim_bytes("primary-a", "token-a"));
        private_file(&unrelated_claim, &claim_bytes("primary-b", "token-b"));
        private_file(&report, br#"{"report":{"target":"private data"}}"#);
        private_file(&unrelated, b"keep");
        assert!(
            remember_report(
                dir.path(),
                "primary-a",
                &dir.path().join("observer.sqlite3")
            )
            .is_err()
        );
        private_file(&dir.path().join("writer.lock"), b"lock marker");
        assert!(remember_report(dir.path(), "primary-a", &dir.path().join("writer.lock")).is_err());
        remember_report(dir.path(), "primary-a", &report).unwrap();
        assert!(remember_report(dir.path(), "primary-b", &report).is_err());
        let plan = snapshot_cleanup(dir.path(), "primary-a").unwrap();
        let result = cleanup(plan).unwrap();
        assert!(result.complete);
        assert_eq!(result.removed, 3); // claim, report, manifest
        assert!(!claim.exists());
        assert!(!report.exists());
        assert!(!manifest_path(dir.path(), "primary-a").exists());
        assert!(unrelated_claim.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn changed_snapshot_is_preserved_while_unchanged_claim_is_removed() {
        let dir = state();
        let claim = dir.path().join("claim-token.json");
        let report = dir.path().join("report-token.json");
        let unchanged_report = dir.path().join("report-unchanged.json");
        private_file(&claim, &claim_bytes("primary", "token"));
        private_file(&report, b"original");
        private_file(&unchanged_report, b"unchanged");
        remember_report(dir.path(), "primary", &report).unwrap();
        remember_report(dir.path(), "primary", &unchanged_report).unwrap();
        private_file(&report, b"changed");
        let plan = snapshot_cleanup(dir.path(), "primary").unwrap();
        let result = cleanup(plan).unwrap();
        assert!(!result.complete);
        assert_eq!(result.preserved_changed, 1);
        assert_eq!(result.removed, 2);
        assert!(!claim.exists());
        assert!(!unchanged_report.exists());
        assert!(report.exists());
        assert!(manifest_path(dir.path(), "primary").exists());
    }

    #[test]
    fn normal_claim_cleanup_preserves_report_manifest_for_reconciliation() {
        let dir = state();
        let claim = dir.path().join("claim-token.json");
        let report = dir.path().join("report-token.json");
        private_file(&claim, &claim_bytes("primary", "token"));
        private_file(&report, b"replay input");
        remember_report(dir.path(), "primary", &report).unwrap();
        private_file(&report, b"edited replay input");
        let result = cleanup_claim(dir.path(), "primary", "token").unwrap();
        assert!(result.complete);
        assert_eq!(result.removed, 1);
        assert!(!claim.exists());
        assert!(report.exists());
        assert!(manifest_path(dir.path(), "primary").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_claim_is_refused_and_never_followed_or_deleted() {
        use std::os::unix::fs::symlink;
        let dir = state();
        let outside = tempfile::NamedTempFile::new().unwrap();
        let link = dir.path().join("claim-forged.json");
        symlink(outside.path(), &link).unwrap();
        let plan = snapshot_cleanup(dir.path(), "primary").unwrap();
        let result = cleanup(plan).unwrap();
        assert_eq!(result.preserved_symlink, 1);
        assert!(link.exists());
        assert!(outside.path().exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_replacement_of_tracked_report_is_not_removed() {
        use std::os::unix::fs::symlink;
        let dir = state();
        let outside = tempfile::NamedTempFile::new().unwrap();
        let report = dir.path().join("report-token.json");
        private_file(&report, b"original report");
        remember_report(dir.path(), "primary", &report).unwrap();
        fs::remove_file(&report).unwrap();
        symlink(outside.path(), &report).unwrap();
        let plan = snapshot_cleanup(dir.path(), "primary").unwrap();
        let result = cleanup(plan).unwrap();
        assert_eq!(result.preserved_symlink, 1);
        assert!(
            fs::symlink_metadata(&report)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(outside.path().exists());
    }
    #[test]
    fn explicit_same_primary_report_reuse_updates_binding_but_not_old_cleanup_plan() {
        let dir = state();
        let report = dir.path().join("report.json");
        private_file(&report, b"first report");
        remember_report(dir.path(), "primary", &report).unwrap();
        let stale = snapshot_cleanup(dir.path(), "primary").unwrap();
        private_file(&report, b"corrected report");
        remember_report(dir.path(), "primary", &report).unwrap();
        let result = cleanup(stale).unwrap();
        assert_eq!(result.preserved_changed, 1);
        assert!(!result.manifest_removed);
        assert!(report.exists());
        let current = snapshot_cleanup(dir.path(), "primary").unwrap();
        assert!(cleanup(current).unwrap().complete);
        assert!(!report.exists());
    }

    #[test]
    fn valid_attestation_bindings_are_owned_and_removed_on_purge() {
        let dir = state();
        let hash = "a".repeat(64);
        let path = dir.path().join(format!("attestation-primary-{hash}.json"));
        let binding = serde_json::json!({
            "primary_rollout": dir.path().join("sessions").join("parent.jsonl"),
            "observer_rollout": dir.path().join("sessions").join("child.jsonl"),
            "metadata_sha256": "b".repeat(64),
            "registration_sha256": hash
        });
        private_file(&path, &serde_json::to_vec(&binding).unwrap());
        remember_attestation(dir.path(), "primary", &path).unwrap();
        let plan = snapshot_cleanup(dir.path(), "primary").unwrap();
        let result = cleanup(plan).unwrap();
        assert!(result.complete);
        assert!(!path.exists());
        assert!(!manifest_path(dir.path(), "primary").exists());
    }

    #[test]
    fn untracked_but_valid_attestation_file_is_discovered_and_removed() {
        let dir = state();
        let hash = "c".repeat(64);
        let path = dir.path().join(format!("attestation-primary-{hash}.json"));
        let binding = serde_json::json!({
            "primary_rollout": dir.path().join("sessions").join("parent.jsonl"),
            "observer_rollout": dir.path().join("sessions").join("child.jsonl"),
            "metadata_sha256": "d".repeat(64),
            "registration_sha256": hash
        });
        private_file(&path, &serde_json::to_vec(&binding).unwrap());
        let result = cleanup(snapshot_cleanup(dir.path(), "primary").unwrap()).unwrap();
        assert!(result.complete);
        assert!(!path.exists());
    }

    #[test]
    fn no_directory_entry_cap_blocks_cleanup() {
        let dir = state();
        let claim = dir.path().join("claim-token.json");
        private_file(&claim, &claim_bytes("primary", "token"));
        for index in 0..8_200 {
            fs::write(dir.path().join(format!("unrelated-{index:05}")), b"keep").unwrap();
        }
        let plan = snapshot_cleanup(dir.path(), "primary").unwrap();
        let result = cleanup(plan).unwrap();
        assert!(result.complete);
        assert!(!claim.exists());
    }

    #[test]
    fn cleanup_reports_partial_results_without_leaking_file_contents() {
        let dir = state();
        let claim = dir.path().join("claim-token.json");
        let report = dir.path().join("report.json");
        private_file(&claim, &claim_bytes("primary", "token"));
        private_file(&report, b"SENSITIVE source quote");
        remember_report(dir.path(), "primary", &report).unwrap();
        let plan = snapshot_cleanup(dir.path(), "primary").unwrap();
        private_file(&report, b"CHANGED sensitive source quote");
        let result = cleanup(plan).unwrap();
        assert_eq!(result.removed, 1);
        assert_eq!(result.preserved_changed, 1);
        assert!(result.manifest_preserved);
        assert!(!result.complete);
        let diagnostic = serde_json::to_string(&result).unwrap();
        assert!(!diagnostic.contains("SENSITIVE"));
        assert!(!diagnostic.contains("CHANGED"));
    }
}
