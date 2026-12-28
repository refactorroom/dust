use super::{
    config, config_path,
    git::{self, Identity},
    local, platform, policy, text, Artifact, DustConfig, Report, Worktree,
};
use crate::{is_pinned_or_excluded, measure::identity, worktree_artifacts};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

type Files = BTreeMap<(u64, u64), u64>;
#[derive(Default)]
struct Totals {
    detected: Files,
    eligible: Files,
}
#[derive(Default)]
pub(super) struct Contents {
    pub entries: BTreeMap<PathBuf, policy::Stamp>,
    pub files: BTreeMap<PathBuf, Files>,
    pub issues: Vec<String>,
    pub bytes: u64,
}
pub(super) fn kind(path: &Path) -> Option<&'static str> {
    match path.file_name()?.to_str()? {
        "target" | ".next" | ".nuxt" => Some("build"),
        name if worktree_artifacts::custom_cargo_name(name) => Some("build"),
        "node_modules" => Some("dependency"),
        "venv" | ".venv" => Some("inspection"),
        _ => None,
    }
}

// A project or worktree container can itself be named e.g. "web-target".
// Don't let its name alone hide real projects and artifacts below it.
pub(super) fn candidate(path: &Path) -> bool {
    match path.file_name().and_then(|s| s.to_str()) {
        Some(name) if worktree_artifacts::custom_cargo_name(name) => {
            [".rustc_info.json", "CACHEDIR.TAG"]
                .iter()
                .any(|marker| path.join(marker).symlink_metadata().is_ok())
        }
        _ => kind(path).is_some(),
    }
}

fn skip(path: &Path, cfg: &DustConfig) -> bool {
    cfg.exclude
        .iter()
        .any(|p| platform::path_starts_with_os(path, p))
}

fn discover(
    root: &Path,
    cfg: &DustConfig,
    cancel: &AtomicBool,
    found: &mut BTreeSet<PathBuf>,
    warnings: &mut Vec<String>,
) {
    // Each explicit root gets its own walk, including hidden children of another root.
    let errors = crate::walk::visit(root, cancel, |p, m| {
        if !m.is_dir() || skip(p, cfg) {
            return false;
        }
        if p != root
            && (candidate(p)
                || p.file_name()
                    .is_some_and(|s| s.to_string_lossy().starts_with('.')))
        {
            return false;
        }
        let marker = p.join(".git");
        if let Ok(meta) = marker.symlink_metadata() {
            if platform::link(&meta) {
                warnings.push(format!("Skipped Git link at {}", p.display()));
                return false;
            }
            if meta.is_file() {
                found.insert(p.to_owned());
                return false;
            }
            if meta.is_dir() {
                match git::registry(p) {
                    Err(e) => warnings.push(format!("{}: {e}", p.display())),
                    Ok(list) => {
                        for entry in list.into_iter().skip(1) {
                            if entry.stale {
                                warnings
                                    .push(format!("Stale registration: {}", entry.path.display()))
                            } else if !entry.path.starts_with(root)
                                || platform::validate_root(&entry.path).is_err()
                            {
                                warnings.push(format!(
                                    "Select separately to inspect: {}",
                                    entry.path.display()
                                ))
                            } else if !skip(&entry.path, cfg) {
                                found.insert(entry.path);
                            }
                        }
                    }
                }
            }
        }
        true
    });
    warnings.extend(errors);
}

pub(super) fn contents(
    path: &Path,
    cfg: &DustConfig,
    cancel: &AtomicBool,
) -> Result<Contents, String> {
    let mut c = Contents::default();
    let mut all = Files::new();
    let device = policy::stamp(path).map_err(|e| e.to_string())?.id.0;
    #[cfg(target_os = "linux")]
    let mount = policy::mount_id(path).map_err(|e| e.to_string())?;
    let mut pending = vec![(path.to_owned(), None::<PathBuf>)];
    while let Some((p, mut target)) = pending.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Scan canceled".into());
        }
        if skip(&p, cfg) {
            c.issues.push("Excluded content".into());
            continue;
        }
        if !platform::local_path(&p) || text(&p).is_err() {
            c.issues.push("Unsupported path in checkout".into());
            continue;
        }
        if p != path && p.ends_with(".git") && p.parent() != Some(path) {
            c.issues.push("Nested Git repository".into());
            continue;
        }
        #[cfg(target_os = "linux")]
        if policy::mount_id(&p).ok() != Some(mount) {
            c.issues.push("Mount boundary".into());
            continue;
        }
        let Ok(stamp) = policy::stamp(&p) else {
            c.issues
                .push("Linked, unowned or unreadable checkout content".into());
            continue;
        };
        if stamp.id.0 != device {
            c.issues.push("Filesystem boundary".into());
            continue;
        }
        if stamp.dir {
            if p != path && p.join(".git").symlink_metadata().is_ok() {
                c.issues.push("Nested repository or worktree".into());
                continue;
            }
            if target.is_none() && p != path && candidate(&p) {
                target = Some(p.clone());
                c.files.entry(p.clone()).or_default();
            }
            match fs::read_dir(&p) {
                Ok(entries) => {
                    for child in entries {
                        match child {
                            Ok(child) => pending.push((child.path(), target.clone())),
                            Err(e) => c.issues.push(e.to_string()),
                        }
                    }
                }
                Err(e) => c.issues.push(e.to_string()),
            }
        } else {
            all.insert(stamp.id, stamp.len);
            if let Some(root) = target {
                c.files.entry(root).or_default().insert(stamp.id, stamp.len);
            }
        }
        c.entries.insert(p, stamp);
    }
    c.bytes = all.values().sum();
    Ok(c)
}

pub(super) fn artifact(
    path: &Path,
    id: &Identity,
    cfg: &DustConfig,
) -> Result<policy::Snapshot, String> {
    id.available()?;
    if kind(path) == Some("inspection") {
        return Err("Python environments are inspection only".into());
    }
    if is_pinned_or_excluded(path, &cfg.pins, &cfg.exclude) {
        return Err("Pinned or excluded".into());
    }
    id.artifact(path)?;
    let snapshot = worktree_artifacts::verify(path, &id.entry.path)?;
    super::busy::idle(path)?;
    Ok(snapshot)
}

// Git removes these per-checkout files with the registration. A failed commit
// can leave a fresh message even when the checkout and HEAD are unchanged.
const OPTIONAL_ACTIVITY: [&str; 3] = ["COMMIT_EDITMSG", "FETCH_HEAD", "ORIG_HEAD"];

// Count tracked files even inside a directory named "target". Directory times
// would turn Dust's own Trash moves into spurious developer activity.
pub(super) fn activity(id: &Identity, known: Option<&Contents>) -> Result<SystemTime, String> {
    let path = &id.entry.path;
    let mut latest = UNIX_EPOCH;
    let mut observe = |p: &Path, optional: bool| -> Result<(), String> {
        let meta = match p.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if optional && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err("Missing activity evidence".into()),
        };
        if !meta.is_file() || platform::link(&meta) {
            return Err("Unverified activity evidence".into());
        }
        latest = latest.max(meta.modified().map_err(|e| e.to_string())?);
        Ok(())
    };
    for p in [
        path.join(".git"),
        id.admin.join("HEAD"),
        id.admin.join("logs/HEAD"),
    ] {
        observe(&p, false)?;
    }
    for name in OPTIONAL_ACTIVITY {
        observe(&id.admin.join(name), true)?;
    }
    for f in git::git(path, &["ls-files", "--cached", "-z"])?.split_terminator('\0') {
        let rel = Path::new(f);
        if rel
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err("Invalid tracked path".into());
        }
        let file = path.join(rel);
        if let Some(known) = known {
            if !known.entries.contains_key(&file) {
                return Err("Missing or inaccessible tracked file".into());
            }
        } else if file
            .ancestors()
            .skip(1)
            .take_while(|p| *p != path)
            .any(|p| {
                !p.symlink_metadata()
                    .is_ok_and(|m| m.is_dir() && !platform::link(&m))
            })
        {
            return Err("Unsafe path to tracked content".into());
        }
        observe(&file, false)?;
    }
    Ok(latest)
}
pub(super) fn age(latest: SystemTime, now: SystemTime) -> Result<u64, String> {
    now.duration_since(latest)
        .map(|d| d.as_secs() / 86400)
        .map_err(|_| "Future activity timestamp".into())
}
pub(super) fn activity_text(time: SystemTime) -> String {
    format!(
        "Latest source or checkout activity {}",
        crate::format_unix_utc(
            time.duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        )
    )
}

type AdminFiles = BTreeMap<PathBuf, policy::Stamp>;

fn check_admin(id: &Identity) -> Result<AdminFiles, String> {
    let mut files = AdminFiles::new();
    for e in walkdir::WalkDir::new(&id.admin).follow_root_links(false) {
        let e = e.map_err(|e| e.to_string())?;
        let p = e.path();
        let rel = p.strip_prefix(&id.admin).map_err(|e| e.to_string())?;
        let stamp = policy::stamp(p).map_err(|e| e.to_string())?;
        if stamp.dir
            && (rel.as_os_str().is_empty() || rel == Path::new("logs") || rel == Path::new("refs"))
        {
            continue;
        }
        if !stamp.dir
            && (rel == Path::new("logs/HEAD")
                || rel.to_str().is_some_and(|name| {
                    matches!(name, "HEAD" | "index" | "commondir" | "gitdir")
                        || OPTIONAL_ACTIVITY.contains(&name)
                }))
        {
            files.insert(rel.to_owned(), stamp);
            continue;
        }
        return Err("Additional worktree metadata requires manual review".into());
    }
    Ok(files)
}
pub(super) fn removable(
    id: &Identity,
    cfg: &DustConfig,
    c: &Contents,
    time: Result<SystemTime, String>,
    now: SystemTime,
) -> Result<AdminFiles, String> {
    id.available()?;
    let p = &id.entry.path;
    if id.entry.branch.is_none() {
        return Err("Detached HEAD is protected".into());
    }
    if is_pinned_or_excluded(p, &cfg.pins, &cfg.exclude)
        || is_pinned_or_excluded(&id.admin, &cfg.pins, &cfg.exclude)
    {
        return Err("Checkout or Git registration overlaps a pin or exclusion".into());
    }
    if std::env::current_dir()
        .map_err(|e| e.to_string())?
        .starts_with(p)
    {
        return Err("Dust is running inside this checkout".into());
    }
    if let Some(issue) = c.issues.first() {
        return Err(issue.clone());
    }
    if age(time?, now)? < 30 {
        return Err("Requires 30 full days of inactivity".into());
    }
    let admin = check_admin(id)?;
    super::busy::idle(p)?;
    super::busy::idle(&id.admin)?;
    id.clean()?;
    if id.bases()?.is_empty() {
        return Err("No distinct local base branch".into());
    }
    Ok(admin)
}

fn inspect(
    path: &Path,
    cfg: &DustConfig,
    cancel: &AtomicBool,
    totals: &mut Totals,
) -> Result<Worktree, String> {
    let path = local(path)?;
    let id = Identity::read(&path)?;
    let c = contents(&path, cfg, cancel)?;
    let mut artifacts = Vec::new();
    let mut tree = Totals::default();
    for (p, files) in &c.files {
        if cancel.load(Ordering::Relaxed) {
            return Err("Scan canceled".into());
        }
        let verified = artifact(p, &id, cfg);
        if verified.is_ok() {
            tree.eligible.extend(files);
        }
        tree.detected.extend(files);
        let owner = p.parent().ok_or("Missing artifact owner")?;
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("Invalid artifact name")?;
        let cargo = name == "target" || worktree_artifacts::custom_cargo_name(name);
        let evidence = match name {
            _ if cargo => match verified.as_ref().ok().and_then(|s| s.manifest_path()) {
                Some(path) => format!("Cargo build. Rebuild required. Manifest {}", path.display()),
                None if name == "target" => format!(
                    "Cargo build. Manifest {}",
                    owner.join("Cargo.toml").display()
                ),
                None => "Possible Cargo output. Verification failed.".into(),
            },
            "node_modules" => {
                let users = c
                    .entries
                    .keys()
                    .filter(|file| {
                        file.ends_with("package.json")
                            && file.starts_with(owner)
                            && !file.ancestors().take_while(|a| *a != owner).any(candidate)
                    })
                    .filter_map(|file| file.strip_prefix(&path).ok()?.to_str())
                    .collect::<Vec<_>>();
                format!(
                    "Reinstall required. Local packages potentially affected: {}",
                    users.join(", ")
                )
            }
            ".next" | ".nuxt" => format!(
                "Framework build. A full rebuild may be needed. Manifest {}",
                owner.join("package.json").display()
            ),
            _ => "Python environment. Inspection only.".into(),
        };
        artifacts.push(Artifact {
            path: text(p)?.into(),
            kind: kind(p).unwrap().into(),
            bytes: files.values().sum(),
            blocked: verified.err(),
            expensive: !cargo,
            evidence,
        });
    }
    let now = SystemTime::now();
    let time = activity(&id, Some(&c));
    let days = time.clone().and_then(|t| age(t, now));
    let blocked = removable(&id, cfg, &c, time.clone(), now).err();
    let activity = match (time, &days) {
        (Ok(t), Ok(_)) => activity_text(t),
        (_, Err(e)) => e.clone(),
        _ => "Unknown activity".into(),
    };
    totals.eligible.extend(&tree.eligible);
    totals.detected.extend(&tree.detected);
    Ok(Worktree {
        path: text(&path)?.into(),
        repository: text(&id.repo)?.into(),
        bases: id.bases().unwrap_or_default(),
        pinned: is_pinned_or_excluded(&path, &cfg.pins, &[])
            || is_pinned_or_excluded(&id.admin, &cfg.pins, &[]),
        bytes: c.bytes,
        eligible_bytes: tree.eligible.values().sum(),
        detected_bytes: tree.detected.values().sum(),
        complete: c.issues.is_empty(),
        artifacts,
        age_days: days.ok(),
        activity,
        blocked,
        branch: id.entry.branch,
        head: id.entry.head,
        locked: id.entry.locked,
    })
}

pub fn scan(
    roots: &[PathBuf],
    config_file: Option<&Path>,
    cancel: &AtomicBool,
) -> Result<Report, String> {
    if roots.is_empty() {
        return Err("Select a worktree location first".into());
    }
    let cfg = config(&config_path(config_file)?)?;
    let mut report = Report::default();
    let mut found = BTreeSet::new();
    for root in roots {
        match local(root) {
            Ok(root) => discover(&root, &cfg, cancel, &mut found, &mut report.warnings),
            Err(e) => report.warnings.push(format!("{}: {e}", root.display())),
        }
    }
    let mut totals = Totals::default();
    let mut seen = HashSet::new();
    for path in found {
        if let Ok(id) = path.symlink_metadata().and_then(|m| identity(&path, &m)) {
            if !seen.insert(id) {
                continue;
            }
        }
        match inspect(&path, &cfg, cancel, &mut totals) {
            Ok(tree) => report.worktrees.push(tree),
            Err(e) => report.warnings.push(format!("{}: {e}", path.display())),
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Scan canceled".into());
    }
    report
        .worktrees
        .sort_by(|a, b| (&a.repository, &a.path).cmp(&(&b.repository, &b.path)));
    report.detected_bytes = totals.detected.values().sum();
    report.eligible_bytes = totals.eligible.values().sum();
    report.warnings.sort();
    report.warnings.dedup();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactivity_uses_full_days_and_rejects_future_activity() {
        use std::time::Duration;
        let threshold = Duration::from_secs(30 * 86_400);
        let start = SystemTime::now();
        assert_eq!(age(start, start + threshold).unwrap(), 30);
        assert_eq!(
            age(start, start + threshold - Duration::from_secs(1)).unwrap(),
            29
        );
        assert!(age(start + Duration::from_secs(1), start).is_err());
    }
}
