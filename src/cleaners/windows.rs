use std::path::PathBuf;

use crate::cleaners::{
    clean_dirs_with_mode, clean_with_command_or_trash, first_existing_dir, skipped_result,
    sum_existing_dir_sizes, CleanCategory, CleanResult, CleanStatus, Cleaner,
};
use crate::platform::windows_local_app_data;
use crate::utils::command_exists;
use crate::DeleteMode;

/// Cleans NuGet package caches via `dotnet nuget locals all --clear` or `~/.nuget/packages`.
pub struct NuGetCleaner {
    dotnet_available: bool,
    cache_dir: PathBuf,
    allowed_root: PathBuf,
}

impl NuGetCleaner {
    /// Creates a cleaner by checking `dotnet` on `PATH` and resolving `$NUGET_PACKAGES` or `~/.nuget/packages`.
    pub fn new() -> Self {
        let dotnet_available = command_exists("dotnet");
        let home = dirs::home_dir();
        let cache_dir = std::env::var_os("NUGET_PACKAGES")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join(".nuget").join("packages")))
            .unwrap_or_default();
        let allowed_root = home.unwrap_or_default();
        Self {
            dotnet_available,
            cache_dir,
            allowed_root,
        }
    }

    /// Creates a cleaner with explicit `dotnet` availability, cache path, and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(dotnet_available: bool, cache_dir: PathBuf, allowed_root: PathBuf) -> Self {
        Self {
            dotnet_available,
            cache_dir,
            allowed_root,
        }
    }
}

impl Default for NuGetCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for NuGetCleaner {
    fn name(&self) -> &str {
        "NuGet Cache"
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::System
    }

    fn detect(&self) -> bool {
        self.dotnet_available || self.cache_dir.exists()
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(std::slice::from_ref(&self.cache_dir))
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        first_existing_dir(std::slice::from_ref(&self.cache_dir))
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.detect() {
            return skipped_result(self.name(), self.category(), "NuGet cache not found");
        }

        let dirs = std::slice::from_ref(&self.cache_dir);
        if self.dotnet_available {
            clean_with_command_or_trash(
                self.name(),
                self.category(),
                dirs,
                mode,
                &self.allowed_root,
                "dotnet",
                &["nuget", "locals", "all", "--clear"],
            )
        } else {
            clean_dirs_with_mode(self.name(), self.category(), dirs, mode, &self.allowed_root)
        }
    }
}

/// Cleans Scoop download caches via `scoop cache rm *` or `~/scoop/cache`.
pub struct ScoopCleaner {
    scoop_available: bool,
    cache_dir: PathBuf,
    allowed_root: PathBuf,
}

impl ScoopCleaner {
    /// Creates a cleaner by checking `scoop` on `PATH` and resolving `%SCOOP%\cache` or `~/scoop/cache`.
    pub fn new() -> Self {
        let scoop_available = command_exists("scoop");
        let home = dirs::home_dir();
        let cache_dir = std::env::var_os("SCOOP")
            .filter(|v| !v.is_empty())
            .map(|p| PathBuf::from(p).join("cache"))
            .or_else(|| home.as_ref().map(|h| h.join("scoop").join("cache")))
            .unwrap_or_default();
        let allowed_root = home.unwrap_or_default();
        Self {
            scoop_available,
            cache_dir,
            allowed_root,
        }
    }

    /// Creates a cleaner with explicit `scoop` availability, cache path, and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(scoop_available: bool, cache_dir: PathBuf, allowed_root: PathBuf) -> Self {
        Self {
            scoop_available,
            cache_dir,
            allowed_root,
        }
    }
}

impl Default for ScoopCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for ScoopCleaner {
    fn name(&self) -> &str {
        "Scoop Cache"
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::System
    }

    fn detect(&self) -> bool {
        self.scoop_available || self.cache_dir.exists()
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(std::slice::from_ref(&self.cache_dir))
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        first_existing_dir(std::slice::from_ref(&self.cache_dir))
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.detect() {
            return skipped_result(self.name(), self.category(), "Scoop not found");
        }

        if !self.cache_dir.exists() || self.estimate_size() == 0 {
            return CleanResult {
                target: self.name().to_string(),
                category: self.category(),
                bytes: 0,
                status: if mode == DeleteMode::DryRun {
                    CleanStatus::DryRun
                } else {
                    CleanStatus::Freed
                },
            };
        }

        let dirs = std::slice::from_ref(&self.cache_dir);
        if self.scoop_available {
            clean_with_command_or_trash(
                self.name(),
                self.category(),
                dirs,
                mode,
                &self.allowed_root,
                "scoop",
                &["cache", "rm", "*"],
            )
        } else {
            clean_dirs_with_mode(self.name(), self.category(), dirs, mode, &self.allowed_root)
        }
    }
}

/// Cleans Chocolatey download cache contents (`%LocalAppData%\Temp\chocolatey`).
pub struct ChocolateyCleaner {
    cache_dir: PathBuf,
    allowed_root: PathBuf,
}

impl ChocolateyCleaner {
    /// Creates a cleaner targeting `%LocalAppData%\Temp\chocolatey` within `%USERPROFILE%`.
    pub fn new() -> Self {
        let home = dirs::home_dir();
        let cache_dir = home
            .as_ref()
            .map(|h| windows_local_app_data(h).join("Temp").join("chocolatey"))
            .unwrap_or_default();
        let allowed_root = home.unwrap_or_default();
        Self {
            cache_dir,
            allowed_root,
        }
    }

    /// Creates a cleaner with explicit cache path and safety root (used in tests).
    #[cfg(test)]
    pub fn with_path(cache_dir: PathBuf, allowed_root: PathBuf) -> Self {
        Self {
            cache_dir,
            allowed_root,
        }
    }
}

impl Default for ChocolateyCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for ChocolateyCleaner {
    fn name(&self) -> &str {
        "Chocolatey Cache"
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::System
    }

    fn detect(&self) -> bool {
        self.cache_dir.exists()
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(std::slice::from_ref(&self.cache_dir))
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        first_existing_dir(std::slice::from_ref(&self.cache_dir))
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.detect() {
            return skipped_result(self.name(), self.category(), "Chocolatey cache not found");
        }

        clean_dirs_with_mode(
            self.name(),
            self.category(),
            std::slice::from_ref(&self.cache_dir),
            mode,
            &self.allowed_root,
        )
    }
}

/// Cleans WinGet temporary installer cache contents (`%LocalAppData%\Temp\WinGet`).
pub struct WingetCacheCleaner {
    path: PathBuf,
    allowed_root: PathBuf,
}

impl WingetCacheCleaner {
    /// Creates a cleaner targeting `%LocalAppData%\Temp\WinGet` within `%USERPROFILE%`.
    pub fn new() -> Self {
        let home = dirs::home_dir();
        let path = home
            .as_ref()
            .map(|h| windows_local_app_data(h).join("Temp").join("WinGet"))
            .unwrap_or_default();
        let allowed_root = home.unwrap_or_default();
        Self { path, allowed_root }
    }

    /// Creates a cleaner with explicit WinGet cache path and safety root (used in tests).
    #[cfg(test)]
    pub fn with_path(path: PathBuf, allowed_root: PathBuf) -> Self {
        Self { path, allowed_root }
    }
}

impl Default for WingetCacheCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for WingetCacheCleaner {
    fn name(&self) -> &str {
        "WinGet Cache"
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
        if !self.path.exists() {
            return skipped_result(self.name(), self.category(), "WinGet cache not found");
        }

        clean_dirs_with_mode(
            self.name(),
            self.category(),
            std::slice::from_ref(&self.path),
            mode,
            &self.allowed_root,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleaners::CleanStatus;

    #[test]
    fn nuget_and_scoop_cleaners_handle_cli_unavailable_and_dry_run() {
        let home = tempfile::tempdir().unwrap();
        let nuget_dir = home.path().join(".nuget/packages");
        std::fs::create_dir_all(&nuget_dir).unwrap();
        std::fs::write(nuget_dir.join("pkg.nupkg"), vec![0u8; 1024]).unwrap();

        let nuget_cli =
            NuGetCleaner::with_config(true, nuget_dir.clone(), home.path().to_path_buf());
        assert_eq!(nuget_cli.category(), CleanCategory::System);
        assert!(nuget_cli.detect());
        assert_eq!(nuget_cli.estimate_size(), 1024);
        let dry = nuget_cli.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 1024);
        assert!(nuget_dir.join("pkg.nupkg").exists());

        let nuget_dir_only =
            NuGetCleaner::with_config(false, nuget_dir.clone(), home.path().to_path_buf());
        let freed = nuget_dir_only.clean(DeleteMode::Permanent);
        assert_eq!(freed.status, CleanStatus::Freed);
        assert_eq!(freed.bytes, 1024);
        assert!(nuget_dir.exists());
        assert!(!nuget_dir.join("pkg.nupkg").exists());

        let scoop_dir = home.path().join("scoop/cache");
        std::fs::create_dir_all(&scoop_dir).unwrap();
        std::fs::write(scoop_dir.join("git#2.45.zip"), vec![0u8; 2048]).unwrap();

        let scoop_cli =
            ScoopCleaner::with_config(true, scoop_dir.clone(), home.path().to_path_buf());
        assert_eq!(scoop_cli.category(), CleanCategory::System);
        assert!(scoop_cli.detect());
        assert_eq!(scoop_cli.estimate_size(), 2048);
        let scoop_dry = scoop_cli.clean(DeleteMode::DryRun);
        assert_eq!(scoop_dry.status, CleanStatus::DryRun);
        assert_eq!(scoop_dry.bytes, 2048);
        assert!(scoop_dir.join("git#2.45.zip").exists());

        let scoop_dir_only =
            ScoopCleaner::with_config(false, scoop_dir.clone(), home.path().to_path_buf());
        let scoop_freed = scoop_dir_only.clean(DeleteMode::Permanent);
        assert_eq!(scoop_freed.status, CleanStatus::Freed);
        assert_eq!(scoop_freed.bytes, 2048);
        assert!(scoop_dir.exists());
        assert!(!scoop_dir.join("git#2.45.zip").exists());
        let scoop_empty =
            ScoopCleaner::with_config(true, scoop_dir.clone(), home.path().to_path_buf());
        let empty_res = scoop_empty.clean(DeleteMode::Permanent);
        assert_eq!(empty_res.status, CleanStatus::Freed);
        assert_eq!(empty_res.bytes, 0);

        let scoop_missing_dir = ScoopCleaner::with_config(
            true,
            home.path().join("scoop/nonexistent-cache"),
            home.path().to_path_buf(),
        );
        let missing_res = scoop_missing_dir.clean(DeleteMode::Permanent);
        assert_eq!(missing_res.status, CleanStatus::Freed);
        assert_eq!(missing_res.bytes, 0);
    }

    #[test]
    fn chocolatey_and_winget_cleaners_estimate_dry_run_and_clean() {
        let home = tempfile::tempdir().unwrap();
        let choco_dir = home.path().join("AppData/Local/Temp/chocolatey");
        let winget_dir = home.path().join("AppData/Local/Temp/WinGet");
        std::fs::create_dir_all(&choco_dir).unwrap();
        std::fs::create_dir_all(&winget_dir).unwrap();
        std::fs::write(choco_dir.join("installer.msi"), vec![0u8; 512]).unwrap();
        std::fs::write(winget_dir.join("setup.exe"), vec![0u8; 1536]).unwrap();

        let choco = ChocolateyCleaner::with_path(choco_dir.clone(), home.path().to_path_buf());
        assert_eq!(choco.category(), CleanCategory::System);
        assert!(choco.detect());
        assert_eq!(choco.estimate_size(), 512);
        let choco_dry = choco.clean(DeleteMode::DryRun);
        assert_eq!(choco_dry.status, CleanStatus::DryRun);
        assert_eq!(choco_dry.bytes, 512);
        assert!(choco_dir.join("installer.msi").exists());
        let choco_freed = choco.clean(DeleteMode::Permanent);
        assert_eq!(choco_freed.status, CleanStatus::Freed);
        assert_eq!(choco_freed.bytes, 512);
        assert!(choco_dir.exists());
        assert!(!choco_dir.join("installer.msi").exists());

        let winget = WingetCacheCleaner::with_path(winget_dir.clone(), home.path().to_path_buf());
        assert_eq!(winget.category(), CleanCategory::System);
        assert!(winget.detect());
        assert_eq!(winget.estimate_size(), 1536);
        let winget_dry = winget.clean(DeleteMode::DryRun);
        assert_eq!(winget_dry.status, CleanStatus::DryRun);
        assert_eq!(winget_dry.bytes, 1536);
        assert!(winget_dir.join("setup.exe").exists());
        let winget_freed = winget.clean(DeleteMode::Permanent);
        assert_eq!(winget_freed.status, CleanStatus::Freed);
        assert_eq!(winget_freed.bytes, 1536);
        assert!(winget_dir.exists());
        assert!(!winget_dir.join("setup.exe").exists());
    }

    #[test]
    fn windows_cleaners_skip_when_missing_and_reject_outside_allowed_root() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();

        let nuget_missing = NuGetCleaner::with_config(
            false,
            home.path().join("missing-nuget"),
            home.path().to_path_buf(),
        );
        let scoop_missing = ScoopCleaner::with_config(
            false,
            home.path().join("missing-scoop"),
            home.path().to_path_buf(),
        );
        let choco_missing = ChocolateyCleaner::with_path(
            home.path().join("missing-choco"),
            home.path().to_path_buf(),
        );
        let winget_missing = WingetCacheCleaner::with_path(
            home.path().join("missing-winget"),
            home.path().to_path_buf(),
        );

        assert!(!nuget_missing.detect());
        assert!(!scoop_missing.detect());
        assert!(!choco_missing.detect());
        assert!(!winget_missing.detect());
        assert!(matches!(
            nuget_missing.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));
        assert!(matches!(
            scoop_missing.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));
        assert!(matches!(
            choco_missing.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));
        assert!(matches!(
            winget_missing.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));

        let outside_dir = outside.path().join("cache");
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outside_dir.join("data"), vec![0u8; 64]).unwrap();

        let nuget_out =
            NuGetCleaner::with_config(false, outside_dir.clone(), home.path().to_path_buf());
        let scoop_out =
            ScoopCleaner::with_config(false, outside_dir.clone(), home.path().to_path_buf());
        let choco_out =
            ChocolateyCleaner::with_path(outside_dir.clone(), home.path().to_path_buf());
        let winget_out =
            WingetCacheCleaner::with_path(outside_dir.clone(), home.path().to_path_buf());

        assert!(matches!(
            nuget_out.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            scoop_out.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            choco_out.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            winget_out.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(outside_dir.join("data").exists());
    }
}
