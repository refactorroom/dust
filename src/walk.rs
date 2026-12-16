//! Callers decide whether to descend before we open a directory.
use crate::platform;
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) type Guard<'a> = Option<&'a dyn Fn(&Path) -> std::io::Result<()>>;

pub(crate) fn visit(
    root: &Path,
    cancel: &AtomicBool,
    enter: impl FnMut(&Path, &fs::Metadata) -> bool,
) -> Vec<String> {
    guarded(root, cancel, None, enter)
}

pub(crate) fn guarded(
    root: &Path,
    cancel: &AtomicBool,
    guard: Guard<'_>,
    mut enter: impl FnMut(&Path, &fs::Metadata) -> bool,
) -> Vec<String> {
    let mut pending = vec![root.to_owned()];
    let mut warnings = Vec::new();
    while let Some(path) = pending.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if !platform::local_path(&path) {
            warnings.push(format!("excluded {}", path.display()));
            continue;
        }
        if let Some(check) = guard {
            if let Err(e) = check(&path) {
                warnings.push(format!("{}: {e}", path.display()));
                continue;
            }
        }
        let meta = match path.symlink_metadata() {
            Ok(m) => m,
            Err(e) => {
                warnings.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        if platform::link(&meta) {
            if path == root || !meta.is_symlink() {
                warnings.push(format!("skipped link {}", path.display()))
            }
            continue;
        }
        if !enter(&path, &meta) || !meta.is_dir() || cancel.load(Ordering::Relaxed) {
            continue;
        }
        let children = match fs::read_dir(&path) {
            Ok(r) => r,
            Err(e) => {
                warnings.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        for child in children {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            match child {
                Ok(c) => pending.push(c.path()),
                Err(e) => warnings.push(format!("{}: {e}", path.display())),
            }
        }
    }
    warnings.sort();
    warnings
}
