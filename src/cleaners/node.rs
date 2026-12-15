use std::path::{Path, PathBuf};

use crate::cleaners::{
    clean_with_command_or_trash, skipped_result, sum_existing_dir_sizes, CleanCategory,
    CleanResult, Cleaner,
};
use crate::utils::command_exists;
use crate::DeleteMode;

#[derive(Debug)]
struct NodeCleanerSpec {
    name: &'static str,
    command: &'static str,
    cache_dir_args: &'static [&'static str],
    clean_args: &'static [&'static str],
    fallback: fn(&Path) -> PathBuf,
    skip_reason: &'static str,
}

const NPM_SPEC: NodeCleanerSpec = NodeCleanerSpec {
    name: "npm Cache",
    command: "npm",
    cache_dir_args: &["config", "get", "cache"],
    clean_args: &["cache", "clean", "--force"],
    fallback: crate::platform::npm_cache_fallback,
    skip_reason: "npm not installed",
};

const PNPM_SPEC: NodeCleanerSpec = NodeCleanerSpec {
    name: "pnpm Store",
    command: "pnpm",
    cache_dir_args: &["store", "path"],
    clean_args: &["store", "prune"],
    fallback: crate::platform::pnpm_store_fallback,
    skip_reason: "pnpm not installed",
};

const YARN_SPEC: NodeCleanerSpec = NodeCleanerSpec {
    name: "Yarn Cache",
    command: "yarn",
    cache_dir_args: &["cache", "dir"],
    clean_args: &["cache", "clean"],
    fallback: crate::platform::yarn_cache_fallback,
    skip_reason: "yarn not installed",
};

#[derive(Debug, Clone)]
struct NodeCleanerInner {
    spec: &'static NodeCleanerSpec,
    available: bool,
    cache_dir: Option<PathBuf>,
    allowed_root: PathBuf,
}

impl NodeCleanerInner {
    fn detect_from_env(spec: &'static NodeCleanerSpec) -> Self {
        let available = command_exists(spec.command);
        let home = dirs::home_dir();
        let cache_dir = if available {
            let stdout =
                crate::query::query(spec.command, spec.cache_dir_args, None, &false.into()).ok();
            parse_cache_dir_output(stdout.as_deref(), home.as_deref(), spec.fallback)
        } else {
            None
        };
        Self {
            spec,
            available,
            cache_dir,
            allowed_root: home.unwrap_or_default(),
        }
    }

    #[cfg(test)]
    fn with_config(
        spec: &'static NodeCleanerSpec,
        available: bool,
        cache_dir: Option<PathBuf>,
        allowed_root: PathBuf,
    ) -> Self {
        Self {
            spec,
            available,
            cache_dir,
            allowed_root,
        }
    }

    fn dirs_slice(&self) -> &[PathBuf] {
        self.cache_dir.as_slice()
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(self.dirs_slice())
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.available {
            return skipped_result(self.spec.name, CleanCategory::Node, self.spec.skip_reason);
        }

        clean_with_command_or_trash(
            self.spec.name,
            CleanCategory::Node,
            self.dirs_slice(),
            mode,
            &self.allowed_root,
            self.spec.command,
            self.spec.clean_args,
        )
    }
}

pub(crate) fn parse_cache_dir_output(
    stdout: Option<&str>,
    home: Option<&Path>,
    fallback: fn(&Path) -> PathBuf,
) -> Option<PathBuf> {
    if let Some(dir) = stdout
        .and_then(|out| out.lines().map(str::trim).find(|line| !line.is_empty()))
        .map(PathBuf::from)
    {
        return Some(dir);
    }

    home.map(fallback)
}

/// Cleans the npm download cache (queried via `npm config get cache`, with OS-native fallbacks).
pub struct NpmCleaner(NodeCleanerInner);

impl NpmCleaner {
    /// Creates a cleaner by detecting `npm` on `PATH` and querying `npm config get cache`.
    pub fn new() -> Self {
        Self(NodeCleanerInner::detect_from_env(&NPM_SPEC))
    }

    /// Creates a cleaner with explicit availability, cache directory, and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(available: bool, cache_dir: Option<PathBuf>, allowed_root: PathBuf) -> Self {
        Self(NodeCleanerInner::with_config(
            &NPM_SPEC,
            available,
            cache_dir,
            allowed_root,
        ))
    }
}

impl Default for NpmCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for NpmCleaner {
    fn name(&self) -> &str {
        self.0.spec.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Node
    }

    fn detect(&self) -> bool {
        self.0.available
    }

    fn estimate_size(&self) -> u64 {
        self.0.estimate_size()
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        self.0.clean(mode)
    }
}

/// Cleans the pnpm content-addressable store (queried via `pnpm store path`, with OS-native fallbacks).
pub struct PnpmCleaner(NodeCleanerInner);

impl PnpmCleaner {
    /// Creates a cleaner by detecting `pnpm` on `PATH` and querying `pnpm store path`.
    pub fn new() -> Self {
        Self(NodeCleanerInner::detect_from_env(&PNPM_SPEC))
    }

    /// Creates a cleaner with explicit availability, store directory, and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(available: bool, cache_dir: Option<PathBuf>, allowed_root: PathBuf) -> Self {
        Self(NodeCleanerInner::with_config(
            &PNPM_SPEC,
            available,
            cache_dir,
            allowed_root,
        ))
    }
}

impl Default for PnpmCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for PnpmCleaner {
    fn name(&self) -> &str {
        self.0.spec.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Node
    }

    fn detect(&self) -> bool {
        self.0.available
    }

    fn estimate_size(&self) -> u64 {
        self.0.estimate_size()
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        self.0.clean(mode)
    }
}

/// Cleans the Yarn package cache (queried via `yarn cache dir`, with OS-native fallbacks).
pub struct YarnCleaner(NodeCleanerInner);

impl YarnCleaner {
    /// Creates a cleaner by detecting `yarn` on `PATH` and querying `yarn cache dir`.
    pub fn new() -> Self {
        Self(NodeCleanerInner::detect_from_env(&YARN_SPEC))
    }

    /// Creates a cleaner with explicit availability, cache directory, and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(available: bool, cache_dir: Option<PathBuf>, allowed_root: PathBuf) -> Self {
        Self(NodeCleanerInner::with_config(
            &YARN_SPEC,
            available,
            cache_dir,
            allowed_root,
        ))
    }
}

impl Default for YarnCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for YarnCleaner {
    fn name(&self) -> &str {
        self.0.spec.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Node
    }

    fn detect(&self) -> bool {
        self.0.available
    }

    fn estimate_size(&self) -> u64 {
        self.0.estimate_size()
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        self.0.clean(mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleaners::CleanStatus;

    #[test]
    fn node_cleaners_skip_when_missing_and_respect_dry_run() {
        let home = tempfile::tempdir().unwrap();
        let npm_dir = home.path().join(".npm");
        std::fs::create_dir_all(&npm_dir).unwrap();
        std::fs::write(npm_dir.join("pkg.tgz"), vec![0u8; 700]).unwrap();

        let npm = NpmCleaner::with_config(true, Some(npm_dir.clone()), home.path().to_path_buf());
        assert!(npm.detect());
        assert_eq!(npm.estimate_size(), 700);
        let res = npm.clean(DeleteMode::DryRun);
        assert_eq!(res.status, CleanStatus::DryRun);
        assert_eq!(res.bytes, 700);
        assert!(npm_dir.join("pkg.tgz").exists());

        let pnpm = PnpmCleaner::with_config(false, None, home.path().to_path_buf());
        assert!(!pnpm.detect());
        assert!(matches!(
            pnpm.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));
    }

    #[test]
    fn yarn_and_pnpm_cleaners_estimate_and_respect_dry_run() {
        let home = tempfile::tempdir().unwrap();
        let pnpm_dir = home.path().join("Library/pnpm/store");
        let yarn_dir = home.path().join("Library/Caches/Yarn");
        std::fs::create_dir_all(&pnpm_dir).unwrap();
        std::fs::create_dir_all(&yarn_dir).unwrap();
        std::fs::write(pnpm_dir.join("v3.bin"), vec![0u8; 320]).unwrap();
        std::fs::write(yarn_dir.join("pkg.zip"), vec![0u8; 480]).unwrap();

        let pnpm =
            PnpmCleaner::with_config(true, Some(pnpm_dir.clone()), home.path().to_path_buf());
        assert_eq!(pnpm.category(), CleanCategory::Node);
        assert!(pnpm.detect());
        assert_eq!(pnpm.estimate_size(), 320);
        let pnpm_dry = pnpm.clean(DeleteMode::DryRun);
        assert_eq!(pnpm_dry.status, CleanStatus::DryRun);
        assert_eq!(pnpm_dry.bytes, 320);
        assert!(pnpm_dir.join("v3.bin").exists());

        let yarn =
            YarnCleaner::with_config(true, Some(yarn_dir.clone()), home.path().to_path_buf());
        assert_eq!(yarn.category(), CleanCategory::Node);
        assert!(yarn.detect());
        assert_eq!(yarn.estimate_size(), 480);
        let yarn_dry = yarn.clean(DeleteMode::DryRun);
        assert_eq!(yarn_dry.status, CleanStatus::DryRun);
        assert_eq!(yarn_dry.bytes, 480);
        assert!(yarn_dir.join("pkg.zip").exists());

        let yarn_absent = YarnCleaner::with_config(false, None, home.path().to_path_buf());
        assert!(!yarn_absent.detect());
        assert!(matches!(
            yarn_absent.clean(DeleteMode::DryRun).status,
            CleanStatus::Skipped(_)
        ));
    }

    #[test]
    fn parse_cache_dir_output_uses_stdout_and_falls_back_when_empty() {
        let home = Path::new("/Users/tester");
        assert_eq!(
            parse_cache_dir_output(
                Some("/custom/npm-cache\n"),
                Some(home),
                crate::platform::npm_cache_fallback
            ),
            Some(PathBuf::from("/custom/npm-cache"))
        );
        assert_eq!(
            parse_cache_dir_output(
                Some("  \n"),
                Some(home),
                crate::platform::npm_cache_fallback
            ),
            Some(crate::platform::npm_cache_fallback(home))
        );
        assert_eq!(
            parse_cache_dir_output(None, Some(home), crate::platform::pnpm_store_fallback),
            Some(crate::platform::pnpm_store_fallback(home))
        );
        assert_eq!(
            parse_cache_dir_output(None, Some(home), crate::platform::yarn_cache_fallback),
            Some(crate::platform::yarn_cache_fallback(home))
        );
        assert_eq!(
            parse_cache_dir_output(None, None, crate::platform::npm_cache_fallback),
            None
        );
    }

    #[test]
    fn node_cleaners_trash_reports_error_when_cache_outside_allowed_root() {
        let outside = tempfile::tempdir().unwrap();
        let allowed_root = tempfile::tempdir().unwrap();

        let npm_dir = outside.path().join(".npm");
        let pnpm_dir = outside.path().join("pnpm-store");
        let yarn_dir = outside.path().join("yarn-cache");
        for dir in [&npm_dir, &pnpm_dir, &yarn_dir] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("item.tgz"), vec![0u8; 64]).unwrap();
        }

        let npm = NpmCleaner::with_config(
            true,
            Some(npm_dir.clone()),
            allowed_root.path().to_path_buf(),
        );
        let pnpm = PnpmCleaner::with_config(
            true,
            Some(pnpm_dir.clone()),
            allowed_root.path().to_path_buf(),
        );
        let yarn = YarnCleaner::with_config(
            true,
            Some(yarn_dir.clone()),
            allowed_root.path().to_path_buf(),
        );

        assert!(matches!(
            npm.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            pnpm.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            yarn.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(npm_dir.join("item.tgz").exists());
        assert!(pnpm_dir.join("item.tgz").exists());
        assert!(yarn_dir.join("item.tgz").exists());
    }
}
