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
mod measure;
mod platform;
mod query;
pub use measure::{ScanReport, ScanRow, Scope};
mod providers;
pub use providers::{ScanRequest, PROVIDERS};
mod scanner;
mod utils;
mod walk;

use cleaners::{clean_project_path, Cleaner};
pub use cleaners::{CleanCategory, CleanResult, CleanStatus};
pub use scanner::ScanConfig;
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
        let mut plan = Self::default();
        for cleaner in cleaners::build_cleaners(caches) {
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
        if let Some(config) = projects {
            plan.targets
                .extend(scanner::scan_projects(config).into_iter().map(|artifact| {
                    let path = artifact.path;
                    Target {
                        label: path
                            .strip_prefix(&config.root)
                            .unwrap_or(&path)
                            .display()
                            .to_string(),
                        category: CleanCategory::Project,
                        size: artifact.size,
                        action: Action::Project(path),
                    }
                }));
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
    /// Return separate rows for each component of grouped desktop caches.
    PreviewDetails,
    /// Trash only the explicitly confirmed names.
    TrashConfirmed,
}

/// An invalid desktop request rejected before cleanup.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SelectionError {
    /// Trash requires at least one explicitly named cache.
    #[error("Desktop cleanup requires confirmed cache names and Trash mode")]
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

    let mut results = Vec::new();
    for cleaner in cleaners {
        let name = cleaner.name();
        let parts = cleaner.parts();
        let expand = matches!(action, DesktopAction::PreviewDetails) && !parts.is_empty();
        if expand || (!names.is_empty() && !selected(name)) {
            for part in parts {
                if names.is_empty() || selected(name) || selected(&part.name(name)) {
                    let mode = match action {
                        DesktopAction::TrashConfirmed => DeleteMode::Trash,
                        _ => DeleteMode::DryRun,
                    };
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
            (DesktopAction::TrashConfirmed, true) => cleaner.clean(DeleteMode::Trash),
        };
        results.push(result);
    }
    Ok(results)
}
