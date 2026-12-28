//! Resolve a native Recycle Bin item to the original volume and file ID.
//! Never issue shell delete requests for a path supplied by a user or receipt.
use super::Verified;
use crate::{platform, policy};
use std::{
    ffi::OsString,
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};
use trash::{os_limited, TrashItem};
use windows::{
    core::PCWSTR,
    Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH},
    },
};

fn location(item: &TrashItem) -> Option<PathBuf> {
    let name: Vec<u16> = item.id.encode_wide().chain(Some(0)).collect();
    // SAFETY: os_limited::list has initialized COM on this thread. The parsing
    // name is NUL-terminated, and the shell-owned string is copied before free.
    unsafe {
        let shell: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None).ok()?;
        let raw = shell.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        if raw.is_null() {
            return None;
        }
        let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
        CoTaskMemFree(Some(raw.0.cast()));
        Some(platform::normalize_for_comparison(&path))
    }
}

pub(crate) fn valid_root(path: &Path) -> bool {
    let parts: Vec<_> = path.iter().filter_map(|p| p.to_str()).collect();
    matches!(parts.as_slice(), [_, _, root, sid, name]
        if root.eq_ignore_ascii_case("$Recycle.Bin") && sid.starts_with("S-1-") && name.starts_with("$R"))
}

pub(crate) fn locate(source: &Path, identity: (u64, u64)) -> io::Result<PathBuf> {
    let source = platform::normalize_for_comparison(source);
    let mut found = None;
    let items = os_limited::list().map_err(|e| io::Error::other(e.to_string()))?;
    for item in items {
        if platform::normalize_for_comparison(&item.original_path()) != source {
            continue;
        }
        let Some(path) = location(&item) else {
            continue;
        };
        if !valid_root(&path)
            || platform::validate_root(&path).is_err()
            || !policy::stamp(&path).is_ok_and(|s| s.dir && s.id == identity)
        {
            continue;
        }
        if found.is_some() {
            return Err(io::Error::other("ambiguous Recycle Bin entry"));
        }
        found = Some(path);
    }
    found.ok_or_else(|| io::Error::other("no matching local Recycle Bin entry"))
}

// The shell associates its $R entry with a sibling $I metadata file. Require
// both identities from the move. Never ask the shell to recursively purge a
// directory, even if an earlier check observed that it was empty.
fn info_path(path: &Path) -> io::Result<PathBuf> {
    let suffix = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("$R"))
        .filter(|s| !s.is_empty() && valid_root(path))
        .ok_or_else(|| io::Error::other("unsupported Recycle Bin entry"))?;
    Ok(path.with_file_name(format!("$I{suffix}")))
}

pub(super) fn info(path: &Path) -> io::Result<policy::Stamp> {
    let metadata = info_path(path)?;
    platform::validate_root(&metadata).map_err(io::Error::other)?;
    let stamp = policy::scoped_stamp(&metadata, true)?;
    if stamp.dir || stamp.links != 1 || stamp.len == 0 || stamp.len > 128 * 1024 {
        return Err(io::Error::other("unverified Recycle Bin metadata"));
    }
    Ok(stamp)
}

pub(super) fn purge(verified: &Verified) -> io::Result<String> {
    let tree = &verified.tree;
    let path = &tree.path;
    if policy::parents(path)? != tree.ancestors
        || info(path)? != verified.info
        || !tree.matches_tree(path)
    {
        return Err(io::Error::other("Recycle Bin entry changed"));
    }
    // FileDispositionInfo removes only empty directories. A new child blocks
    // removal of its parent and keeps the native recovery metadata in place.
    crate::execution::delete(tree, || false, |_| {})?;
    if !matches!(path.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        return Err(io::Error::other("cannot verify Recycle Bin deletion"));
    }
    let remove_metadata = || {
        if policy::parents(path)? != tree.ancestors || info(path)? != verified.info {
            return Err(io::Error::other("Recycle Bin metadata changed"));
        }
        crate::execution::remove(&info_path(path)?, &verified.info)
    };
    if remove_metadata().is_err() {
        return Ok("Deleted. Recycle Bin metadata changed or could not be removed.".into());
    }
    Ok("Permanently deleted.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_is_paired_only_with_a_recycle_bin_entry() {
        let parent = Path::new(r"C:\$Recycle.Bin\S-1-5-21-1001");
        assert_eq!(
            info_path(&parent.join("$R123.folder")).unwrap(),
            parent.join("$I123.folder")
        );
        assert!(info_path(&parent.join("$I123.folder")).is_err());
        assert!(info_path(Path::new(r"C:\Projects\$R123.folder")).is_err());
    }
}
