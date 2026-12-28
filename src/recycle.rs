use crate::policy::{self, Snapshot};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Record {
    pub source: PathBuf,
    parent: (u64, u64),
    pub item: (u64, u64),
    pub timestamp: u128,
    status: String,
    pub receipt: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<crate::trash_review::Proof>,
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
pub(crate) fn journal() -> io::Result<PathBuf> {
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
    // Unit tests inject a mover through ConfirmedPlan::run or move_using.
    // Fail before creating a journal even if a policy test unexpectedly passes.
    if cfg!(test) {
        panic!("unit test reached the system Trash for {:?}", s.path);
    }
    move_using(s, native)
}

fn move_using(
    s: &Snapshot,
    mover: impl FnOnce(&Snapshot, &str) -> io::Result<Option<PathBuf>>,
) -> io::Result<String> {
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
        proof: None,
    };
    log(&mut file, &record)?;
    check(s.valid())?;
    match mover(s, &id) {
        Err(e) => {
            record.status = "failed".into();
            let _ = log(&mut file, &record);
            Err(e)
        }
        Ok(receipt) => {
            record.status = "moved".into();
            record.receipt =
                receipt.filter(|p| policy::stamp(p).is_ok_and(|v| v.id == record.item));
            record.proof = crate::trash_review::proof(&id, &record, s).ok();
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
    // A failed lookup never changes a completed move into a deletion retry.
    Ok(crate::trash_review::windows::locate(&s.path, s.entries[Path::new("")].id).ok())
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
pub(crate) fn info(id: &str) -> io::Result<PathBuf> {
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
pub(crate) fn valid_id(id: &str) -> bool {
    id.split_once('-').is_some_and(|(stamp, pid)| {
        stamp.len() <= 39
            && pid.len() <= 10
            && !stamp.is_empty()
            && !pid.is_empty()
            && stamp.bytes().chain(pid.bytes()).all(|b| b.is_ascii_digit())
    })
}

pub(crate) fn read_small(path: &Path) -> io::Result<String> {
    let expected = policy::stamp(path)?;
    check(!expected.dir && expected.links == 1 && expected.len <= 128 * 1024)?;
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    check(meta.is_file() && crate::measure::identity(path, &meta)? == expected.id)?;
    let mut text = String::new();
    file.take(expected.len + 1).read_to_string(&mut text)?;
    check(text.len() as u64 == expected.len && policy::stamp(path)? == expected)?;
    Ok(text)
}

pub(crate) fn read_move(id: &str) -> io::Result<Record> {
    check(valid_id(id))?;
    let dir = journal()?;
    check(dir.is_dir())?;
    private(&dir)?;
    let file = dir.join(id);
    let text = read_small(&file)?;
    let mut lines = text.lines();
    let pending: Record = serde_json::from_str(lines.next().unwrap_or_default())?;
    let r: Record = serde_json::from_str(lines.next().unwrap_or_default())?;
    check(
        lines.next().is_none()
            && pending.status == "pending"
            && pending.receipt.is_none()
            && pending.proof.is_none()
            && pending.timestamp == r.timestamp
            && pending.source == r.source
            && pending.parent == r.parent
            && pending.item == r.item,
    )?;
    check(r.status == "moved" && id.starts_with(&format!("{}-", r.timestamp)))?;
    Ok(r)
}

pub(crate) fn trash_path(id: &str, r: &Record) -> io::Result<PathBuf> {
    let from = r
        .receipt
        .clone()
        .ok_or_else(|| io::Error::other("no receipt"))?;
    check(valid_id(id) && from.file_name().is_some() && r.source.is_absolute())?;
    #[cfg(target_os = "macos")]
    check(from.parent() == dirs::home_dir().map(|h| h.join(".Trash")).as_deref())?;
    #[cfg(target_os = "linux")]
    check(from == data()?.join("Trash/files").join(id))?;
    #[cfg(windows)]
    check(crate::trash_review::windows::valid_root(&from))?;
    // A receipt can outlive its entry. Allow inventory to distinguish a
    // missing leaf from an unsafe parent before verifying the item itself.
    let parent = from
        .parent()
        .ok_or_else(|| io::Error::other("missing Trash parent"))?;
    crate::platform::validate_root(parent).map_err(io::Error::other)?;
    policy::parents(&from)?;
    Ok(from)
}

pub(crate) fn verified_trash(id: &str, r: &Record) -> io::Result<PathBuf> {
    let from = trash_path(id, r)?;
    crate::platform::validate_root(&from).map_err(io::Error::other)?;
    #[cfg(target_os = "linux")]
    {
        policy::parents(&info(id)?)?;
        check(
            read_small(&info(id)?)?
                .starts_with(&format!("[Trash Info]\nPath={}\n", encoded(&r.source))),
        )?;
    }
    #[cfg(windows)]
    check(crate::trash_review::windows::locate(&r.source, r.item)? == from)?;
    check(policy::stamp(&from)?.id == r.item)?;
    Ok(from)
}

#[cfg(unix)]
fn verified(id: &str) -> io::Result<(PathBuf, PathBuf)> {
    let r = read_move(id)?;
    let from = verified_trash(id, &r)?;
    let to = r.source;
    crate::platform::validate_root(&to).map_err(io::Error::other)?;
    check(
        !policy::protected(&to)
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
    use super::*;
    use crate::trash_review::{list, preview};

    // Isolate every journal and Trash directory from the developer's account.
    // FileManager uses the signed-in user's Trash even with a temporary HOME.
    #[cfg(target_os = "macos")]
    fn move_fixture(s: &Snapshot, id: &str) -> io::Result<Option<PathBuf>> {
        let trash = std::env::current_dir()?.join(".Trash");
        private(&trash)?;
        let dest = trash.join(id);
        exclusive(&s.path, &dest)?;
        Ok(Some(dest))
    }
    #[cfg(target_os = "linux")]
    use super::native as move_fixture;

    fn fixture(name: &str) -> (String, PathBuf, PathBuf) {
        let project = std::env::current_dir().unwrap().join(name);
        let source = project.join("target");
        fs::create_dir_all(source.join("debug")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        let file = source.join("debug/a.rlib");
        fs::write(&file, "output").unwrap();
        fs::hard_link(file, source.join("debug/b.rlib")).unwrap();
        let snap = Snapshot::project(&source, &project, &[]).unwrap();
        let result = move_using(&snap, move_fixture).unwrap();
        let id = result.strip_prefix("dust restore ").unwrap().to_owned();
        let dest = read_move(&id).unwrap().receipt.unwrap();
        #[cfg(target_os = "macos")]
        assert_eq!(
            dest,
            std::env::current_dir().unwrap().join(".Trash").join(&id)
        );
        #[cfg(target_os = "linux")]
        assert_eq!(
            dest,
            std::env::current_dir()
                .unwrap()
                .join("data/Trash/files")
                .join(&id)
        );
        (id, source, dest)
    }

    #[test]
    fn selected_trash_only() {
        let cwd = std::env::current_dir().unwrap();
        if std::env::var_os("DUST_TEST_TRASH_HOME").as_deref() != Some(cwd.as_os_str()) {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path().canonicalize().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(&home)
                .env("HOME", &home)
                .env("DUST_TEST_TRASH_HOME", &home)
                .env("XDG_DATA_HOME", home.join("data"))
                .env("DUST_CONFIG_PATH", home.join("config.toml"))
                .args([
                    "--exact",
                    "recycle::tests::selected_trash_only",
                    "--nocapture",
                ])
                .output()
                .unwrap();
            assert!(
                child.status.success()
                    && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
                "{child:?}"
            );
            return;
        }
        assert!(journal().unwrap().starts_with(&cwd));
        assert_eq!(dirs::home_dir().unwrap(), cwd);
        assert!(list().unwrap().items.is_empty());
        assert!(preview(&[]).is_err());
        for id in ["..", "/tmp", "all", "1/2", "1-2-3", "*"] {
            assert!(preview(&[id.into()]).is_err());
        }
        let (a, original, first) = fixture("first folder");
        let (b, _, second) = fixture("unselected");
        let (c, _, third) = fixture("changed");
        let (d, _, fourth) = fixture("second selection");
        let unrelated = first.parent().unwrap().join("unrelated");
        fs::write(&unrelated, "keep").unwrap();
        assert!(preview(&[a.clone(), a.clone()]).is_err());
        let rows = list().unwrap().items;
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|item| item.bytes == 6));
        let canceled = preview(std::slice::from_ref(&a)).unwrap();
        drop(canceled);
        assert!(first.is_dir());
        // The source may have been rebuilt after the move. Leave it alone.
        fs::create_dir(&original).unwrap();
        fs::write(original.join("replacement"), "keep").unwrap();
        let review = preview(&[a.clone(), c.clone(), d]).unwrap();
        fs::write(third.join("late"), "keep").unwrap();
        let report = review.confirm().unwrap();
        assert!(report.before.is_some() && report.after.is_some());
        assert_eq!(
            report
                .outcomes
                .iter()
                .map(|r| r.status.as_str())
                .collect::<Vec<_>>(),
            ["deleted", "skipped", "deleted"],
            "{report:?}"
        );
        assert!(!first.exists() && !fourth.exists());
        assert_eq!(fs::read(third.join("late")).unwrap(), b"keep");
        assert_eq!(fs::read(original.join("replacement")).unwrap(), b"keep");
        assert_eq!(fs::read(unrelated).unwrap(), b"keep");
        assert!(second.is_dir());
        assert!(preview(std::slice::from_ref(&a)).is_err());
        assert!(preview(&[c]).is_err());
        assert_eq!(list().unwrap().items.len(), 1);
        #[cfg(target_os = "linux")]
        assert!(!info(&a).unwrap().exists() && info(&b).unwrap().is_file());

        let review = preview(std::slice::from_ref(&b)).unwrap();
        let path = crate::default_config_path().unwrap();
        fs::write(
            &path,
            format!("pins = [{}]", serde_json::to_string(&second).unwrap()),
        )
        .unwrap();
        assert_eq!(review.confirm().unwrap().outcomes[0].status, "skipped");
        fs::write(path, "").unwrap();
        let review = preview(std::slice::from_ref(&b)).unwrap();
        let backup = cwd.join("saved");
        fs::rename(&second, &backup).unwrap();
        std::os::unix::fs::symlink(&backup, &second).unwrap();
        assert_eq!(review.confirm().unwrap().outcomes[0].status, "skipped");
        assert!(backup.join("debug/a.rlib").exists());
        assert!(preview(&[b]).is_err());
        // Same length and restored mtime must not hide an edit made in Trash.
        let (edited, _, dest) = fixture("edited");
        let active = preview(std::slice::from_ref(&edited)).unwrap();
        let path = dest.join("debug/a.rlib");
        let modified = path.metadata().unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::write(&path, "edited").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(active.confirm().unwrap().outcomes[0].status, "skipped");
        assert!(preview(&[edited]).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"edited");

        let (tampered, _, dest) = fixture("tampered");
        let file = journal().unwrap().join(&tampered);
        let lines = fs::read_to_string(&file).unwrap();
        let mut records: Vec<Record> = lines
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let other = cwd.join("not-in-trash");
        fs::rename(&dest, &other).unwrap();
        records[1].receipt = Some(other.clone());
        fs::write(
            &file,
            format!(
                "{}\n{}\n",
                serde_json::to_string(&records[0]).unwrap(),
                serde_json::to_string(&records[1]).unwrap()
            ),
        )
        .unwrap();
        assert!(preview(&[tampered]).is_err());
        assert!(other.join("debug/a.rlib").exists());

        let (old, source, dest) = fixture("legacy");
        let file = journal().unwrap().join(&old);
        let lines = fs::read_to_string(&file).unwrap();
        let mut records: Vec<Record> = lines
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        records[1].proof = None;
        fs::write(
            &file,
            format!(
                "{}\n{}\n",
                serde_json::to_string(&records[0]).unwrap(),
                serde_json::to_string(&records[1]).unwrap()
            ),
        )
        .unwrap();
        assert!(preview(std::slice::from_ref(&old)).is_err());
        assert!(dest.exists());
        restore(&old, &source).unwrap();
        assert!(source.join("debug/a.rlib").is_file());
    }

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
