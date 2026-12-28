use crate::{
    policy::{self, Snapshot},
    CleanResult, CleanStatus, ConfirmedPlan, DeleteMode,
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

type Observer<'a> = &'a mut dyn FnMut(&CleanResult, u64);

fn load_persisted_pins_from(config_path: Option<&Path>) -> Result<Vec<PathBuf>, String> {
    let Some(path) = config_path else {
        return Ok(Vec::new());
    };
    crate::load_config_from(path)
        .map(|cfg| cfg.pins)
        .map_err(|err| format!("cannot verify pins: {err}"))
}

fn load_persisted_pins() -> Result<Vec<PathBuf>, String> {
    load_persisted_pins_from(crate::default_config_path().as_deref())
}

impl ConfirmedPlan {
    pub fn execute(self, cancel: &AtomicBool) -> Vec<CleanResult> {
        let pins = load_persisted_pins();
        self.run(
            cancel,
            pins.as_deref().map_err(String::as_str),
            crate::recycle::move_item,
            None,
        )
    }

    /// Executes the confirmed plan while rechecking `pin_paths` immediately
    /// before moving or deleting each target.
    pub fn execute_with_pins(self, cancel: &AtomicBool, pin_paths: &[PathBuf]) -> Vec<CleanResult> {
        self.run(cancel, Ok(pin_paths), crate::recycle::move_item, None)
    }

    /// Streams each result with the unique logical bytes processed so far by that
    /// item. A move contributes logical bytes but no reclaimed bytes.
    #[doc(hidden)]
    pub fn execute_observed(
        self,
        cancel: &AtomicBool,
        mut observer: impl FnMut(&CleanResult, u64),
    ) {
        let pins = load_persisted_pins();
        self.run(
            cancel,
            pins.as_deref().map_err(String::as_str),
            crate::recycle::move_item,
            Some(&mut observer),
        );
    }
    fn run(
        self,
        cancel: &AtomicBool,
        pins: Result<&[PathBuf], &str>,
        mut trash: impl FnMut(&Snapshot) -> io::Result<String>,
        mut observer: Option<Observer<'_>>,
    ) -> Vec<CleanResult> {
        let mut processed = std::collections::HashSet::new();
        self.0
            .items()
            .map(|t| {
                let s = t.snapshot.as_ref().expect("confirmed item");
                let mut bytes = 0;
                let stopped = || cancel.load(Ordering::Relaxed) || self.1.load(Ordering::Acquire);
                let status = if stopped() {
                    CleanStatus::Cancelled
                } else {
                    match pins {
                        Err(reason) => CleanStatus::Skipped(reason.to_owned()),
                        Ok(pins) if policy::is_pinned_or_excluded(&s.path, pins, &[]) => {
                            CleanStatus::Skipped("pinned path".into())
                        }
                        Ok(_) if s.provider == "go-build" => {
                            if self.0.mode() != DeleteMode::Permanent {
                                CleanStatus::Skipped("Go purge requires permanent mode".into())
                            } else {
                                match purge_go(s, stopped) {
                                    Ok(n) => {
                                        bytes = n;
                                        CleanStatus::Deleted
                                    }
                                    Err(status) => status,
                                }
                            }
                        }
                        Ok(_) if !s.valid() => CleanStatus::Skipped(
                            "identity, ownership, evidence or contents changed".into(),
                        ),
                        Ok(_) if stopped() => CleanStatus::Cancelled,
                        Ok(_) => {
                            let result = match self.0.mode() {
                                DeleteMode::Trash => trash(s).map(CleanStatus::Moved),
                                DeleteMode::Permanent => delete(s, stopped, |item| {
                                    if !item.dir && processed.insert(item.id) {
                                        bytes += item.len;
                                    }
                                })
                                .map(|()| CleanStatus::Deleted),
                                DeleteMode::DryRun => unreachable!(),
                            };
                            result.unwrap_or_else(|e| {
                                if e.kind() == io::ErrorKind::Interrupted {
                                    CleanStatus::Cancelled
                                } else if bytes > 0 {
                                    CleanStatus::Error(format!(
                                        "Partial deletion ({bytes} logical bytes deleted): {e}"
                                    ))
                                } else {
                                    CleanStatus::Error(e.to_string())
                                }
                            })
                        }
                    }
                };
                let result = CleanResult {
                    target: s.path.display().to_string(),
                    category: t.category(),
                    status,
                    bytes,
                };
                if let Some(notify) = observer.as_mut() {
                    let logical_bytes = if matches!(result.status, CleanStatus::Moved(_)) {
                        s.entries
                            .values()
                            .filter(|e| !e.dir && processed.insert(e.id))
                            .map(|e| e.len)
                            .sum()
                    } else {
                        result.bytes
                    };
                    notify(&result, logical_bytes);
                }
                result
            })
            .collect()
    }
}

fn purge_go(s: &Snapshot, stopped: impl Fn() -> bool) -> Result<u64, CleanStatus> {
    let measure = || -> Result<u64, CleanStatus> {
        let current = s
            .refresh_go_build()
            .map_err(|e| CleanStatus::Skipped(format!("Cannot verify Go build cache: {e}")))?;
        let mut seen = std::collections::HashSet::new();
        Ok(current
            .entries
            .values()
            .filter(|m| !m.dir && seen.insert(m.id))
            .map(|m| m.len)
            .sum::<u64>())
    };
    let before = measure()?;
    if stopped() {
        return Err(CleanStatus::Cancelled);
    }
    crate::cleaners::go::purge(&s.path).map_err(CleanStatus::Error)?;
    let after = measure().map_err(|_| {
        CleanStatus::Error("Go cleanup finished but remaining bytes could not be verified".into())
    })?;
    Ok(before.saturating_sub(after))
}

// Never recursively delete an open-ended directory. A late addition makes
// removal of its parent fail, even after earlier reviewed files were removed.
pub(crate) fn delete(
    s: &Snapshot,
    stopped: impl Fn() -> bool,
    mut done: impl FnMut(&policy::Stamp),
) -> io::Result<()> {
    let mut run = |base: &Path| {
        let mut unlinked = std::collections::HashMap::new();
        for (rel, expected) in s.entries.iter().rev() {
            if stopped() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let path = if rel.as_os_str().is_empty() {
                base.to_owned()
            } else {
                base.join(rel)
            };
            s.check_local(&path)?;
            let current = s.entry_stamp(&path)?;
            if current.id != expected.id
                || current.dir != expected.dir
                || (!current.dir
                    && !current
                        .matches_file(expected, unlinked.get(&expected.id).copied().unwrap_or(0)))
            {
                return Err(io::Error::other("item changed during deletion"));
            }
            #[cfg(unix)]
            remove(&path, expected, rel.parent().map(|r| s.entries[r].id))?;
            #[cfg(windows)]
            remove(&path, expected)?;
            if !expected.dir && expected.links > 1 {
                *unlinked.entry(expected.id).or_insert(0u64) += 1;
            }
            done(expected);
        }
        Ok(())
    };
    #[cfg(windows)]
    {
        run(&s.path)
    }
    #[cfg(unix)]
    {
        // Claim the name atomically in a private sibling. Never let TempDir
        // recursively remove a swapped-in tree, even on unwind or failure.
        let parent = s.path.parent().unwrap();
        s.check_local(parent)?;
        let stage = tempfile::Builder::new()
            .prefix(".dust-")
            .tempdir_in(parent)?
            .keep();
        let claimed = stage.join("reviewed");
        let result = (|| {
            s.check_local(&stage)?;
            s.check_local(&s.path)?;
            if policy::parents(&s.path)? != s.ancestors {
                return Err(io::Error::other("parent changed"));
            }
            crate::recycle::exclusive(&s.path, &claimed)?;
            let result = if s.matches_tree(&claimed) {
                run(&claimed)
            } else {
                Err(io::Error::other("claimed tree changed"))
            };
            if result.is_err() {
                crate::recycle::exclusive(&claimed, &s.path).map_err(|e| {
                    io::Error::other(format!("restore collision, retained at {claimed:?}: {e}"))
                })?;
            }
            result
        })();
        let _ = std::fs::remove_dir(stage);
        result
    }
}
#[cfg(unix)]
pub(crate) fn remove(
    p: &Path,
    expected: &policy::Stamp,
    parent: Option<(u64, u64)>,
) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::{
        ffi::CString,
        os::{fd::AsRawFd, unix::ffi::OsStrExt},
    };
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(p.parent().unwrap())?;
    if let Some(id) = parent {
        if crate::measure::identity(p.parent().unwrap(), &dir.metadata()?)? != id {
            return Err(io::Error::other("directory changed"));
        }
    }
    let name = CString::new(p.file_name().unwrap().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::uninit();
    // SAFETY: dir and the terminated name live through both calls. Read the
    // returned stat only after a successful no-follow lookup.
    unsafe {
        if libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        let st = stat.assume_init();
        #[allow(clippy::unnecessary_cast)]
        if (st.st_dev as u64, st.st_ino as u64) != expected.id {
            return Err(io::Error::other("entry replaced"));
        }
        if libc::unlinkat(
            dir.as_raw_fd(),
            name.as_ptr(),
            if expected.dir { libc::AT_REMOVEDIR } else { 0 },
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
#[cfg(windows)]
pub(crate) fn remove(p: &Path, expected: &policy::Stamp) -> io::Result<()> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::*;
    let file = std::fs::OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(p)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: both operations address the same live handle and sized buffers.
    unsafe {
        if GetFileInformationByHandle(file.as_raw_handle(), &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (
                info.dwVolumeSerialNumber as u64,
                ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
            ) != expected.id
        {
            return Err(io::Error::other("entry replaced"));
        }
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        if SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of_val(&disposition) as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_deletion_never_recurses_into_late_additions() {
        let tmp = tempfile::tempdir().unwrap();
        let item = tmp.path().canonicalize().unwrap().join("reviewed");
        std::fs::create_dir(&item).unwrap();
        let snapshot = Snapshot::trashed(&item).unwrap();
        let late = item.join("late.txt");
        std::fs::write(&late, "keep").unwrap();
        assert!(delete(&snapshot, || false, |_| {}).is_err());
        assert_eq!(std::fs::read(late).unwrap(), b"keep");
    }

    #[test]
    fn reviewed_file_detects_a_write_even_if_size_and_mtime_match() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("sample");
        std::fs::write(&file, b"before").unwrap();
        let modified = file.metadata().unwrap().modified().unwrap();
        let before = policy::scoped_stamp(&file, true).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&file, b"edited").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_ne!(policy::scoped_stamp(&file, true).unwrap(), before);
    }

    #[test]
    fn project_trash_moves_only_the_unpinned_build_into_a_private_fixture() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("workspace");
        let trash = tmp.path().join("test-trash");
        fs::create_dir(&trash).unwrap();
        for name in ["alpha", "beta"] {
            let root = workspace.join(name);
            fs::create_dir_all(root.join("target/debug")).unwrap();
            fs::write(root.join("Cargo.toml"), "[package]").unwrap();
            fs::write(root.join("target/debug/a.rlib"), name).unwrap();
        }
        let options = crate::ProjectScanOptions {
            roots: vec![workspace.clone()],
            aggressive: false,
            older_than_days: None,
            pins: vec![],
            excludes: vec![],
            now: std::time::SystemTime::now(),
        };
        let cancel = AtomicBool::new(false);
        let report = crate::explore_projects(&options, &cancel).unwrap();
        let ids: Vec<_> = report
            .projects
            .iter()
            .flat_map(|p| p.artifacts.iter().map(|a| a.id.clone()))
            .collect();
        let mut review =
            crate::plan_from_project_artifacts(&report, &ids, &options).review(DeleteMode::Trash);
        let preview = review.preview();
        assert_eq!(preview.count(), 2);
        let confirmed = review.confirm(&preview).unwrap();
        let moved = trash.join("target");
        let results = confirmed.run(
            &cancel,
            Ok(&[workspace.join("beta")]),
            |snapshot| {
                assert!(snapshot.path.ends_with("alpha/target"));
                fs::rename(&snapshot.path, &moved)?;
                Ok("fixture".into())
            },
            None,
        );
        assert_eq!(results.len(), 2);
        assert!(results
            .iter()
            .any(|r| matches!(r.status, CleanStatus::Moved(_))));
        assert!(results
            .iter()
            .any(|r| matches!(r.status, CleanStatus::Skipped(_))));
        assert!(!workspace.join("alpha/target").exists());
        assert_eq!(fs::read(moved.join("debug/a.rlib")).unwrap(), b"alpha");
        assert_eq!(
            fs::read(workspace.join("beta/target/debug/a.rlib")).unwrap(),
            b"beta"
        );
    }

    #[test]
    fn partial_batch() {
        let t = tempfile::tempdir().unwrap();
        for d in ["a", "b"] {
            let root = t.path().join(d);
            std::fs::create_dir_all(root.join("target/debug")).unwrap();
            std::fs::write(root.join("Cargo.toml"), "[package]").unwrap();
            std::fs::write(root.join("target/debug/liba.rlib"), "123456").unwrap();
        }
        let mut p = crate::Plan::scan(
            Default::default(),
            Some(&crate::ScanConfig {
                root: t.path().into(),
                aggressive: false,
                older_than_days: None,
                excludes: vec![],
            }),
        )
        .review(DeleteMode::Trash);
        let moved = t.path().join("moved");
        let mut progress = vec![];
        let results = p.confirm(&p.preview()).unwrap().run(
            &false.into(),
            Ok(&[]),
            |s| {
                if moved.exists() {
                    return Err(io::Error::other("backend unavailable"));
                }
                std::fs::rename(&s.path, &moved)?;
                Ok(String::new())
            },
            Some(&mut |_, bytes| progress.push(bytes)),
        );
        assert_eq!(progress, [6, 0]);
        assert!(matches!(results[0].status, CleanStatus::Moved(_)));
        assert!(matches!(results[1].status, CleanStatus::Error(_)));
        assert!(Path::new(&results[1].target).exists());
        assert_eq!(results.iter().map(|r| r.bytes).sum::<u64>(), 0);
    }

    #[test]
    fn malformed_persisted_config_fails_closed_on_execution() {
        let t = tempfile::tempdir().unwrap();
        let proj = t.path().join("app");
        std::fs::create_dir_all(proj.join("target/debug")).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
        let artifact = proj.join("target/debug/liba.rlib");
        std::fs::write(&artifact, "123456").unwrap();

        let bad_cfg = t.path().join("config.toml");
        std::fs::write(&bad_cfg, "not valid = [toml").unwrap();
        let pins = load_persisted_pins_from(Some(&bad_cfg));
        assert!(pins
            .as_ref()
            .is_err_and(|e| e.starts_with("cannot verify pins:")));

        let mut plan = crate::Plan::scan(
            Default::default(),
            Some(&crate::ScanConfig {
                root: t.path().into(),
                aggressive: false,
                older_than_days: None,
                excludes: vec![],
            }),
        )
        .review(DeleteMode::Permanent);
        let results = plan.confirm(&plan.preview()).unwrap().run(
            &false.into(),
            pins.as_deref().map_err(String::as_str),
            |_| unreachable!("trash mover should not be invoked when pins fail to load"),
            None,
        );
        assert_eq!(results.len(), 1);
        match &results[0].status {
            CleanStatus::Skipped(reason) => assert!(
                reason.starts_with("cannot verify pins:"),
                "unexpected skip reason: {reason}"
            ),
            other => panic!("expected Skipped, got {other:?}"),
        }
        assert!(
            artifact.exists(),
            "target must not be deleted on pin load error"
        );
    }
}
