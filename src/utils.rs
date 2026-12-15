use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use walkdir::WalkDir;

use crate::platform::{
    is_blocked_path, is_blocked_system_path, normalize_for_comparison, remove_symlink_path,
    resolve_command_path, strip_trailing_separators,
};
use crate::DeleteMode;

const SECONDS_PER_DAY: u64 = 86_400;

/// Errors produced by safety checks, filesystem operations, and external commands.
#[derive(Debug, thiserror::Error)]
pub enum DustError {
    #[error("refusing to operate on blocked path: {0}")]
    BlockedPath(PathBuf),

    #[error("path is outside allowed user directory: {0}")]
    OutsideHome(PathBuf),

    #[error("path not found: {0}")]
    NotFound(PathBuf),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("failed to move path to Trash: {0}")]
    Trash(String),

    #[error("command failed: {0}")]
    CommandFailed(String),
}

fn canonicalize_checked(path: &Path) -> Result<PathBuf, DustError> {
    std::fs::canonicalize(path)
        .map(|canon| normalize_for_comparison(&canon))
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                DustError::NotFound(path.to_path_buf())
            } else {
                DustError::Io(err)
            }
        })
}

fn resolve_home_dir(for_path: &Path) -> Result<PathBuf, DustError> {
    dirs::home_dir().ok_or_else(|| DustError::OutsideHome(for_path.to_path_buf()))
}

/// Validates that `path` is safe to delete within the current user's `$HOME` directory.
#[allow(dead_code)]
pub fn is_safe_to_delete(path: &Path) -> Result<PathBuf, DustError> {
    let home = resolve_home_dir(path)?;
    is_safe_to_delete_within(path, &home)
}

/// Validates that `path` canonicalizes inside `allowed_root` and is not on the safety blocklist.
pub fn is_safe_to_delete_within(path: &Path, allowed_root: &Path) -> Result<PathBuf, DustError> {
    let canonical_path = canonicalize_checked(path)?;

    if is_blocked_path(&canonical_path) {
        return Err(DustError::BlockedPath(canonical_path));
    }

    let canonical_root = canonicalize_checked(allowed_root)?;
    if canonical_path == canonical_root {
        return Err(DustError::BlockedPath(canonical_path));
    }

    if !canonical_path.starts_with(&canonical_root) {
        return Err(DustError::OutsideHome(canonical_path));
    }

    Ok(canonical_path)
}

fn validate_symlink_within(path: &Path, allowed_root: &Path) -> Result<PathBuf, DustError> {
    let file_name = path
        .file_name()
        .ok_or_else(|| DustError::BlockedPath(path.to_path_buf()))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let canonical_parent = canonicalize_checked(parent)?;
    if is_blocked_system_path(&canonical_parent) {
        return Err(DustError::BlockedPath(canonical_parent));
    }

    let link_path = canonical_parent.join(file_name);
    if is_blocked_path(&link_path) {
        return Err(DustError::BlockedPath(link_path));
    }

    let canonical_root = canonicalize_checked(allowed_root)?;
    if !canonical_parent.starts_with(&canonical_root) {
        return Err(DustError::OutsideHome(link_path));
    }

    Ok(link_path)
}

/// Computes the total size in bytes of regular files under `path` without following symlinks.
pub fn dir_size(path: &Path) -> u64 {
    WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.metadata().ok())
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .sum()
}

fn latest(
    path: &Path,
    skip_dirs: &[&str],
    cancel: &std::sync::atomic::AtomicBool,
    warnings: &mut Vec<String>,
) -> Option<SystemTime> {
    let mut latest = None;
    let before = warnings.len();
    let errors = crate::walk::visit(path, cancel, |p, meta| {
        if p != path
            && meta.is_dir()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| skip_dirs.contains(&n))
        {
            return false;
        }
        match meta.modified() {
            Ok(t) => latest = latest.max(Some(t)),
            Err(e) => warnings.push(format!("{}: {e}", p.display())),
        }
        true
    });
    warnings.extend(errors);
    if warnings.len() != before || cancel.load(std::sync::atomic::Ordering::Relaxed) {
        None
    } else {
        latest
    }
}
#[cfg(test)]
pub(crate) fn latest_mtime(path: &Path, skip_dirs: &[&str]) -> Option<SystemTime> {
    latest(path, skip_dirs, &false.into(), &mut vec![])
}
#[cfg(test)]
fn is_older_than_days(path: &Path, days: u64, skip_dirs: &[&str]) -> bool {
    inactive(path, days, skip_dirs, &false.into(), &mut vec![])
}
pub(crate) fn inactive(
    path: &Path,
    days: u64,
    skip_dirs: &[&str],
    cancel: &std::sync::atomic::AtomicBool,
    warnings: &mut Vec<String>,
) -> bool {
    latest(path, skip_dirs, cancel, warnings)
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age >= Duration::from_secs(days.saturating_mul(SECONDS_PER_DAY)))
}

/// Returns `true` if `cmd` resolves to an executable file on `PATH` (or directly if it contains a separator).
pub fn command_exists(cmd: &str) -> bool {
    resolve_command_path(cmd).is_some()
}

/// Runs `program` with `args` and returns its stdout on success.
pub fn run_command_capture(program: &str, args: &[&str]) -> Result<String, DustError> {
    let executable = resolve_command_path(program).unwrap_or_else(|| PathBuf::from(program));
    let output = Command::new(&executable).args(args).output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("{program} exited with status {}", output.status)
        } else {
            format!("{program} exited with status {}: {stderr}", output.status)
        };
        return Err(DustError::CommandFailed(detail));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Runs `program` with `args` and returns its stdout on success, killing and reaping the child if `timeout` elapses.
pub fn run_command_capture_with_timeout(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<String, DustError> {
    let executable = resolve_command_path(program).unwrap_or_else(|| PathBuf::from(program));
    let mut child = Command::new(&executable)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            pipe.read_to_end(&mut buf)?;
        }
        Ok(buf)
    });
    let stderr_handle = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            pipe.read_to_end(&mut buf)?;
        }
        Ok(buf)
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None => {
                let elapsed = start.elapsed();
                if elapsed >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(DustError::CommandFailed("timed out".to_string()));
                }
                let remaining = timeout.saturating_sub(elapsed);
                std::thread::sleep(remaining.min(Duration::from_millis(25)));
            }
        }
    };

    let stdout = stdout_handle
        .join()
        .map_err(|_| DustError::CommandFailed(format!("{program} stdout reader panicked")))??;
    let stderr = stderr_handle
        .join()
        .map_err(|_| DustError::CommandFailed(format!("{program} stderr reader panicked")))??;

    if !status.success() {
        let stderr_str = String::from_utf8_lossy(&stderr).trim().to_string();
        let detail = if stderr_str.is_empty() {
            format!("{program} exited with status {status}")
        } else {
            format!("{program} exited with status {status}: {stderr_str}")
        };
        return Err(DustError::CommandFailed(detail));
    }

    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

/// Safely deletes or previews `path` within `$HOME` according to `mode`, returning bytes freed (or would-be freed).
pub fn safe_delete_path(path: &Path, mode: DeleteMode) -> Result<u64, DustError> {
    let home = resolve_home_dir(path)?;
    safe_delete_path_within(path, mode, &home)
}

/// Safely deletes or previews `path` within `allowed_root` according to `mode`, returning bytes freed.
pub fn safe_delete_path_within(
    path: &Path,
    mode: DeleteMode,
    allowed_root: &Path,
) -> Result<u64, DustError> {
    let normalized = strip_trailing_separators(path);
    let path = normalized.as_path();

    let meta = std::fs::symlink_metadata(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            DustError::NotFound(path.to_path_buf())
        } else {
            DustError::Io(err)
        }
    })?;

    if meta.file_type().is_symlink() {
        let link_path = validate_symlink_within(path, allowed_root)?;
        match mode {
            DeleteMode::DryRun => return Ok(0),
            DeleteMode::Trash => {
                trash::delete(&link_path).map_err(|err| DustError::Trash(err.to_string()))?;
                return Ok(0);
            }
            DeleteMode::Permanent => {
                remove_symlink_path(&link_path)?;
                return Ok(0);
            }
        }
    }

    let canon = is_safe_to_delete_within(path, allowed_root)?;
    let canon_meta = std::fs::symlink_metadata(&canon)?;
    let size = if canon_meta.is_dir() {
        dir_size(&canon)
    } else {
        canon_meta.len()
    };

    match mode {
        DeleteMode::DryRun => Ok(size),
        DeleteMode::Trash => {
            trash::delete(&canon).map_err(|err| DustError::Trash(err.to_string()))?;
            Ok(size)
        }
        DeleteMode::Permanent => {
            if canon_meta.is_dir() {
                std::fs::remove_dir_all(&canon)?;
            } else {
                std::fs::remove_file(&canon)?;
            }
            Ok(size)
        }
    }
}

/// Safely cleans all entries inside `dir` within `allowed_root` without removing `dir` itself.
pub fn safe_clean_dir_contents_within(
    dir: &Path,
    mode: DeleteMode,
    allowed_root: &Path,
) -> Result<u64, DustError> {
    safe_clean_matching_contents(dir, mode, allowed_root, |_| true)
}

pub(crate) fn safe_clean_matching_contents(
    dir: &Path,
    mode: DeleteMode,
    allowed_root: &Path,
    include: impl Fn(&std::ffi::OsStr) -> bool,
) -> Result<u64, DustError> {
    let canon_dir = is_safe_to_delete_within(dir, allowed_root)?;
    let mut total_freed = 0u64;
    let mut first_err: Option<DustError> = None;

    for entry_res in std::fs::read_dir(&canon_dir)? {
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(DustError::Io(err));
                }
                continue;
            }
        };

        if !include(&entry.file_name()) {
            continue;
        }
        match safe_delete_path_within(&entry.path(), mode, allowed_root) {
            Ok(freed) => {
                total_freed += freed;
            }
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }

    if let Some(err) = first_err {
        return Err(err);
    }

    Ok(total_freed)
}

/// Safely cleans all entries inside `dir` within `$HOME` without removing `dir` itself.
#[allow(dead_code)]
pub fn safe_clean_dir_contents(dir: &Path, mode: DeleteMode) -> Result<u64, DustError> {
    let home = resolve_home_dir(dir)?;
    safe_clean_dir_contents_within(dir, mode, &home)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::test_helpers::{create_dir_symlink, create_file_symlink};
    use crate::DeleteMode;
    use std::path::Path;

    #[test]
    fn blocklist_rejects_system_paths_root_and_home() {
        let home = tempfile::tempdir().unwrap();
        assert!(is_safe_to_delete_within(Path::new("/"), home.path()).is_err());
        assert!(is_safe_to_delete_within(Path::new("/System"), home.path()).is_err());
        assert!(is_safe_to_delete_within(Path::new("/Applications"), home.path()).is_err());
        assert!(is_safe_to_delete_within(Path::new("/usr"), home.path()).is_err());
        assert!(is_safe_to_delete_within(home.path(), home.path()).is_err());
    }

    #[test]
    fn symlink_escape_outside_home_is_rejected() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = home.path().join("escape");
        create_dir_symlink(outside.path(), &link).unwrap();
        assert!(is_safe_to_delete_within(&link, home.path()).is_err());
    }

    #[test]
    fn dir_size_counts_nested_files_and_skips_unreadable() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.bin"), vec![0u8; 1024]).unwrap();
        let sub = tmp.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("b.bin"), vec![0u8; 512]).unwrap();
        assert_eq!(dir_size(tmp.path()), 1536);
    }

    #[test]
    fn safe_delete_dry_run_preserves_files_and_permanent_removes_them() {
        let home = tempfile::tempdir().unwrap();
        let target = home.path().join("cache");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("data"), vec![1u8; 256]).unwrap();

        let dry = safe_delete_path_within(&target, DeleteMode::DryRun, home.path()).unwrap();
        assert_eq!(dry, 256);
        assert!(target.exists());

        let freed = safe_delete_path_within(&target, DeleteMode::Permanent, home.path()).unwrap();
        assert_eq!(freed, 256);
        assert!(!target.exists());
    }

    #[test]
    fn safe_clean_dir_contents_keeps_parent_dir_and_removes_children() {
        let home = tempfile::tempdir().unwrap();
        let cache_dir = home.path().join("caches");
        std::fs::create_dir(&cache_dir).unwrap();
        std::fs::write(cache_dir.join("one.bin"), vec![0u8; 128]).unwrap();
        let nested = cache_dir.join("nested");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(nested.join("two.bin"), vec![0u8; 64]).unwrap();

        let dry =
            safe_clean_dir_contents_within(&cache_dir, DeleteMode::DryRun, home.path()).unwrap();
        assert_eq!(dry, 192);
        assert!(cache_dir.exists());
        assert!(nested.exists());

        let freed =
            safe_clean_dir_contents_within(&cache_dir, DeleteMode::Permanent, home.path()).unwrap();
        assert_eq!(freed, 192);
        assert!(cache_dir.exists());
        assert_eq!(std::fs::read_dir(&cache_dir).unwrap().count(), 0);
    }

    #[test]
    fn command_exists_and_capture_work_for_standard_tools() {
        assert!(!command_exists("definitely_nonexistent_dust_binary_xyz"));
        #[cfg(unix)]
        {
            assert!(command_exists("sh"));
            let out = run_command_capture("sh", &["-c", "printf hello"]).unwrap();
            assert_eq!(out, "hello");
        }
        #[cfg(windows)]
        {
            assert!(command_exists("cmd"));
            let out = run_command_capture("cmd", &["/C", "echo hello"]).unwrap();
            assert_eq!(out.trim(), "hello");
        }
    }

    #[test]
    fn run_command_capture_with_timeout_captures_output_and_kills_stalled_child() {
        #[cfg(unix)]
        {
            let out = run_command_capture_with_timeout(
                "sh",
                &["-c", "printf ok"],
                Duration::from_secs(2),
            )
            .unwrap();
            assert_eq!(out, "ok");

            let err = run_command_capture_with_timeout(
                "sh",
                &["-c", "printf nope >&2; exit 2"],
                Duration::from_secs(2),
            )
            .unwrap_err();
            assert!(matches!(err, DustError::CommandFailed(ref msg) if msg.contains("nope")));

            let start = Instant::now();
            let timeout_err = run_command_capture_with_timeout(
                "sh",
                &["-c", "sleep 5"],
                Duration::from_millis(100),
            )
            .unwrap_err();
            assert!(
                matches!(timeout_err, DustError::CommandFailed(ref msg) if msg == "timed out"),
                "unexpected error: {timeout_err}"
            );
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "timeout took too long: {:?}",
                start.elapsed()
            );
        }
        #[cfg(windows)]
        {
            let out =
                run_command_capture_with_timeout("cmd", &["/C", "echo ok"], Duration::from_secs(2))
                    .unwrap();
            assert_eq!(out.trim(), "ok");
        }
    }

    #[test]
    fn latest_mtime_skips_excluded_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("main.rs"), b"fn main() {}").unwrap();

        let skip = tmp.path().join("node_modules");
        std::fs::create_dir(&skip).unwrap();

        let before_pkg = latest_mtime(tmp.path(), &["node_modules"]).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(skip.join("pkg.js"), b"x").unwrap();

        let with_skip = latest_mtime(tmp.path(), &["node_modules"]).unwrap();
        assert_eq!(with_skip, before_pkg);

        let without_skip = latest_mtime(tmp.path(), &[]).unwrap();
        assert!(without_skip > with_skip);
        assert!(!is_older_than_days(tmp.path(), 1, &["node_modules"]));
    }

    #[cfg(unix)]
    #[test]
    fn safe_clean_dir_contents_returns_err_on_partial_failure_after_cleaning_siblings() {
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().unwrap();
        let cache_dir = home.path().join("caches");
        std::fs::create_dir(&cache_dir).unwrap();

        let removable = cache_dir.join("removable.bin");
        std::fs::write(&removable, vec![0u8; 64]).unwrap();

        let locked_dir = cache_dir.join("locked");
        std::fs::create_dir(&locked_dir).unwrap();
        std::fs::write(locked_dir.join("inner.bin"), b"keep").unwrap();
        std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

        let err = safe_clean_dir_contents_within(&cache_dir, DeleteMode::Permanent, home.path())
            .unwrap_err();
        std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert!(matches!(err, DustError::Io(_)));
        assert!(!removable.exists());
        assert!(locked_dir.join("inner.bin").exists());
    }

    #[test]
    fn safe_delete_strips_trailing_slash_before_symlink_metadata() {
        let home = tempfile::tempdir().unwrap();
        let target = home.path().join("real_dir");
        std::fs::create_dir(&target).unwrap();
        let keep = target.join("keep.txt");
        std::fs::write(&keep, b"important").unwrap();

        let link = home.path().join("dir_link");
        create_dir_symlink(&target, &link).unwrap();
        let link_with_slash = PathBuf::from(format!("{}/", link.display()));

        let freed =
            safe_delete_path_within(&link_with_slash, DeleteMode::Permanent, home.path()).unwrap();
        assert_eq!(freed, 0);
        assert!(link.symlink_metadata().is_err());
        assert!(keep.exists());
    }

    #[test]
    fn safe_delete_unlinks_symlink_without_deleting_target_inside_home() {
        let home = tempfile::tempdir().unwrap();
        let target_dir = home.path().join("project");
        std::fs::create_dir(&target_dir).unwrap();
        let target_file = target_dir.join("important.txt");
        std::fs::write(&target_file, b"keep me").unwrap();

        let cache_dir = home.path().join("cache");
        std::fs::create_dir(&cache_dir).unwrap();
        let link = cache_dir.join("project_link");
        create_dir_symlink(&target_dir, &link).unwrap();

        let freed =
            safe_clean_dir_contents_within(&cache_dir, DeleteMode::Permanent, home.path()).unwrap();
        assert_eq!(freed, 0);
        assert!(link.symlink_metadata().is_err());
        assert!(target_dir.exists());
        assert!(target_file.exists());
    }

    #[test]
    fn safe_delete_unlinks_dangling_symlink_without_not_found() {
        let home = tempfile::tempdir().unwrap();
        let missing_target = home.path().join("does_not_exist");
        let link = home.path().join("dangling_link");
        create_file_symlink(&missing_target, &link).unwrap();

        let dry = safe_delete_path_within(&link, DeleteMode::DryRun, home.path()).unwrap();
        assert_eq!(dry, 0);
        assert!(link.symlink_metadata().is_ok());

        let freed = safe_delete_path_within(&link, DeleteMode::Permanent, home.path()).unwrap();
        assert_eq!(freed, 0);
        assert!(link.symlink_metadata().is_err());
    }

    #[test]
    fn validate_symlink_within_allows_direct_child_of_home_and_rejects_blocked_or_outside() {
        if let Some(home) = dirs::home_dir() {
            let direct_child = home.join(".dust-symlink-parent-home-check");
            let validated = validate_symlink_within(&direct_child, &home).unwrap();
            let canon_home = canonicalize_checked(&home).unwrap();
            assert_eq!(
                validated,
                canon_home.join(".dust-symlink-parent-home-check")
            );

            if let Some(home_parent) = home.parent() {
                let err = validate_symlink_within(&home, home_parent).unwrap_err();
                assert!(matches!(err, DustError::BlockedPath(_)));
            }
        }

        let allowed = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_link = outside.path().join("escape_link");
        let err = validate_symlink_within(&outside_link, allowed.path()).unwrap_err();
        assert!(matches!(err, DustError::OutsideHome(_)));

        #[cfg(unix)]
        {
            let root_child = Path::new("/dust-root-link");
            let err = validate_symlink_within(root_child, allowed.path()).unwrap_err();
            assert!(matches!(err, DustError::BlockedPath(_)));
        }
    }
}
