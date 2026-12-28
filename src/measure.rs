use crate::{
    providers::{self, Candidate, ScanRequest},
    scanner, Plan,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Scope {
    Global,
    Project,
}

#[derive(Debug, Eq, PartialEq)]
pub struct ScanRow {
    pub provider: &'static str,
    pub scope: Scope,
    pub path: PathBuf,
    pub evidence: String,
    /// Unique logical bytes credited to this row. Shared bytes belong to the first owner.
    pub bytes: Option<u64>,
    pub complete: bool,
    pub warnings: Vec<String>,
    pub allowed_actions: &'static [&'static str],
}
impl ScanRow {
    pub fn identity(&self) -> (&'static str, &Scope, &Path) {
        (self.provider, &self.scope, &self.path)
    }
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct ScanReport {
    pub rows: Vec<ScanRow>,
    pub warnings: Vec<String>,
    pub cancelled: bool,
}
impl ScanReport {
    pub fn total_bytes(&self) -> u64 {
        self.rows
            .iter()
            .filter_map(|r| r.bytes)
            .fold(0, u64::saturating_add)
    }
}

pub(crate) fn identity(path: &Path, meta: &std::fs::Metadata) -> std::io::Result<(u64, u64)> {
    file_identity(path, meta, false).map(|info| info.id)
}

pub(crate) struct FileIdentity {
    pub id: (u64, u64),
    pub links: u64,
    pub changed: Option<(i64, i64)>,
}

#[cfg(unix)]
pub(crate) fn file_identity(
    _: &Path,
    meta: &std::fs::Metadata,
    track_writes: bool,
) -> std::io::Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    Ok(FileIdentity {
        id: (meta.dev(), meta.ino()),
        links: meta.nlink(),
        changed: track_writes.then(|| (meta.ctime(), meta.ctime_nsec())),
    })
}
#[cfg(windows)]
pub(crate) fn file_identity(
    path: &Path,
    _: &std::fs::Metadata,
    track_writes: bool,
) -> std::io::Result<FileIdentity> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::*;
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file remains open and info points to writable storage.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let changed = if track_writes {
        let mut basic = FILE_BASIC_INFO::default();
        // SAFETY: query the same live, non-following handle with a sized output buffer.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                std::mem::size_of_val(&basic) as u32,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Some((
            basic.ChangeTime / 10_000_000,
            (basic.ChangeTime % 10_000_000) * 100,
        ))
    } else {
        None
    };
    Ok(FileIdentity {
        id: (
            info.dwVolumeSerialNumber as u64,
            ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
        ),
        links: u64::from(info.nNumberOfLinks),
        changed,
    })
}

#[derive(Default)]
pub(crate) struct Bucket {
    pub bytes: u64,
    pub paths: Vec<PathBuf>,
}
pub(crate) type Buckets = std::collections::BTreeMap<PathBuf, Bucket>;

impl Plan {
    /// Inspect selected roots. No execution handles are created or exposed.
    pub fn inspect(request: &ScanRequest, cancel: &AtomicBool) -> ScanReport {
        Self::inspect_guarded(request, cancel, None, false).0
    }

    pub(crate) fn inspect_guarded(
        request: &ScanRequest,
        cancel: &AtomicBool,
        guard: crate::walk::Guard<'_>,
        collect_buckets: bool,
    ) -> (ScanReport, Vec<Buckets>) {
        let mut report = ScanReport::default();
        let mut roots = providers::discover(request, guard, cancel, &mut report.warnings);
        if let Some(config) = &request.projects {
            for artifact in scanner::discover(config, cancel, &mut report.warnings) {
                roots.push(Candidate {
                    provider: "projects",
                    evidence: format!("{} beside manifest", artifact.kind),
                    path: std::path::absolute(&artifact.path).unwrap_or(artifact.path),
                })
            }
        }
        let buckets = measure_roots(roots, cancel, &mut report, guard, collect_buckets);
        (report, buckets)
    }
}

pub(crate) fn measure_roots(
    mut roots: Vec<Candidate>,
    cancel: &AtomicBool,
    report: &mut ScanReport,
    guard: crate::walk::Guard<'_>,
    collect_buckets: bool,
) -> Vec<Buckets> {
    let mut buckets = vec![];
    roots.sort_by(|a, b| a.path.cmp(&b.path).then(a.provider.cmp(b.provider)));
    let mut owners = HashMap::new();
    for root in roots {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let mut children = Buckets::new();
        let row = measure(
            root,
            cancel,
            &mut owners,
            &report.rows,
            guard,
            collect_buckets.then_some(&mut children),
        );
        buckets.push(children);
        report.rows.push(row);
    }
    let mut measured = report.rows.drain(..).zip(buckets).collect::<Vec<_>>();
    measured.sort_by(|(a, _), (b, _)| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| a.identity().cmp(&b.identity()))
    });
    report.cancelled = cancel.load(Ordering::Relaxed);
    report.warnings.sort();
    let (rows, buckets) = measured.into_iter().unzip();
    report.rows = rows;
    buckets
}

fn measure(
    root: Candidate,
    cancel: &AtomicBool,
    owners: &mut HashMap<(u64, u64), usize>,
    rows: &[ScanRow],
    guard: crate::walk::Guard<'_>,
    mut children: Option<&mut Buckets>,
) -> ScanRow {
    let mut row = ScanRow {
        provider: root.provider,
        scope: if root.provider == "projects" {
            Scope::Project
        } else {
            Scope::Global
        },
        path: root.path,
        evidence: root.evidence,
        bytes: None,
        complete: true,
        warnings: vec![],
        allowed_actions: &["inspect"],
    };
    let mut shared = std::collections::BTreeSet::new();
    let errors = crate::walk::guarded(&row.path, cancel, guard, |path, meta| {
        // Keep the guarded traversal for snapshot construction. Each file is
        // credited to its immediate cache bucket only after ownership dedup.
        let bucket = if let Some(children) = children.as_deref_mut() {
            path.strip_prefix(&row.path)
                .ok()
                .and_then(|p| p.iter().next())
                .map(|name| {
                    let bucket = children.entry(row.path.join(name)).or_default();
                    if guard.is_some() {
                        bucket.paths.push(path.to_owned());
                    }
                    bucket
                })
        } else {
            None
        };
        if !meta.is_file() && !meta.is_dir() {
            return false;
        }
        let id = match identity(path, meta) {
            Ok(id) => id,
            Err(e) => {
                row.complete = false;
                row.warnings.push(format!("{}: {e}", path.display()));
                return meta.is_dir();
            }
        };
        let bytes = row.bytes.get_or_insert(0);
        if let Some(&owner) = owners.get(&id) {
            shared.insert(owner);
            return false;
        }
        owners.insert(id, rows.len());
        if meta.is_file() {
            *bytes = bytes.saturating_add(meta.len());
            if let Some(bucket) = bucket {
                bucket.bytes = bucket.bytes.saturating_add(meta.len());
            }
        }
        true
    });
    row.complete &= errors.is_empty();
    row.warnings.extend(errors);
    row.warnings.sort();
    for owner in shared {
        if let Some(other) = rows.get(owner) {
            row.complete &= other.complete;
            row.warnings.push(format!(
                "shared with {} {}",
                other.provider,
                other.path.display()
            ));
        } else {
            row.warnings.push("duplicate hard link".into())
        }
    }
    if cancel.load(Ordering::Relaxed) {
        row.complete = false;
        row.warnings.push("cancelled".into())
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stop_before_opening_excluded_directories() {
        let t = tempfile::tempdir().unwrap();
        let child = t.path().join("excluded");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(child.join("hidden"), "abc").unwrap();
        let cancel = AtomicBool::new(false);
        let mut seen = vec![];
        let warnings = crate::walk::visit(t.path(), &cancel, |path, _| {
            seen.push(path.to_owned());
            if path == child {
                std::fs::remove_dir_all(&child).unwrap();
                return false;
            }
            true
        });
        assert!(warnings.is_empty());
        assert_eq!(seen.len(), 2);
        std::fs::create_dir(&child).unwrap();
        std::fs::write(child.join("blob"), "abc").unwrap();
        let mut count = 0;
        crate::walk::visit(t.path(), &cancel, |_, _| {
            count += 1;
            if count == 2 {
                cancel.store(true, Ordering::Relaxed)
            }
            true
        });
        assert_eq!(count, 2);
    }
}
