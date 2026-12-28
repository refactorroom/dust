//! Cache discovery and cleanup shared by Dust's front ends.
//!
//! Only discovered targets can be executed. Keep the raw deletion and
//! registration APIs private to this crate.
//!
//! ```compile_fail,E0603
//! use dust::utils::safe_delete_path;
//! ```
//!
//! ```compile_fail,E0603
//! use dust::cleaners::clean_project_path;
//! ```

mod cleaners;
mod config;
mod history;
mod measure;
mod policy;
mod recycle;
pub mod trash_review;
pub use recycle::{restore, restore_destination};
mod execution;
mod review;
pub use policy::{is_pinned_or_excluded, Recovery};
pub use review::{CleanupPlan, ConfirmedPlan, Preview};
mod platform;
mod query;
mod schedule;
pub use config::{
    default_config_path, default_config_template, expand_tilde, load_config_from, pin_path,
    save_config_to, unpin_path, ConfigError, CustomCacheConfig, DefaultsConfig, DustConfig,
};
pub use history::{
    append_history, build_history_entry, default_history_path, format_unix_utc, read_history,
    record_cleanup_history, summarize_history, HistoryEntry, HistorySummary,
};
pub use measure::{ScanReport, ScanRow, Scope};
pub use platform::{can_reveal_in_file_manager, reveal_in_file_manager};
pub use schedule::{
    render_current_os_schedule, render_linux_systemd, render_macos_launchd,
    render_windows_task_scheduler, ScheduleCadence,
};
mod providers;
pub use providers::{ScanRequest, PROVIDERS};
mod projects;
pub use projects::{
    explore_projects, filter_and_sort_projects, plan_from_project_artifacts, ArtifactEntry,
    ProjectEntry, ProjectExplorerReport, ProjectScanOptions, ProjectSort, ProjectStack,
    WorkspaceOwnership,
};
mod scanner;
mod utils;
pub use utils::Activity;
mod walk;
mod worktree_artifacts;
pub mod worktrees;
#[cfg(target_os = "linux")]
mod wsl_scope;

pub use cleaners::{CleanCategory, CleanResult, CleanStatus};
use cleaners::{Cleaner, CustomCacheCleaner};
pub use scanner::{ArtifactKind, ScanConfig};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Returns the available disk space in bytes for the filesystem containing `path`.
pub fn available_disk_space(path: &Path) -> Option<u64> {
    fs2::available_space(path).ok()
}

/// Controls how matched cache paths are handled during cleaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteMode {
    /// Measure without deleting.
    DryRun,
    /// Remove permanently.
    Permanent,
    /// Move to the system Trash.
    Trash,
}

/// Global caches to discover. The default includes no global caches.
#[derive(Debug, Default, Clone, Copy)]
pub struct Caches {
    /// Go build and module caches.
    pub go: bool,
    /// Cargo caches.
    pub rust: bool,
    /// JavaScript package manager caches.
    pub node: bool,
    /// Python package manager caches (pip, uv, and Poetry).
    pub python: bool,
    /// Docker build cache and dangling images.
    pub docker: bool,
    /// JVM and mobile package caches (Gradle, Maven, and Flutter pub-cache).
    pub jvm: bool,
    /// OS-native developer caches (macOS, Linux, or Windows).
    pub system: bool,
}

impl Caches {
    /// Include the original four families where supported.
    pub const ALL: Self = Self {
        go: true,
        rust: true,
        node: true,
        python: true,
        docker: true,
        jvm: true,
        system: cfg!(target_os = "macos"),
    };
}

enum Action {
    Cache(Box<dyn Cleaner>),
    Project(PathBuf),
}

/// A measured target bound to its original cleaner or artifact path.
pub struct Target {
    label: String,
    category: CleanCategory,
    size: u64,
    action: Action,
    wsl_row: Option<usize>,
    snapshot: Result<policy::Snapshot, String>,
}

impl Target {
    /// Cache name or project path relative to the scan root.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Family displayed in the checklist.
    pub fn category(&self) -> CleanCategory {
        self.category
    }

    /// Estimated bytes at discovery time.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Filesystem path associated with this target, if it can be revealed in a file manager.
    pub fn reveal_path(&self) -> Option<PathBuf> {
        match &self.action {
            Action::Cache(cleaner) => cleaner.reveal_path(),
            Action::Project(path) => Some(path.clone()),
        }
    }
}

/// Discovery results before any user confirmation or deletion.
#[derive(Default)]
pub struct Plan {
    /// Available caches followed by project artifacts in scan order.
    pub targets: Vec<Target>,
    /// Unavailable caches, excluded from confirmation totals.
    pub skipped: Vec<CleanResult>,
}

impl Plan {
    /// Discover requested caches and optional project artifacts without deleting anything.
    #[must_use]
    pub fn scan(caches: Caches, projects: Option<&ScanConfig>) -> Self {
        let project_slice = projects.map(std::slice::from_ref).unwrap_or(&[]);
        Self::scan_with_config(caches, &[], project_slice)
    }

    /// Discover requested caches, custom user caches, and project artifacts across one or more roots.
    #[must_use]
    pub fn scan_with_config(
        caches: Caches,
        custom_caches: &[CustomCacheConfig],
        projects: &[ScanConfig],
    ) -> Self {
        Self::scan_for_mode(caches, custom_caches, projects, DeleteMode::Trash)
    }

    /// Permanent Go cleanup reviews the whole build cache as one command.
    #[must_use]
    pub fn scan_for_mode(
        caches: Caches,
        custom_caches: &[CustomCacheConfig],
        projects: &[ScanConfig],
        mode: DeleteMode,
    ) -> Self {
        let mut plan = Self::default();
        policy::globals(&mut plan, caches, mode);
        if !custom_caches.is_empty() {
            if let Some(home) = dirs::home_dir() {
                for custom in custom_caches {
                    let cleaner = CustomCacheCleaner::new(
                        custom.name.clone(),
                        custom.path.clone(),
                        home.clone(),
                    );
                    match cleaner.probe() {
                        Ok(size) => {
                            plan.targets.push(Target {
                                wsl_row: None,
                                label: cleaner.name().to_owned(),
                                category: cleaner.category(),
                                size,
                                snapshot: Err("Custom paths are user-managed".into()),
                                action: Action::Cache(Box::new(cleaner)),
                            });
                        }
                        Err(status) => {
                            plan.skipped.push(CleanResult {
                                target: custom.name.clone(),
                                category: CleanCategory::Custom,
                                bytes: 0,
                                status,
                            });
                        }
                    }
                }
            } else {
                for custom in custom_caches {
                    plan.skipped.push(cleaners::skipped_result(
                        &custom.name,
                        CleanCategory::Custom,
                        "home directory unavailable",
                    ));
                }
            }
        }

        let multi_root = projects.len() > 1;
        let mut seen_artifacts = HashSet::new();
        for config in projects {
            if !config.root.exists() {
                continue;
            }
            for artifact in scanner::scan_projects(config) {
                let path = artifact.path;
                let dedup_key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if !seen_artifacts.insert(dedup_key) {
                    continue;
                }
                let label = if multi_root {
                    match (config.root.file_name(), path.strip_prefix(&config.root)) {
                        (Some(root_name), Ok(rel)) => {
                            PathBuf::from(root_name).join(rel).display().to_string()
                        }
                        (_, Ok(rel)) => rel.display().to_string(),
                        _ => path.display().to_string(),
                    }
                } else {
                    path.strip_prefix(&config.root)
                        .unwrap_or(&path)
                        .display()
                        .to_string()
                };
                plan.targets.push(Target {
                    wsl_row: None,
                    label,
                    category: CleanCategory::Project,
                    size: artifact.size,
                    snapshot: policy::Snapshot::project(&path, &config.root, &config.excludes),
                    action: Action::Project(path),
                });
            }
        }
        policy::finish(&mut plan, projects);
        plan
    }

    /// Estimated bytes for all available targets.
    pub fn estimated_bytes(&self) -> u64 {
        policy::total(self.targets.iter())
    }
}

/// Operations supported by the bundled desktop app.
#[derive(Debug, Clone, Copy)]
pub enum DesktopAction {
    /// Preview all caches or the named subset.
    Preview,
    /// Return separate rows for each component of grouped desktop caches.
    PreviewDetails,
    /// Legacy request. Rejected because names alone cannot authorize mutation.
    TrashConfirmed,
}

/// An invalid desktop request rejected before cleanup.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SelectionError {
    /// Trash requires at least one explicitly named cache.
    #[error("Desktop cleanup requires a live review session")]
    Empty,
    /// A group and one of its components cannot be selected together.
    #[error("Overlapping cache selection")]
    Overlap,
    /// A requested name does not match the registry.
    #[error("Unknown cache")]
    Unknown,
}

/// Validate the entire desktop selection before processing any cache.
///
/// # Errors
/// Returns [`SelectionError::Unknown`] for unknown names or [`SelectionError::Empty`] for an empty Trash selection.
pub fn desktop_caches(
    names: &[String],
    action: DesktopAction,
) -> Result<Vec<CleanResult>, SelectionError> {
    if names.is_empty() && matches!(action, DesktopAction::TrashConfirmed) {
        return Err(SelectionError::Empty);
    }
    let cleaners = cleaners::build_cleaners(Caches::ALL);
    let selected = |name: &str| names.iter().any(|n| n == name);
    let mut known = std::collections::HashSet::new();
    for cleaner in &cleaners {
        let name = cleaner.name();
        known.insert(name.to_owned());
        for part in cleaner.parts() {
            let child = part.name(name);
            if selected(name) && selected(&child) {
                return Err(SelectionError::Overlap);
            }
            known.insert(child);
        }
    }
    if names.iter().any(|name| !known.contains(name)) {
        return Err(SelectionError::Unknown);
    }

    if matches!(action, DesktopAction::TrashConfirmed) {
        return Err(SelectionError::Empty);
    }
    let mut results = Vec::new();
    for cleaner in cleaners {
        let name = cleaner.name();
        let parts = cleaner.parts();
        let expand = matches!(action, DesktopAction::PreviewDetails) && !parts.is_empty();
        if expand || (!names.is_empty() && !selected(name)) {
            for part in parts {
                if names.is_empty() || selected(name) || selected(&part.name(name)) {
                    let mode = DeleteMode::DryRun;
                    results.push(part.run(cleaner.as_ref(), mode));
                }
            }
            continue;
        }
        let result = match (action, cleaner.detect()) {
            (DesktopAction::Preview | DesktopAction::PreviewDetails, false) => continue,
            (DesktopAction::Preview | DesktopAction::PreviewDetails, true) => CleanResult {
                target: name.to_owned(),
                category: cleaner.category(),
                bytes: cleaner.estimate_size(),
                status: CleanStatus::DryRun,
            },
            (DesktopAction::TrashConfirmed, false) => {
                cleaners::skipped_result(name, cleaner.category(), "Cache unavailable")
            }
            (DesktopAction::TrashConfirmed, true) => unreachable!(),
        };
        results.push(result);
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_rust_project(dir: &std::path::Path, bytes: usize) {
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(dir.join("target/bin"), vec![0u8; bytes]).unwrap();
    }

    #[test]
    fn scan_with_config_multi_root_labeling_and_nonexistent_root_resilience() {
        let tmp = tempfile::tempdir().unwrap();
        let ws_a = tmp.path().join("ws_a");
        let ws_b = tmp.path().join("ws_b");
        let ws_missing = tmp.path().join("ws_missing");

        make_rust_project(&ws_a.join("app"), 100);
        make_rust_project(&ws_b.join("app"), 200);

        let multi = Plan::scan_with_config(
            Caches::default(),
            &[],
            &[
                ScanConfig {
                    root: ws_a.clone(),
                    aggressive: false,
                    older_than_days: None,
                    excludes: Vec::new(),
                },
                ScanConfig {
                    root: ws_missing.clone(),
                    aggressive: false,
                    older_than_days: None,
                    excludes: Vec::new(),
                },
                ScanConfig {
                    root: ws_b.clone(),
                    aggressive: false,
                    older_than_days: None,
                    excludes: Vec::new(),
                },
            ],
        );

        assert_eq!(multi.targets.len(), 2);
        let expected_a = PathBuf::from("ws_a")
            .join("app")
            .join("target")
            .display()
            .to_string();
        let expected_b = PathBuf::from("ws_b")
            .join("app")
            .join("target")
            .display()
            .to_string();
        assert_eq!(multi.targets[0].label(), expected_a);
        assert_eq!(multi.targets[0].size(), 100);
        assert_eq!(multi.targets[1].label(), expected_b);
        assert_eq!(multi.targets[1].size(), 200);

        // Single-root scan omits the root folder prefix.
        let single = Plan::scan_with_config(
            Caches::default(),
            &[],
            &[ScanConfig {
                root: ws_a,
                aggressive: false,
                older_than_days: None,
                excludes: Vec::new(),
            }],
        );
        assert_eq!(single.targets.len(), 1);
        assert_eq!(
            single.targets[0].label(),
            PathBuf::from("app").join("target").display().to_string()
        );

        // Nonexistent-only root returns empty plan without errors.
        let missing_only = Plan::scan_with_config(
            Caches::default(),
            &[],
            &[ScanConfig {
                root: ws_missing,
                aggressive: false,
                older_than_days: None,
                excludes: Vec::new(),
            }],
        );
        assert!(missing_only.targets.is_empty());
        assert!(missing_only.skipped.is_empty());
    }

    #[test]
    fn scan_with_config_deduplicates_overlapping_roots_canonically() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("parent");
        let child = parent.join("child");
        make_rust_project(&child.join("app"), 512);

        let canonical_child = std::fs::canonicalize(&child).unwrap();
        let plan = Plan::scan_with_config(
            Caches::default(),
            &[],
            &[
                ScanConfig {
                    root: parent,
                    aggressive: false,
                    older_than_days: None,
                    excludes: Vec::new(),
                },
                ScanConfig {
                    root: child,
                    aggressive: false,
                    older_than_days: None,
                    excludes: Vec::new(),
                },
                ScanConfig {
                    root: canonical_child,
                    aggressive: false,
                    older_than_days: None,
                    excludes: Vec::new(),
                },
            ],
        );

        assert_eq!(plan.targets.len(), 1);
        assert_eq!(plan.targets[0].size(), 512);
    }

    #[test]
    fn scan_with_config_surfaces_unsafe_custom_cache_errors_verbatim() {
        #[cfg(unix)]
        let root_path = PathBuf::from("/");
        #[cfg(windows)]
        let root_path = PathBuf::from(r"C:\");

        let custom_caches = vec![
            CustomCacheConfig {
                name: "Root Danger".to_string(),
                path: root_path,
            },
            CustomCacheConfig {
                name: "Relative Danger".to_string(),
                path: PathBuf::from("relative/cache"),
            },
        ];

        let plan = Plan::scan_with_config(Caches::default(), &custom_caches, &[]);
        assert!(plan.targets.is_empty());
        assert_eq!(plan.skipped.len(), 2);

        assert_eq!(plan.skipped[0].target, "Root Danger");
        assert_eq!(plan.skipped[0].category, CleanCategory::Custom);
        assert_eq!(plan.skipped[0].bytes, 0);
        assert!(
            matches!(&plan.skipped[0].status, CleanStatus::Error(_)),
            "expected CleanStatus::Error for root path, got {:?}",
            plan.skipped[0].status
        );

        assert_eq!(plan.skipped[1].target, "Relative Danger");
        assert_eq!(plan.skipped[1].category, CleanCategory::Custom);
        assert_eq!(plan.skipped[1].bytes, 0);
        match &plan.skipped[1].status {
            CleanStatus::Error(msg) => assert!(
                msg.contains("must be absolute"),
                "unexpected error message: {msg}"
            ),
            other => panic!("expected CleanStatus::Error for relative path, got {other:?}"),
        }
    }
}

/// Independent WSL measurements. Trash and cache sizes are logical bytes.
#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct WslUsage {
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    pub root_used_bytes: Option<u64>,
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    pub trash_bytes: Option<u64>,
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    pub cache_bytes: Option<u64>,
    pub warnings: Vec<String>,
    pub trash: Vec<(String, u64)>,
}

#[cfg(target_os = "linux")]
pub use wsl_scope::wsl_usage;
