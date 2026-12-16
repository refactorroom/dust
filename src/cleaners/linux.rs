use std::path::PathBuf;

use crate::cleaners::{
    clean_dirs_with_mode, clean_with_command_or_trash, first_existing_dir, skipped_result,
    sum_existing_dir_sizes, CleanCategory, CleanResult, Cleaner,
};
use crate::platform::{xdg_cache_home, xdg_data_home};
use crate::utils::command_exists;
use crate::DeleteMode;

/// Cleans Linuxbrew download caches via `brew cleanup --prune=all` or direct cache directory cleanup.
pub struct LinuxbrewCleaner {
    brew_available: bool,
    cache_dir: PathBuf,
    allowed_root: PathBuf,
}

impl LinuxbrewCleaner {
    /// Creates a cleaner by checking `brew` on `PATH` and resolving `$HOMEBREW_CACHE` or `$XDG_CACHE_HOME/Homebrew`.
    pub fn new() -> Self {
        let brew_available = command_exists("brew");
        let home = dirs::home_dir();
        let cache_dir = std::env::var_os("HOMEBREW_CACHE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| xdg_cache_home(h).join("Homebrew")))
            .unwrap_or_default();
        let allowed_root = home.unwrap_or_default();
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

impl Default for LinuxbrewCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for LinuxbrewCleaner {
    fn name(&self) -> &str {
        "Linuxbrew Cache"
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
            return skipped_result(self.name(), self.category(), "Linuxbrew not found");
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

/// Cleans unused user Flatpak runtimes via `flatpak uninstall --user --unused --noninteractive -y` on permanent delete, or Flatpak cache dir.
pub struct FlatpakCleaner {
    flatpak_available: bool,
    cache_dir: PathBuf,
    data_dir: PathBuf,
    allowed_root: PathBuf,
}

impl FlatpakCleaner {
    /// Creates a cleaner by checking `flatpak` on `PATH` and tracking `$XDG_CACHE_HOME/flatpak` and `$XDG_DATA_HOME/flatpak`.
    pub fn new() -> Self {
        let flatpak_available = command_exists("flatpak");
        let home = dirs::home_dir();
        let cache_dir = home
            .as_ref()
            .map(|h| xdg_cache_home(h).join("flatpak"))
            .unwrap_or_default();
        let data_dir = home
            .as_ref()
            .map(|h| xdg_data_home(h).join("flatpak"))
            .unwrap_or_default();
        let allowed_root = home.unwrap_or_default();
        Self {
            flatpak_available,
            cache_dir,
            data_dir,
            allowed_root,
        }
    }

    /// Creates a cleaner with explicit `flatpak` availability, cache/data paths, and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(
        flatpak_available: bool,
        cache_dir: PathBuf,
        data_dir: PathBuf,
        allowed_root: PathBuf,
    ) -> Self {
        Self {
            flatpak_available,
            cache_dir,
            data_dir,
            allowed_root,
        }
    }

    fn measured_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::with_capacity(2);
        if !self.cache_dir.as_os_str().is_empty() {
            dirs.push(self.cache_dir.clone());
        }
        if !self.data_dir.as_os_str().is_empty() && self.data_dir != self.cache_dir {
            dirs.push(self.data_dir.clone());
        }
        dirs
    }
}

impl Default for FlatpakCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for FlatpakCleaner {
    fn name(&self) -> &str {
        "Flatpak Unused Runtimes"
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::System
    }

    fn detect(&self) -> bool {
        self.flatpak_available || self.cache_dir.exists()
    }

    fn estimate_size(&self) -> u64 {
        if self.flatpak_available {
            sum_existing_dir_sizes(&self.measured_dirs())
        } else {
            sum_existing_dir_sizes(std::slice::from_ref(&self.cache_dir))
        }
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        first_existing_dir(&self.measured_dirs())
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.detect() {
            return skipped_result(self.name(), self.category(), "Flatpak not found");
        }

        let cache_dirs = std::slice::from_ref(&self.cache_dir);
        match mode {
            DeleteMode::DryRun => {
                if self.flatpak_available {
                    let measured = self.measured_dirs();
                    clean_dirs_with_mode(
                        self.name(),
                        self.category(),
                        &measured,
                        mode,
                        &self.allowed_root,
                    )
                } else {
                    clean_dirs_with_mode(
                        self.name(),
                        self.category(),
                        cache_dirs,
                        mode,
                        &self.allowed_root,
                    )
                }
            }
            DeleteMode::Trash => {
                if self.cache_dir.exists() {
                    clean_dirs_with_mode(
                        self.name(),
                        self.category(),
                        cache_dirs,
                        mode,
                        &self.allowed_root,
                    )
                } else {
                    skipped_result(
                        self.name(),
                        self.category(),
                        "Flatpak unused runtimes cannot be moved to Trash",
                    )
                }
            }
            DeleteMode::Permanent => {
                if self.flatpak_available {
                    let measured = self.measured_dirs();
                    clean_with_command_or_trash(
                        self.name(),
                        self.category(),
                        &measured,
                        mode,
                        &self.allowed_root,
                        "flatpak",
                        &["uninstall", "--user", "--unused", "--noninteractive", "-y"],
                    )
                } else {
                    clean_dirs_with_mode(
                        self.name(),
                        self.category(),
                        cache_dirs,
                        mode,
                        &self.allowed_root,
                    )
                }
            }
        }
    }
}

/// Cleans common XDG thumbnail and developer cache subdirectories under `$XDG_CACHE_HOME` (`~/.cache`).
pub struct XdgDevCacheCleaner {
    dirs: Vec<PathBuf>,
    allowed_root: PathBuf,
}

impl XdgDevCacheCleaner {
    fn default_dirs(home: &std::path::Path) -> Vec<PathBuf> {
        let cache = xdg_cache_home(home);
        vec![
            cache.join("thumbnails"),
            cache.join("mypy"),
            cache.join("pre-commit"),
            cache.join("typescript"),
            cache.join("node-gyp"),
        ]
    }

    /// Creates a cleaner targeting known safe dev and thumbnail cache subdirectories under `$XDG_CACHE_HOME`.
    /// Note: `~/.cache/pip` is owned by `PipCleaner` under `--python` on all platforms.
    pub fn new() -> Self {
        let home = dirs::home_dir();
        let dirs = home.as_deref().map(Self::default_dirs).unwrap_or_default();
        let allowed_root = home.unwrap_or_default();
        Self { dirs, allowed_root }
    }

    /// Creates a cleaner with explicit cache directories and safety root (used in tests).
    #[cfg(test)]
    pub fn with_dirs(dirs: Vec<PathBuf>, allowed_root: PathBuf) -> Self {
        Self { dirs, allowed_root }
    }
}

impl Default for XdgDevCacheCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for XdgDevCacheCleaner {
    fn name(&self) -> &str {
        "XDG Dev & Thumbnail Caches"
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::System
    }

    fn detect(&self) -> bool {
        self.dirs.iter().any(|dir| dir.exists())
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(&self.dirs)
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        first_existing_dir(&self.dirs)
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.detect() {
            return skipped_result(self.name(), self.category(), "XDG dev caches not found");
        }

        clean_dirs_with_mode(
            self.name(),
            self.category(),
            &self.dirs,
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
    fn linuxbrew_cleaner_handles_brew_unavailable_dry_run_and_permanent() {
        let home = tempfile::tempdir().unwrap();
        let brew_cache = home.path().join(".cache/Homebrew");
        std::fs::create_dir_all(&brew_cache).unwrap();
        std::fs::write(brew_cache.join("pkg.bottle.tar.gz"), vec![0u8; 1024]).unwrap();

        let brew =
            LinuxbrewCleaner::with_config(false, brew_cache.clone(), home.path().to_path_buf());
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
    fn flatpak_cleaner_detects_dry_run_safe_and_cleans_cache_when_unavailable() {
        let home = tempfile::tempdir().unwrap();
        let flatpak_cache = home.path().join(".cache/flatpak");
        let flatpak_data = home.path().join(".local/share/flatpak");
        std::fs::create_dir_all(&flatpak_cache).unwrap();
        std::fs::create_dir_all(&flatpak_data).unwrap();
        std::fs::write(flatpak_cache.join("repo.tmp"), vec![0u8; 768]).unwrap();
        std::fs::write(flatpak_data.join("runtime.ostree"), vec![0u8; 1024]).unwrap();

        let flatpak_cli = FlatpakCleaner::with_config(
            true,
            flatpak_cache.clone(),
            flatpak_data.clone(),
            home.path().to_path_buf(),
        );
        assert_eq!(flatpak_cli.category(), CleanCategory::System);
        assert!(flatpak_cli.detect());
        assert_eq!(flatpak_cli.estimate_size(), 1792);
        let dry = flatpak_cli.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 1792);
        assert!(flatpak_cache.join("repo.tmp").exists());
        assert!(flatpak_data.join("runtime.ostree").exists());

        let flatpak_dir = FlatpakCleaner::with_config(
            false,
            flatpak_cache.clone(),
            flatpak_data.clone(),
            home.path().to_path_buf(),
        );
        assert_eq!(flatpak_dir.estimate_size(), 768);
        let freed = flatpak_dir.clean(DeleteMode::Permanent);
        assert_eq!(freed.status, CleanStatus::Freed);
        assert_eq!(freed.bytes, 768);
        assert!(flatpak_cache.exists());
        assert!(!flatpak_cache.join("repo.tmp").exists());
        assert!(flatpak_data.join("runtime.ostree").exists());
    }

    #[test]
    fn flatpak_cleaner_skips_trash_when_only_cli_available() {
        let home = tempfile::tempdir().unwrap();
        let missing_cache = home.path().join(".cache/flatpak");
        let flatpak_data = home.path().join(".local/share/flatpak");
        std::fs::create_dir_all(&flatpak_data).unwrap();
        std::fs::write(flatpak_data.join("runtime.ostree"), vec![0u8; 512]).unwrap();

        let flatpak = FlatpakCleaner::with_config(
            true,
            missing_cache,
            flatpak_data.clone(),
            home.path().to_path_buf(),
        );
        assert!(flatpak.detect());
        assert_eq!(flatpak.estimate_size(), 512);
        assert!(matches!(
            flatpak.clean(DeleteMode::Trash).status,
            CleanStatus::Skipped(_)
        ));
        assert!(flatpak_data.join("runtime.ostree").exists());
    }

    #[test]
    fn xdg_dev_cache_cleaner_estimates_dry_runs_and_cleans_contents() {
        let home = tempfile::tempdir().unwrap();
        let default_dirs = XdgDevCacheCleaner::default_dirs(home.path());
        assert!(
            !default_dirs
                .iter()
                .any(|dir| dir.file_name().is_some_and(|name| name == "pip")),
            "XdgDevCacheCleaner must not duplicate ~/.cache/pip (owned by PipCleaner)"
        );

        let thumbs = home.path().join(".cache/thumbnails");
        let mypy = home.path().join(".cache/mypy");
        std::fs::create_dir_all(&thumbs).unwrap();
        std::fs::create_dir_all(&mypy).unwrap();
        std::fs::write(thumbs.join("a.png"), vec![0u8; 512]).unwrap();
        std::fs::write(mypy.join("cache.json"), vec![0u8; 256]).unwrap();

        let xdg = XdgDevCacheCleaner::with_dirs(
            vec![thumbs.clone(), mypy.clone()],
            home.path().to_path_buf(),
        );
        assert_eq!(xdg.category(), CleanCategory::System);
        assert!(xdg.detect());
        assert_eq!(xdg.estimate_size(), 768);

        let dry = xdg.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 768);
        assert!(thumbs.join("a.png").exists());

        let freed = xdg.clean(DeleteMode::Permanent);
        assert_eq!(freed.status, CleanStatus::Freed);
        assert_eq!(freed.bytes, 768);
        assert!(thumbs.exists());
        assert!(mypy.exists());
        assert!(!thumbs.join("a.png").exists());
        assert!(!mypy.join("cache.json").exists());
    }

    #[test]
    fn linux_cleaners_skip_when_missing_and_reject_outside_allowed_root() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();

        let brew_missing = LinuxbrewCleaner::with_config(
            false,
            home.path().join("missing-brew"),
            home.path().to_path_buf(),
        );
        let flatpak_missing = FlatpakCleaner::with_config(
            false,
            home.path().join("missing-flatpak"),
            home.path().join("missing-flatpak-data"),
            home.path().to_path_buf(),
        );
        let xdg_missing = XdgDevCacheCleaner::with_dirs(
            vec![home.path().join("missing-xdg")],
            home.path().to_path_buf(),
        );

        assert!(!brew_missing.detect());
        assert!(!flatpak_missing.detect());
        assert!(!xdg_missing.detect());
        assert!(matches!(
            brew_missing.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));
        assert!(matches!(
            flatpak_missing.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));
        assert!(matches!(
            xdg_missing.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));

        let outside_dir = outside.path().join("cache");
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outside_dir.join("data"), vec![0u8; 64]).unwrap();

        let brew_out =
            LinuxbrewCleaner::with_config(false, outside_dir.clone(), home.path().to_path_buf());
        let flatpak_out = FlatpakCleaner::with_config(
            false,
            outside_dir.clone(),
            home.path().join("missing-flatpak-data"),
            home.path().to_path_buf(),
        );
        let xdg_out =
            XdgDevCacheCleaner::with_dirs(vec![outside_dir.clone()], home.path().to_path_buf());

        assert!(matches!(
            brew_out.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            flatpak_out.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            xdg_out.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(outside_dir.join("data").exists());
    }
}
