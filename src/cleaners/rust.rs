use std::path::{Path, PathBuf};

use crate::cleaners::{
    clean_dirs_within, sum_existing_dir_sizes, CleanCategory, CleanResult, CleanStatus, Cleaner,
};
use crate::DeleteMode;

pub(crate) const CACHE_SUBDIRS: [&str; 4] =
    ["registry/cache", "registry/src", "git/checkouts", "git/db"];

/// Cleans Rust Cargo registry and git cache directories while preserving `~/.cargo/bin`.
pub struct RustCleaner {
    cargo_home: PathBuf,
    allowed_root: PathBuf,
}

impl RustCleaner {
    /// Creates a cleaner using `CARGO_HOME` (or `~/.cargo`) and `$HOME` as the safety root.
    pub fn new() -> Self {
        let home = dirs::home_dir().unwrap_or_default();
        let cargo_home = resolve_cargo_home(&home);
        Self {
            cargo_home,
            allowed_root: home,
        }
    }

    /// Creates a cleaner with explicit Cargo home and safety root paths (used in tests).
    #[cfg(test)]
    pub fn with_cargo_home(cargo_home: PathBuf, allowed_root: PathBuf) -> Self {
        Self {
            cargo_home,
            allowed_root,
        }
    }

    fn target_dirs(&self) -> Vec<PathBuf> {
        CACHE_SUBDIRS
            .iter()
            .map(|sub| self.cargo_home.join(sub))
            .collect()
    }
}

impl Default for RustCleaner {
    fn default() -> Self {
        Self::new()
    }
}

fn resolve_cargo_home(home: &Path) -> PathBuf {
    match std::env::var_os("CARGO_HOME") {
        Some(val) if !val.is_empty() => PathBuf::from(val),
        _ => home.join(".cargo"),
    }
}

impl Cleaner for RustCleaner {
    fn name(&self) -> &str {
        "Rust Cargo Cache"
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Rust
    }

    fn detect(&self) -> bool {
        self.target_dirs().iter().any(|dir| dir.exists())
    }

    fn parts(&self) -> Vec<super::CachePart<'_>> {
        use super::CachePart;
        let labels = [
            "Crate archives",
            "Unpacked sources",
            "Git checkouts",
            "Git repositories",
        ];
        labels
            .into_iter()
            .zip(self.target_dirs())
            .map(|(label, dir)| CachePart::new(label, &dir, &self.allowed_root))
            .collect()
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(&self.target_dirs())
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        self.cargo_home.exists().then(|| self.cargo_home.clone())
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.detect() {
            return CleanResult {
                target: self.name().to_string(),
                category: self.category(),
                bytes: 0,
                status: CleanStatus::Skipped("Cargo cache not found".to_string()),
            };
        }

        let dirs = self.target_dirs();
        if mode == DeleteMode::DryRun {
            return CleanResult {
                target: self.name().to_string(),
                category: self.category(),
                bytes: sum_existing_dir_sizes(&dirs),
                status: CleanStatus::DryRun,
            };
        }

        clean_dirs_within(
            self.name(),
            self.category(),
            &dirs,
            mode,
            &self.allowed_root,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_cleaner_estimates_and_cleans_only_cache_subdirs() {
        let home = tempfile::tempdir().unwrap();
        let cargo = home.path().join(".cargo");
        let reg_cache = cargo.join("registry/cache");
        let reg_src = cargo.join("registry/src");
        let git_co = cargo.join("git/checkouts");
        let git_db = cargo.join("git/db");
        let bin_dir = cargo.join("bin");
        for d in [&reg_cache, &reg_src, &git_co, &git_db, &bin_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(reg_cache.join("a.crate"), vec![0u8; 400]).unwrap();
        std::fs::write(reg_src.join("lib.rs"), vec![0u8; 300]).unwrap();
        std::fs::write(git_co.join("repo"), vec![0u8; 200]).unwrap();
        std::fs::write(git_db.join("db"), vec![0u8; 100]).unwrap();
        std::fs::write(bin_dir.join("keep"), vec![0u8; 999]).unwrap();

        let cleaner = RustCleaner::with_cargo_home(cargo.clone(), home.path().to_path_buf());
        assert!(cleaner.detect());
        assert_eq!(cleaner.estimate_size(), 1000);

        let dry = cleaner.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 1000);
        assert!(reg_cache.join("a.crate").exists());

        let freed = cleaner.clean(DeleteMode::Permanent);
        assert_eq!(freed.status, CleanStatus::Freed);
        assert_eq!(freed.bytes, 1000);
        assert!(bin_dir.join("keep").exists());
        assert_eq!(cleaner.estimate_size(), 0);
    }

    #[test]
    fn rust_cleaner_skips_when_no_cache_dirs_exist() {
        let home = tempfile::tempdir().unwrap();
        let cargo = home.path().join(".cargo");
        let bin_dir = cargo.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(bin_dir.join("keep"), vec![0u8; 128]).unwrap();

        let cleaner = RustCleaner::with_cargo_home(cargo, home.path().to_path_buf());
        assert!(!cleaner.detect());
        assert_eq!(cleaner.estimate_size(), 0);
        assert!(matches!(
            cleaner.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));
        assert!(bin_dir.join("keep").exists());
    }

    #[test]
    fn rust_cleaner_reports_error_when_cargo_home_outside_allowed_root() {
        let outside = tempfile::tempdir().unwrap();
        let allowed_root = tempfile::tempdir().unwrap();
        let cargo = outside.path().join(".cargo");
        let reg_cache = cargo.join("registry/cache");
        std::fs::create_dir_all(&reg_cache).unwrap();
        std::fs::write(reg_cache.join("a.crate"), vec![0u8; 64]).unwrap();

        let cleaner = RustCleaner::with_cargo_home(cargo, allowed_root.path().to_path_buf());
        let res = cleaner.clean(DeleteMode::Permanent);
        assert!(matches!(res.status, CleanStatus::Error(_)));
        assert!(reg_cache.join("a.crate").exists());
    }

    #[test]
    fn rust_cleaner_fails_closed_when_allowed_root_is_empty() {
        let home = tempfile::tempdir().unwrap();
        let cargo = home.path().join(".cargo");
        let reg_cache = cargo.join("registry/cache");
        std::fs::create_dir_all(&reg_cache).unwrap();
        std::fs::write(reg_cache.join("a.crate"), vec![0u8; 64]).unwrap();

        let cleaner = RustCleaner::with_cargo_home(cargo, PathBuf::new());
        let res = cleaner.clean(DeleteMode::Permanent);
        assert!(matches!(res.status, CleanStatus::Error(_)));
        assert!(reg_cache.join("a.crate").exists());
    }
}
