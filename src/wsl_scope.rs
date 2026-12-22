//! WSL cache discovery must stay on the distribution's root mount.
use crate::{policy, Plan, ScanReport};
use std::{io, path::Path, sync::atomic::AtomicBool};

fn check(
    path: &Path,
    mount: impl Fn(&Path) -> io::Result<u64>,
    link: impl Fn(&Path) -> io::Result<bool>,
) -> io::Result<()> {
    crate::platform::validate_root(path).map_err(io::Error::other)?;
    let root = mount(Path::new("/"))?;
    let mut part = std::path::PathBuf::from("/");
    for component in path.components().skip(1) {
        part.push(component);
        if mount(&part)? != root || link(&part)? {
            return Err(io::Error::other(format!(
                "excluded mount or link at {}",
                part.display()
            )));
        }
    }
    Ok(())
}

pub(crate) fn local(path: &Path) -> io::Result<()> {
    check(path, policy::mount_id, |p| {
        Ok(p.symlink_metadata()?.is_symlink())
    })
}

// Distribution packages often link /usr/bin launchers into /usr/lib.
// Resolve each component before following the next, including ".." inside
// relative link targets. Never canonicalize across a mount, even transiently.
pub(crate) fn launcher(path: &Path) -> io::Result<std::path::PathBuf> {
    use std::path::{Component, PathBuf};
    crate::platform::validate_root(path).map_err(io::Error::other)?;
    let root = policy::mount_id(Path::new("/"))?;
    let mut resolved = PathBuf::new();
    let mut pending = path.to_owned();
    for _ in 0..=40 {
        let mut parts = pending.components();
        loop {
            match parts.next() {
                None => return Ok(resolved),
                Some(Component::ParentDir) => {
                    resolved.pop();
                }
                Some(Component::Normal(name)) => {
                    resolved.push(name);
                    if policy::mount_id(&resolved)? != root {
                        return Err(io::Error::other("excluded launcher mount"));
                    }
                    if resolved.symlink_metadata()?.is_symlink() {
                        let target = resolved.read_link()?;
                        resolved.pop();
                        pending = target.join(parts.as_path());
                        break;
                    }
                }
                Some(component) => resolved.push(component),
            }
        }
    }
    Err(io::Error::other("too many launcher links"))
}

fn config() -> io::Result<crate::DustConfig> {
    let path = crate::default_config_path()
        .ok_or_else(|| io::Error::other("missing WSL configuration directory"))?;
    let config = match local(&path) {
        Ok(()) if path.is_file() => crate::load_config_from(&path).map_err(io::Error::other)?,
        Ok(()) => return Err(io::Error::other("invalid WSL configuration file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => crate::DustConfig::default(),
        Err(e) => return Err(e),
    };
    Ok(config)
}

impl Plan {
    /// Inspect distribution-local global caches using the Linux user's pins.
    pub fn wsl_globals(cancel: &AtomicBool) -> io::Result<(Plan, ScanReport)> {
        let home = crate::providers::home(Some(&local))?;
        let config = config()?;
        let (plan, report) = Self::measured_globals(cancel, &home, Some(&local));
        Ok((plan.with_exclusions(&config.exclude), report))
    }
}

fn root_used() -> Option<u64> {
    let mut stats = std::mem::MaybeUninit::uninit();
    // SAFETY: the root string is NUL terminated and statvfs initializes stats on success.
    let stats = unsafe {
        if libc::statvfs(c"/".as_ptr(), stats.as_mut_ptr()) != 0 {
            return None;
        }
        stats.assume_init()
    };
    // f_frsize is c_ulong, whose width depends on the Linux target.
    #[allow(clippy::useless_conversion)]
    let unit = u64::from(stats.f_frsize);
    (unit != 0)
        .then_some(stats.f_blocks.checked_sub(stats.f_bfree)?)?
        .checked_mul(unit)
}

fn cache_guard<'a>(
    pins: &'a [std::path::PathBuf],
    check: impl Fn(&Path) -> io::Result<()> + 'a,
) -> impl Fn(&Path) -> io::Result<()> + 'a {
    move |path| {
        if pins.iter().any(|pin| path.starts_with(pin)) {
            return Err(io::Error::other("pinned cache path"));
        }
        check(path)
    }
}

fn cache_usage(report: &ScanReport, pins: &[std::path::PathBuf]) -> Option<u64> {
    if report.cancelled || !report.warnings.is_empty() {
        return None;
    }
    report.rows.iter().try_fold(0u64, |sum, row| {
        if !row.complete
            || pins
                .iter()
                .any(|pin| row.path.starts_with(pin) || pin.starts_with(&row.path))
        {
            return None;
        }
        sum.checked_add(row.bytes?)
    })
}

fn trash_usage(
    path: &Path,
    pins: &[std::path::PathBuf],
    cancel: &AtomicBool,
) -> Option<(u64, Vec<(String, u64)>)> {
    if pins
        .iter()
        .any(|pin| path.starts_with(pin) || pin.starts_with(path))
    {
        return None;
    }
    match local(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Some((0, vec![])),
        Ok(()) if path.is_dir() => (),
        _ => return None,
    }
    let mut files = std::collections::HashSet::new();
    let mut totals = std::collections::BTreeMap::new();
    let mut bytes = Some(0u64);
    let errors = crate::walk::guarded(path, cancel, Some(&local), |p, meta| {
        if meta.is_file() {
            bytes = bytes.and_then(|sum| {
                if !files.insert(crate::measure::identity(p, meta).ok()?) {
                    return Some(sum);
                }
                let total = sum.checked_add(meta.len())?;
                let name = p.strip_prefix(path).ok()?.iter().next()?;
                *totals.entry(name.to_owned()).or_insert(0u64) += meta.len();
                Some(total)
            });
        }
        meta.is_dir()
    });
    if !errors.is_empty() || cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let mut entries: Vec<_> = totals
        .into_iter()
        .map(|(name, n)| (name.as_encoded_bytes().escape_ascii().to_string(), n))
        .collect();
    entries.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    entries.truncate(10);
    Some((bytes?, entries))
}

/// Inspect the Linux root and current user's local data without changing files.
pub fn wsl_usage(cancel: &AtomicBool) -> io::Result<crate::WslUsage> {
    let mut usage = crate::WslUsage {
        root_used_bytes: root_used(),
        ..Default::default()
    };
    if let (Ok(home), Ok(cfg)) = (crate::providers::home(Some(&local)), config()) {
        let pins: Vec<_> = cfg
            .exclude
            .into_iter()
            .map(|p| p.canonicalize().unwrap_or(p))
            .collect();
        let guard = cache_guard(&pins, local);
        let (_, report) = Plan::measured_globals(cancel, &home, Some(&guard));
        usage.cache_bytes = cache_usage(&report, &pins);
        if let Some((bytes, entries)) = dirs::data_local_dir()
            .and_then(|data| trash_usage(&data.join("Trash/files"), &pins, cancel))
        {
            usage.trash_bytes = Some(bytes);
            usage.trash = entries;
        }
    }
    for (metric, value) in [
        ("root", usage.root_used_bytes),
        ("trash", usage.trash_bytes),
        ("cache", usage.cache_bytes),
    ] {
        if value.is_none() {
            usage.warnings.push(format!("{metric}_incomplete"));
        }
    }
    Ok(usage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{measure, policy, providers::Candidate, walk, ScanReport, Target};
    use std::{fs, sync::atomic::AtomicBool};

    #[test]
    fn reclaim_guest_cache_pins() {
        let tmp = tempfile::tempdir().unwrap();
        let pinned = tmp.path().join("pinned");
        fs::create_dir(&pinned).unwrap();
        fs::write(pinned.join("secret"), "excluded").unwrap();
        fs::write(tmp.path().join("visible"), "ok").unwrap();
        let pins = [pinned.clone()];
        let visited = std::cell::RefCell::new(Vec::new());
        let guard = cache_guard(&pins, |path| {
            visited.borrow_mut().push(path.to_owned());
            Ok(())
        });
        assert!(guard(&pinned.join("cache")).is_err());
        let guard = |path: &Path| {
            assert!(!path.starts_with(&pinned) || path == pinned);
            guard(path)
        };
        let mut report = ScanReport::default();
        measure::measure_roots(
            vec![Candidate {
                provider: "pip",
                path: tmp.path().into(),
                evidence: "test".into(),
            }],
            &AtomicBool::new(false),
            &mut report,
            Some(&guard),
            false,
        );
        assert!(visited.borrow().contains(&tmp.path().join("visible")));
        assert!(!visited.borrow().iter().any(|p| p.starts_with(&pinned)));
        assert!(!report.rows[0].complete);
        assert_eq!(report.rows[0].bytes, Some(2));
        assert_eq!(cache_usage(&report, &pins), None);
    }

    #[test]
    fn reclaim_guest_trash() {
        let tmp = tempfile::tempdir().unwrap();
        if local(tmp.path()).is_err() {
            return;
        }
        let trash = tmp.path().join("files");
        let cancel = AtomicBool::new(false);
        let usage = || trash_usage(&trash, &[], &cancel);
        assert_eq!(usage(), Some((0, vec![])));
        fs::create_dir(&trash).unwrap();
        fs::write(trash.join("a"), b"123").unwrap();
        fs::hard_link(trash.join("a"), trash.join("b")).unwrap();
        assert_eq!(usage().unwrap().0, 3);
        assert!(trash_usage(&trash, &[trash.join("a")], &cancel).is_none());
        use std::os::unix::ffi::OsStrExt;
        for byte in [0xfe, 0xff] {
            fs::write(trash.join(std::ffi::OsStr::from_bytes(&[byte])), b"x").unwrap();
        }
        let (_, entries) = usage().unwrap();
        assert_ne!(entries[1].0, entries[2].0);

        let mut report = ScanReport::default();
        measure::measure_roots(
            vec![Candidate {
                provider: "pip",
                path: trash.clone(),
                evidence: "test".into(),
            }],
            &cancel,
            &mut report,
            Some(&local),
            false,
        );
        assert_eq!(cache_usage(&report, &[]), Some(5));
        assert_eq!(cache_usage(&report, &[trash.join("a")]), None);
        std::os::unix::fs::symlink("/", trash.join("link")).unwrap();
        assert!(usage().is_none());
    }

    #[test]
    fn wsl_mount_boundary() {
        let home = tempfile::tempdir().unwrap();
        let local_root = home.path().join(".cargo/registry/cache");
        let bind = local_root.join("bind");
        fs::create_dir_all(&bind).unwrap();
        fs::write(bind.join("a.crate"), "abc").unwrap();
        let cancel = AtomicBool::new(false);
        let guard = |p: &Path| {
            check(
                p,
                |part| {
                    if part == bind || part == Path::new("/mnt/c") || part == Path::new("/work") {
                        return Ok(2);
                    }
                    if part == Path::new("/unknown") {
                        return Err(io::Error::other("unknown"));
                    }
                    Ok(1)
                },
                |_| Ok(false),
            )
        };
        for path in [
            "/mnt/c/cache",
            "/work/cache",
            "/unknown/cache",
            "/home/../work",
        ] {
            assert!(guard(Path::new(path)).is_err());
        }
        let mut visited = vec![];
        walk::guarded(&local_root, &cancel, Some(&guard), |p, _| {
            visited.push(p.to_owned());
            true
        });
        let mut report = ScanReport::default();
        let buckets = measure::measure_roots(
            vec![Candidate {
                provider: "cargo",
                path: local_root.clone(),
                evidence: "test".into(),
            }],
            &cancel,
            &mut report,
            Some(&guard),
            true,
        );
        let mut plan = crate::Plan::default();
        policy::from_report(
            &mut plan,
            home.path(),
            &report,
            Some(&guard),
            Some(&buckets),
        );
        assert_eq!(visited, [local_root]);
        assert_eq!(report.total_bytes(), 0);
        assert!(!report.rows[0].complete);
        assert!(plan.targets.iter().all(|t| !t.selectable()));
        assert_eq!(plan.targets[0].wsl_row_index(), Some(0));
    }

    #[test]
    fn wsl_query_checks_search_path_launcher_and_temp() {
        use std::os::unix::fs::PermissionsExt;
        const CHILD: &str = "DUST_WSL_QUERY_TEST";
        if let Some(blocked) = std::env::var_os(CHILD) {
            let home = dirs::home_dir().unwrap();
            let guard = |path: &Path| {
                if path.starts_with(&blocked) {
                    return Err(io::Error::other("excluded test mount"));
                }
                local(path)
            };
            let mut warnings = vec![];
            let roots = crate::providers::discover(
                &crate::ScanRequest {
                    ecosystems: vec!["pip".into()],
                    projects: None,
                },
                Some(&guard),
                &false.into(),
                &mut warnings,
            );
            let expected = blocked == home.join("blocked").as_os_str();
            assert_eq!(roots.len(), usize::from(expected), "{warnings:?}");
            assert_eq!(home.join("ran").exists(), expected);
            if expected {
                let path = fs::read_to_string(home.join("ran")).unwrap();
                let mut expected_path = home.join("bin").display().to_string();
                if local(Path::new("/usr/bin")).is_ok() {
                    expected_path.push_str(":/usr/bin");
                }
                assert_eq!(path, expected_path);
            }
            return;
        }
        for blocked in ["blocked", "bin/pip", "tmp"] {
            let Some(home) = fixture() else { return };
            let root = home.path();
            for dir in ["blocked", "bin", "tmp", "pip"] {
                fs::create_dir(root.join(dir)).unwrap();
            }
            let launcher = root.join("bin/pip");
            fs::write(
                &launcher,
                r#"#!/bin/sh
[ "$TMPDIR" = "$PWD" ] && [ "$TEMP" = "$PWD" ] && [ "$TMP" = "$PWD" ] || exit 1
printf %s "$PATH" > "$HOME/ran"
echo "$HOME/pip"
"#,
            )
            .unwrap();
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
            let mut path = format!("{0}/bin:{0}/blocked", root.display());
            if blocked == "blocked" {
                path.push_str(":/usr/bin");
            }
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "wsl_scope::tests::wsl_query_checks_search_path_launcher_and_temp",
                    "--nocapture",
                ])
                .env_clear()
                .env(CHILD, root.join(blocked))
                .env("HOME", root)
                .env("TMPDIR", root.join("tmp"))
                .env("PATH", path)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
        }
    }

    fn fixture() -> Option<tempfile::TempDir> {
        for path in [std::env::temp_dir(), "/var/tmp".into(), "/tmp".into()] {
            if local(&path).is_ok() {
                if let Ok(dir) = tempfile::tempdir_in(path) {
                    if local(dir.path()).is_ok() {
                        return Some(dir);
                    }
                }
            }
        }
        eprintln!("Skipping WSL test because no writable root-mounted test directory is available");
        None
    }

    #[test]
    fn wsl_mount_boundary_snapshot_and_shared_files() {
        let Some(home) = fixture() else { return };
        let cache = home.path().join(".cargo/registry/cache");
        let archive = cache.join("registry/a.crate");
        let pip = home.path().join("pip");
        let uv = home.path().join("uv");
        for dir in [archive.parent().unwrap(), &pip, &uv] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(&archive, "abc").unwrap();
        fs::hard_link(&archive, pip.join("shared")).unwrap();
        fs::write(uv.join("other"), "12345").unwrap();
        let link = home.path().join("link");
        let command = home.path().join("pip/command");
        std::os::unix::fs::symlink("../uv/other", &command).unwrap();
        assert_eq!(launcher(&command).unwrap(), uv.join("other"));
        let foreign = home.path().join("pip/foreign");
        std::os::unix::fs::symlink("/proc/../usr/bin/true", &foreign).unwrap();
        assert!(launcher(&foreign).is_err());
        std::os::unix::fs::symlink(&cache, &link).unwrap();
        assert!(local(&link.join("registry")).is_err());
        let roots = [("cargo", cache), ("pip", pip), ("uv", uv)]
            .into_iter()
            .map(|(provider, path)| Candidate {
                provider,
                path,
                evidence: "test".into(),
            })
            .collect();
        let mut report = ScanReport::default();
        let buckets = measure::measure_roots(roots, &false.into(), &mut report, Some(&local), true);
        let mut plan = Plan::default();
        policy::from_report(
            &mut plan,
            home.path(),
            &report,
            Some(&local),
            Some(&buckets),
        );
        policy::finish(&mut plan, &[]);
        assert_eq!(report.total_bytes(), 8);
        assert_eq!(plan.targets.len(), 3);
        assert_eq!(plan.targets.iter().map(Target::size).sum::<u64>(), 8);
        for target in plan.targets {
            let row = &report.rows[target.wsl_row_index().unwrap()];
            assert_eq!(row.bytes, Some(target.size()));
            assert_eq!(target.selectable(), row.provider == "cargo");
            assert!(!target.selected());
            if let Ok(snapshot) = target.snapshot {
                assert!(snapshot.valid());
            }
        }
        let changed = |p: &Path| {
            check(
                p,
                |part| Ok(if part == archive { 2 } else { 1 }),
                |_| Ok(false),
            )
        };
        let mut plan = Plan::default();
        policy::from_report(
            &mut plan,
            home.path(),
            &report,
            Some(&changed),
            Some(&buckets),
        );
        assert!(plan.targets.iter().all(|t| !t.selectable()));
    }
}
