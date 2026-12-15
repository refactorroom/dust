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
mod measure;
mod platform;
mod query;
pub use config::{
    default_config_path, default_config_template, expand_tilde, load_config_from, ConfigError,
    CustomCacheConfig, DefaultsConfig, DustConfig,
};
pub use measure::{ScanReport, ScanRow, Scope};
mod providers;
pub use providers::{ScanRequest, PROVIDERS};
mod scanner;
mod utils;
mod walk;

use cleaners::{clean_project_path, Cleaner, CustomCacheCleaner};
pub use cleaners::{CleanCategory, CleanResult, CleanStatus};
pub use scanner::ScanConfig;
use std::collections::HashSet;
use std::path::PathBuf;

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

    /// Run the chosen mode and report any failure in the result.
    #[must_use]
    pub fn execute(&self, mode: DeleteMode) -> CleanResult {
        match &self.action {
            Action::Cache(cleaner) => cleaner.clean(mode),
            Action::Project(path) => clean_project_path(path, mode),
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
        let mut plan = Self::default();
        let mut all_cleaners = cleaners::build_cleaners(caches);

        if !custom_caches.is_empty() {
            if let Some(home) = dirs::home_dir() {
                for custom in custom_caches {
                    all_cleaners.push(Box::new(CustomCacheCleaner::new(
                        custom.name.clone(),
                        custom.path.clone(),
                        home.clone(),
                    )));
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

        for cleaner in all_cleaners {
            if cleaner.detect() {
                plan.targets.push(Target {
                    label: cleaner.name().to_owned(),
                    category: cleaner.category(),
                    size: cleaner.estimate_size(),
                    action: Action::Cache(cleaner),
                });
            } else {
                plan.skipped.push(cleaners::skipped_result(
                    cleaner.name(),
                    cleaner.category(),
                    "tool or cache unavailable",
                ));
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
                    label,
                    category: CleanCategory::Project,
                    size: artifact.size,
                    action: Action::Project(path),
                });
            }
        }
        plan
    }

    /// Estimated bytes for all available targets.
    pub fn estimated_bytes(&self) -> u64 {
        self.targets
            .iter()
            .map(Target::size)
            .fold(0, u64::saturating_add)
    }
}

/// Operations supported by the bundled desktop app.
#[derive(Debug, Clone, Copy)]
pub enum DesktopAction {
    /// Preview all caches or the named subset.
    Preview,
    /// Trash only the explicitly confirmed names.
    TrashConfirmed,
}

/// An invalid desktop request rejected before cleanup.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SelectionError {
    /// Trash requires at least one explicitly named cache.
    #[error("Desktop cleanup requires confirmed cache names and Trash mode")]
    Empty,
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
    if names
        .iter()
        .any(|name| !cleaners.iter().any(|c| c.name() == name))
    {
        return Err(SelectionError::Unknown);
    }
    let mut results = Vec::new();
    for cleaner in cleaners {
        let name = cleaner.name();
        if !names.is_empty() && !names.iter().any(|n| n == name) {
            continue;
        }
        let result = match (action, cleaner.detect()) {
            (DesktopAction::Preview, false) => continue,
            (DesktopAction::Preview, true) => CleanResult {
                target: name.to_owned(),
                category: cleaner.category(),
                bytes: cleaner.estimate_size(),
                status: CleanStatus::DryRun,
            },
            (DesktopAction::TrashConfirmed, false) => {
                cleaners::skipped_result(name, cleaner.category(), "Cache unavailable")
            }
            (DesktopAction::TrashConfirmed, true) => cleaner.clean(DeleteMode::Trash),
        };
        results.push(result);
    }
    Ok(results)
}
