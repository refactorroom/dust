//! A positive open-file or working-directory signal vetoes cleanup. A quiet
//! probe cannot see unsaved editor buffers or exclude a writer starting later.
//! Keep the Git/build locks, identity checks and interactive idle confirmation.
use crate::{platform, policy};
use std::{
    path::Path,
    time::{Duration, Instant},
};

const BUSY: &str = "Location in use. Close builds, editors, terminals and agents, then rescan.";
const UNKNOWN: &str = "Cannot verify whether this location is in use";
const TIMEOUT: &str = "Activity check timed out. Close active programs and rescan.";
const LIMIT: Duration = Duration::from_secs(8);

// Only called for previously validated, local trees. Refuse a changed root or
// parent rather than running an activity probe on the replacement.
pub(super) fn idle(path: &Path) -> Result<(), String> {
    platform::validate_root(path)?;
    let parents = policy::parents(path).map_err(|_| UNKNOWN)?;
    let before = policy::stamp(path).map_err(|_| UNKNOWN)?;
    if !before.dir {
        return Err(UNKNOWN.into());
    }
    if platform::path_starts_with_os(&std::env::current_dir().map_err(|_| UNKNOWN)?, path) {
        return Err(BUSY.into());
    }
    probe(path)?;
    if policy::parents(path).map_err(|_| UNKNOWN)? != parents
        || policy::stamp(path).map_err(|_| UNKNOWN)? != before
    {
        return Err("Location changed during activity check. Scan again.".into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn probe(path: &Path) -> Result<(), &'static str> {
    use std::{
        io::Read,
        process::{Command, Stdio},
        thread,
    };
    fn has_output(pipe: Option<impl Read>) -> Result<bool, &'static str> {
        pipe.ok_or(UNKNOWN)?
            .read(&mut [0u8; 1])
            .map(|n| n > 0)
            .map_err(|_| UNKNOWN)
    }

    // +D stays on this filesystem and does not follow links without -x.
    // Check for output even on exit 1: macOS lsof can report matching
    // descendants with that status. Never retain or display process details.
    let mut child = Command::new("/usr/sbin/lsof")
        .env_clear()
        .current_dir("/")
        .args(["-nP", "-Fp", "+D"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| UNKNOWN)?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() || has_output(child.stdout.take())? {
                    return Err(BUSY);
                }
                if status.code() == Some(1) && !has_output(child.stderr.take())? {
                    return Ok(());
                }
                return Err(UNKNOWN);
            }
            Ok(None) if start.elapsed() < LIMIT => thread::sleep(Duration::from_millis(10)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(if result.is_err() { UNKNOWN } else { TIMEOUT });
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn probe(path: &Path) -> Result<(), &'static str> {
    use std::{
        fs,
        io::{self, ErrorKind},
        os::unix::fs::MetadataExt,
    };

    // Read link targets only. Never open a process's files or retain its paths.
    // Processes and descriptors may vanish between enumeration and readlink.
    fn gone(e: &io::Error) -> bool {
        e.kind() == ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH)
    }
    let start = Instant::now();
    let check = |link| {
        if start.elapsed() >= LIMIT {
            return Err(TIMEOUT);
        }
        match fs::read_link(link) {
            Ok(target) if target.starts_with(path) => Err(BUSY),
            Ok(_) => Ok(()),
            Err(e) if gone(&e) => Ok(()),
            Err(_) => Err(UNKNOWN),
        }
    };
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    for process in fs::read_dir("/proc").map_err(|_| UNKNOWN)? {
        if start.elapsed() >= LIMIT {
            return Err(TIMEOUT);
        }
        let entry = process.map_err(|_| UNKNOWN)?;
        if !entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            continue;
        }
        match entry.metadata() {
            Ok(m) if m.is_dir() && m.uid() == uid => {}
            Ok(_) => continue,
            Err(e) if gone(&e) => continue,
            Err(_) => return Err(UNKNOWN),
        }
        let dir = entry.path();
        let inspect = || {
            check(dir.join("cwd"))?;
            check(dir.join("exe"))?;
            let descriptors = match fs::read_dir(dir.join("fd")) {
                Ok(entries) => entries,
                Err(e) if gone(&e) => return Ok(()),
                Err(_) => return Err(UNKNOWN),
            };
            for fd in descriptors {
                check(fd.map_err(|_| UNKNOWN)?.path())?;
            }
            Ok(())
        };
        // A process exiting during inspection can briefly deny access before
        // disappearing. Retry only that read-only check, never a busy signal.
        for attempt in 0..3 {
            match inspect() {
                Ok(()) => break,
                Err(UNKNOWN) => match fs::read_to_string(dir.join("status")) {
                    // A container's PID 1 may leave exited Git helpers unreaped.
                    Ok(status)
                        if status.lines().any(|s| s.starts_with("State:\tZ "))
                            && status.lines().any(|s| s == "Threads:\t1")
                            && status.lines().any(|s| s == "FDSize:\t0") =>
                    {
                        break
                    }
                    Err(e) if gone(&e) => break,
                    _ if attempt < 2 => std::thread::sleep(Duration::from_millis(10)),
                    _ => return Err(UNKNOWN),
                },
                Err(reason) => return Err(reason),
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn probe(path: &Path) -> Result<(), &'static str> {
    use std::{fs, os::windows::fs::OpenOptionsExt};
    use windows_sys::Win32::{
        Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION},
        Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT},
    };

    // Probe each entry for conflicting open handles, releasing it immediately.
    // A directory handle alone cannot detect an active child file.
    let start = Instant::now();
    let mut pending = vec![path.to_owned()];
    while let Some(p) = pending.pop() {
        if start.elapsed() >= LIMIT {
            return Err(TIMEOUT);
        }
        let handle = fs::File::options()
            .read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&p)
            .map_err(|e| match e.raw_os_error().map(|v| v as u32) {
                Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION) => BUSY,
                _ => UNKNOWN,
            })?;
        let meta = handle.metadata().map_err(|_| UNKNOWN)?;
        drop(handle);
        if platform::link(&meta) || !(meta.is_dir() || meta.is_file()) {
            return Err(UNKNOWN);
        }
        if meta.is_dir() {
            for entry in fs::read_dir(p).map_err(|_| UNKNOWN)? {
                if start.elapsed() >= LIMIT {
                    return Err(TIMEOUT);
                }
                pending.push(entry.map_err(|_| UNKNOWN)?.path());
            }
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn probe(_: &Path) -> Result<(), &'static str> {
    Err(UNKNOWN)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    // A macOS open-file probe can still report a recently released fixture.
    // Only wait after closing our own handle. Live cleanup never retries BUSY.
    fn assert_released(path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match idle(path) {
                Ok(()) => return,
                Err(reason)
                    if cfg!(target_os = "macos") && reason == BUSY && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(reason) => panic!("fixture still in use after release: {reason}"),
            }
        }
    }

    #[test]
    fn open_descendant_blocks_only_its_own_location() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let target = root.join("sample");
        let other = root.join("sample other");
        fs::create_dir_all(target.join("nested")).unwrap();
        fs::create_dir(&other).unwrap();
        let path = target.join("nested/held.txt");
        fs::write(&path, b"fixture").unwrap();
        let held = fs::File::open(&path).unwrap();
        assert_eq!(idle(&target).unwrap_err(), BUSY);
        idle(&other).unwrap();
        drop(held);
        assert_released(&target);
    }

    #[cfg(unix)]
    #[test]
    fn child_working_directory_blocks_removal() {
        use std::process::{Command, Stdio};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let child_dir = root.join("terminal");
        fs::create_dir(&child_dir).unwrap();
        let mut child = Command::new("/bin/sh")
            .args(["-c", "read line"])
            .current_dir(child_dir)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let result = idle(&root);
        drop(child.stdin.take());
        child.wait().unwrap();
        assert_eq!(result.unwrap_err(), BUSY);
        assert_released(&root);
    }

    #[cfg(unix)]
    #[test]
    fn linked_ancestor_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("actual/target")).unwrap();
        std::os::unix::fs::symlink(root.join("actual"), root.join("alias")).unwrap();
        assert!(idle(&root.join("alias/target")).is_err());
        assert!(idle(&root.join("alias")).is_err());
    }
}
