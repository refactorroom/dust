#![allow(dead_code)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use walkdir::WalkDir;

use crate::cli::DeleteMode;

const SECONDS_PER_DAY: u64 = 86_400;
const BLOCKED_PREFIXES: &[&str] = &["/System", "/Applications", "/usr"];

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
    std::fs::canonicalize(path).map_err(|err| {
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
pub fn is_safe_to_delete(path: &Path) -> Result<PathBuf, DustError> {
    let home = resolve_home_dir(path)?;
    is_safe_to_delete_within(path, &home)
}

/// Validates that `path` canonicalizes inside `allowed_root` and is not on the safety blocklist.
pub fn is_safe_to_delete_within(path: &Path, allowed_root: &Path) -> Result<PathBuf, DustError> {
    let canonical_path = canonicalize_checked(path)?;

    if canonical_path == Path::new("/")
        || BLOCKED_PREFIXES
            .iter()
            .any(|prefix| canonical_path.starts_with(prefix))
    {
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

/// Returns the most recent modification time under `path`, skipping directory names in `skip_dirs`.
pub fn latest_mtime(path: &Path, skip_dirs: &[&str]) -> Option<SystemTime> {
    WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() > 0 && entry.file_type().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    return !skip_dirs.contains(&name);
                }
            }
            true
        })
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.metadata().ok())
        .filter_map(|meta| meta.modified().ok())
        .max()
}

/// Returns `true` if `path` has a latest modification time at least `days` days in the past.
pub fn is_older_than_days(path: &Path, days: u64, skip_dirs: &[&str]) -> bool {
    let Some(mtime) = latest_mtime(path, skip_dirs) else {
        return false;
    };
    let threshold = Duration::from_secs(days.saturating_mul(SECONDS_PER_DAY));
    SystemTime::now()
        .duration_since(mtime)
        .map(|elapsed| elapsed >= threshold)
        .unwrap_or(false)
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

/// Returns `true` if `cmd` resolves to an executable file on `PATH` (or directly if it contains a separator).
pub fn command_exists(cmd: &str) -> bool {
    if cmd.is_empty() {
        return false;
    }
    let cmd_path = Path::new(cmd);
    if cmd_path.components().count() > 1 {
        return is_executable_file(cmd_path);
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| is_executable_file(&dir.join(cmd)))
}

/// Runs `program` with `args` and returns its stdout on success.
pub fn run_command_capture(program: &str, args: &[&str]) -> Result<String, DustError> {
    let output = Command::new(program).args(args).output()?;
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
    let canon = is_safe_to_delete_within(path, allowed_root)?;
    let meta = std::fs::symlink_metadata(&canon)?;
    let size = if meta.is_dir() {
        dir_size(&canon)
    } else {
        meta.len()
    };

    match mode {
        DeleteMode::DryRun => Ok(size),
        DeleteMode::Trash => {
            trash::delete(&canon).map_err(|err| DustError::Trash(err.to_string()))?;
            Ok(size)
        }
        DeleteMode::Permanent => {
            if meta.is_dir() {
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
    let canon_dir = is_safe_to_delete_within(dir, allowed_root)?;
    let mut total_freed = 0u64;
    let mut first_err: Option<DustError> = None;
    let mut any_succeeded = false;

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

        match safe_delete_path_within(&entry.path(), mode, allowed_root) {
            Ok(freed) => {
                total_freed += freed;
                any_succeeded = true;
            }
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }

    if !any_succeeded {
        if let Some(err) = first_err {
            return Err(err);
        }
    }

    Ok(total_freed)
}

/// Safely cleans all entries inside `dir` within `$HOME` without removing `dir` itself.
pub fn safe_clean_dir_contents(dir: &Path, mode: DeleteMode) -> Result<u64, DustError> {
    let home = resolve_home_dir(dir)?;
    safe_clean_dir_contents_within(dir, mode, &home)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::DeleteMode;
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
        let link = home.path().join("escape");
        std::os::unix::fs::symlink("/System", &link).unwrap();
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

        let dry = safe_clean_dir_contents_within(&cache_dir, DeleteMode::DryRun, home.path())
            .unwrap();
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
        assert!(command_exists("sh"));
        assert!(!command_exists("definitely_nonexistent_dust_binary_xyz"));
        let out = run_command_capture("sh", &["-c", "printf hello"]).unwrap();
        assert_eq!(out, "hello");
    }

    #[test]
    fn latest_mtime_skips_excluded_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let skip = tmp.path().join("node_modules");
        std::fs::create_dir(&skip).unwrap();
        std::fs::write(skip.join("pkg.js"), b"x").unwrap();

        let src = tmp.path().join("src");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("main.rs"), b"fn main() {}").unwrap();

        assert!(latest_mtime(tmp.path(), &["node_modules"]).is_some());
        assert!(!is_older_than_days(tmp.path(), 1, &["node_modules"]));
    }
}
