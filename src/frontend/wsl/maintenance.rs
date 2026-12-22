//! Short journal transactions run under a separate lock. Target locks survive
//! the entire review, dispatch and verification, including recovery checks.
#![allow(dead_code)] // Live dispatch remains disabled pending Windows validation.
use super::disk::Binding;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Action {
    ManualTrim,
    Compact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Phase {
    Pending,
    Completed,
    Denied,
    Failed,
    UserReported,
}

// Persist only fixed categories, never native errors or untrusted paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum VerificationIssue {
    DiskUnavailable,
    IdentityChanged,
    DiskStateUnknown,
    IncompleteMeasurements,
}

impl VerificationIssue {
    pub fn blocks_maintenance(self) -> bool {
        !matches!(self, Self::IncompleteMeasurements)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Event {
    schema_version: u8,
    pub operation_id: String,
    pub registration_id: String,
    pub name: String,
    pub volume_id: String,
    pub file_id: u128,
    pub action: Action,
    pub authorized_stages: Vec<Action>,
    pub timestamp_unix: u64,
    pub phase: Phase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<VerificationIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<super::storage::Sample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampled_at: Option<String>,
    pub allocated_bytes: Option<u64>,
    pub volume_free_bytes: Option<u64>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Event {
    pub(super) fn new(b: &Binding, operation_id: String, action: Action) -> Self {
        Self {
            schema_version: 1,
            operation_id,
            registration_id: b.registration_id.clone(),
            name: b.name.clone(),
            volume_id: b.volume_id.clone(),
            file_id: b.file_id,
            action,
            authorized_stages: vec![action],
            timestamp_unix: now(),
            phase: Phase::Pending,
            issue: None,
            initial: None,
            sampled_at: None,
            allocated_bytes: None,
            volume_free_bytes: None,
        }
    }

    pub(super) fn terminal(&self, phase: Phase) -> Self {
        Self {
            phase,
            timestamp_unix: now(),
            ..self.clone()
        }
    }
    fn same_operation(&self, e: &Self) -> bool {
        self.registration_id == e.registration_id
            && self.name == e.name
            && self.volume_id == e.volume_id
            && self.file_id == e.file_id
            && self.action == e.action
            && self.initial == e.initial
            && self.authorized_stages == e.authorized_stages
    }
}

pub(super) struct Lease {
    root: PathBuf,
    registration: String,
    disk: Option<(String, u128)>,
    _locks: Vec<Lock>,
    _directories: Vec<File>,
}

pub(super) fn acquire(binding: &Binding) -> Result<Lease> {
    acquire_at(&location()?, binding)
}

fn location() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("Missing local data directory")?
        .join("dust-wsl-maintenance"))
}

#[cfg(test)]
thread_local! {
    pub(super) static ACQUISITIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn acquire_at(root: &Path, b: &Binding) -> Result<Lease> {
    #[cfg(test)]
    ACQUISITIONS.set(ACQUISITIONS.get() + 1);
    ensure!(
        !b.volume_id.is_empty() && b.file_id != 0,
        "Missing disk identity"
    );
    Lease::lock(
        root,
        &b.registration_id,
        Some((b.volume_id.clone(), b.file_id)),
    )
}

#[cfg(windows)]
pub(super) fn cleanup(registration: &str, name: &str) -> Result<Lease> {
    // Running distributions can deny host probes. The retained registration
    // still serializes cleanup on this inspection-only build.
    let disk = super::disk::inspect(Some(name))
        .ok()
        .and_then(|mut rows| rows.pop()?.sample)
        .map(|s| (s.volume_id, s.file_id));
    let lease = Lease::lock(&location()?, registration, disk)?;
    ensure!(lease.unresolved()?.is_empty(), "Unresolved WSL maintenance");
    Ok(lease)
}

fn key(id: &str) -> String {
    id.to_ascii_lowercase()
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// On Unix, concurrent process creation can temporarily inherit a file
// description even with CLOEXEC. Release flock explicitly before close.
struct Lock(File);
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

fn lock_file(root: &Path, name: &str) -> Result<Lock> {
    let file = private_file(&root.join(name))?;
    fs2::FileExt::try_lock_exclusive(&file).context("WSL maintenance lock unavailable")?;
    Ok(Lock(file))
}

impl Lease {
    fn lock(root: &Path, registration: &str, disk: Option<(String, u128)>) -> Result<Self> {
        ensure!(!registration.is_empty(), "Missing WSL registration");
        let (resolved, directories) = private_directory(root)?;
        let mut locks = Vec::new();
        let root = resolved.as_path();
        // All callers take registration, then physical file, then journal.
        locks.push(lock_file(root, &format!("reg-{}.lock", key(registration)))?);
        if let Some((volume, id)) = &disk {
            locks.push(lock_file(
                root,
                &format!("disk-{}-{id:x}.lock", key(volume)),
            )?);
        }
        Ok(Self {
            root: root.into(),
            registration: registration.into(),
            disk,
            _locks: locks,
            _directories: directories,
        })
    }
    fn relevant(&self, e: &Event) -> bool {
        self.registration.eq_ignore_ascii_case(&e.registration_id)
            || self
                .disk
                .as_ref()
                .is_some_and(|(v, id)| v.eq_ignore_ascii_case(&e.volume_id) && *id == e.file_id)
    }

    pub(super) fn unresolved(&self) -> Result<Vec<Event>> {
        self.transaction(None)
    }

    pub(super) fn pending(&mut self, event: &Event) -> Result<()> {
        ensure!(event.phase == Phase::Pending, "Missing pending phase");
        self.transaction(Some(event))?;
        Ok(())
    }
    pub(super) fn finish(&mut self, event: &Event) -> Result<()> {
        ensure!(event.phase != Phase::Pending, "Missing terminal phase");
        self.transaction(Some(event))?;
        Ok(())
    }

    fn transaction(&self, append: Option<&Event>) -> Result<Vec<Event>> {
        let _guard = lock_file(&self.root, "journal.lock")?;
        let mut file = private_file(&self.root.join("events.jsonl"))?;
        let mut data = String::new();
        file.read_to_string(&mut data)?;
        ensure!(
            data.is_empty() || data.ends_with('\n'),
            "Truncated maintenance journal"
        );
        let mut events = BTreeMap::new();
        for line in data.lines() {
            record(&mut events, serde_json::from_str(line)?)?;
        }
        let pending = events
            .values()
            .filter(|e| {
                self.relevant(e)
                    && (e.phase == Phase::Pending
                        || e.issue.is_some_and(VerificationIssue::blocks_maintenance))
            })
            .cloned()
            .collect::<Vec<_>>();
        if let Some(e) = append {
            ensure!(
                self.registration == e.registration_id
                    && self.disk.as_ref() == Some(&(e.volume_id.clone(), e.file_id)),
                "Wrong maintenance lease"
            );
            ensure!(
                e.phase != Phase::Pending || pending.is_empty(),
                "Unresolved maintenance"
            );
            record(&mut events, e.clone())?;
            write_event(&mut file, e)?;
            file.sync_all()?;
        }
        Ok(pending)
    }
}

fn write_event(out: &mut impl Write, e: &Event) -> Result<()> {
    let mut bytes = serde_json::to_vec(e)?;
    bytes.push(b'\n');
    out.write_all(&bytes)?;
    Ok(())
}

fn record(events: &mut BTreeMap<String, Event>, e: Event) -> Result<()> {
    ensure!(
        e.schema_version == 1
            && !e.operation_id.is_empty()
            && !e.registration_id.is_empty()
            && !e.volume_id.is_empty()
            && e.file_id != 0
            && e.authorized_stages.contains(&e.action),
        "Invalid maintenance record"
    );
    // The user already completed manual preparation. It cannot be dispatched
    // or reconciled as a privileged operation.
    ensure!(
        (e.action == Action::ManualTrim) == (e.phase == Phase::UserReported),
        "Invalid manual maintenance report"
    );
    match events.get(&e.operation_id) {
        None => ensure!(
            matches!(e.phase, Phase::Pending | Phase::UserReported),
            "Unknown operation"
        ),
        Some(old) => ensure!(
            old.phase == Phase::Pending && e.phase != Phase::Pending && old.same_operation(&e),
            "Invalid maintenance transition"
        ),
    }
    events.insert(e.operation_id.clone(), e);
    Ok(())
}

// Resolve once. Never consult the drive letter again after pinning ancestors.
fn volume_path(path: &str, guid: &str) -> Result<PathBuf> {
    let relative = path.get(3..).context("Invalid journal path")?;
    ensure!(
        relative
            .split('\\')
            .all(|c| !c.is_empty() && !c.ends_with(['.', ' ']) && !c.contains([':', '/'])),
        "Invalid journal path"
    );
    Ok(PathBuf::from(format!("{guid}{relative}")))
}

fn private_directory(root: &Path) -> Result<(PathBuf, Vec<File>)> {
    ensure!(root.is_absolute(), "Invalid journal location");
    let mut guards = Vec::new();
    #[cfg(unix)]
    for dir in root.ancestors().skip(1) {
        ensure!(
            fs::symlink_metadata(dir)?.is_dir(),
            "Redirected maintenance directory"
        );
    }
    #[cfg(windows)]
    let resolved = {
        let path = root.to_str().context("Invalid journal location")?;
        ensure!(path.get(1..3) == Some(":\\"), "Nonlocal journal");
        let mut current = super::disk::native::root(&path[..3])?;
        let resolved = volume_path(path, &current)?;
        for component in path[3..]
            .rsplit_once('\\')
            .map(|(parent, _)| parent.split('\\'))
            .into_iter()
            .flatten()
        {
            current.push_str(component);
            let (dir, mount) = super::disk::native::open(&current, true)?;
            ensure!(!mount, "Redirected journal directory");
            guards.push(dir);
            current.push('\\');
        }
        resolved
    };
    #[cfg(windows)]
    let root = resolved.as_path();
    #[allow(unused_mut)]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if let Err(err) = builder.create(root) {
        if err.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(err.into());
        }
    }
    ensure!(
        fs::symlink_metadata(root)?.is_dir(),
        "Invalid journal directory"
    );
    #[cfg(unix)]
    guards.push(File::open(root)?);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::*;

        guards.push(
            OpenOptions::new()
                .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(root)?,
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            guards.last().unwrap().metadata()?.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                == 0,
            "Redirected journal"
        );
    }
    private(guards.last().context("Missing journal directory")?)?;
    Ok((root.to_path_buf(), guards))
}

fn private_file(path: &Path) -> Result<File> {
    let mut open = OpenOptions::new();
    open.create(true).read(true).append(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        open.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        let file = open.open(path)?;
        ensure!(file.metadata()?.nlink() == 1, "Linked journal file");
        private(&file)?;
        Ok(file)
    }
    #[cfg(windows)]
    {
        use std::os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        };
        use windows_sys::Win32::Storage::FileSystem::*;
        let file = open
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(path)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: live file handle and writable information buffer.
        ensure!(
            unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0
                && info.nNumberOfLinks == 1
                && file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Linked journal file"
        );
        private(&file)?;
        Ok(file)
    }
}

#[cfg(unix)]
fn private(file: &File) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    // SAFETY: geteuid takes no arguments.
    ensure!(
        m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
        "Insecure journal permissions"
    );
    Ok(())
}

#[cfg(windows)]
fn private(file: &File) -> Result<()> {
    use std::{os::windows::io::AsRawHandle, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
    };
    ensure!(
        super::disk::native::owner(file).is_some(),
        "Foreign journal owner"
    );
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: GetSecurityInfo returns pointers into the descriptor. GetAce
    // borrows from that ACL, released after all entries have been checked.
    unsafe {
        ensure!(
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut descriptor
            ) == ERROR_SUCCESS,
            "Cannot verify journal ACL"
        );
        let restricted = !owner.is_null()
            && !acl.is_null()
            && (0..(*acl).AceCount).all(|i| {
                let mut entry = null_mut();
                if GetAce(acl, i.into(), &mut entry) == 0 {
                    return false;
                }
                // ACCESS_ALLOWED_ACE_TYPE is zero. Fail closed on unfamiliar ACEs.
                if (*entry.cast::<ACE_HEADER>()).AceType != 0 {
                    return false;
                }
                let sid =
                    std::ptr::addr_of_mut!((*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast();
                EqualSid(owner, sid) != 0
                    || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                    || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            });
        LocalFree(descriptor);
        ensure!(restricted, "Insecure journal ACL");
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reclaim_consent_manual_record() {
        let mut records = BTreeMap::new();
        let trim = Event::new(&target(), "manual".into(), Action::ManualTrim);
        let compact = Event::new(&target(), "compact".into(), Action::Compact);
        assert!(record(&mut records, trim.clone()).is_err());
        assert!(record(&mut records, trim.terminal(Phase::Completed)).is_err());
        let report = trim.terminal(Phase::UserReported);
        record(&mut records, report.clone()).unwrap();
        assert!(record(&mut records, report).is_err());
        assert!(record(&mut records, compact.terminal(Phase::Completed)).is_err());
        assert!(record(&mut records, compact.terminal(Phase::UserReported)).is_err());
        record(&mut records, compact.clone()).unwrap();
        assert!(record(&mut records, compact.terminal(Phase::UserReported)).is_err());
    }

    #[test]
    fn reclaim_journal_volume_path() {
        let guid = r"\\?\Volume{123}\";
        assert_eq!(
            volume_path(r"D:\Users\local\maintenance", guid).unwrap(),
            PathBuf::from(r"\\?\Volume{123}\Users\local\maintenance")
        );
        assert!(volume_path(r"D:\local\..\other", guid).is_err());
    }

    fn target() -> Binding {
        Binding {
            registration_id: "reg".into(),
            name: "Ubuntu".into(),
            volume_id: "volume".into(),
            file_id: u128::MAX,
            path: "private-credential-path".into(),
            sid: "sid".into(),
            disk_type: "dynamic_vhdx".into(),
        }
    }

    #[test]
    fn reclaim_journal_write_error() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::StorageFull.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        assert!(write_event(
            &mut Full,
            &Event::new(&target(), "id".into(), Action::Compact)
        )
        .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn reclaim_journal_untrusted_root() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let link = root.join("redirected");
        symlink(&root, &link).unwrap();
        assert!(acquire_at(&link, &target()).is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(acquire_at(&root, &target()).is_err());
    }

    #[test]
    fn reclaim_journal() {
        let binding = target();
        if let Some(root) = std::env::var_os("DUST_TEST_CONTENTION_ROOT") {
            assert!(acquire_at(Path::new(&root), &binding).is_err());
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let root = temp.path().join("maintenance");
        #[cfg(unix)]
        let root = temp.path().canonicalize().unwrap().join("maintenance");
        let history = temp.path().join("history.jsonl");
        let original_history = b"existing\n";
        fs::write(&history, original_history).unwrap();
        let acquire = |b: &Binding| acquire_at(&root, b);
        let mut first = acquire(&binding).unwrap();
        #[cfg(windows)]
        assert!(first.root.to_str().unwrap().starts_with(r"\\?\Volume{"));
        let event = Event::new(&binding, "operation".into(), Action::Compact);
        let original_id = event.operation_id.clone();
        first.pending(&event).unwrap();
        assert!(acquire(&binding).is_err());
        let alias = Binding {
            registration_id: "other".into(),
            ..binding.clone()
        };
        assert!(acquire(&alias).is_err());
        assert!(acquire(&Binding {
            file_id: 2,
            ..binding.clone()
        })
        .is_err());
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "wsl::maintenance::tests::reclaim_journal"])
            .env("DUST_TEST_CONTENTION_ROOT", &root)
            .status()
            .unwrap()
            .success());
        drop(first);
        // Simulate an inspection-only downgrade and return with work pending.
        let path = root.join("events.jsonl");
        let pending = fs::read(&path).unwrap();
        use crate::wsl::{reclaim, storage};
        assert!(reclaim::require_live(&Default::default()).is_err());
        let report = storage::report(&[reclaim::tests::row(false)], true);
        storage::emit(&report, true, Vec::new()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), pending);
        assert_eq!(fs::read(&history).unwrap(), original_history);
        let next = acquire(&binding).unwrap();
        assert_eq!(next.unresolved().unwrap()[0].operation_id, original_id);
        drop(next);
        let mut other = acquire(&alias).unwrap();
        assert!(other
            .pending(&Event::new(&alias, "new".into(), Action::Compact))
            .is_err());
        assert_eq!(other.unresolved().unwrap().len(), 1);
        drop(other);
        let mut next = acquire(&binding).unwrap();
        next.finish(&event.terminal(Phase::Completed)).unwrap();
        assert!(next.unresolved().unwrap().is_empty());
        assert!(next.pending(&event).is_err());
        let cleanup_history = fs::read(history).unwrap();
        assert_eq!(cleanup_history, original_history);
        let journal = root.join("events.jsonl");
        assert!(!fs::read_to_string(&journal)
            .unwrap()
            .contains("private-credential"));
        OpenOptions::new()
            .append(true)
            .open(journal)
            .unwrap()
            .write_all(b"{")
            .unwrap();
        assert!(next.unresolved().is_err());
    }
}
