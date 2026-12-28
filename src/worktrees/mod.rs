//! Explicit, local Git worktree reviews. Scans grant no authority to delete.
mod busy;
mod git;
mod inventory;
mod review;

use crate::{platform, policy, DustConfig};
pub use inventory::scan;
pub use review::{preview, Review};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, Serialize)]
pub struct Report {
    pub worktrees: Vec<Worktree>,
    pub warnings: Vec<String>,
    pub detected_bytes: u64,
    pub eligible_bytes: u64,
}
#[derive(Debug, Clone, Serialize)]
pub struct Worktree {
    pub path: String,
    pub repository: String,
    pub head: String,
    pub branch: Option<String>,
    pub age_days: Option<u64>,
    pub activity: String,
    pub locked: bool,
    pub pinned: bool,
    pub bytes: u64,
    pub detected_bytes: u64,
    pub eligible_bytes: u64,
    pub complete: bool,
    pub blocked: Option<String>,
    pub bases: Vec<String>,
    pub artifacts: Vec<Artifact>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Artifact {
    pub path: String,
    pub kind: String,
    pub bytes: u64,
    pub blocked: Option<String>,
    pub expensive: bool,
    pub evidence: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub action: String,
    pub path: String,
    pub repository: String,
    pub branch: Option<String>,
    pub head: String,
    pub base: Option<String>,
    pub base_head: Option<String>,
    pub unmerged: bool,
    pub bytes: u64,
    pub targets: Vec<String>,
    pub impact: String,
    pub activity: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub path: String,
    pub status: String,
    pub bytes: u64,
    pub message: String,
}

fn config_path(config: Option<&Path>) -> Result<PathBuf, String> {
    let path = config
        .map(Path::to_owned)
        .or_else(crate::default_config_path)
        .ok_or("No configuration path available")?;
    std::path::absolute(path).map_err(|e| e.to_string())
}
fn config(path: &Path) -> Result<DustConfig, String> {
    crate::load_config_from(path).map_err(|e| e.to_string())
}
fn text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or_else(|| "Cannot safely display this path".to_owned())
}
fn local(path: &Path) -> Result<PathBuf, String> {
    let abs = std::path::absolute(path).map_err(|e| e.to_string())?;
    platform::validate_root(&abs)?;
    if abs
        .ancestors()
        .any(|p| p.symlink_metadata().is_ok_and(|m| platform::link(&m)))
    {
        return Err("Linked paths are not supported. Select the physical path.".into());
    }
    let path = platform::normalize_roots(&[abs])?.remove(0);
    text(&path)?;
    if !policy::stamp(&path).is_ok_and(|s| s.dir) || policy::protected(&path) {
        return Err("Protected, missing or unowned directory".into());
    }
    Ok(path)
}
