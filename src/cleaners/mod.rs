use std::fmt;
use std::path::{Path, PathBuf};

use crate::utils::{
    dir_size, run_command_capture, safe_clean_dir_contents_within, safe_delete_path,
};
use crate::{Caches, DeleteMode};

mod custom;
pub(crate) use custom::CustomCacheCleaner;
mod docker;
mod go;
mod jvm;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod node;
mod python;
mod rust;
pub(crate) use rust::CACHE_SUBDIRS;
#[cfg(target_os = "windows")]
mod windows;

/// High-level category of a cache cleaner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanCategory {
    /// Go caches.
    Go,
    /// Cargo caches.
    Rust,
    /// Node package manager caches.
    Node,
    /// Python package manager caches.
    Python,
    /// Docker build cache and dangling images.
    Docker,
    /// JVM and mobile package caches.
    Jvm,
    /// OS-native developer caches.
    System,
    /// Project build artifacts.
    Project,
    /// User-configured custom caches.
    Custom,
}

impl fmt::Display for CleanCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CleanCategory::Go => write!(f, "Go"),
            CleanCategory::Rust => write!(f, "Rust"),
            CleanCategory::Node => write!(f, "Node"),
            CleanCategory::Python => write!(f, "Python"),
            CleanCategory::Docker => write!(f, "Docker"),
            CleanCategory::Jvm => write!(f, "JVM"),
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
            CleanCategory::Custom => write!(f, "Custom"),
        }
    }
}

/// Outcome of running a cleaner on a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanStatus {
    /// Cleanup succeeded.
    Freed,
    /// Preview only.
    DryRun,
    /// Unavailable target and reason.
    Skipped(String),
    /// Cleanup failure and reason.
    Error(String),
}

/// Summary produced by a cleaner execution or dry-run preview.
#[derive(Debug, Clone)]
pub struct CleanResult {
    /// Cache name or full project artifact path.
    pub target: String,
    /// Target family.
    pub category: CleanCategory,
    /// Measured or reclaimed bytes.
    pub bytes: u64,
    /// Outcome of this operation.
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

/// Builds the selected set of registered cleaners by category.
pub fn build_cleaners(caches: Caches) -> Vec<Box<dyn Cleaner>> {
    let mut cleaners: Vec<Box<dyn Cleaner>> = Vec::new();
    if caches.go {
        cleaners.push(Box::new(go::GoCleaner::new()));
    }
    if caches.rust {
        cleaners.push(Box::new(rust::RustCleaner::new()));
    }
    if caches.node {
        cleaners.push(Box::new(node::NpmCleaner::new()));
        cleaners.push(Box::new(node::PnpmCleaner::new()));
        cleaners.push(Box::new(node::YarnCleaner::new()));
        cleaners.push(Box::new(node::BunCleaner::new()));
        cleaners.push(Box::new(node::DenoCleaner::new()));
    }
    if caches.python {
        cleaners.push(Box::new(python::PipCleaner::new()));
        cleaners.push(Box::new(python::UvCleaner::new()));
        cleaners.push(Box::new(python::PoetryCleaner::new()));
    }
    if caches.docker {
        let (build_cache, dangling_images) = docker::build_docker_cleaners();
        cleaners.push(Box::new(build_cache));
        cleaners.push(Box::new(dangling_images));
    }
    if caches.jvm {
        cleaners.push(Box::new(jvm::GradleCleaner::new()));
        cleaners.push(Box::new(jvm::MavenCleaner::new()));
        cleaners.push(Box::new(jvm::FlutterPubCacheCleaner::new()));
    }
    if caches.system {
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
        assert_eq!(CleanCategory::Python.to_string(), "Python");
        assert_eq!(CleanCategory::Docker.to_string(), "Docker");
        assert_eq!(CleanCategory::Jvm.to_string(), "JVM");
        #[cfg(target_os = "macos")]
        assert_eq!(CleanCategory::System.to_string(), "macOS");
        #[cfg(target_os = "linux")]
        assert_eq!(CleanCategory::System.to_string(), "Linux");
        #[cfg(target_os = "windows")]
        assert_eq!(CleanCategory::System.to_string(), "Windows");
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        assert_eq!(CleanCategory::System.to_string(), "System");
        assert_eq!(CleanCategory::Project.to_string(), "Project");
        assert_eq!(CleanCategory::Custom.to_string(), "Custom");
    }

    #[test]
    fn registry_respects_selection_and_preserves_order() {
        assert!(build_cleaners(Caches::default()).is_empty());

        let only_go = build_cleaners(Caches {
            go: true,
            ..Caches::default()
        });
        assert_eq!(only_go.len(), 1);
        assert_eq!(only_go[0].category(), CleanCategory::Go);

        let only_rust = build_cleaners(Caches {
            rust: true,
            ..Caches::default()
        });
        assert_eq!(only_rust.len(), 1);
        assert_eq!(only_rust[0].category(), CleanCategory::Rust);

        let only_node = build_cleaners(Caches {
            node: true,
            ..Caches::default()
        });
        assert_eq!(only_node.len(), 5);
        assert!(only_node
            .iter()
            .all(|c| c.category() == CleanCategory::Node));

        let only_python = build_cleaners(Caches {
            python: true,
            ..Caches::default()
        });
        assert_eq!(only_python.len(), 3);
        assert!(only_python
            .iter()
            .all(|c| c.category() == CleanCategory::Python));

        let only_docker = build_cleaners(Caches {
            docker: true,
            ..Caches::default()
        });
        assert_eq!(only_docker.len(), 2);
        assert!(only_docker
            .iter()
            .all(|c| c.category() == CleanCategory::Docker));

        let only_jvm = build_cleaners(Caches {
            jvm: true,
            ..Caches::default()
        });
        assert_eq!(only_jvm.len(), 3);
        assert!(only_jvm.iter().all(|c| c.category() == CleanCategory::Jvm));

        #[cfg(target_os = "macos")]
        let expected_system_count = 3;
        #[cfg(target_os = "linux")]
        let expected_system_count = 3;
        #[cfg(target_os = "windows")]
        let expected_system_count = 4;
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        let expected_system_count = 0;

        let only_system = build_cleaners(Caches {
            system: true,
            ..Caches::default()
        });
        assert_eq!(only_system.len(), expected_system_count);
        assert!(only_system
            .iter()
            .all(|c| c.category() == CleanCategory::System));

        let all = build_cleaners(Caches::ALL);
        assert_eq!(
            all.len(),
            if cfg!(target_os = "macos") {
                15 + expected_system_count
            } else {
                15
            }
        );
        assert_eq!(all[0].category(), CleanCategory::Go);
        assert_eq!(all[1].category(), CleanCategory::Rust);
        assert_eq!(all[2].category(), CleanCategory::Node);
        assert_eq!(all[3].category(), CleanCategory::Node);
        assert_eq!(all[4].category(), CleanCategory::Node);
        assert_eq!(all[5].category(), CleanCategory::Node);
        assert_eq!(all[6].category(), CleanCategory::Node);
        assert_eq!(all[7].category(), CleanCategory::Python);
        assert_eq!(all[8].category(), CleanCategory::Python);
        assert_eq!(all[9].category(), CleanCategory::Python);
        assert_eq!(all[10].category(), CleanCategory::Docker);
        assert_eq!(all[11].category(), CleanCategory::Docker);
        assert_eq!(all[12].category(), CleanCategory::Jvm);
        assert_eq!(all[13].category(), CleanCategory::Jvm);
        assert_eq!(all[14].category(), CleanCategory::Jvm);
        assert!(all[15..]
            .iter()
            .all(|c| c.category() == CleanCategory::System));
    }
}
