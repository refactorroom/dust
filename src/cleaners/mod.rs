use std::fmt;
use std::path::{Path, PathBuf};

use crate::cli::DeleteMode;
use crate::utils::{dir_size, run_command_capture, safe_clean_dir_contents_within, safe_delete_path};

pub mod go;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod linux;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod macos;
pub mod node;
pub mod rust;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub mod windows;

/// High-level category of a cache cleaner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanCategory {
    Go,
    Rust,
    Node,
    System,
    Project,
}

impl fmt::Display for CleanCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CleanCategory::Go => write!(f, "Go"),
            CleanCategory::Rust => write!(f, "Rust"),
            CleanCategory::Node => write!(f, "Node"),
            CleanCategory::System => {
                #[cfg(target_os = "macos")]
                {
                    write!(f, "macOS")
                }
                #[cfg(target_os = "linux")]
                {
                    write!(f, "Linux")
                }
                #[cfg(target_os = "windows")]
                {
                    write!(f, "Windows")
                }
                #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
                {
                    write!(f, "System")
                }
            }
            CleanCategory::Project => write!(f, "Project"),
        }
    }
}

/// Outcome of running a cleaner on a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanStatus {
    Freed,
    DryRun,
    Skipped(String),
    Error(String),
}

/// Summary produced by a cleaner execution or dry-run preview.
#[derive(Debug, Clone)]
pub struct CleanResult {
    pub target: String,
    pub category: CleanCategory,
    pub bytes: u64,
    pub status: CleanStatus,
}

/// Common interface implemented by all cache cleaners.
pub trait Cleaner: Send + Sync {
    fn name(&self) -> &str;
    fn category(&self) -> CleanCategory;
    fn detect(&self) -> bool;
    fn estimate_size(&self) -> u64;
    fn clean(&self, mode: DeleteMode) -> CleanResult;
}

/// Builds the selected set of registered cleaners according to CLI category flags.
pub fn build_cleaners(go: bool, rust: bool, node: bool, system: bool) -> Vec<Box<dyn Cleaner>> {
    let mut cleaners: Vec<Box<dyn Cleaner>> = Vec::new();
    if go {
        cleaners.push(Box::new(go::GoCleaner::new()));
    }
    if rust {
        cleaners.push(Box::new(rust::RustCleaner::new()));
    }
    if node {
        cleaners.push(Box::new(node::NpmCleaner::new()));
        cleaners.push(Box::new(node::PnpmCleaner::new()));
        cleaners.push(Box::new(node::YarnCleaner::new()));
    }
    if system {
        #[cfg(target_os = "macos")]
        {
            cleaners.push(Box::new(macos::XcodeDerivedDataCleaner::new()));
            cleaners.push(Box::new(macos::HomebrewCleaner::new()));
            cleaners.push(Box::new(macos::CocoaPodsCleaner::new()));
        }
        #[cfg(target_os = "linux")]
        {
            cleaners.push(Box::new(linux::LinuxbrewCleaner::new()));
            cleaners.push(Box::new(linux::FlatpakCleaner::new()));
            cleaners.push(Box::new(linux::XdgDevCacheCleaner::new()));
        }
        #[cfg(target_os = "windows")]
        {
            cleaners.push(Box::new(windows::NuGetCleaner::new()));
            cleaners.push(Box::new(windows::ScoopCleaner::new()));
            cleaners.push(Box::new(windows::ChocolateyCleaner::new()));
            cleaners.push(Box::new(windows::WingetCacheCleaner::new()));
        }
    }
    cleaners
}

/// Returns all registered cleaners.
pub fn all_cleaners() -> Vec<Box<dyn Cleaner>> {
    build_cleaners(true, true, true, true)
}

/// Cleans a single discovered project artifact directory according to `mode`.
pub fn clean_project_path(path: &Path, mode: DeleteMode) -> CleanResult {
    let target = path.display().to_string();
    match safe_delete_path(path, mode) {
        Ok(bytes) => CleanResult {
            target,
            category: CleanCategory::Project,
            bytes,
            status: if mode == DeleteMode::DryRun {
                CleanStatus::DryRun
            } else {
                CleanStatus::Freed
            },
        },
        Err(err) => CleanResult {
            target,
            category: CleanCategory::Project,
            bytes: 0,
            status: CleanStatus::Error(err.to_string()),
        },
    }
}

pub(crate) fn sum_existing_dir_sizes(dirs: &[PathBuf]) -> u64 {
    dirs.iter()
        .filter(|dir| dir.exists())
        .map(|dir| dir_size(dir))
        .sum()
}

pub(crate) fn clean_dirs_within(
    target: &str,
    category: CleanCategory,
    dirs: &[PathBuf],
    mode: DeleteMode,
    allowed_root: &Path,
) -> CleanResult {
    let mut total_freed = 0u64;
    let mut errors = Vec::new();

    for dir in dirs {
        if !dir.exists() {
            continue;
        }
        match safe_clean_dir_contents_within(dir, mode, allowed_root) {
            Ok(freed) => total_freed += freed,
            Err(err) => errors.push(format!("{}: {err}", dir.display())),
        }
    }

    let status = if errors.is_empty() {
        CleanStatus::Freed
    } else {
        CleanStatus::Error(errors.join("; "))
    };

    CleanResult {
        target: target.to_string(),
        category,
        bytes: total_freed,
        status,
    }
}

pub(crate) fn skipped_result(target: &str, category: CleanCategory, reason: &str) -> CleanResult {
    CleanResult {
        target: target.to_string(),
        category,
        bytes: 0,
        status: CleanStatus::Skipped(reason.to_string()),
    }
}

pub(crate) fn clean_dirs_with_mode(
    target: &str,
    category: CleanCategory,
    dirs: &[PathBuf],
    mode: DeleteMode,
    allowed_root: &Path,
) -> CleanResult {
    if mode == DeleteMode::DryRun {
        return CleanResult {
            target: target.to_string(),
            category,
            bytes: sum_existing_dir_sizes(dirs),
            status: CleanStatus::DryRun,
        };
    }

    clean_dirs_within(target, category, dirs, mode, allowed_root)
}

pub(crate) fn clean_with_command_or_trash(
    target: &str,
    category: CleanCategory,
    dirs: &[PathBuf],
    mode: DeleteMode,
    allowed_root: &Path,
    program: &str,
    args: &[&str],
) -> CleanResult {
    match mode {
        DeleteMode::DryRun | DeleteMode::Trash => {
            clean_dirs_with_mode(target, category, dirs, mode, allowed_root)
        }
        DeleteMode::Permanent => {
            let before = sum_existing_dir_sizes(dirs);
            match run_command_capture(program, args) {
                Ok(_) => {
                    let after = sum_existing_dir_sizes(dirs);
                    CleanResult {
                        target: target.to_string(),
                        category,
                        bytes: before.saturating_sub(after),
                        status: CleanStatus::Freed,
                    }
                }
                Err(err) => CleanResult {
                    target: target.to_string(),
                    category,
                    bytes: 0,
                    status: CleanStatus::Error(err.to_string()),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_display_formats_expected_labels() {
        assert_eq!(CleanCategory::Go.to_string(), "Go");
        assert_eq!(CleanCategory::Rust.to_string(), "Rust");
        assert_eq!(CleanCategory::Node.to_string(), "Node");
        #[cfg(target_os = "macos")]
        assert_eq!(CleanCategory::System.to_string(), "macOS");
        #[cfg(target_os = "linux")]
        assert_eq!(CleanCategory::System.to_string(), "Linux");
        #[cfg(target_os = "windows")]
        assert_eq!(CleanCategory::System.to_string(), "Windows");
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        assert_eq!(CleanCategory::System.to_string(), "System");
        assert_eq!(CleanCategory::Project.to_string(), "Project");
    }

    #[test]
    fn build_cleaners_respects_flags_and_all_cleaners_registers_active_os_cleaners() {
        assert!(build_cleaners(false, false, false, false).is_empty());

        let only_go = build_cleaners(true, false, false, false);
        assert_eq!(only_go.len(), 1);
        assert_eq!(only_go[0].category(), CleanCategory::Go);

        let only_rust = build_cleaners(false, true, false, false);
        assert_eq!(only_rust.len(), 1);
        assert_eq!(only_rust[0].category(), CleanCategory::Rust);

        let only_node = build_cleaners(false, false, true, false);
        assert_eq!(only_node.len(), 3);
        assert!(only_node
            .iter()
            .all(|c| c.category() == CleanCategory::Node));

        #[cfg(target_os = "macos")]
        let expected_system_count = 3;
        #[cfg(target_os = "linux")]
        let expected_system_count = 3;
        #[cfg(target_os = "windows")]
        let expected_system_count = 4;
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        let expected_system_count = 0;

        let only_system = build_cleaners(false, false, false, true);
        assert_eq!(only_system.len(), expected_system_count);
        assert!(only_system
            .iter()
            .all(|c| c.category() == CleanCategory::System));

        let all = all_cleaners();
        assert_eq!(all.len(), 5 + expected_system_count);
        assert_eq!(all[0].category(), CleanCategory::Go);
        assert_eq!(all[1].category(), CleanCategory::Rust);
        assert_eq!(all[2].category(), CleanCategory::Node);
        assert_eq!(all[3].category(), CleanCategory::Node);
        assert_eq!(all[4].category(), CleanCategory::Node);
        assert!(all[5..]
            .iter()
            .all(|c| c.category() == CleanCategory::System));
    }
}
