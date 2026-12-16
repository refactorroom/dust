use std::path::{Path, PathBuf};

use crate::cleaners::{
    clean_dirs_with_mode, clean_with_command_or_trash, first_existing_dir, skipped_result,
    sum_existing_dir_sizes, CleanCategory, CleanResult, Cleaner,
};
use crate::utils::command_exists;
use crate::DeleteMode;

fn home_relative_or_empty(rel: &str) -> (PathBuf, PathBuf) {
    match dirs::home_dir() {
        Some(home) => (home.join(rel), home),
        None => (PathBuf::new(), PathBuf::new()),
    }
}

fn clean_dir_cleaner(
    name: &str,
    path: &Path,
    allowed_root: &Path,
    skip_reason: &str,
    mode: DeleteMode,
) -> CleanResult {
    if !path.exists() {
        return skipped_result(name, CleanCategory::System, skip_reason);
    }

    clean_dirs_with_mode(
        name,
        CleanCategory::System,
        &[path.to_path_buf()],
        mode,
        allowed_root,
    )
}

/// Cleans Xcode DerivedData contents (`~/Library/Developer/Xcode/DerivedData`) while preserving the parent folder.
pub struct XcodeDerivedDataCleaner {
    path: PathBuf,
    allowed_root: PathBuf,
}

impl XcodeDerivedDataCleaner {
    /// Creates a cleaner targeting `~/Library/Developer/Xcode/DerivedData` within `$HOME`.
    pub fn new() -> Self {
        let (path, allowed_root) = home_relative_or_empty("Library/Developer/Xcode/DerivedData");
        Self { path, allowed_root }
    }

    /// Creates a cleaner with explicit DerivedData path and safety root (used in tests).
    #[cfg(test)]
    pub fn with_path(path: PathBuf, allowed_root: PathBuf) -> Self {
        Self { path, allowed_root }
    }
}

impl Default for XcodeDerivedDataCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for XcodeDerivedDataCleaner {
    fn name(&self) -> &str {
        "Xcode DerivedData"
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::System
    }

    fn detect(&self) -> bool {
        self.path.exists()
    }

    fn parts(&self) -> Vec<super::CachePart<'_>> {
        use super::CachePart;
        let part = |label| CachePart::new(label, &self.path, &self.allowed_root);
        vec![
            part("Module cache").matching(|n| n == "ModuleCache.noindex"),
            part("SDK stat caches").matching(|n| n == "SDKStatCaches.noindex"),
            part("Other derived data")
                .matching(|n| n != "ModuleCache.noindex" && n != "SDKStatCaches.noindex"),
        ]
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(std::slice::from_ref(&self.path))
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        first_existing_dir(std::slice::from_ref(&self.path))
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        clean_dir_cleaner(
            self.name(),
            &self.path,
            &self.allowed_root,
            "Xcode DerivedData not found",
            mode,
        )
    }
}

/// Cleans Homebrew download caches via `brew cleanup --prune=all` or direct cache directory cleanup.
pub struct HomebrewCleaner {
    brew_available: bool,
    cache_dir: PathBuf,
    allowed_root: PathBuf,
}

impl HomebrewCleaner {
    /// Creates a cleaner by checking `brew` on `PATH` and targeting `~/Library/Caches/Homebrew`.
    pub fn new() -> Self {
        let brew_available = command_exists("brew");
        let (cache_dir, allowed_root) = home_relative_or_empty("Library/Caches/Homebrew");
        Self {
            brew_available,
            cache_dir,
            allowed_root,
        }
    }

    /// Creates a cleaner with explicit `brew` availability, cache path, and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(brew_available: bool, cache_dir: PathBuf, allowed_root: PathBuf) -> Self {
        Self {
            brew_available,
            cache_dir,
            allowed_root,
        }
    }
}

impl Default for HomebrewCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for HomebrewCleaner {
    fn name(&self) -> &str {
        "Homebrew Cache"
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::System
    }

    fn detect(&self) -> bool {
        self.brew_available || self.cache_dir.exists()
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(std::slice::from_ref(&self.cache_dir))
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        first_existing_dir(std::slice::from_ref(&self.cache_dir))
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.detect() {
            return skipped_result(self.name(), self.category(), "Homebrew not found");
        }

        let dirs = std::slice::from_ref(&self.cache_dir);
        if self.brew_available {
            clean_with_command_or_trash(
                self.name(),
                self.category(),
                dirs,
                mode,
                &self.allowed_root,
                "brew",
                &["cleanup", "--prune=all"],
            )
        } else {
            clean_dirs_with_mode(self.name(), self.category(), dirs, mode, &self.allowed_root)
        }
    }
}

/// Cleans CocoaPods cache contents (`~/Library/Caches/CocoaPods`) while preserving the parent folder.
pub struct CocoaPodsCleaner {
    path: PathBuf,
    allowed_root: PathBuf,
}

impl CocoaPodsCleaner {
    /// Creates a cleaner targeting `~/Library/Caches/CocoaPods` within `$HOME`.
    pub fn new() -> Self {
        let (path, allowed_root) = home_relative_or_empty("Library/Caches/CocoaPods");
        Self { path, allowed_root }
    }

    /// Creates a cleaner with explicit CocoaPods cache path and safety root (used in tests).
    #[cfg(test)]
    pub fn with_path(path: PathBuf, allowed_root: PathBuf) -> Self {
        Self { path, allowed_root }
    }
}

impl Default for CocoaPodsCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for CocoaPodsCleaner {
    fn name(&self) -> &str {
        "CocoaPods Cache"
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::System
    }

    fn detect(&self) -> bool {
        self.path.exists()
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(std::slice::from_ref(&self.path))
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        first_existing_dir(std::slice::from_ref(&self.path))
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        clean_dir_cleaner(
            self.name(),
            &self.path,
            &self.allowed_root,
            "CocoaPods cache not found",
            mode,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleaners::CleanStatus;

    #[test]
    fn xcode_and_cocoapods_clean_contents_and_preserve_parent_dir() {
        let home = tempfile::tempdir().unwrap();
        let derived = home.path().join("Library/Developer/Xcode/DerivedData");
        let app_build = derived.join("MyApp-abc");
        std::fs::create_dir_all(&app_build).unwrap();
        std::fs::write(app_build.join("build.db"), vec![0u8; 2048]).unwrap();

        let xcode = XcodeDerivedDataCleaner::with_path(derived.clone(), home.path().to_path_buf());
        assert!(xcode.detect());
        assert_eq!(xcode.estimate_size(), 2048);

        let freed = xcode.clean(DeleteMode::Permanent);
        assert_eq!(freed.status, CleanStatus::Freed);
        assert_eq!(freed.bytes, 2048);
        assert!(derived.exists());
        assert!(!app_build.exists());

        let pods = home.path().join("Library/Caches/CocoaPods");
        let pods_sub = pods.join("Pods");
        std::fs::create_dir_all(&pods_sub).unwrap();
        std::fs::write(pods_sub.join("spec.json"), vec![0u8; 512]).unwrap();

        let cocoapods = CocoaPodsCleaner::with_path(pods.clone(), home.path().to_path_buf());
        assert!(cocoapods.detect());
        assert_eq!(cocoapods.estimate_size(), 512);

        let dry = cocoapods.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 512);
        assert!(pods_sub.join("spec.json").exists());

        let pods_freed = cocoapods.clean(DeleteMode::Permanent);
        assert_eq!(pods_freed.status, CleanStatus::Freed);
        assert_eq!(pods_freed.bytes, 512);
        assert!(pods.exists());
        assert!(!pods_sub.exists());
    }

    #[test]
    fn homebrew_cleaner_handles_brew_unavailable_and_dry_run() {
        let home = tempfile::tempdir().unwrap();
        let brew_cache = home.path().join("Library/Caches/Homebrew");
        std::fs::create_dir_all(&brew_cache).unwrap();
        std::fs::write(brew_cache.join("pkg.bottle.tar.gz"), vec![0u8; 1024]).unwrap();

        let brew =
            HomebrewCleaner::with_config(false, brew_cache.clone(), home.path().to_path_buf());
        assert_eq!(brew.category(), CleanCategory::System);
        assert!(brew.detect());
        assert_eq!(brew.estimate_size(), 1024);

        let dry = brew.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 1024);
        assert!(brew_cache.join("pkg.bottle.tar.gz").exists());

        let freed = brew.clean(DeleteMode::Permanent);
        assert_eq!(freed.status, CleanStatus::Freed);
        assert_eq!(freed.bytes, 1024);
        assert!(brew_cache.exists());
        assert!(!brew_cache.join("pkg.bottle.tar.gz").exists());
    }

    #[test]
    fn homebrew_cleaner_detects_when_brew_available_without_cache_dir() {
        let home = tempfile::tempdir().unwrap();
        let missing_cache = home.path().join("Library/Caches/Homebrew");

        let brew = HomebrewCleaner::with_config(true, missing_cache, home.path().to_path_buf());
        assert!(brew.detect());
        assert_eq!(brew.estimate_size(), 0);
        let dry = brew.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 0);
    }

    #[test]
    fn macos_cleaners_skip_when_missing_and_reject_outside_allowed_root() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();

        let xcode_missing = XcodeDerivedDataCleaner::with_path(
            home.path().join("missing-derived"),
            home.path().to_path_buf(),
        );
        let brew_missing = HomebrewCleaner::with_config(
            false,
            home.path().join("missing-brew"),
            home.path().to_path_buf(),
        );
        let pods_missing = CocoaPodsCleaner::with_path(
            home.path().join("missing-pods"),
            home.path().to_path_buf(),
        );

        assert!(!xcode_missing.detect());
        assert!(!brew_missing.detect());
        assert!(!pods_missing.detect());
        assert!(matches!(
            xcode_missing.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));
        assert!(matches!(
            brew_missing.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));
        assert!(matches!(
            pods_missing.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));

        let outside_dir = outside.path().join("cache");
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outside_dir.join("data"), vec![0u8; 64]).unwrap();

        let xcode_out =
            XcodeDerivedDataCleaner::with_path(outside_dir.clone(), home.path().to_path_buf());
        let brew_out =
            HomebrewCleaner::with_config(false, outside_dir.clone(), home.path().to_path_buf());
        let pods_out = CocoaPodsCleaner::with_path(outside_dir.clone(), home.path().to_path_buf());

        assert!(matches!(
            xcode_out.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            brew_out.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            pods_out.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(outside_dir.join("data").exists());
    }
}
