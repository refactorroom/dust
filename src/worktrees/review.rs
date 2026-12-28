use super::{
    config, config_path,
    git::Identity,
    inventory::{activity, activity_text, artifact, candidate, contents, kind, removable},
    local, policy, text, Outcome, Summary,
};
use crate::{append_history, default_history_path, HistoryEntry};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

/// Confirmation consumes this exact preview. Callers cannot construct or edit it.
#[derive(Debug)]
pub struct Review {
    id: Identity,
    cfg: PathBuf,
    summary: Summary,
    artifacts: Vec<policy::Snapshot>,
    files: BTreeMap<PathBuf, policy::Stamp>,
    admin_files: BTreeMap<PathBuf, policy::Stamp>,
    activity_time: Option<SystemTime>,
}

// All Dust frontends on this account serialize live actions per checkout.
// A persistent empty lock file avoids unlink/recreate races after a crash.
fn acquire(id: &Identity) -> Result<File, String> {
    let folder = dirs::data_local_dir()
        .ok_or("No local data directory")?
        .join("dust/worktree-locks");
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    policy::parents(&folder).map_err(|e| e.to_string())?;
    policy::stamp(&folder).map_err(|e| e.to_string())?;
    let (dev, ino) = id.checkout_id;
    let path = folder.join(format!("{dev:x}-{ino:x}"));
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let lock = options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| e.to_string())?;
    policy::stamp(&path).map_err(|e| e.to_string())?;
    fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| "Another worktree action is running")?;
    Ok(lock)
}

fn separate(checkout: &Path, config: &Path) -> Result<(), String> {
    for path in [
        Some(config.to_owned()),
        default_history_path(),
        dirs::data_local_dir().map(|d| d.join("dust")),
    ]
    .into_iter()
    .flatten()
    {
        let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
        if absolute.starts_with(checkout)
            || absolute
                .ancestors()
                .find_map(|p| p.canonicalize().ok())
                .is_some_and(|p| p.starts_with(checkout))
        {
            return Err("Dust configuration, history or receipts are inside the checkout".into());
        }
    }
    Ok(())
}
fn check_target(target: &Path, path: &Path, action: &str) -> Result<PathBuf, String> {
    let target = local(target)?;
    let rel = target
        .strip_prefix(path)
        .map_err(|_| "Outside this checkout")?;
    if kind(&target) != Some(action)
        || rel.as_os_str().is_empty()
        || target
            .ancestors()
            .skip(1)
            .take_while(|p| *p != path)
            .any(|p| candidate(p) || p.ends_with(".git"))
    {
        return Err("Wrong artifact type or nested target".into());
    }
    Ok(target)
}

pub fn preview(
    path: &Path,
    action: &str,
    targets: &[PathBuf],
    base: Option<&str>,
    config_file: Option<&Path>,
) -> Result<Review, String> {
    let path = local(path)?;
    let cfg = config_path(config_file)?;
    separate(&path, &cfg)?;
    let settings = config(&cfg)?;
    let id = Identity::read(&path)?;
    id.available()?;
    let mut artifacts = Vec::new();
    let mut files = BTreeMap::new();
    let mut admin_files = BTreeMap::new();
    let mut summary = Summary {
        action: action.into(),
        path: text(&path)?.into(),
        repository: text(&id.repo)?.into(),
        branch: id.entry.branch.clone(),
        head: id.entry.head.clone(),
        base: base.map(str::to_owned),
        base_head: None,
        unmerged: false,
        bytes: 0,
        targets: Vec::new(),
        impact: String::new(),
        activity: String::new(),
    };
    let time = activity(&id, None);
    summary.activity = time
        .clone()
        .map(|t| {
            let date = activity_text(t);
            match super::inventory::age(t, SystemTime::now()) {
                Ok(days) => format!("{date} • {days} days ago"),
                Err(e) => e,
            }
        })
        .unwrap_or_else(|e| format!("Activity unknown: {e}"));
    let activity_time = time.clone().ok();
    match action {
        "remove" if targets.is_empty() => {
            let c = contents(&path, &settings, &false.into())?;
            admin_files = removable(&id, &settings, &c, time, SystemTime::now())?;
            let (base_head, unmerged) = id.compare(base.ok_or("Select a local base branch")?)?;
            summary.base_head = Some(base_head);
            summary.unmerged = unmerged;
            summary.bytes = c.bytes;
            summary.impact = concat!(
                "Git removes this checkout directly, bypassing Trash. The branch stays. ",
                "Previously trashed items may lose their restore destination. ",
                "Close editors, builds and agent sessions first."
            )
            .into();
            files = c.entries;
        }
        "build" | "dependency" if base.is_none() && !targets.is_empty() => {
            let mut seen = HashSet::new();
            for requested in targets {
                let target = check_target(requested, &path, action)?;
                if summary.targets.iter().any(|t| Path::new(t) == target) {
                    return Err("Repeated target".into());
                }
                let snap = artifact(&target, &id, &settings)?;
                if targets.len() > 1 && snap.risk() == crate::Recovery::Expensive {
                    return Err("Review this expensive artifact individually".into());
                }
                summary.bytes += snap
                    .entries
                    .values()
                    .filter(|s| !s.dir && seen.insert(s.id))
                    .map(|s| s.len)
                    .sum::<u64>();
                summary.targets.push(text(&target)?.into());
                artifacts.push(snap);
            }
            summary.impact = if action == "build" {
                "Move only these build outputs to Trash or Recycle Bin. Stop active builds first. Rebuilding can take time and require network access."
            } else {
                "Move this installation to Trash or Recycle Bin. All packages sharing it must reinstall. Local edits can be lost. Network access or credentials may be required."
            }.into();
            summary
                .impact
                .push_str(" Free space may not change until Trash is emptied.");
            for snap in &artifacts {
                if let Some(manifest) = snap.manifest_path().filter(|p| p.ends_with("Cargo.toml")) {
                    summary
                        .impact
                        .push_str(&format!("\nCargo manifest: {}", manifest.display()));
                }
            }
        }
        _ => return Err("Invalid action, target list or base".into()),
    }
    Ok(Review {
        id,
        cfg,
        summary,
        artifacts,
        files,
        admin_files,
        activity_time,
    })
}

fn record(summary: &Summary, item: &Outcome) -> Result<(), String> {
    let ok = matches!(item.status.as_str(), "moved" | "removed");
    let entry = HistoryEntry {
        timestamp_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        mode: format!("worktree-{}", summary.action),
        reclaimed_bytes: 0,
        items_cleaned: usize::from(ok),
        environment: Some(summary.path.clone()),
        status: Some(item.status.clone()),
        logical_bytes: Some(item.bytes),
        run_complete: Some(ok),
    };
    append_history(
        &default_history_path().ok_or("Missing history location")?,
        &entry,
    )
    .map_err(|e| e.to_string())
}

impl Review {
    pub fn summary(&self) -> &Summary {
        &self.summary
    }

    fn recheck(&self, target: Option<&policy::Snapshot>) -> Result<(), String> {
        let path = local(&self.id.entry.path)?;
        separate(&path, &self.cfg)?;
        let settings = config(&self.cfg)?;
        let current = Identity::read(&path)?;
        if current != self.id {
            return Err("Git identity or index changed. Review again.".into());
        }
        if let Some(s) = target {
            let fresh = artifact(&s.path, &current, &settings)?;
            if &fresh != s {
                return Err("Artifact changed since review".into());
            }
        } else {
            let latest = activity(&current, None)?;
            let c = contents(&path, &settings, &false.into())?;
            if c.entries != self.files || Some(latest) != self.activity_time {
                return Err("Checkout changed since review".into());
            }
            let (head, unmerged) =
                current.compare(self.summary.base.as_deref().ok_or("Missing base")?)?;
            if Some(head) != self.summary.base_head || unmerged != self.summary.unmerged {
                return Err("Comparison base changed since review".into());
            }
            let admin_files = removable(&current, &settings, &c, Ok(latest), SystemTime::now())?;
            if admin_files != self.admin_files {
                return Err("Checkout metadata changed since review".into());
            }
        }
        Ok(())
    }

    pub fn confirm(
        self,
        acknowledge_unmerged: bool,
        idle: bool,
        cancel: &AtomicBool,
    ) -> Result<Vec<Outcome>, String> {
        let removing = self.summary.action == "remove";
        if removing && (!idle || (self.summary.unmerged && !acknowledge_unmerged)) {
            return Err(
                "Idle confirmation and any unmerged branch acknowledgment are required".into(),
            );
        }
        let path = &self.id.entry.path;
        separate(path, &self.cfg)?;
        let _lease = acquire(&self.id)?;
        let mut results = Vec::new();
        let mut seen = HashSet::new();
        for i in 0..self.artifacts.len().max(1) {
            let snap = self.artifacts.get(i);
            let mut item = Outcome {
                path: snap.map_or_else(
                    || self.summary.path.clone(),
                    |_| self.summary.targets[i].clone(),
                ),
                status: "skipped".into(),
                bytes: 0,
                message: String::new(),
            };
            let stopped = || cancel.load(Ordering::Acquire);
            if stopped() {
                item.status = "canceled".into();
                item.message = "Canceled before dispatch".into();
            } else if let Err(e) = self.recheck(snap) {
                item.message = e;
            } else if stopped() {
                item.status = "canceled".into();
                item.message = "Canceled before dispatch".into();
            } else if let Some(s) = snap {
                match crate::recycle::move_item(s) {
                    Ok(receipt) => {
                        item.status = "moved".into();
                        item.bytes = s
                            .entries
                            .values()
                            .filter(|s| !s.dir && seen.insert(s.id))
                            .map(|s| s.len)
                            .sum();
                        item.message = if cfg!(windows) {
                            "Use the Recycle Bin to restore this folder.".into()
                        } else {
                            receipt
                        };
                    }
                    Err(e) => {
                        item.status = if s.valid() { "failed" } else { "unknown" }.into();
                        item.message = e.to_string();
                    }
                }
            } else {
                match self.id.remove() {
                    Ok(()) => {
                        item.status = "removed".into();
                        item.bytes = self.summary.bytes;
                        item.message = "Checkout removed. Local branch retained.".into();
                    }
                    Err(e) => {
                        item.status = if path.is_dir() && self.recheck(None).is_ok() {
                            "failed"
                        } else {
                            "unknown"
                        }
                        .into();
                        item.message = e;
                    }
                }
            }
            if let Err(e) = separate(path, &self.cfg).and_then(|_| record(&self.summary, &item)) {
                item.message.push_str(&format!(" History unavailable: {e}"));
            }
            results.push(item);
        }
        Ok(results)
    }
}
