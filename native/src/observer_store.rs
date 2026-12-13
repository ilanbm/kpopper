//! Private durable inbox and fenced submit state for the native observer.
mod standby;
use crate::{
    Error, Result,
    ingestion_state::{self as I, Layout},
    observer_contract as C,
};
use fs2::FileExt;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value as V, json};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const SCHEMA_VERSION: i64 = 5;
// A pending routing marker, never a completion. Older readers still see and
// claim every event. Capacity, leases, purge and replay use the original row.
const DEFERRED_PROGRESS: &str = r#"{"defer":"progress/v1"}"#;
const DB_NAME: &str = "observer.sqlite3";
const CAPTURE_BLOCKER_PREFIX: &str = "observer_capture:";
const CAPTURE_BLOCKER_MAX: usize = 512;

#[derive(Clone, Debug)]
pub struct Store {
    /// Private SQLite file path, exposed for native runtime diagnostics.
    pub path: PathBuf,
    pub(crate) record: PathBuf,
    writer_lock: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RetentionRoute {
    Primary,
    AwaitingDelegation,
    Observer,
}

/// The reader prepares the first batch from the pinned native file before taking
/// the writer lock. Authorization, registration, events and cursor publish together.
pub(crate) struct FirstCapture {
    pub previous: C::Cursor,
    pub epoch: u64,
    pub batch: C::CaptureBatch,
    pub limited: bool,
}

pub(crate) const CAPACITY_BLOCKER: &str =
    "inbox capacity reached; captured prefix retained, drain pending events";

pub(crate) struct WriterLock(File);
impl WriterLock {
    fn try_acquire(path: &Path) -> Result<Option<Self>> {
        secure_file(path)?;
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)?;
        private_mode(path, 0o600)?;
        match file.try_lock_exclusive() {
            Ok(()) => Ok(Some(Self(file))),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
            {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
}
impl Drop for WriterLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn sql<T>(v: rusqlite::Result<T>) -> Result<T> {
    v.map_err(|e| Error(format!("observer_sqlite: {e}")))
}
fn now() -> f64 {
    I::now()
}
fn wait_tick(deadline: std::time::Instant) -> bool {
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero() {
        return false;
    }
    thread::sleep(remaining.min(Duration::from_millis(50)));
    true
}

#[cfg(unix)]
fn private_mode(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}
#[cfg(not(unix))]
fn private_mode(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

fn secure_dir(path: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match fs::create_dir(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
            fs::symlink_metadata(path)?
        }
        Err(e) => return Err(e.into()),
    };
    C::check(
        meta.file_type().is_dir() && !meta.file_type().is_symlink(),
        "observer state path is not a real directory",
    )?;
    private_mode(path, 0o700)?;
    Ok(())
}
fn secure_file(path: &Path) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        C::check(
            meta.is_file() && !meta.file_type().is_symlink(),
            "observer state file is not a regular file",
        )?;
    }
    Ok(())
}

impl Store {
    pub(crate) fn workspace_record(cwd: &Path) -> Result<Option<PathBuf>> {
        let records = crate::public_workspace::records(cwd)?;
        Ok(match records.as_slice() {
            [record] if record.is_file() => Some(record.clone()),
            _ => None,
        })
    }

    /// Guidance, passive hooks and message routing inspect existing state.
    pub(crate) fn for_workspace_hook(cwd: &Path) -> Result<Option<Self>> {
        if !I::default_state_root()?.is_dir() {
            return Ok(None);
        }
        let Some(record) = Self::workspace_record(cwd)? else {
            return Ok(None);
        };
        Self::existing(&record, None, cwd)
    }

    pub fn create(record: &Path, state_dir: Option<&Path>, cwd: &Path) -> Result<Self> {
        let layout = Layout::create_from(record, state_dir, cwd)?;
        Self::from_layout(layout, true)
    }
    pub fn existing(record: &Path, state_dir: Option<&Path>, cwd: &Path) -> Result<Option<Self>> {
        let Some(layout) = Layout::existing_from(record, state_dir, cwd)? else {
            return Ok(None);
        };
        let dir = layout.root.join("observer");
        match fs::symlink_metadata(&dir) {
            Ok(meta) => C::check(
                meta.file_type().is_dir() && !meta.file_type().is_symlink(),
                "observer state path is a symlink",
            )?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        let path = dir.join(DB_NAME);
        match fs::symlink_metadata(&path) {
            Ok(meta) => C::check(
                meta.is_file() && !meta.file_type().is_symlink(),
                "observer database is not a regular file",
            )?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        secure_file(&path)?;
        let store = Self {
            path,
            record: layout.record,
            writer_lock: dir.join("writer.lock"),
        };
        let _ = store.connect()?;
        Ok(Some(store))
    }
    fn from_layout(layout: Layout, initialize: bool) -> Result<Self> {
        let dir = layout.root.join("observer");
        secure_dir(&dir)?;
        let path = dir.join(DB_NAME);
        secure_file(&path)?;
        let s = Self {
            path,
            record: layout.record,
            writer_lock: dir.join("writer.lock"),
        };
        if initialize {
            if !s.path.exists() {
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&s.path)
                {
                    Ok(_) => private_mode(&s.path, 0o600)?,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e.into()),
                }
            }
            let _ = s.connect()?;
        }
        Ok(s)
    }
    fn connect(&self) -> Result<Connection> {
        secure_dir(
            self.path
                .parent()
                .ok_or_else(|| Error("observer_invalid_path".into()))?,
        )?;
        secure_file(&self.path)?;
        let meta = fs::symlink_metadata(&self.path)
            .map_err(|e| Error(format!("observer_database_unavailable: {e}")))?;
        C::check(
            meta.is_file() && !meta.file_type().is_symlink(),
            "observer database is not a regular file",
        )?;
        let mut c = sql(Connection::open(&self.path))?;
        sql(c.busy_timeout(Duration::from_secs(5)))?;
        sql(c.pragma_update(None, "synchronous", "FULL"))?;
        sql(c.pragma_update(None, "foreign_keys", "ON"))?;
        let version: i64 = sql(c.pragma_query_value(None, "user_version", |r| r.get(0)))?;
        if version != SCHEMA_VERSION {
            let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
            // Another primary may have finished initialization while we waited.
            let version: i64 = sql(tx.pragma_query_value(None, "user_version", |r| r.get(0)))?;
            match version {
                0 => sql(tx.execute_batch(
                "CREATE TABLE settings(
                   singleton INTEGER PRIMARY KEY CHECK(singleton=1), enabled INTEGER NOT NULL DEFAULT 1,
                   authority_ref TEXT
                 );
                 INSERT INTO settings(singleton,enabled) VALUES(1,1);
                 CREATE TABLE sessions(
                   primary_id TEXT PRIMARY KEY, generation INTEGER NOT NULL DEFAULT 0,
                   capture_generation INTEGER NOT NULL DEFAULT 0,
                   cursor_json TEXT, registration_json TEXT, registration_until REAL,
                   claim_observer TEXT, claim_generation INTEGER, claim_token TEXT, claim_until REAL,
                   claim_events_json TEXT, activation_required INTEGER NOT NULL DEFAULT 0,
                   startup_pending INTEGER NOT NULL DEFAULT 0, blocker TEXT,
                   capture_blocked_cursor_json TEXT, capture_gap_json TEXT
                 );
                 CREATE TABLE events(
                   primary_id TEXT NOT NULL, event_id TEXT NOT NULL, event_json TEXT NOT NULL,
                   text_bytes INTEGER NOT NULL, state TEXT NOT NULL DEFAULT 'pending',
                   outcome_json TEXT, PRIMARY KEY(primary_id,event_id),
                   FOREIGN KEY(primary_id) REFERENCES sessions(primary_id) ON DELETE CASCADE
                 );
                 CREATE INDEX events_pending ON events(primary_id,state,event_id);
                 CREATE TABLE submissions(
                   primary_id TEXT NOT NULL, group_key TEXT NOT NULL, attempt INTEGER NOT NULL,
                   writer_id TEXT NOT NULL, prepared_json TEXT NOT NULL, state TEXT NOT NULL,
                   receipt_json TEXT, reason TEXT, created_at REAL NOT NULL,
                   PRIMARY KEY(primary_id,group_key,attempt)
                 );
                 CREATE TABLE notices(
                   primary_id TEXT NOT NULL, generation INTEGER NOT NULL, fingerprint TEXT NOT NULL,
                   offered_at REAL NOT NULL, PRIMARY KEY(primary_id,generation,fingerprint)
                 );
                 "
                ))?,
                2 => sql(tx.execute_batch(
                    "ALTER TABLE sessions ADD COLUMN startup_pending INTEGER NOT NULL DEFAULT 0;
                     ALTER TABLE sessions ADD COLUMN capture_generation INTEGER NOT NULL DEFAULT 0;
                     ALTER TABLE sessions ADD COLUMN capture_blocked_cursor_json TEXT;
                     ALTER TABLE sessions ADD COLUMN capture_gap_json TEXT;",
                ))?,
                3 => sql(tx.execute_batch(
                    "ALTER TABLE sessions ADD COLUMN capture_generation INTEGER NOT NULL DEFAULT 0;
                     ALTER TABLE sessions ADD COLUMN capture_blocked_cursor_json TEXT;
                     ALTER TABLE sessions ADD COLUMN capture_gap_json TEXT;",
                ))?,
                4 | SCHEMA_VERSION => {}
                _ => return Err(Error("unknown observer database schema".into())),
            }
            if version != SCHEMA_VERSION {
                sql(tx.execute_batch("ALTER TABLE sessions ADD COLUMN session_authority_ref TEXT"))?;
                sql(tx.pragma_update(None, "user_version", SCHEMA_VERSION))?;
            }
            sql(tx.commit())?;
        }
        private_mode(&self.path, 0o600)?;
        Ok(c)
    }
    fn session(&self, tx: &Transaction<'_>, primary: &str) -> Result<()> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        sql(tx.execute(
            "INSERT OR IGNORE INTO sessions(primary_id) VALUES(?1)",
            [primary],
        ))?;
        Ok(())
    }
    fn status_tx(&self, tx: &Transaction<'_>, primary: &str) -> Result<C::Status> {
        let settings: (bool, Option<String>) = sql(tx.query_row(
            "SELECT enabled, coalesce(authority_ref,
                    (SELECT session_authority_ref FROM sessions WHERE primary_id=?1))
             FROM settings WHERE singleton=1",
            [primary],
            |r| Ok((r.get::<_, i64>(0)? != 0, r.get(1)?)),
        ))?;
        let row: (u64, Option<String>, Option<f64>, Option<String>, Option<f64>, Option<String>,Option<String>) = sql(tx.query_row(
            "SELECT generation,cursor_json,registration_until,registration_json,claim_until,blocker,capture_gap_json FROM sessions WHERE primary_id=?1",
            [primary], |r| Ok((r.get::<_,i64>(0)? as u64,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))
        ).optional())?.unwrap_or_default();
        let (generation, cursor, reg_until, registration, claim_until, blocker, gap_raw) = row;
        let (enabled, authority_ref) = settings;
        let registration: Option<C::Registration> =
            registration.map(|s| serde_json::from_str(&s)).transpose()?;
        let cursor: Option<C::Cursor> = cursor.map(|s| serde_json::from_str(&s)).transpose()?;
        let pending: (u64, u64, u64) = sql(tx.query_row(
            "SELECT COUNT(*),COALESCE(SUM(text_bytes),0),
                    COUNT(CASE WHEN state='pending' AND outcome_json=?2 THEN 1 END)
             FROM events WHERE primary_id=?1 AND state IN ('pending','reconciliation_required')",
            params![primary, DEFERRED_PROGRESS],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ))?;
        // Historical gaps remain independently visible through capture_gap;
        // they must not mask a current blocker or prevent healthy processing.
        let _gap: Option<V> = gap_raw.map(|raw| serde_json::from_str(&raw)).transpose()?;
        let unresolved:Option<String>=sql(tx.query_row("SELECT CASE WHEN EXISTS(SELECT 1 FROM submissions WHERE primary_id=?1 AND state IN ('in_flight','reconciliation_required')) THEN 'observer_reconciliation_required' WHEN EXISTS(SELECT 1 FROM events WHERE primary_id=?1 AND state='project_captured') THEN 'observer_project_captured' WHEN EXISTS(SELECT 1 FROM events WHERE primary_id=?1 AND state='needs_primary') THEN 'observer_needs_primary' ELSE NULL END",[primary],|r|r.get(0)))?;
        let registration_active =
            registration.is_some() && reg_until.is_some_and(|until| until > now());
        let blocker = if unresolved.is_some() {
            unresolved
        } else if blocker.as_deref() == Some("observer_attestation_failed") {
            blocker
        } else {
            blocker
        }
        .or_else(|| {
            if pending.0 > 0 && enabled && !registration_active {
                Some("observer_missing_with_pending_events".into())
            } else {
                None
            }
        });
        let state = if !enabled {
            "disabled"
        } else if blocker.is_some() {
            "attention"
        } else if registration_active {
            "active"
        } else {
            "missing"
        };
        let bootstrap_required = enabled
            && registration
                .as_ref()
                .is_none_or(|_| reg_until.is_none_or(|u| u <= now()));
        let _ = claim_until;
        Ok(C::Status {
            enabled,
            primary_id: primary.to_owned(),
            authority_ref,
            generation,
            registration,
            state: state.into(),
            pending_events: pending.0,
            deferred_progress_events: pending.2,
            pending_bytes: pending.1,
            cursor,
            blocker,
            bootstrap_required,
        })
    }
    fn try_writer(&self) -> Result<Option<WriterLock>> {
        WriterLock::try_acquire(&self.writer_lock)
    }
    fn bounded_lock(path: &Path) -> Result<WriterLock> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(lock) = WriterLock::try_acquire(path)? {
                return Ok(lock);
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(Error(
                    "observer_writer_busy: verify the existing receipt before retry".into(),
                ));
            }
            thread::sleep(left.min(Duration::from_millis(10)));
        }
    }

    pub(crate) fn foreground_writer(&self) -> Result<WriterLock> {
        Self::bounded_lock(&self.writer_lock)
    }

    pub(crate) fn publication_fence(&self) -> Result<WriterLock> {
        Self::bounded_lock(&self.writer_lock.with_file_name("publication.lock"))
    }

    fn writer_with_retry(&self) -> Result<Option<WriterLock>> {
        let deadline = std::time::Instant::now() + Duration::from_millis(250);
        loop {
            if let Some(lock) = self.try_writer()? {
                return Ok(Some(lock));
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }

    pub fn enable(&self, authority_ref: &str) -> Result<()> {
        let _fence = self.publication_fence()?;
        C::check(
            !authority_ref.trim().is_empty() && authority_ref.len() <= 2048,
            "invalid authority reference",
        )?;
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let (was_enabled, was_default): (i64, bool) = sql(tx.query_row(
            "SELECT enabled, authority_ref IS NULL FROM settings WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ))?;
        // Explicit reactivation starts a new notice epoch. Repeated enable while
        // already enabled does not replay delegation/bootstrap notices.
        sql(tx.execute(
            "DELETE FROM notices WHERE (SELECT enabled FROM settings WHERE singleton=1)=0",
            [],
        ))?;
        sql(tx.execute(
            "UPDATE settings SET enabled=1,authority_ref=?1 WHERE singleton=1",
            [authority_ref],
        ))?;
        if was_enabled == 0 {
            sql(tx.execute(
                "UPDATE sessions SET capture_generation=capture_generation+1",
                [],
            ))?;
        } else if was_default {
            Self::reset_undecided(&tx, None)?;
        }
        sql(tx.commit())?;
        Ok(())
    }
    /// Invalidate a default bootstrap before a later grant. Excluded text was
    /// outside delegated scope, so it is not a gap in a previously active capture.
    fn reset_undecided(tx: &Transaction<'_>, primary: Option<&str>) -> Result<()> {
        sql(tx.execute(
            "DELETE FROM notices WHERE primary_id IN
            (SELECT primary_id FROM sessions WHERE session_authority_ref IS NULL
             AND (?1 IS NULL OR primary_id=?1))",
            [primary],
        ))?;
        sql(tx.execute(
            "UPDATE sessions SET cursor_json=NULL, capture_blocked_cursor_json=NULL,
            blocker=CASE WHEN substr(blocker,1,length(?2))=?2 THEN NULL ELSE blocker END,
            activation_required=1, startup_pending=0, capture_generation=capture_generation+1
            WHERE session_authority_ref IS NULL AND (?1 IS NULL OR primary_id=?1)",
            params![primary, CAPTURE_BLOCKER_PREFIX],
        ))?;
        Ok(())
    }

    pub(crate) fn resume_undecided(&self, primary: &str) -> Result<()> {
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let pending: bool = sql(tx.query_row(
            "SELECT enabled=1 AND authority_ref IS NULL FROM settings WHERE singleton=1",
            [],
            |r| r.get(0),
        ))?;
        if pending {
            Self::reset_undecided(&tx, Some(primary))?;
        }
        sql(tx.commit())?;
        Ok(())
    }

    pub fn disable(&self) -> Result<()> {
        let _fence = self.publication_fence()?;
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let was_enabled: i64 = sql(tx.query_row(
            "SELECT enabled FROM settings WHERE singleton=1",
            [],
            |row| row.get(0),
        ))?;
        let capture_increment = if was_enabled != 0 { 1_i64 } else { 0_i64 };
        sql(tx.execute("UPDATE settings SET enabled=0 WHERE singleton=1", []))?;
        sql(tx.execute("UPDATE sessions SET activation_required=1,startup_pending=0,session_authority_ref=NULL,generation=generation+1,capture_generation=capture_generation+?1,registration_json=NULL,registration_until=NULL,claim_observer=NULL,claim_generation=NULL,claim_token=NULL,claim_until=NULL,claim_events_json=NULL", [capture_increment]))?;
        sql(tx.commit())?;
        Ok(())
    }
    pub fn status(&self, primary: &str) -> Result<C::Status> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        let mut c = self.connect()?;
        let tx = sql(c.transaction())?;
        let mut st = self.status_tx(&tx, primary)?;
        if st.enabled && self.try_writer()?.is_none() {
            st.state = "busy".into();
            st.blocker = Some("observer_writer_busy".into());
            st.bootstrap_required = false;
        }
        sql(tx.commit())?;
        Ok(st)
    }
    /// A healthy inbox retains responsibility after its bootstrap notice, including
    /// the interval before registration and after the worker finishes a bounded job.
    /// This does not attest a child or certify an applied write.
    pub fn owns_routine_retention(&self, primary: &str) -> Result<bool> {
        Ok(self.retention_route(primary)? == RetentionRoute::Observer)
    }

    fn pending_launch(
        &self,
        tx: &Transaction<'_>,
        primary: &str,
        live: Option<&C::Cursor>,
    ) -> Result<Option<(String, i64)>> {
        let row: Option<(i64, i64, String)> = sql(tx.query_row(
            "SELECT s.generation,s.capture_generation,s.cursor_json FROM sessions s CROSS JOIN settings cfg
             WHERE cfg.singleton=1 AND cfg.enabled=1 AND s.primary_id=?1 AND s.activation_required=0
               AND s.cursor_json IS NOT NULL AND s.registration_json IS NULL
               AND s.capture_blocked_cursor_json IS NULL
               AND coalesce(s.blocker,'')<>'observer_attestation_failed'
               AND substr(coalesce(s.blocker,''),1,length(?2))<>?2",
            params![primary, CAPTURE_BLOCKER_PREFIX], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional())?;
        let Some((generation, capture_generation, raw)) = row else {
            return Ok(None);
        };
        let cursor: C::Cursor = serde_json::from_str(&raw)?;
        if live.is_some_and(|c| {
            c.source_path != cursor.source_path || c.source_identity != cursor.source_identity
        }) {
            return Ok(None);
        }
        let Some(record) = self.record.to_str() else {
            return Ok(None);
        };
        let domain = json!([
            "codex-observer-launch/v1",
            primary,
            record,
            generation,
            capture_generation,
            cursor.source_identity
        ]);
        let hash = crate::identity::sha256(domain.to_string().as_bytes());
        Ok(Some((
            format!("kpopper_observer_{}", &hash[..24]),
            generation,
        )))
    }

    pub(crate) fn bootstrap_task_name(&self, primary: &str) -> Result<Option<String>> {
        let mut c = self.connect()?;
        let tx = sql(c.transaction())?;
        let launch = self.pending_launch(&tx, primary, None)?;
        sql(tx.commit())?;
        Ok(launch.map(|(name, _)| name))
    }

    /// A generation gets one host launch. Only the later native registration grants capture.
    pub(crate) fn reserve_bootstrap_launch(
        &self,
        primary: &str,
        name: &str,
        live: &C::Cursor,
    ) -> Result<bool> {
        let mut c = self.connect()?;
        sql(c.busy_timeout(Duration::from_millis(100)))?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let Some((expected, generation)) = self.pending_launch(&tx, primary, Some(live))? else {
            return Ok(false);
        };
        if name != expected {
            return Ok(false);
        }
        let fingerprint = crate::identity::sha256(name.as_bytes());
        let inserted = sql(tx.execute(
            "INSERT OR IGNORE INTO notices(primary_id,generation,fingerprint,offered_at)
             SELECT ?1,?2,?3,?4 WHERE EXISTS (SELECT 1 FROM notices WHERE primary_id=?1
                 AND generation=0 AND fingerprint=?5)",
            params![
                primary,
                generation,
                fingerprint,
                now(),
                C::bootstrap_notice_fingerprint()
            ],
        ))?;
        if inserted == 1 {
            let selected = self.status_tx(&tx,primary)?.cursor.ok_or_else(||Error("missing launch cursor".into()))?;
            // Scope the lookup to events emitted after this specific request.
            // The marker is removed by the regular private session purge.
            sql(tx.execute("INSERT INTO notices(primary_id,generation,fingerprint,offered_at) VALUES(?1,?2,?3,?4)",
                params![primary, generation, format!("launch-start:{name}:{}", selected.offset), now()]))?;
        }
        sql(tx.commit())?;
        Ok(inserted == 1)
    }

    pub(crate) fn retention_route(&self, primary: &str) -> Result<RetentionRoute> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        let c = self.connect()?;
        let row: Option<(String, Option<String>, bool)> = sql(c
            .query_row(
                "SELECT s.cursor_json, s.registration_json,
                    length(trim(coalesce(cfg.authority_ref,s.session_authority_ref,'')))>0
             FROM sessions AS s CROSS JOIN settings AS cfg
             WHERE cfg.singleton=1 AND cfg.enabled=1
               AND s.primary_id=?1 AND s.activation_required=0 AND s.cursor_json IS NOT NULL
               AND ((s.registration_json IS NOT NULL AND s.registration_until>?2)
                    OR (s.registration_json IS NULL AND EXISTS (
                        SELECT 1 FROM notices n WHERE n.primary_id=s.primary_id
                        AND n.generation=0 AND n.fingerprint=?4)))
               AND s.capture_blocked_cursor_json IS NULL
               AND coalesce(s.blocker,'')<>'observer_attestation_failed'
               AND substr(coalesce(s.blocker,''),1,length(?3))<>?3",
                params![
                    primary,
                    now(),
                    CAPTURE_BLOCKER_PREFIX,
                    C::bootstrap_notice_fingerprint()
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional())?;
        let Some((cursor, registration, authorized)) = row else {
            return Ok(RetentionRoute::Primary);
        };
        let _: C::Cursor = serde_json::from_str(&cursor)?;
        let registration: Option<C::Registration> = registration
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?;
        Ok(if registration.is_some_and(|r| r.parent_id != primary) {
            RetentionRoute::Primary
        } else if authorized {
            RetentionRoute::Observer
        } else {
            RetentionRoute::AwaitingDelegation
        })
    }
    /// A record-wide writer lock does not by itself invite a message. Inspect
    /// this session's explicit requests before distinguishing an active write
    /// from an abandoned prepared submission.
    pub(crate) fn routine_message_recipient(&self, primary: &str) -> Result<Option<C::Registration>> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        let c = self.connect()?;
        let row: Option<(String, String, bool)> = sql(c.query_row(
            "SELECT s.registration_json, s.cursor_json,
                    EXISTS (SELECT 1 FROM submissions w WHERE w.primary_id=s.primary_id AND w.state='in_flight')
             FROM sessions s CROSS JOIN settings cfg
             WHERE cfg.singleton=1 AND cfg.enabled=1 AND length(trim(coalesce(cfg.authority_ref,s.session_authority_ref)))>0
               AND s.primary_id=?1 AND s.registration_until>?2 AND s.registration_json IS NOT NULL
               AND s.cursor_json IS NOT NULL AND s.activation_required=0
               AND s.capture_blocked_cursor_json IS NULL AND s.blocker IS NULL
               AND NOT EXISTS (SELECT 1 FROM events e WHERE e.primary_id=s.primary_id
                   AND e.state IN ('needs_primary','project_captured','reconciliation_required'))
               AND NOT EXISTS (SELECT 1 FROM submissions w WHERE w.primary_id=s.primary_id
                   AND w.state='reconciliation_required')",
            params![primary, now()],
            |read| Ok((read.get(0)?, read.get(1)?, read.get(2)?)),
        ).optional())?;
        let Some((registration, cursor, in_flight)) = row else { return Ok(None) };
        if in_flight && self.try_writer()?.is_some() {
            return Ok(None);
        }
        let _: C::Cursor = serde_json::from_str(&cursor)?;
        let registration: C::Registration = serde_json::from_str(&registration)?;
        Ok((registration.parent_id == primary).then_some(registration))
    }
    /// Bounded diagnostic handles for primary recovery, without raw source text.
    pub fn attention(&self, primary: &str) -> Result<Vec<V>> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        let c = self.connect()?;
        let mut statement = sql(c.prepare("SELECT prepared_json,reason,receipt_json,state FROM submissions WHERE primary_id=?1 AND state IN ('in_flight','reconciliation_required','known_non_applied','project_captured') ORDER BY created_at DESC LIMIT 16"))?;
        let rows = sql(statement.query_map([primary], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        }))?;
        let mut items = Vec::new();
        for row in rows {
            let (prepared, reason, receipt, state) = sql(row)?;
            let prepared: V = serde_json::from_str(&prepared)?;
            let receipt: Option<V> = receipt.map(|v| serde_json::from_str(&v)).transpose()?;
            let reason = reason.or_else(|| {
                receipt
                    .as_ref()
                    .and_then(|r| r.get("reason"))
                    .and_then(V::as_str)
                    .map(str::to_owned)
            });
            items.push(json!({"event_ids":prepared["event_ids"],"attempt":prepared["attempt"],"state":state,"reason":reason.map(|v|v.chars().take(500).collect::<String>())}));
        }
        let mut statement = sql(c.prepare("SELECT outcome_json FROM events WHERE primary_id=?1 AND state='needs_primary' ORDER BY rowid DESC LIMIT 16"))?;
        let rows = sql(statement.query_map([primary], |r| r.get::<_, String>(0)))?;
        for row in rows {
            let completion: C::Completion = serde_json::from_str(&sql(row)?)?;
            if !items
                .iter()
                .any(|item| item["event_ids"] == json!(completion.event_ids))
            {
                items.push(json!({"event_ids":completion.event_ids,"state":"needs_primary","reason":completion.reason.map(|v|v.chars().take(500).collect::<String>())}));
            }
        }
        Ok(items)
    }
    /// A disabled interval must not be retroactively captured on reactivation.
    pub fn activation_required(&self, primary: &str) -> Result<bool> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        let connection = self.connect()?;
        Ok(sql(connection
            .query_row(
                "SELECT activation_required FROM sessions WHERE primary_id=?1",
                [primary],
                |row| row.get::<_, i64>(0),
            )
            .optional())?
        .unwrap_or(0)
            != 0)
    }
    /// Capture epoch changes only on explicit enable/disable transitions. Observer
    /// registration and release use the independent `Status::generation` fence.
    pub fn capture_generation(&self, primary: &str) -> Result<u64> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        let generation: i64 = sql(tx.query_row(
            "SELECT capture_generation FROM sessions WHERE primary_id=?1",
            [primary],
            |row| row.get(0),
        ))?;
        sql(tx.commit())?;
        Ok(generation as u64)
    }
    pub fn note_startup(&self, primary: &str) -> Result<()> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        let enabled: i64 = sql(tx.query_row(
            "SELECT enabled FROM settings WHERE singleton=1",
            [],
            |row| row.get(0),
        ))?;
        C::check(enabled != 0, "observer is disabled")?;
        sql(tx.execute(
            "UPDATE sessions SET startup_pending=1 WHERE primary_id=?1 AND cursor_json IS NULL AND activation_required=0",
            [primary],
        ))?;
        sql(tx.commit())?;
        Ok(())
    }
    pub fn startup_pending(&self, primary: &str) -> Result<bool> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        let connection = self.connect()?;
        Ok(sql(connection
            .query_row(
                "SELECT startup_pending FROM sessions WHERE primary_id=?1",
                [primary],
                |row| row.get::<_, i64>(0),
            )
            .optional())?
        .unwrap_or(0)
            != 0)
    }
    pub fn cursor(&self, primary: &str) -> Result<Option<C::Cursor>> {
        Ok(self.status(primary)?.cursor)
    }
    pub fn capture_blocker(&self, primary: &str, reason: Option<&str>) -> Result<()> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        Self::set_capture_blocker(&tx, primary, reason)?;
        sql(tx.commit())?;
        Ok(())
    }

    fn set_capture_blocker(
        tx: &Transaction<'_>,
        primary: &str,
        reason: Option<&str>,
    ) -> Result<()> {
        if let Some(reason) = reason {
            let (existing,blocked_cursor,cursor):(Option<String>,Option<String>,Option<String>)=sql(tx.query_row(
                "SELECT blocker,capture_blocked_cursor_json,cursor_json FROM sessions WHERE primary_id=?1",
                [primary],
                |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
            ))?;
            if blocked_cursor.is_none() {
                let marker = cursor.unwrap_or(serde_json::to_string(
                    &json!({"source_path":null,"source_identity":null,"offset":0}),
                )?);
                sql(tx.execute(
                    "UPDATE sessions SET capture_blocked_cursor_json=?1 WHERE primary_id=?2",
                    params![marker, primary],
                ))?;
            }
            if existing
                .as_deref()
                .is_none_or(|value| value.starts_with(CAPTURE_BLOCKER_PREFIX))
            {
                let raw = reason
                    .strip_prefix(CAPTURE_BLOCKER_PREFIX)
                    .unwrap_or(reason);
                let mut bounded = String::new();
                let max_reason_bytes = CAPTURE_BLOCKER_MAX - CAPTURE_BLOCKER_PREFIX.len();
                for ch in raw.chars().filter(|ch| !ch.is_control()) {
                    if bounded.len() + ch.len_utf8() > max_reason_bytes {
                        break;
                    }
                    bounded.push(ch);
                }
                if bounded.trim().is_empty() {
                    bounded = "unspecified".into();
                }
                let value = format!("{CAPTURE_BLOCKER_PREFIX}{bounded}");
                sql(tx.execute(
                    "UPDATE sessions SET blocker=?1 WHERE primary_id=?2",
                    params![value, primary],
                ))?;
            }
        } else {
            sql(tx.execute(
                "UPDATE sessions SET blocker=CASE WHEN substr(blocker,1,?2)=?3 THEN NULL ELSE blocker END,capture_blocked_cursor_json=NULL WHERE primary_id=?1 AND (substr(blocker,1,?2)=?3 OR capture_blocked_cursor_json IS NOT NULL)",
                params![
                    primary,
                    CAPTURE_BLOCKER_PREFIX.len() as i64,
                    CAPTURE_BLOCKER_PREFIX
                ],
            ))?;
        }
        Ok(())
    }
    pub fn capture_gap(&self, primary: &str) -> Result<Option<V>> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        let c = self.connect()?;
        let raw: Option<String> = sql(c
            .query_row(
                "SELECT capture_gap_json FROM sessions WHERE primary_id=?1",
                [primary],
                |row| row.get(0),
            )
            .optional())?
        .flatten();
        raw.map(|value| serde_json::from_str(&value).map_err(Into::into))
            .transpose()
    }
    pub fn acknowledge_capture_gap(&self, primary: &str, expected_gap: &V) -> Result<()> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        let raw: Option<String> = sql(tx.query_row(
            "SELECT capture_gap_json FROM sessions WHERE primary_id=?1",
            [primary],
            |row| row.get(0),
        ))?;
        let current: Option<V> = raw.map(|value| serde_json::from_str(&value)).transpose()?;
        C::check(
            current.as_ref() == Some(expected_gap),
            "capture gap changed before acknowledgment",
        )?;
        sql(tx.execute(
            "UPDATE sessions SET capture_gap_json=NULL WHERE primary_id=?1",
            [primary],
        ))?;
        sql(tx.commit())?;
        Ok(())
    }
    fn persist_capture_batch(
        &self,
        tx: &Transaction<'_>,
        primary: &str,
        expected_cursor: Option<&C::Cursor>,
        batch: &C::CaptureBatch,
        allow_repin: bool,
    ) -> Result<()> {
        batch.validate(primary)?;
        C::check(
            Path::new(&batch.cursor.source_path).is_absolute()
                && !batch.cursor.source_identity.is_empty(),
            "invalid capture cursor identity",
        )?;
        let old_raw: Option<String> = sql(tx.query_row(
            "SELECT cursor_json FROM sessions WHERE primary_id=?1",
            [primary],
            |row| row.get(0),
        ))?;
        let old: Option<C::Cursor> = old_raw.map(|raw| serde_json::from_str(&raw)).transpose()?;
        if old.as_ref() != expected_cursor {
            let covered = old.as_ref().is_some_and(|current| {
                current.source_path == batch.cursor.source_path
                    && current.source_identity == batch.cursor.source_identity
                    && current.offset >= batch.cursor.offset
            });
            if covered {
                let mut all_present = true;
                for event in &batch.events {
                    let serialized = serde_json::to_string(event)?;
                    let stored: Option<String> = sql(tx
                        .query_row(
                            "SELECT event_json FROM events WHERE primary_id=?1 AND event_id=?2",
                            params![primary, event.id],
                            |row| row.get(0),
                        )
                        .optional())?;
                    if stored.as_deref() != Some(serialized.as_str()) {
                        all_present = false;
                        break;
                    }
                }
                if all_present {
                    return Ok(());
                }
            }
            C::check(false, "capture cursor conflict")?;
        }
        if !allow_repin {
            if let Some(previous) = old.as_ref() {
                C::check(
                    previous.source_path == batch.cursor.source_path
                        && previous.source_identity == batch.cursor.source_identity,
                    "capture source identity changed",
                )?;
                C::check(
                    batch.cursor.offset >= previous.offset,
                    "capture cursor moved backwards",
                )?;
            }
        }
        let (count,bytes):(i64,i64)=sql(tx.query_row(
            "SELECT COUNT(*),COALESCE(SUM(text_bytes),0) FROM events WHERE primary_id=?1 AND state IN ('pending','reconciliation_required')",
            [primary],|row|Ok((row.get(0)?,row.get(1)?)),
        ))?;
        let mut new_count = 0usize;
        let mut new_bytes = 0usize;
        if !batch.events.is_empty() {
            let authorized: bool = sql(tx.query_row(
                "SELECT length(trim(coalesce(cfg.authority_ref,s.session_authority_ref,'')))>0
                 FROM settings cfg JOIN sessions s ON s.primary_id=?1 WHERE cfg.singleton=1",
                [primary],
                |r| r.get(0),
            ))?;
            C::check(authorized, "capture requires session maintenance authority")?;
        }
        for event in &batch.events {
            let raw = serde_json::to_string(event)?;
            let existing: Option<String> = sql(tx
                .query_row(
                    "SELECT event_json FROM events WHERE primary_id=?1 AND event_id=?2",
                    params![primary, event.id],
                    |row| row.get(0),
                )
                .optional())?;
            if let Some(existing) = existing {
                C::check(existing == raw, "event id reused with different content")?;
            } else {
                new_count += 1;
                new_bytes += event.text.len();
                sql(tx.execute(
                    "INSERT INTO events(primary_id,event_id,event_json,text_bytes,state) VALUES(?1,?2,?3,?4,'pending')",
                    params![primary,event.id,raw,event.text.len() as i64],
                ))?;
            }
        }
        C::check(
            count as usize + new_count <= C::MAX_PENDING_EVENTS
                && bytes as usize + new_bytes <= C::MAX_PENDING_BYTES,
            "observer inbox backpressure",
        )?;
        let cursor = serde_json::to_string(&batch.cursor)?;
        sql(tx.execute(
            "UPDATE sessions SET cursor_json=?1,activation_required=0,startup_pending=0 WHERE primary_id=?2",
            params![cursor,primary],
        ))?;
        Ok(())
    }
    pub fn capture(
        &self,
        primary: &str,
        expected_cursor: Option<&C::Cursor>,
        batch: &C::CaptureBatch,
    ) -> Result<C::Status> {
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        let (enabled,activation_required):(i64,i64)=sql(tx.query_row(
            "SELECT (SELECT enabled FROM settings WHERE singleton=1),activation_required FROM sessions WHERE primary_id=?1",
            [primary],|row|Ok((row.get(0)?,row.get(1)?)),
        ))?;
        C::check(enabled != 0, "capture disabled")?;
        C::check(
            activation_required == 0,
            "capture requires generation-fenced activation boundary",
        )?;
        self.persist_capture_batch(&tx, primary, expected_cursor, batch, false)?;
        let status = self.status_tx(&tx, primary)?;
        sql(tx.commit())?;
        Ok(status)
    }
    pub fn capture_epoch(
        &self,
        primary: &str,
        expected_capture_generation: u64,
        expected_cursor: Option<&C::Cursor>,
        batch: &C::CaptureBatch,
        activation: bool,
    ) -> Result<C::Status> {
        self.capture_boundary(
            primary,
            expected_capture_generation,
            expected_cursor,
            batch,
            activation,
            None,
        )
    }
    pub(crate) fn capture_boundary(
        &self,
        primary: &str,
        expected_capture_generation: u64,
        expected_cursor: Option<&C::Cursor>,
        batch: &C::CaptureBatch,
        activation: bool,
        turn_boundary: Option<(bool, Option<&str>)>,
    ) -> Result<C::Status> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        batch.validate(primary)?;
        C::check(
            Path::new(&batch.cursor.source_path).is_absolute()
                && !batch.cursor.source_identity.is_empty(),
            "invalid capture cursor identity",
        )?;
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        let (enabled,capture_generation,activation_required,initial_boundary,blocked_raw,old_gap_raw,current_cursor_raw):(i64,i64,i64,bool,Option<String>,Option<String>,Option<String>)=sql(tx.query_row(
            "SELECT (SELECT enabled FROM settings WHERE singleton=1),capture_generation,activation_required,cursor_json IS NULL AND startup_pending=0,capture_blocked_cursor_json,capture_gap_json,cursor_json FROM sessions WHERE primary_id=?1",
            [primary],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?)),
        ))?;
        C::check(enabled != 0, "capture disabled")?;
        C::check(
            capture_generation as u64 == expected_capture_generation,
            "capture epoch conflict",
        )?;
        if activation && activation_required == 0 && !initial_boundary && batch.events.is_empty() {
            let current: Option<C::Cursor> = current_cursor_raw
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?;
            let covered = current.as_ref().is_some_and(|cursor| {
                cursor.source_path == batch.cursor.source_path
                    && cursor.source_identity == batch.cursor.source_identity
                    && cursor.offset >= batch.cursor.offset
            });
            if covered {
                let status = self.status_tx(&tx, primary)?;
                sql(tx.commit())?;
                return Ok(status);
            }
        }
        if activation_required != 0 || initial_boundary {
            C::check(activation, "activation boundary required")?;
            C::check(
                batch.events.is_empty(),
                "activation boundary cannot capture transcript events",
            )?;
        } else {
            C::check(!activation, "unexpected activation boundary")?;
        }
        self.persist_capture_batch(&tx, primary, expected_cursor, batch, activation)?;
        if activation {
            // A hook may not have run between a new row and disable. Preserve
            // that possible exclusion even when no capture failure was recorded.
            let checkpoint = blocked_raw.or_else(|| {
                if activation_required != 0 {
                    current_cursor_raw
                } else {
                    None
                }
            });
            if let Some(raw) = checkpoint {
                let previous: V = serde_json::from_str(&raw)?;
                let previous_identity = previous.get("source_identity").and_then(V::as_str);
                let previous_path = previous.get("source_path").and_then(V::as_str);
                let same_source = previous_identity == Some(batch.cursor.source_identity.as_str())
                    && previous_path == Some(batch.cursor.source_path.as_str());
                let advanced = previous
                    .get("offset")
                    .and_then(V::as_u64)
                    .is_none_or(|offset| batch.cursor.offset > offset);
                if !same_source || advanced {
                    let gap = json!({
                        "previous_source_identity":previous_identity,
                        "last_good_offset":previous.get("offset").and_then(V::as_u64),
                        "activation_source_identity":batch.cursor.source_identity,
                        "activation_offset":batch.cursor.offset,
                        "source_comparison_known":previous_identity.is_some() && previous_path.is_some(),
                        "same_source":same_source,
                        "same_source_interval_may_include_disabled":same_source,
                        "old_source_end":if same_source {Some(batch.cursor.offset)} else {None}
                    });
                    let mut gaps = match old_gap_raw {
                        Some(raw) => {
                            let prior: V = serde_json::from_str(&raw)?;
                            prior
                                .get("gaps")
                                .and_then(V::as_array)
                                .cloned()
                                .unwrap_or_else(|| vec![prior])
                        }
                        None => Vec::new(),
                    };
                    gaps.push(gap);
                    let durable = json!({"gaps":gaps});
                    sql(tx.execute(
                    "UPDATE sessions SET capture_blocked_cursor_json=NULL,capture_gap_json=?1 WHERE primary_id=?2",
                    params![serde_json::to_string(&durable)?,primary],
                ))?;
                }
            }
        }
        let status = self.status_tx(&tx, primary)?;
        if let Some((closed, turn)) = turn_boundary {
            Self::mark_turn(&tx, &status, closed, turn)?;
        }
        sql(tx.commit())?;
        Ok(status)
    }
    pub fn register(&self, primary: &str, registration: C::Registration) -> Result<C::Status> {
        self.register_with_authority(primary, registration, None, None, false, None)
    }

    pub(crate) fn register_with_authority(
        &self,
        primary: &str,
        registration: C::Registration,
        authority: Option<&str>,
        first: Option<&FirstCapture>,
        named_worker: bool,
        launch: Option<(&str, bool)>,
    ) -> Result<C::Status> {
        if let Some(reference) = authority {
            C::check(
                !reference.trim().is_empty() && reference.len() <= 2048,
                "invalid authority reference",
            )?;
        }
        C::check(C::valid_id(primary), "invalid primary id")?;
        let Some(_lock) = self.writer_with_retry()? else {
            return Err(Error("observer_writer_busy".into()));
        };
        C::check(
            registration.parent_id == primary && C::valid_id(&registration.observer_id),
            "registration identity mismatch",
        )?;
        C::check(
            registration.model == "gpt-6-luna"
                && !registration.provider.trim().is_empty()
                && registration.provider.len() <= 64
                && !registration.effort.trim().is_empty()
                && registration.effort.len() <= 32,
            "registration model attestation mismatch",
        )?;
        C::check(
            C::valid_hash(&registration.attestation_sha256),
            "registration attestation is incomplete",
        )?;
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        let prior = self.status_tx(&tx, primary)?;
        C::check(prior.enabled, "observer is disabled")?;
        let default_mode: bool = sql(tx.query_row(
            "SELECT authority_ref IS NULL FROM settings WHERE singleton=1",
            [],
            |r| r.get(0),
        ))?;
        C::check(
            !default_mode || named_worker,
            "default delegation requires the verified native observer task",
        )?;
        if !prior.bootstrap_required {
            C::check(
                prior.registration.as_ref() == Some(&registration),
                "another observer is registered",
            )?;
            // Renew a retried registration without discarding the live claim.
            sql(tx.execute(
                "UPDATE sessions SET registration_until=?1 WHERE primary_id=?2",
                params![now() + C::REGISTRATION_SECONDS, primary],
            ))?;
            sql(tx.commit())?;
            return Ok(prior);
        }
        if let Some((handle, _)) = launch {
            let expected = self.pending_launch(&tx, primary, None)?;
            C::check(expected.as_ref().is_some_and(|(name, _)| name == handle),
                "standby launch is stale")?;
        }
        if prior.authority_ref.is_none() {
            let reference = authority.ok_or_else(|| {
                Error(
                    "default registration requires session maintenance authority (--authority-ref)"
                        .into(),
                )
            })?;
            let first =
                first.ok_or_else(|| Error("missing default observer bootstrap capture".into()))?;
            let (epoch, offered): (u64, bool) = sql(tx.query_row(
                "SELECT capture_generation, EXISTS(SELECT 1 FROM notices
                    WHERE primary_id=?1 AND generation=0 AND fingerprint=?2)
                 FROM sessions WHERE primary_id=?1",
                params![primary, C::bootstrap_notice_fingerprint()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ))?;
            C::check(
                offered && epoch == first.epoch && prior.cursor.as_ref() == Some(&first.previous),
                "default observer bootstrap boundary changed",
            )?;
            sql(tx.execute(
                "UPDATE sessions SET session_authority_ref=?1 WHERE primary_id=?2",
                params![reference, primary],
            ))?;
            self.persist_capture_batch(&tx, primary, Some(&first.previous), &first.batch, false)?;
            Self::set_capture_blocker(&tx, primary, first.limited.then_some(CAPACITY_BLOCKER))?;
        } else {
            C::check(
                first.is_none(),
                "observer activation changed before registration",
            )?;
        }
        let new_generation = prior.generation + 1;
        let reg = serde_json::to_string(&registration)?;
        sql(tx.execute("UPDATE sessions SET generation=?1,registration_json=?2,registration_until=?3,claim_observer=NULL,claim_generation=NULL,claim_token=NULL,claim_until=NULL,claim_events_json=NULL,blocker=CASE WHEN blocker='observer_attestation_failed' THEN NULL ELSE blocker END WHERE primary_id=?4",params![new_generation as i64,reg,now()+C::REGISTRATION_SECONDS,primary]))?;
        if let Some((handle, acknowledged)) = launch {
            C::check(
                named_worker && self.launch_reserved(&tx, primary, prior.generation, handle)?,
                "standby launch was not reserved",
            )?;
            if !acknowledged {
                sql(tx.execute("INSERT INTO notices(primary_id,generation,fingerprint,offered_at) VALUES(?1,?2,'command-registration',?3)",
                    params![primary,new_generation,now()]))?;
            }
            let marker = Self::standby_marker(&registration);
            sql(tx.execute("INSERT INTO notices(primary_id,generation,fingerprint,offered_at) VALUES(?1,?2,?3,?4)",
                params![primary, new_generation,marker,now()]))?;
            sql(tx.execute("INSERT INTO notices(primary_id,generation,fingerprint,offered_at) VALUES(?1,?2,?3,?4)",
                params![primary,new_generation,format!("standby-launch:{handle}"), now()]))?;
        }
        let st = self.status_tx(&tx, primary)?;
        sql(tx.commit())?;
        Ok(st)
    }
    // Idle waits are reads. Refresh the registration at most once per minute;
    // actual claims still acquire the shared writer lock and revalidate everything.
    fn idle_claim(&self, primary: &str, observer: &str) -> Result<bool> {
        let mut c = self.connect()?;
        let tx = sql(c.transaction())?;
        let enabled: i64 = sql(tx.query_row(
            "SELECT enabled FROM settings WHERE singleton=1",
            [],
            |r| r.get(0),
        ))?;
        if enabled == 0 {
            return Ok(false);
        }
        let row: Option<(Option<String>, Option<f64>, bool)> = sql(tx.query_row(
            "SELECT registration_json,registration_until,EXISTS(SELECT 1 FROM events WHERE primary_id=?1 AND state IN ('pending','reconciliation_required')) FROM sessions WHERE primary_id=?1",
            [primary], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).optional())?;
        let Some((raw, until, pending)) = row else {
            return Ok(false);
        };
        let reg: Option<C::Registration> = raw.map(|s| serde_json::from_str(&s)).transpose()?;
        let current = now();
        let idle = reg
            .as_ref()
            .is_some_and(|r| r.observer_id == observer && r.parent_id == primary)
            && !pending
            && until.is_some_and(|u| u > current + C::REGISTRATION_SECONDS - 60.0);
        sql(tx.commit())?;
        Ok(idle)
    }
    pub fn claim(
        &self,
        primary: &str,
        observer: &str,
        wait_seconds: f64,
    ) -> Result<Option<C::Claim>> {
        self.claim_batch(primary, observer, wait_seconds, false)
    }

    pub(crate) fn claim_batch(
        &self,
        primary: &str,
        observer: &str,
        wait_seconds: f64,
        drain: bool,
    ) -> Result<Option<C::Claim>> {
        C::check(
            wait_seconds.is_finite() && (0.0..=C::MAX_WAIT_SECONDS).contains(&wait_seconds),
            "invalid observer wait",
        )?;
        C::check(
            C::valid_id(primary) && C::valid_id(observer),
            "invalid observer identity",
        )?;
        let deadline = std::time::Instant::now() + Duration::from_secs_f64(wait_seconds);
        let mut collected_neighbors = false;
        loop {
            if self.idle_claim(primary, observer)? {
                if drain
                    && matches!(
                        self.after_batch(primary, observer)?,
                        "standby" | "attention"
                    )
                {
                    return Ok(None);
                }
                if !wait_tick(deadline) {
                    return Ok(None);
                }
                continue;
            }
            let writer = match self.try_writer()? {
                Some(lock) => lock,
                None => {
                    if !wait_tick(deadline) {
                        return Ok(None);
                    }
                    continue;
                }
            };
            let mut c = self.connect()?;
            let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
            self.session(&tx, primary)?;
            let (enabled,generation,reg_raw,reg_until,claim_observer,claim_generation,claim_token,claim_until,claim_events):(i64,i64,Option<String>,Option<f64>,Option<String>,Option<i64>,Option<String>,Option<f64>,Option<String>)=sql(tx.query_row(
                "SELECT (SELECT enabled FROM settings WHERE singleton=1),generation,registration_json,registration_until,claim_observer,claim_generation,claim_token,claim_until,claim_events_json FROM sessions WHERE primary_id=?1",
                [primary],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get(8)?)),
            ))?;
            C::check(enabled != 0, "observer is disabled")?;
            let reg: Option<C::Registration> =
                reg_raw.map(|s| serde_json::from_str(&s)).transpose()?;
            C::check(
                reg.as_ref()
                    .is_some_and(|r| r.observer_id == observer && r.parent_id == primary)
                    && reg_until.is_some_and(|u| u > now()),
                "observer registration expired or mismatched",
            )?;

            if claim_until.is_some_and(|u| u > now()) {
                if claim_observer.as_deref() == Some(observer)
                    && claim_generation == Some(generation)
                {
                    let token = claim_token
                        .ok_or_else(|| Error("active observer claim has no token".into()))?;
                    let issued: Vec<String> =
                        serde_json::from_str(&claim_events.ok_or_else(|| {
                            Error("active observer claim has no event set".into())
                        })?)?;
                    let events = self.eligible_claim_events(&tx, primary, &issued)?;
                    if !events.is_empty() {
                        let lease = now() + C::CLAIM_SECONDS;
                        sql(tx.execute(
                            "UPDATE sessions SET claim_until=?1,registration_until=?2 WHERE primary_id=?3",
                            params![lease,now()+C::REGISTRATION_SECONDS,primary],
                        ))?;
                        let claim = C::Claim {
                            primary_id: primary.into(),
                            observer_id: observer.into(),
                            generation: generation as u64,
                            token,
                            lease_until: lease,
                            events,
                        };
                        sql(tx.commit())?;
                        drop(writer);
                        return Ok(Some(claim));
                    }
                }
                sql(tx.commit())?;
                drop(writer);
                if !wait_tick(deadline) {
                    return Ok(None);
                }
                continue;
            }

            let recovery = self.recovery_group(&tx, primary)?;
            let recovering = recovery.is_some();
            let events = match recovery {
                Some(events) => events,
                None => self.pending_batch(&tx, primary)?,
            };
            if events.is_empty() {
                sql(tx.execute(
                    "UPDATE sessions SET registration_until=?1 WHERE primary_id=?2",
                    params![now() + C::REGISTRATION_SECONDS, primary],
                ))?;
                sql(tx.commit())?;
                drop(writer);
                if !wait_tick(deadline) {
                    return Ok(None);
                }
                continue;
            }
            // Several synchronous hooks can arrive in one burst. Keep captures
            // durable immediately; only the reader waits, with the writer unlocked.
            let window = deadline
                .saturating_duration_since(std::time::Instant::now())
                .min(Duration::from_millis(750));
            if !collected_neighbors
                && !recovering
                && !window.is_zero()
                && events.len() < C::MAX_BATCH_EVENTS
                && events.iter().map(|e| e.text.len()).sum::<usize>() < C::MAX_BATCH_BYTES
            {
                sql(tx.commit())?;
                drop(writer);
                collected_neighbors = true;
                thread::sleep(window);
                continue;
            }
            let token = uuid::Uuid::new_v4().to_string().replace('-', "");
            let lease = now() + C::CLAIM_SECONDS;
            let event_ids = serde_json::to_string(
                &events
                    .iter()
                    .map(|event| event.id.as_str())
                    .collect::<Vec<_>>(),
            )?;
            sql(tx.execute(
                "UPDATE sessions SET claim_observer=?1,claim_generation=?2,claim_token=?3,claim_until=?4,claim_events_json=?5,registration_until=?6 WHERE primary_id=?7",
                params![observer,generation,token,lease,event_ids,now()+C::REGISTRATION_SECONDS,primary],
            ))?;
            // When a worker takes responsibility, remove the scheduling hint
            // under the same lease transaction. A crashed claim stays pending.
            for event in events.iter().filter(|e| e.kind == "progress") {
                sql(tx.execute(
                    "UPDATE events SET outcome_json=NULL
                     WHERE primary_id=?1 AND event_id=?2 AND state='pending' AND outcome_json=?3",
                    params![primary, event.id, DEFERRED_PROGRESS],
                ))?;
            }
            let claim = C::Claim {
                primary_id: primary.into(),
                observer_id: observer.into(),
                generation: generation as u64,
                token,
                lease_until: lease,
                events,
            };
            sql(tx.commit())?;
            drop(writer);
            return Ok(Some(claim));
        }
    }
    fn eligible_claim_events(
        &self,
        tx: &Transaction<'_>,
        primary: &str,
        issued: &[String],
    ) -> Result<Vec<C::Event>> {
        let mut events = Vec::new();
        let mut bytes = 0usize;
        for id in issued {
            let stored: Option<(String, String)> = sql(tx
                .query_row(
                    "SELECT event_json,state FROM events WHERE primary_id=?1 AND event_id=?2",
                    params![primary, id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional())?;
            let Some((raw, state)) = stored else {
                return Err(Error("issued claim event is missing".into()));
            };
            if !matches!(state.as_str(), "pending" | "reconciliation_required") {
                continue;
            }
            let event: C::Event = serde_json::from_str(&raw)?;
            bytes += event.text.len();
            C::check(
                bytes <= C::MAX_BATCH_BYTES,
                "remaining claim exceeds byte limit",
            )?;
            events.push(event);
        }
        Ok(events)
    }
    fn pending_batch(&self, tx: &Transaction<'_>, primary: &str) -> Result<Vec<C::Event>> {
        // Give current evidence first use of the bounded batch. Deliver the
        // selected events in their original order, including deferred context.
        let mut stmt = sql(tx.prepare(
            "SELECT rowid,event_json FROM events WHERE primary_id=?1
             AND state IN ('pending','reconciliation_required')
             ORDER BY (outcome_json IS ?2), rowid LIMIT ?3",
        ))?;
        let raws = sql(stmt.query_map(
            params![primary, DEFERRED_PROGRESS, C::MAX_BATCH_EVENTS],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        ))?;
        let mut events = Vec::new();
        let mut bytes = 0usize;
        for raw in raws {
            let (row_id, raw) = sql(raw)?;
            let event: C::Event = serde_json::from_str(&raw)?;
            if events.len() >= C::MAX_BATCH_EVENTS || bytes + event.text.len() > C::MAX_BATCH_BYTES
            {
                break;
            }
            bytes += event.text.len();
            events.push((row_id, event));
        }
        events.sort_unstable_by_key(|(row_id, _)| *row_id);
        Ok(events.into_iter().map(|(_, event)| event).collect())
    }
    // Unknown or in-flight submissions are claimed only as their original immutable
    // event group. Runtime can then find the prepared attempt and reconcile it before
    // asking the model to interpret any new delta.
    fn recovery_group(&self, tx: &Transaction<'_>, primary: &str) -> Result<Option<Vec<C::Event>>> {
        let first:Option<String>=sql(tx.query_row("SELECT event_id FROM events WHERE primary_id=?1 AND state IN ('pending','reconciliation_required') ORDER BY (outcome_json IS ?2),rowid LIMIT 1",params![primary,DEFERRED_PROGRESS],|r|r.get(0)).optional())?;
        let Some(first) = first else { return Ok(None) };
        let mut stmt=sql(tx.prepare("SELECT prepared_json FROM submissions WHERE primary_id=?1 AND state IN ('in_flight','reconciliation_required') ORDER BY created_at"))?;
        let raws = sql(stmt.query_map([primary], |r| r.get::<_, String>(0)))?;
        let mut selected: Option<Vec<String>> = None;
        for raw in raws {
            let value: V =
                serde_json::from_str(&raw.map_err(|e| Error(format!("observer_sqlite: {e}")))?)?;
            let ids: Vec<String> =
                serde_json::from_value(value.get("event_ids").cloned().unwrap_or(V::Null))?;
            if ids.iter().any(|id| id == &first) {
                selected = Some(ids);
                break;
            }
        }
        drop(stmt);
        let Some(ids) = selected else { return Ok(None) };
        C::check(
            !ids.is_empty() && ids.len() <= C::MAX_BATCH_EVENTS,
            "invalid prepared recovery group",
        )?;
        let mut events = Vec::new();
        let mut bytes = 0usize;
        for id in ids {
            let raw:Option<String>=sql(tx.query_row("SELECT event_json FROM events WHERE primary_id=?1 AND event_id=?2 AND state IN ('pending','reconciliation_required')",params![primary,id],|r|r.get(0)).optional())?;
            let Some(raw) = raw else { return Ok(None) };
            let event: C::Event = serde_json::from_str(&raw)?;
            bytes += event.text.len();
            C::check(
                bytes <= C::MAX_BATCH_BYTES,
                "prepared recovery group exceeds claim limit",
            )?;
            events.push(event);
        }
        Ok(Some(events))
    }
    fn verify_claim(
        &self,
        tx: &Transaction<'_>,
        claim: &C::Claim,
        permit_expired: bool,
    ) -> Result<()> {
        let row:(i64,i64,Option<String>,Option<String>,Option<f64>,Option<f64>,Option<String>)=sql(tx.query_row("SELECT (SELECT enabled FROM settings WHERE singleton=1),generation,claim_observer,claim_token,claim_until,registration_until,claim_events_json FROM sessions WHERE primary_id=?1",[&claim.primary_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))))?;
        C::check(
            row.0 != 0
                && row.1 as u64 == claim.generation
                && row.2.as_deref() == Some(&claim.observer_id)
                && row.3.as_deref() == Some(&claim.token),
            "stale observer claim",
        )?;
        C::check(
            permit_expired || row.4.is_some_and(|u| u > now()),
            "observer claim expired",
        )?;
        C::check(
            row.5.is_some_and(|u| u > now()),
            "observer registration expired",
        )?;
        let issued_ids: Option<Vec<String>> =
            row.6.map(|raw| serde_json::from_str(&raw)).transpose()?;
        let issued_ids = issued_ids.ok_or_else(|| Error("claim lease event set missing".into()))?;
        let supplied_ids: Vec<String> = claim.events.iter().map(|event| event.id.clone()).collect();
        let mut issued_index = 0;
        let ordered_subset = supplied_ids.iter().all(|id| {
            let Some(offset) = issued_ids[issued_index..]
                .iter()
                .position(|issued| issued == id)
            else {
                return false;
            };
            issued_index += offset + 1;
            true
        });
        C::check(ordered_subset, "claim event set differs from issued lease")?;
        C::check(
            !claim.events.is_empty() && claim.events.len() <= C::MAX_BATCH_EVENTS,
            "invalid observer claim event set",
        )?;
        let mut ids = std::collections::BTreeSet::new();
        let mut bytes = 0usize;
        for claimed in &claim.events {
            claimed.validate(&claim.primary_id)?;
            C::check(ids.insert(claimed.id.as_str()), "duplicate event in claim")?;
            let stored: Option<(String, String)> = sql(tx
                .query_row(
                    "SELECT event_json,state FROM events WHERE primary_id=?1 AND event_id=?2",
                    params![claim.primary_id, claimed.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional())?;
            let Some((raw, _state)) = stored else {
                return Err(Error("claim event is not persisted".into()));
            };
            let persisted: C::Event = serde_json::from_str(&raw)?;
            C::check(
                &persisted == claimed,
                "claim event differs from persisted capture",
            )?;
            bytes += claimed.text.len();
        }
        C::check(
            bytes <= C::MAX_BATCH_BYTES,
            "claim event bytes exceed limit",
        )?;
        Ok(())
    }
    fn pending_targets(&self, tx: &Transaction<'_>, primary: &str, ids: &[String]) -> Result<()> {
        for id in ids {
            let pending: bool = sql(tx.query_row("SELECT EXISTS(SELECT 1 FROM events WHERE primary_id=?1 AND event_id=?2 AND state IN ('pending','reconciliation_required'))", params![primary, id], |row| row.get(0)))?;
            C::check(pending, "observer event already has a terminal outcome")?;
        }
        Ok(())
    }
    fn check_unresolved_overlap(
        &self,
        tx: &Transaction<'_>,
        primary: &str,
        event_ids: &[String],
        group_key: &str,
        attempt: u32,
    ) -> Result<()> {
        let mut stmt = sql(tx.prepare(
            "SELECT group_key,attempt,prepared_json FROM submissions WHERE primary_id=?1 AND state IN ('in_flight','reconciliation_required')",
        ))?;
        let rows = sql(stmt.query_map([primary], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, String>(2)?,
            ))
        }))?;
        for row in rows {
            let (saved_group, saved_attempt, raw) =
                row.map_err(|e| Error(format!("observer_sqlite: {e}")))?;
            let prepared: V = serde_json::from_str(&raw)?;
            let saved_ids: Vec<String> =
                serde_json::from_value(prepared.get("event_ids").cloned().unwrap_or(V::Null))?;
            let overlaps = saved_ids.iter().any(|saved| event_ids.contains(saved));
            if overlaps {
                C::check(
                    saved_group == group_key
                        && saved_attempt == attempt
                        && saved_ids.as_slice() == event_ids,
                    "submission overlaps unresolved writer outcome",
                )?;
            }
        }
        Ok(())
    }
    fn check_known_non_applied_retry_lineage(
        &self,
        tx: &Transaction<'_>,
        primary: &str,
        event_ids: &[String],
        group_key: &str,
        attempt: u32,
    ) -> Result<()> {
        let mut stmt=sql(tx.prepare(
            "SELECT group_key,attempt,prepared_json FROM submissions WHERE primary_id=?1 AND state='known_non_applied'",
        ))?;
        let rows = sql(stmt.query_map([primary], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, String>(2)?,
            ))
        }))?;
        let mut latest: std::collections::BTreeMap<String, (u32, Vec<String>)> =
            std::collections::BTreeMap::new();
        for row in rows {
            let (saved_group, saved_attempt, raw) =
                row.map_err(|e| Error(format!("observer_sqlite: {e}")))?;
            let prepared: V = serde_json::from_str(&raw)?;
            let ids: Vec<String> =
                serde_json::from_value(prepared.get("event_ids").cloned().unwrap_or(V::Null))?;
            if latest
                .get(&saved_group)
                .is_none_or(|(current, _)| saved_attempt > *current)
            {
                latest.insert(saved_group, (saved_attempt, ids));
            }
        }
        drop(stmt);
        for (saved_group, (saved_attempt, saved_ids)) in latest {
            if saved_ids.iter().any(|id| event_ids.contains(id)) {
                C::check(
                    saved_group == group_key
                        && saved_ids.as_slice() == event_ids
                        && saved_attempt.checked_add(1) == Some(attempt),
                    "known non-applied retry must use the exact latest group and next attempt",
                )?;
            }
        }
        Ok(())
    }
    fn reject_quiet_after_non_applied(
        &self,
        tx: &Transaction<'_>,
        primary: &str,
        event_ids: &[String],
    ) -> Result<()> {
        let mut stmt=sql(tx.prepare(
            "SELECT prepared_json FROM submissions WHERE primary_id=?1 AND state='known_non_applied'",
        ))?;
        let rows = sql(stmt.query_map([primary], |row| row.get::<_, String>(0)))?;
        for row in rows {
            let prepared: V =
                serde_json::from_str(&row.map_err(|e| Error(format!("observer_sqlite: {e}")))?)?;
            let saved_ids: Vec<String> =
                serde_json::from_value(prepared.get("event_ids").cloned().unwrap_or(V::Null))?;
            C::check(
                !saved_ids.iter().any(|id| event_ids.contains(id)),
                "known non-applied event cannot complete quiet",
            )?;
        }
        Ok(())
    }
    fn finish_claim_if_drained(&self, tx: &Transaction<'_>, claim: &C::Claim) -> Result<()> {
        for event in &claim.events {
            let pending: bool = sql(tx.query_row("SELECT EXISTS(SELECT 1 FROM events WHERE primary_id=?1 AND event_id=?2 AND state IN ('pending','reconciliation_required'))", params![claim.primary_id, event.id], |row| row.get(0)))?;
            if pending {
                return Ok(());
            }
        }
        sql(tx.execute("UPDATE sessions SET claim_observer=NULL,claim_generation=NULL,claim_token=NULL,claim_until=NULL,claim_events_json=NULL WHERE primary_id=?1", [&claim.primary_id]))?;
        Ok(())
    }
    /// Verify ownership before the runtime registers a private report input.
    /// This read check grants no write admission; submit repeats fencing under
    /// its writer lock before preparing or invoking the canonical writer.
    pub fn validate_claim_input(&self, claim: &C::Claim) -> Result<()> {
        let mut connection = self.connect()?;
        let tx = sql(connection.transaction())?;
        self.verify_claim(&tx, claim, false)?;
        sql(tx.commit())?;
        Ok(())
    }
    pub(super) fn pending_claim_event<'a>(
        &self,
        claim: &'a C::Claim,
        id: &str,
    ) -> Result<&'a C::Event> {
        let event = claim
            .events
            .iter()
            .find(|event| event.id == id)
            .ok_or_else(|| Error("event is not in this claim".into()))?;
        let mut connection = self.connect()?;
        let tx = sql(connection.transaction())?;
        self.verify_claim(&tx, claim, false)?;
        self.pending_targets(&tx, &claim.primary_id, std::slice::from_ref(&event.id))?;
        sql(tx.commit())?;
        Ok(event)
    }
    pub fn complete(&self, claim: &C::Claim, completion: &C::Completion) -> Result<C::Status> {
        let Some(_lock) = self.writer_with_retry()? else {
            return Err(Error("observer_writer_busy".into()));
        };
        C::check(!completion.event_ids.is_empty(), "empty completion")?;
        let claim_ids: std::collections::BTreeSet<_> =
            claim.events.iter().map(|e| e.id.as_str()).collect();
        let mut seen = std::collections::BTreeSet::new();
        for id in &completion.event_ids {
            C::check(
                claim_ids.contains(id.as_str()) && seen.insert(id),
                "completion event outside claim",
            )?;
        }
        if matches!(&completion.outcome, C::Outcome::Applied) {
            C::check(
                completion
                    .receipt
                    .as_ref()
                    .and_then(|v| v.get("state"))
                    .and_then(V::as_str)
                    == Some("applied"),
                "applied outcome requires applied receipt",
            )?;
        }
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.verify_claim(&tx, claim, false)?;
        self.pending_targets(&tx, &claim.primary_id, &completion.event_ids)?;
        if matches!(&completion.outcome, C::Outcome::Quiet) {
            self.reject_quiet_after_non_applied(&tx, &claim.primary_id, &completion.event_ids)?;
        }
        sql(tx.execute(
            "UPDATE sessions SET claim_until=?1,registration_until=?2 WHERE primary_id=?3",
            params![
                now() + C::CLAIM_SECONDS,
                now() + C::REGISTRATION_SECONDS,
                claim.primary_id
            ],
        ))?;
        let mut unresolved = sql(tx.prepare("SELECT prepared_json FROM submissions WHERE primary_id=?1 AND state IN ('in_flight','reconciliation_required')"))?;
        let rows = sql(unresolved.query_map([&claim.primary_id], |row| row.get::<_, String>(0)))?;
        for row in rows {
            let prepared: V = serde_json::from_str(&sql(row)?)?;
            let intersects = prepared["event_ids"].as_array().is_some_and(|ids| {
                ids.iter().any(|id| {
                    id.as_str()
                        .is_some_and(|id| completion.event_ids.iter().any(|target| target == id))
                })
            });
            C::check(
                !intersects,
                "unknown submission outcome requires exact reconciliation",
            )?;
        }
        drop(unresolved);
        let state = outcome_state(&completion.outcome);
        let value = serde_json::to_string(completion)?;
        for id in &completion.event_ids {
            sql(tx.execute("UPDATE events SET state=?1,outcome_json=?2 WHERE primary_id=?3 AND event_id=?4 AND state IN ('pending','reconciliation_required')",params![state,value,claim.primary_id,id]))?;
        }
        self.finish_claim_if_drained(&tx, claim)?;
        let st = self.status_tx(&tx, &claim.primary_id)?;
        sql(tx.commit())?;
        Ok(st)
    }
    pub fn submit<F>(
        &self,
        claim: &C::Claim,
        event_ids: &[String],
        attempt: u32,
        report: &V,
        apply_callback: F,
    ) -> Result<C::Completion>
    where
        F: FnOnce(&V) -> Result<V>,
    {
        C::check(
            !event_ids.is_empty() && attempt < C::MAX_ATTEMPTS,
            "invalid observer submit group",
        )?;
        let Some(_lock) = self.writer_with_retry()? else {
            return Err(Error("observer_writer_busy".into()));
        };
        let by_id: std::collections::BTreeMap<_, _> =
            claim.events.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut seen = std::collections::BTreeSet::new();
        let mut prior_position = None;
        for id in event_ids {
            C::check(seen.insert(id.as_str()), "duplicate event in submit group")?;
            let position = claim
                .events
                .iter()
                .position(|e| e.id == *id)
                .ok_or_else(|| Error("submit event outside claim".into()))?;
            C::check(
                prior_position.is_none_or(|p| position > p),
                "submit events are not in claim order",
            )?;
            prior_position = Some(position);
        }
        C::check(
            event_ids.iter().all(|id| by_id.contains_key(id.as_str())),
            "submit event outside claim",
        )?;
        C::check(
            report.is_object() && report.get("report").is_some_and(V::is_object),
            "observer report envelope required",
        )?;
        let selections = report
            .get("selections")
            .and_then(V::as_array)
            .ok_or_else(|| Error("observer_submit_selections_required".into()))?;
        C::check(
            !selections.is_empty(),
            "observer_submit_selections_required",
        )?;
        for selection in selections {
            let id = selection
                .get("event_id")
                .and_then(V::as_str)
                .ok_or_else(|| Error("observer_selection_event_missing".into()))?;
            let quote = selection
                .get("quote")
                .and_then(V::as_str)
                .ok_or_else(|| Error("observer_selection_quote_missing".into()))?;
            C::check(
                event_ids.iter().any(|x| x == id)
                    && !quote.is_empty()
                    && by_id[id].text.contains(quote),
                "observer selection is not an exact captured quote",
            )?;
        }
        let event_val: Vec<V> = event_ids.iter().map(|id| json!(id)).collect();
        let group_raw = serde_json::to_vec(&event_val)?;
        let group = crate::identity::sha256(&group_raw);
        let writer_id = C::writer_event_id(&claim.primary_id, event_ids, attempt)?;
        let envelope = json!({"writer_event_id":writer_id,"event_ids":event_ids,"attempt":attempt,"report":report.get("report").cloned().unwrap_or(V::Null),"selections":selections});
        let prepared = serde_json::to_string(&envelope)?;
        {
            let mut c = self.connect()?;
            let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
            self.verify_claim(&tx, claim, false)?;
            self.pending_targets(&tx, &claim.primary_id, event_ids)?;
            self.check_unresolved_overlap(&tx, &claim.primary_id, event_ids, &group, attempt)?;
            self.check_known_non_applied_retry_lineage(
                &tx,
                &claim.primary_id,
                event_ids,
                &group,
                attempt,
            )?;
            let existing:Option<(String,String,Option<String>)>=sql(tx.query_row("SELECT prepared_json,state,receipt_json FROM submissions WHERE primary_id=?1 AND group_key=?2 AND attempt=?3",params![claim.primary_id,group,attempt],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional())?;
            if let Some((old, state, _receipt)) = existing {
                C::check(old == prepared, "observer prepared envelope is immutable")?;
                C::check(
                    state == "in_flight" || state == "reconciliation_required",
                    "observer attempt already has a known outcome",
                )?;
            } else {
                if attempt > 0 {
                    let prev:Option<(String,Option<String>)>=sql(tx.query_row("SELECT state,receipt_json FROM submissions WHERE primary_id=?1 AND group_key=?2 AND attempt=?3",params![claim.primary_id,group,attempt-1],|r|Ok((r.get(0)?,r.get(1)?))).optional())?;
                    C::check(
                        prev.is_some_and(|(s, r)| s == "known_non_applied" && r.is_some()),
                        "next attempt requires a durable known non-applied receipt",
                    )?;
                }
                sql(tx.execute("INSERT INTO submissions(primary_id,group_key,attempt,writer_id,prepared_json,state,created_at) VALUES(?1,?2,?3,?4,?5,'in_flight',?6)",params![claim.primary_id,group,attempt,writer_id,prepared,now()]))?;
            }
            sql(tx.execute(
                "UPDATE sessions SET claim_until=?1,registration_until=?2 WHERE primary_id=?3",
                params![
                    now() + C::CLAIM_SECONDS,
                    now() + C::REGISTRATION_SECONDS,
                    claim.primary_id
                ],
            ))?;
            sql(tx.commit())?;
        }
        let callback_report = envelope.get("report").cloned().unwrap_or(V::Null);
        let applied = apply_callback(&callback_report);
        let (outcome, receipt, reason, state) = match applied {
            Ok(receipt) if receipt.get("state").and_then(V::as_str) == Some("applied") => {
                (C::Outcome::Applied, Some(receipt), None, "applied")
            }
            Ok(receipt) if receipt.get("state").and_then(V::as_str) == Some("project_captured") => (
                C::Outcome::NeedsPrimary,
                Some(receipt),
                Some(
                    "writer durably captured a project contribution pending primary application"
                        .into(),
                ),
                "project_captured",
            ),
            Ok(receipt)
                if matches!(
                    receipt.get("state").and_then(V::as_str),
                    Some("needs_primary" | "private_draft" | "refused" | "superseded" | "error")
                ) =>
            {
                (
                    C::Outcome::NeedsPrimary,
                    Some(receipt),
                    Some("writer returned a known non-applied terminal state".into()),
                    "known_non_applied",
                )
            }
            Ok(receipt) => (
                C::Outcome::ReconciliationRequired,
                Some(receipt),
                Some("writer returned an unrecognized outcome".into()),
                "reconciliation_required",
            ),
            Err(e) => (
                C::Outcome::ReconciliationRequired,
                None,
                Some(e.0),
                "reconciliation_required",
            ),
        };
        let completion = C::Completion {
            event_ids: event_ids.to_vec(),
            outcome,
            receipt: receipt.clone(),
            reason: reason.clone(),
        };
        let outcome_json = serde_json::to_string(&completion)?;
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        sql(tx.execute("UPDATE submissions SET state=?1,receipt_json=?2,reason=?3 WHERE primary_id=?4 AND group_key=?5 AND attempt=?6 AND state IN ('in_flight','reconciliation_required')",params![state,receipt.map(|x|serde_json::to_string(&x)).transpose()?,reason,claim.primary_id,group,attempt]))?;
        let event_state = if state == "project_captured" {
            "project_captured"
        } else {
            outcome_state(&completion.outcome)
        };
        for id in event_ids {
            sql(tx.execute(
                "UPDATE events SET state=?1,outcome_json=?2 WHERE primary_id=?3 AND event_id=?4",
                params![event_state, outcome_json, claim.primary_id, id],
            ))?;
        }
        self.finish_claim_if_drained(&tx, claim)?;
        sql(tx.commit())?;
        Ok(completion)
    }
    pub fn prepared(&self, primary: &str, event_ids: &[String], attempt: u32) -> Result<Option<V>> {
        C::check(
            !event_ids.is_empty() && attempt < C::MAX_ATTEMPTS,
            "invalid prepared identity",
        )?;
        let group = crate::identity::sha256(&serde_json::to_vec(
            &event_ids.iter().map(|x| json!(x)).collect::<Vec<_>>(),
        )?);
        let c = self.connect()?;
        let raw:Option<String>=sql(c.query_row("SELECT prepared_json FROM submissions WHERE primary_id=?1 AND group_key=?2 AND attempt=?3",params![primary,group,attempt],|r|r.get(0)).optional())?;
        raw.map(|x| serde_json::from_str(&x).map_err(Into::into))
            .transpose()
    }
    /// Explicitly requeue a terminal known non-applied group for its next bounded attempt.
    /// The primary/runtime must call this only when a correction is actionable; ordinary
    /// claims never recycle `needs_primary` events and therefore cannot loop attempt zero.
    pub fn retry_known_non_applied(
        &self,
        primary: &str,
        event_ids: &[String],
        prior_attempt: u32,
    ) -> Result<C::Status> {
        C::check(C::valid_id(primary), "invalid primary id")?;
        C::check(
            !event_ids.is_empty()
                && prior_attempt < C::MAX_ATTEMPTS - 1
                && event_ids
                    .iter()
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    == event_ids.len(),
            "invalid known non-applied retry identity",
        )?;
        let Some(_lock) = self.writer_with_retry()? else {
            return Err(Error("observer_writer_busy".into()));
        };
        let group = crate::identity::sha256(&serde_json::to_vec(
            &event_ids.iter().map(|id| json!(id)).collect::<Vec<_>>(),
        )?);
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        let enabled: i64 = sql(tx.query_row(
            "SELECT enabled FROM settings WHERE singleton=1",
            [],
            |row| row.get(0),
        ))?;
        C::check(enabled != 0, "observer is disabled")?;
        let prior: Option<(String, Option<String>, String)> = sql(tx
            .query_row(
                "SELECT state,receipt_json,prepared_json FROM submissions WHERE primary_id=?1 AND group_key=?2 AND attempt=?3",
                params![primary,group,prior_attempt],
                |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
            )
            .optional())?;
        let Some((state, receipt, prepared)) = prior else {
            return Err(Error("known non-applied attempt not found".into()));
        };
        C::check(
            state == "known_non_applied" && receipt.is_some(),
            "retry requires a durable known non-applied receipt",
        )?;
        let latest_attempt: Option<u32> = sql(tx.query_row(
            "SELECT MAX(attempt) FROM submissions WHERE primary_id=?1 AND group_key=?2",
            params![primary, group],
            |row| row.get(0),
        ))?;
        C::check(
            latest_attempt == Some(prior_attempt),
            "retry must target the latest known non-applied attempt",
        )?;
        let envelope: V = serde_json::from_str(&prepared)?;
        let saved_ids: Vec<String> =
            serde_json::from_value(envelope.get("event_ids").cloned().unwrap_or(V::Null))?;
        C::check(
            saved_ids.as_slice() == event_ids,
            "retry event group differs from prepared attempt",
        )?;
        for id in event_ids {
            let state: Option<String> = sql(tx
                .query_row(
                    "SELECT state FROM events WHERE primary_id=?1 AND event_id=?2",
                    params![primary, id],
                    |row| row.get(0),
                )
                .optional())?;
            C::check(
                state.as_deref() == Some("needs_primary"),
                "retry events are not in needs_primary state",
            )?;
        }
        sql(tx.execute(
            "UPDATE events SET state='pending',outcome_json=NULL WHERE primary_id=?1 AND event_id=?2",
            params![primary,event_ids[0]],
        ))?;
        for id in event_ids.iter().skip(1) {
            sql(tx.execute(
                "UPDATE events SET state='pending',outcome_json=NULL WHERE primary_id=?1 AND event_id=?2",
                params![primary,id],
            ))?;
        }
        sql(tx.execute(
            "UPDATE sessions SET blocker=CASE WHEN blocker IN ('observer_needs_primary','observer_reconciliation_required') THEN NULL ELSE blocker END,claim_observer=NULL,claim_generation=NULL,claim_token=NULL,claim_until=NULL,claim_events_json=NULL WHERE primary_id=?1",
            [primary],
        ))?;
        let status = self.status_tx(&tx, primary)?;
        sql(tx.commit())?;
        Ok(status)
    }
    /// Requeue a primary-completed refusal that has no writer submission record.
    /// Writer outcomes with a submission must use `retry_known_non_applied` instead.
    /// Acknowledge custody of an existing pending bundle without claiming that
    /// it was applied, changing its receipt, or making its events retryable.
    pub fn acknowledge_project_capture(
        &self,
        primary: &str,
        event_ids: &[String],
        attempt: u32,
    ) -> Result<C::Status> {
        C::writer_event_id(primary, event_ids, attempt)?;
        C::check(
            event_ids.len() <= C::MAX_BATCH_EVENTS,
            "invalid captured group",
        )?;
        let Some(_lock) = self.writer_with_retry()? else {
            return Err(Error("observer_writer_busy".into()));
        };
        let group = crate::identity::sha256(&serde_json::to_vec(event_ids)?);
        let mut connection = self.connect()?;
        let tx = sql(connection.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        let row: Option<(String, String, String)> = sql(tx.query_row(
            "SELECT state,receipt_json,prepared_json FROM submissions WHERE primary_id=?1 AND group_key=?2 AND attempt=?3",
            params![primary,group,attempt],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        ).optional())?;
        let Some((state, receipt, prepared)) = row else {
            return Err(Error("captured project bundle not found".into()));
        };
        C::check(
            matches!(
                state.as_str(),
                "project_captured" | "project_captured_acknowledged"
            ),
            "only a durable captured project bundle can be acknowledged",
        )?;
        let receipt: V = serde_json::from_str(&receipt)?;
        let prepared: V = serde_json::from_str(&prepared)?;
        C::check(
            receipt.get("state").and_then(V::as_str) == Some("project_captured")
                && prepared.get("event_ids") == Some(&json!(event_ids)),
            "captured bundle receipt or exact group differs",
        )?;
        for id in event_ids {
            let state: String = sql(tx.query_row(
                "SELECT state FROM events WHERE primary_id=?1 AND event_id=?2",
                params![primary, id],
                |row| row.get(0),
            ))?;
            C::check(
                matches!(
                    state.as_str(),
                    "project_captured" | "project_captured_acknowledged"
                ),
                "captured event has a different outcome",
            )?;
        }
        sql(tx.execute(
            "UPDATE submissions SET state='project_captured_acknowledged' WHERE primary_id=?1 AND group_key=?2 AND attempt=?3",
            params![primary,group,attempt],
        ))?;
        for id in event_ids {
            sql(tx.execute("UPDATE events SET state='project_captured_acknowledged' WHERE primary_id=?1 AND event_id=?2",params![primary,id]))?;
        }
        let status = self.status_tx(&tx, primary)?;
        sql(tx.commit())?;
        Ok(status)
    }
    pub fn requeue_completed_needs_primary(
        &self,
        primary: &str,
        event_ids: &[String],
    ) -> Result<C::Status> {
        C::check(
            C::valid_id(primary)
                && !event_ids.is_empty()
                && event_ids.len() <= C::MAX_BATCH_EVENTS
                && event_ids
                    .iter()
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    == event_ids.len(),
            "invalid completed needs-primary group",
        )?;
        let Some(_lock) = self.writer_with_retry()? else {
            return Err(Error("observer_writer_busy".into()));
        };
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        let enabled: i64 = sql(tx.query_row(
            "SELECT enabled FROM settings WHERE singleton=1",
            [],
            |row| row.get(0),
        ))?;
        C::check(enabled != 0, "observer is disabled")?;
        for id in event_ids {
            let row: Option<(String, String)> = sql(tx
                .query_row(
                    "SELECT state,outcome_json FROM events WHERE primary_id=?1 AND event_id=?2",
                    params![primary, id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional())?;
            let Some((state, outcome)) = row else {
                return Err(Error("completed needs-primary event not found".into()));
            };
            C::check(
                state == "needs_primary",
                "event is not completed needs-primary",
            )?;
            let completion: C::Completion = serde_json::from_str(&outcome)?;
            C::check(
                matches!(&completion.outcome, C::Outcome::NeedsPrimary)
                    && completion.event_ids.as_slice() == event_ids,
                "requeue must use the exact completed needs-primary group",
            )?;
        }
        let mut stmt =
            sql(tx.prepare("SELECT prepared_json FROM submissions WHERE primary_id=?1"))?;
        let rows = sql(stmt.query_map([primary], |row| row.get::<_, String>(0)))?;
        for row in rows {
            let prepared: V =
                serde_json::from_str(&row.map_err(|e| Error(format!("observer_sqlite: {e}")))?)?;
            let saved: Vec<String> =
                serde_json::from_value(prepared.get("event_ids").cloned().unwrap_or(V::Null))?;
            C::check(
                !saved.iter().any(|id| event_ids.contains(id)),
                "event has a writer submission; use its recorded retry path",
            )?;
        }
        drop(stmt);
        for id in event_ids {
            sql(tx.execute("UPDATE events SET state='pending',outcome_json=NULL WHERE primary_id=?1 AND event_id=?2",params![primary,id]))?;
        }
        sql(tx.execute(
            "UPDATE sessions SET blocker=CASE WHEN blocker='observer_needs_primary' THEN NULL ELSE blocker END,claim_observer=NULL,claim_generation=NULL,claim_token=NULL,claim_until=NULL,claim_events_json=NULL WHERE primary_id=?1",
            [primary],
        ))?;
        let status = self.status_tx(&tx, primary)?;
        sql(tx.commit())?;
        Ok(status)
    }
    /// True when this token no longer owns eligible events, independent of other
    /// pending events for the same primary. Consumers use it to clean claim files.
    pub fn claim_drained(&self, claim: &C::Claim) -> Result<bool> {
        C::check(C::valid_id(&claim.primary_id), "invalid primary id")?;
        let c = self.connect()?;
        let row:Option<(Option<i64>,Option<String>,Option<String>,Option<f64>)>=sql(c.query_row(
            "SELECT claim_generation,claim_token,claim_events_json,claim_until FROM sessions WHERE primary_id=?1",
            [&claim.primary_id],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
        ).optional())?;
        let Some((generation, token, ids_raw, lease_until)) = row else {
            return Ok(true);
        };
        if generation.map(|value| value as u64) != Some(claim.generation)
            || token.as_deref() != Some(&claim.token)
            || lease_until.is_none_or(|until| until <= now())
        {
            return Ok(true);
        }
        let ids: Vec<String> =
            serde_json::from_str(&ids_raw.ok_or_else(|| Error("claim event set missing".into()))?)?;
        for id in ids {
            let pending:bool=sql(c.query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE primary_id=?1 AND event_id=?2 AND state IN ('pending','reconciliation_required'))",
                params![claim.primary_id,id],|row|row.get(0),
            ))?;
            if pending {
                return Ok(false);
            }
        }
        Ok(true)
    }
    pub fn revoke_registration(
        &self,
        primary: &str,
        expected_generation: u64,
        observer_id: &str,
        attestation_sha256: &str,
    ) -> Result<C::Status> {
        C::check(
            C::valid_id(primary) && C::valid_id(observer_id) && C::valid_hash(attestation_sha256),
            "invalid attestation revocation identity",
        )?;
        let Some(_lock) = self.writer_with_retry()? else {
            return Err(Error("observer_writer_busy".into()));
        };
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        let (generation, raw): (u64, Option<String>) = sql(tx.query_row(
            "SELECT generation,registration_json FROM sessions WHERE primary_id=?1",
            [primary],
            |row| Ok((row.get::<_, i64>(0)? as u64, row.get(1)?)),
        ))?;
        C::check(
            generation == expected_generation,
            "stale attestation failure",
        )?;
        let registration: C::Registration = serde_json::from_str(
            &raw.ok_or_else(|| Error("observer registration is missing".into()))?,
        )?;
        C::check(
            registration.observer_id == observer_id
                && registration.attestation_sha256 == attestation_sha256,
            "attestation failure no longer matches registration",
        )?;
        sql(tx.execute(
            "UPDATE sessions SET generation=generation+1,registration_json=NULL,registration_until=NULL,claim_observer=NULL,claim_generation=NULL,claim_token=NULL,claim_until=NULL,claim_events_json=NULL,blocker='observer_attestation_failed' WHERE primary_id=?1",
            [primary],
        ))?;
        let status = self.status_tx(&tx, primary)?;
        sql(tx.commit())?;
        Ok(status)
    }
    pub fn release(&self, primary: &str, observer: &str) -> Result<C::Status> {
        let Some(_lock) = self.writer_with_retry()? else {
            return Err(Error("observer_writer_busy".into()));
        };
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        let (reg, generation): (Option<String>, u64) = sql(tx.query_row(
            "SELECT registration_json,generation FROM sessions WHERE primary_id=?1",
            [primary],
            |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)),
        ))?;
        if let Some(raw) = reg {
            let r: C::Registration = serde_json::from_str(&raw)?;
            C::check(
                r.observer_id == observer,
                "observer release identity mismatch",
            )?;
        } else if let Some((name, epoch)) = self.pending_launch(&tx, primary, None)? {
            // Explicit release after a confirmed failed host launch permits a new
            // handoff. Registered workers retain the ordinary release behavior.
            sql(tx.execute(
                "DELETE FROM notices WHERE primary_id=?1 AND generation=0 AND fingerprint=?2
                 AND EXISTS (SELECT 1 FROM notices r WHERE r.primary_id=?1
                   AND r.generation=?3 AND r.fingerprint=?4)",
                params![primary,C::bootstrap_notice_fingerprint(),epoch,crate::identity::sha256(name.as_bytes())]))?;
        }
        sql(tx.execute("UPDATE sessions SET registration_json=NULL,registration_until=NULL,claim_observer=NULL,claim_generation=NULL,claim_token=NULL,claim_until=NULL,claim_events_json=NULL,generation=?1 WHERE primary_id=?2",params![(generation+1) as i64,primary]))?;
        let st = self.status_tx(&tx, primary)?;
        sql(tx.commit())?;
        Ok(st)
    }
    pub fn purge(&self, primary: &str, confirm_primary: &str) -> Result<()> {
        C::check(
            primary == confirm_primary && C::valid_id(primary),
            "purge confirmation mismatch",
        )?;
        let Some(_lock) = self.writer_with_retry()? else {
            return Err(Error("observer_writer_busy".into()));
        };
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        let enabled: i64 = sql(tx.query_row(
            "SELECT enabled FROM settings WHERE singleton=1",
            [],
            |r| r.get(0),
        ))?;
        C::check(enabled == 0, "observer purge requires disabled state")?;
        sql(tx.execute("DELETE FROM events WHERE primary_id=?1", [primary]))?;
        sql(tx.execute("DELETE FROM submissions WHERE primary_id=?1", [primary]))?;
        sql(tx.execute("DELETE FROM notices WHERE primary_id=?1", [primary]))?;
        sql(tx.execute("DELETE FROM sessions WHERE primary_id=?1", [primary]))?;
        sql(tx.commit())?;
        Ok(())
    }
    /// Offer a session-epoch notice once; explicit reactivation starts a new epoch.
    pub fn offer_once(&self, primary: &str, fingerprint: &str) -> Result<bool> {
        self.offer_notice_inner(primary, fingerprint, None)
    }
    pub fn offer_notice(
        &self,
        primary: &str,
        fingerprint: &str,
        cooldown_seconds: f64,
    ) -> Result<bool> {
        C::check(
            cooldown_seconds.is_finite() && (0.0..=86400.0).contains(&cooldown_seconds),
            "invalid notice cooldown",
        )?;
        self.offer_notice_inner(primary, fingerprint, Some(cooldown_seconds))
    }
    fn offer_notice_inner(
        &self,
        primary: &str,
        fingerprint: &str,
        cooldown: Option<f64>,
    ) -> Result<bool> {
        C::check(
            C::valid_id(primary) && C::valid_hash(fingerprint),
            "invalid notice identity",
        )?;
        let mut c = self.connect()?;
        let tx = sql(c.transaction_with_behavior(TransactionBehavior::Immediate))?;
        self.session(&tx, primary)?;
        // Primary IDs name the session epoch. Observer generations may change on
        // recovery, but that must not replay an already delivered epoch notice.
        let generation: i64 = 0;
        let prev:Option<f64>=sql(tx.query_row("SELECT offered_at FROM notices WHERE primary_id=?1 AND generation=?2 AND fingerprint=?3",params![primary,generation,fingerprint],|r|r.get(0)).optional())?;
        let should = prev.is_none_or(|v| cooldown.is_some_and(|seconds| now() - v >= seconds));
        if should {
            sql(tx.execute("INSERT INTO notices(primary_id,generation,fingerprint,offered_at) VALUES(?1,?2,?3,?4) ON CONFLICT(primary_id,generation,fingerprint) DO UPDATE SET offered_at=excluded.offered_at",params![primary,generation,fingerprint,now()]))?;
        }
        sql(tx.commit())?;
        Ok(should)
    }
}

fn outcome_state(outcome: &C::Outcome) -> &'static str {
    match outcome {
        C::Outcome::Quiet => "quiet",
        C::Outcome::Applied => "applied",
        C::Outcome::NeedsPrimary => "needs_primary",
        C::Outcome::ReconciliationRequired => "reconciliation_required",
    }
}
