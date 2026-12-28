//! Permanently remove only selected, unchanged items with verified Dust receipts.
//! Neither an arbitrary path nor a serialized inventory grants deletion authority.
use crate::{
    policy::{self, Snapshot},
    recycle::{self, Record},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg(windows)]
pub(crate) mod windows;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub id: String,
    pub source: String,
    pub trashed: String,
    pub timestamp_unix: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Inventory {
    pub items: Vec<Item>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub id: String,
    pub source: String,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub outcomes: Vec<Outcome>,
    /// Available space on the Trash volume, sampled once per batch.
    pub before: Option<u64>,
    pub after: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
struct Verified {
    tree: Snapshot,
    receipt: policy::Stamp,
    #[cfg(any(target_os = "linux", windows))]
    info: policy::Stamp,
}

#[derive(Debug)]
pub struct Review {
    items: Vec<Item>,
    checked: Vec<Verified>,
    volume: PathBuf,
    volume_id: (u64, u64),
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Proof {
    digest: String,
}

// Bind the original review's ordered list of names and file metadata to the
// native receipt. Never persist the names of children or read their contents.
fn digest(id: &str, r: &Record, tree: &Snapshot) -> io::Result<String> {
    let path = r
        .receipt
        .as_ref()
        .ok_or_else(|| io::Error::other("missing native receipt"))?;
    let mut hash = Sha256::new();
    serde_json::to_writer(
        &mut hash,
        &("dust-trash-v1", id, &r.source, path, r.item, r.timestamp),
    )?;
    #[cfg(target_os = "linux")]
    {
        let info = recycle::info(id)?;
        policy::parents(&info)?;
        serde_json::to_writer(
            &mut hash,
            &(policy::stamp(&info)?, recycle::read_small(&info)?),
        )?;
    }
    #[cfg(windows)]
    serde_json::to_writer(&mut hash, &windows::info(path)?)?;
    serde_json::to_writer(&mut hash, &tree.entries)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn proof(id: &str, r: &Record, tree: &Snapshot) -> io::Result<Proof> {
    Ok(Proof {
        digest: digest(id, r, tree)?,
    })
}

fn display(path: &Path) -> io::Result<String> {
    path.to_str()
        .filter(|p| !p.chars().any(char::is_control))
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("cannot safely display path"))
}

fn verify(id: &str, record: &Record) -> io::Result<(Item, Verified)> {
    let proof = record
        .proof
        .as_ref()
        .ok_or_else(|| io::Error::other("receipt has no file inventory"))?;
    let path = recycle::verified_trash(id, record)?;
    let config =
        crate::default_config_path().ok_or_else(|| io::Error::other("missing config path"))?;
    let settings = crate::load_config_from(&config).map_err(io::Error::other)?;
    for p in [&record.source, &path] {
        if crate::is_pinned_or_excluded(p, &settings.pins, &settings.exclude) {
            return Err(io::Error::other("item is pinned or excluded"));
        }
    }
    if std::env::current_dir()?.starts_with(&path) || std::env::current_exe()?.starts_with(&path) {
        return Err(io::Error::other("Dust is running inside this item"));
    }
    let tree = Snapshot::trashed(&path)?;
    if digest(id, record, &tree)? != proof.digest {
        return Err(io::Error::other("item has changed since the Trash move"));
    }
    let mut sizes = HashMap::new();
    for entry in tree.entries.values().filter(|s| !s.dir) {
        let (count, _, _) = sizes
            .entry(entry.id)
            .or_insert((0u64, entry.links, entry.len));
        *count += 1;
    }
    if sizes.values().any(|(count, links, _)| count != links) {
        return Err(io::Error::other(
            "an item has hard links outside its Trash folder",
        ));
    }
    let item = Item {
        id: id.into(),
        source: display(&record.source)?,
        trashed: display(&path)?,
        timestamp_unix: (record.timestamp / 1_000_000_000)
            .try_into()
            .map_err(io::Error::other)?,
        bytes: sizes.values().map(|(_, _, size)| *size).sum(),
    };
    let verified = Verified {
        tree,
        receipt: policy::stamp(&recycle::journal()?.join(id))?,
        #[cfg(target_os = "linux")]
        info: policy::stamp(&recycle::info(id)?)?,
        #[cfg(windows)]
        info: windows::info(&path)?,
    };
    Ok((item, verified))
}

/// Inspect the private move journal, never the general contents of Trash.
pub fn list() -> Result<Inventory, String> {
    inventory().map_err(|e| format!("Cannot inspect Dust Trash receipts: {e}"))
}

fn inventory() -> io::Result<Inventory> {
    let mut inventory = Inventory::default();
    let journal = recycle::journal()?;
    if !journal.try_exists()? {
        return Ok(inventory);
    }
    policy::parents(&journal)?;
    if !policy::stamp(&journal)?.dir {
        return Err(io::Error::other("invalid move journal"));
    }
    let mut unavailable = 0;
    let mut legacy = 0;
    for entry in fs::read_dir(journal)? {
        let name = entry?.file_name();
        let Some(id) = name.to_str().filter(|id| recycle::valid_id(id)) else {
            continue;
        };
        let Ok(record) = recycle::read_move(id) else {
            unavailable += 1;
            continue;
        };
        let Ok(path) = recycle::trash_path(id, &record) else {
            unavailable += 1;
            continue;
        };
        // Restored or already emptied items are normal. Do not offer them again.
        if matches!(path.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            continue;
        }
        if record.proof.is_none() {
            legacy += 1;
            continue;
        }
        match verify(id, &record) {
            Ok((item, _)) => inventory.items.push(item),
            Err(_) => unavailable += 1,
        }
    }
    inventory.items.sort_by(|a, b| b.id.cmp(&a.id));
    if legacy > 0 {
        inventory.warnings.push(format!("{legacy} older receipt(s) lack a file inventory. Use the system Trash for these items."));
    }
    if unavailable > 0 {
        inventory.warnings.push(format!(
            "{unavailable} protected, changed or unverifiable receipt(s) skipped."
        ));
    }
    Ok(inventory)
}

fn resolve(id: &str) -> Result<(Item, Verified), String> {
    if !recycle::valid_id(id) {
        return Err("Choose an ID from dust trash list".into());
    }
    recycle::read_move(id)
        .and_then(|r| verify(id, &r))
        .map_err(|e| format!("Cannot verify Trash receipt {id}: {e}"))
}

pub fn preview(ids: &[String]) -> Result<Review, String> {
    if ids.is_empty() {
        return Err("Select at least one Dust receipt".into());
    }
    let mut items = Vec::new();
    let mut checked = Vec::new();
    let mut selected = HashSet::new();
    let mut ids_seen = HashSet::new();
    for id in ids {
        if !ids_seen.insert(id) {
            return Err("Duplicate Trash receipt".into());
        }
        let (item, verified) = resolve(id)?;
        if !selected.insert(verified.tree.entries[Path::new("")].id) {
            return Err("Duplicate Trash item".into());
        }
        items.push(item);
        checked.push(verified);
    }
    let volume = checked[0]
        .tree
        .path
        .parent()
        .ok_or("Missing Trash directory")?
        .to_owned();
    let volume_id = checked[0].tree.ancestors[0];
    if checked.iter().any(|c| c.tree.ancestors[0] != volume_id) {
        return Err("Review one Trash volume at a time".into());
    }
    Ok(Review {
        items,
        checked,
        volume,
        volume_id,
    })
}

impl Review {
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    fn space(&self) -> Option<u64> {
        let parent = policy::stamp(&self.volume).ok()?;
        if parent.id != self.volume_id {
            return None;
        }
        fs2::available_space(&self.volume).ok()
    }

    /// Consume one exact, interactively approved selection. Never rediscover
    /// additional targets or retry a partially completed deletion.
    pub fn confirm(self) -> Result<Report, String> {
        let before = self.space();
        let mut outcomes = Vec::new();
        for (item, expected) in self.items.iter().zip(&self.checked) {
            let mut outcome = Outcome {
                id: item.id.clone(),
                source: item.source.clone(),
                status: "skipped".into(),
                message: "Receipt or contents changed. Review again.".into(),
            };
            match resolve(&item.id) {
                Ok((fresh, verified)) if &fresh == item && &verified == expected => {
                    match purge(item, &verified) {
                        Ok(message) => {
                            outcome.status = "deleted".into();
                            outcome.message = message;
                        }
                        Err(e) => {
                            outcome.status = "failed".into();
                            outcome.message =
                                format!("Deletion may be partial. Check the system Trash. {e}");
                        }
                    }
                }
                Err(reason) => outcome.message = reason,
                _ => {}
            }
            outcomes.push(outcome);
        }
        if outcomes.iter().any(|o| o.status != "skipped") {
            std::thread::sleep(Duration::from_millis(500));
        }
        let after = self.space();
        Ok(Report {
            outcomes,
            before,
            after,
        })
    }
}

#[cfg(windows)]
fn purge(_: &Item, verified: &Verified) -> io::Result<String> {
    windows::purge(verified)
}

#[cfg(unix)]
fn purge(item: &Item, verified: &Verified) -> io::Result<String> {
    crate::execution::delete(&verified.tree, || false, |_| {})?;
    #[cfg(target_os = "linux")]
    {
        let remove_metadata = || {
            let metadata = recycle::info(&item.id)?;
            let parent = policy::parents(&metadata)?[0];
            if policy::stamp(&metadata)? != verified.info {
                return Err(io::Error::other("Trash metadata changed"));
            }
            crate::execution::remove(&metadata, &verified.info, Some(parent))
        };
        if remove_metadata().is_err() {
            return Ok("Deleted. Trash metadata changed or could not be removed.".into());
        }
    }
    #[cfg(target_os = "macos")]
    let _ = item;
    Ok("Permanently deleted.".into())
}
