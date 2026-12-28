use crate::policy::{self, Snapshot};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(serde::Serialize, serde::Deserialize)]
struct Record {
    source: PathBuf,
    parent: (u64, u64),
    item: (u64, u64),
    timestamp: u128,
    status: String,
    receipt: Option<PathBuf>,
}
fn check(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(
            "unsafe or stale Trash reference, unsupported storage or destination occupied",
        ))
    }
}
fn data() -> io::Result<PathBuf> {
    dirs::data_local_dir()
        .filter(|p| p.is_absolute() && crate::platform::local_path(p))
        .ok_or_else(|| io::Error::other("missing local data directory"))
}
fn private(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    check(policy::stamp(dir)?.dir)?;
    policy::parents(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        check(dir.metadata()?.permissions().mode() & 0o077 == 0)?;
    }
    Ok(())
}
fn private_destination(s: &Snapshot, dir: &Path) -> io::Result<()> {
    // local checks each existing component before the first missing one.
    if let Err(error) = s.check_local(dir) {
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    private(dir)?;
    s.check_local(dir)
}
fn journal() -> io::Result<PathBuf> {
    Ok(data()?.join("dust/moves"))
}
fn create(p: &Path) -> io::Result<fs::File> {
    let mut opt = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.mode(0o600);
    }
    opt.write(true).create_new(true).open(p)
}
fn log(file: &mut fs::File, record: &Record) -> io::Result<()> {
    serde_json::to_writer(&mut *file, record)?;
    file.write_all(b"\n")?;
    file.sync_all()
}
pub(crate) fn move_item(s: &Snapshot) -> io::Result<String> {
    // Unit tests inject a mover through ConfirmedPlan::run.
    // Fail before creating a journal even if a policy test unexpectedly passes.
    if cfg!(test) {
        panic!("unit test reached the system Trash for {:?}", s.path);
    }
    let dir = journal()?;
    check(!dir.starts_with(&s.path))?;
    private_destination(s, &dir)?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let id = format!("{timestamp}-{}", std::process::id());
    let mut file = create(&dir.join(&id))?;
    let mut record = Record {
        source: s.path.clone(),
        parent: s.ancestors[0],
        item: s.entries[Path::new("")].id,
        timestamp,
        status: "pending".into(),
        receipt: None,
    };
    log(&mut file, &record)?;
    check(s.valid())?;
    match native(s, &id) {
        Err(e) => {
            record.status = "failed".into();
            let _ = log(&mut file, &record);
            Err(e)
        }
        Ok(receipt) => {
            record.status = "moved".into();
            record.receipt =
                receipt.filter(|p| policy::stamp(p).is_ok_and(|v| v.id == record.item));
            if let Err(e) = log(&mut file, &record) {
                return Ok(format!("journal failed after move: {e}"));
            }
            if restore_destination(&id).is_ok() {
                Ok(format!("dust restore {id}"))
            } else {
                Ok("use system Trash".into())
            }
        }
    }
}
#[cfg(windows)]
fn native(s: &Snapshot, _: &str) -> io::Result<Option<PathBuf>> {
    let p = &s.path;
    // Pinned trash 5.4.2 calls ITransferSource::RecycleItem, never DeleteItem.
    trash::delete(p).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(None)
}
#[cfg(target_os = "macos")]
fn native(s: &Snapshot, _: &str) -> io::Result<Option<PathBuf>> {
    let p = &s.path;
    use objc2_foundation::{NSFileManager, NSURL};
    let url =
        NSURL::from_directory_path(p).ok_or_else(|| io::Error::other("invalid native URL"))?;
    check(url.to_file_path().as_deref() == Some(p))?;
    let mut receipt = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut receipt))
        .map_err(|e| io::Error::other(e.to_string()))?;
    let receipt = receipt.and_then(|v| v.to_file_path());
    if let Some(ref moved) = receipt {
        if !s.matches_tree(moved) {
            // FileManager has already moved the item. Never unlink or blindly undo it.
            return Ok(None);
        }
    }
    Ok(receipt)
}
#[cfg(target_os = "linux")]
fn info(id: &str) -> io::Result<PathBuf> {
    Ok(data()?.join(format!("Trash/info/{id}.trashinfo")))
}
#[cfg(target_os = "linux")]
fn native(s: &Snapshot, id: &str) -> io::Result<Option<PathBuf>> {
    let p = &s.path;
    use std::os::unix::fs::MetadataExt;
    let root = data()?.join("Trash");
    check(!root.starts_with(p))?;
    for dir in [&root, &root.join("info"), &root.join("files")] {
        private_destination(s, dir)?;
        check(dir.metadata()?.dev() == p.metadata()?.dev())?
    }
    let dest = root.join("files").join(id);
    let path = encoded(p);
    let mut tm = std::mem::MaybeUninit::uninit();
    // SAFETY: localtime_r initializes tm on success.
    let time = unsafe {
        let now = libc::time(std::ptr::null_mut());
        check(!libc::localtime_r(&now, tm.as_mut_ptr()).is_null())?;
        tm.assume_init()
    };
    let meta = info(id)?;
    let mut f = create(&meta)?;
    let result = writeln!(
        f,
        "[Trash Info]\nPath={path}\nDeletionDate={:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        time.tm_year + 1900,
        time.tm_mon + 1,
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec
    )
    .and_then(|_| f.sync_all())
    .and_then(|_| check(s.valid()))
    .and_then(|_| s.check_local(&root.join("files")))
    .and_then(|_| exclusive(p, &dest));
    if let Err(e) = result {
        let _ = fs::remove_file(meta);
        return Err(e);
    }
    if !s.matches_tree(&dest) {
        exclusive(&dest, p)
            .map_err(|e| io::Error::other(format!("changed tree retained at {dest:?}: {e}")))?;
        let _ = fs::remove_file(meta);
        return Err(io::Error::other("tree changed while moving"));
    }
    Ok(Some(dest))
}
#[cfg(unix)]
pub(crate) fn exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(from.as_os_str().as_bytes())?;
    let b = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both paths are live NUL-terminated buffers. Never retry without EXCL.
    #[cfg(target_os = "macos")]
    let rc = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
#[cfg(unix)]
fn verified(id: &str) -> io::Result<(PathBuf, PathBuf)> {
    check(!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit() || b == b'-'))?;
    let dir = journal()?;
    check(dir.is_dir())?;
    private(&dir)?;
    let file = dir.join(id);
    check(!policy::stamp(&file)?.dir)?;
    let text = fs::read_to_string(file)?;
    let mut lines = text.lines();
    let pending: Record = serde_json::from_str(lines.next().unwrap_or_default())?;
    let r: Record = serde_json::from_str(lines.next().unwrap_or_default())?;
    check(
        lines.next().is_none()
            && pending.status == "pending"
            && pending.receipt.is_none()
            && pending.timestamp == r.timestamp
            && pending.source == r.source
            && pending.parent == r.parent
            && pending.item == r.item,
    )?;
    check(r.status == "moved" && id.starts_with(&format!("{}-", r.timestamp)))?;
    let from = r.receipt.ok_or_else(|| io::Error::other("no receipt"))?;
    #[cfg(target_os = "linux")]
    check(
        from == data()?.join("Trash/files").join(id)
            && !policy::stamp(&info(id)?)?.dir
            && fs::read_to_string(info(id)?)?
                .starts_with(&format!("[Trash Info]\nPath={}\n", encoded(&r.source))),
    )?;
    #[cfg(target_os = "macos")]
    check(from.parent() == dirs::home_dir().map(|h| h.join(".Trash")).as_deref())?;
    policy::parents(&from)?;
    let to = r.source;
    crate::platform::validate_root(&to).map_err(io::Error::other)?;
    check(
        !policy::protected(&to)
            && policy::stamp(&from)?.id == r.item
            && policy::parents(&to)?.first() == Some(&r.parent)
            && !to.try_exists()?
            && to.symlink_metadata().is_err(),
    )?;
    Ok((from, to))
}
#[cfg(windows)]
fn verified(_: &str) -> io::Result<(PathBuf, PathBuf)> {
    Err(io::Error::other("Use Recycle Bin to restore"))
}
pub fn restore_destination(id: &str) -> io::Result<PathBuf> {
    verified(id).map(|v| v.1)
}
pub fn restore(id: &str, expected: &Path) -> io::Result<()> {
    let (from, to) = verified(id)?;
    check(to == expected)?;
    #[cfg(unix)]
    exclusive(&from, &to)?;
    #[cfg(windows)]
    {
        let _ = from;
        Err(io::Error::other("No native receipt"))
    }
    #[cfg(target_os = "linux")]
    if let Ok(meta) = info(id) {
        let _ = fs::remove_file(meta);
    }
    #[cfg(unix)]
    Ok(())
}
#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn no_overwrite() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("trashed");
        let b = t.path().join("replacement");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        assert!(super::exclusive(&a, &b).is_err());
        assert!(a.exists() && b.exists());
    }
}

#[cfg(target_os = "linux")]
fn encoded(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut path = String::new();
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            path.push(b as char)
        } else {
            path.push_str(&format!("%{b:02X}"))
        }
    }
    path
}
