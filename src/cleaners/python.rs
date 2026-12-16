use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::cleaners::{
    clean_dirs_with_mode, clean_with_command_or_trash, first_existing_dir, skipped_result,
    sum_existing_dir_sizes, CleanCategory, CleanResult, Cleaner,
};
use crate::platform::{pip_cache_fallback, poetry_cache_fallback, uv_cache_fallback};
use crate::utils::{command_exists, run_command_capture};
use crate::DeleteMode;

#[derive(Debug)]
struct PythonCleanerSpec {
    name: &'static str,
    commands: &'static [&'static str],
    env_var: Option<&'static str>,
    cache_dir_args: &'static [&'static str],
    clean_args: &'static [&'static str],
    cache_subdirs: &'static [&'static str],
    fallback: fn(&Path) -> PathBuf,
    skip_reason: &'static str,
}

const PIP_SPEC: PythonCleanerSpec = PythonCleanerSpec {
    name: "pip Cache",
    commands: &["pip", "pip3"],
    env_var: Some("PIP_CACHE_DIR"),
    cache_dir_args: &["cache", "dir"],
    clean_args: &["cache", "purge"],
    cache_subdirs: &[],
    fallback: pip_cache_fallback,
    skip_reason: "pip not installed",
};

const UV_SPEC: PythonCleanerSpec = PythonCleanerSpec {
    name: "uv Cache",
    commands: &["uv"],
    env_var: Some("UV_CACHE_DIR"),
    cache_dir_args: &["cache", "dir"],
    clean_args: &["cache", "clean"],
    cache_subdirs: &[],
    fallback: uv_cache_fallback,
    skip_reason: "uv not installed",
};

const POETRY_SPEC: PythonCleanerSpec = PythonCleanerSpec {
    name: "Poetry Cache",
    commands: &["poetry"],
    env_var: None,
    cache_dir_args: &["config", "cache-dir"],
    clean_args: &["cache", "clear", "--all", "--no-interaction", "."],
    cache_subdirs: &["cache", "artifacts"],
    fallback: poetry_cache_fallback,
    skip_reason: "poetry not installed",
};

fn resolve_target_dirs(cache_dir: Option<PathBuf>, subdirs: &[&str]) -> Vec<PathBuf> {
    let Some(base) = cache_dir else {
        return Vec::new();
    };
    if subdirs.is_empty() {
        vec![base]
    } else {
        subdirs.iter().map(|sub| base.join(sub)).collect()
    }
}

#[derive(Debug, Clone)]
struct PythonCleanerInner {
    spec: &'static PythonCleanerSpec,
    command: Option<&'static str>,
    target_dirs: Vec<PathBuf>,
    allowed_root: PathBuf,
}

impl PythonCleanerInner {
    fn detect_from_env(spec: &'static PythonCleanerSpec) -> Self {
        let command = spec
            .commands
            .iter()
            .copied()
            .find(|cmd| command_exists(cmd));
        let home = dirs::home_dir();
        let env_override = spec.env_var.and_then(std::env::var_os);
        let stdout = if env_override.as_ref().is_none_or(|val| val.is_empty()) {
            command.and_then(|cmd| run_command_capture(cmd, spec.cache_dir_args).ok())
        } else {
            None
        };
        let cache_dir = resolve_python_cache_dir(
            env_override.as_deref(),
            stdout.as_deref(),
            home.as_deref(),
            spec.fallback,
        );

        Self {
            spec,
            command,
            target_dirs: resolve_target_dirs(cache_dir, spec.cache_subdirs),
            allowed_root: home.unwrap_or_default(),
        }
    }

    #[cfg(test)]
    fn with_config(
        spec: &'static PythonCleanerSpec,
        available: bool,
        cache_dir: Option<PathBuf>,
        allowed_root: PathBuf,
    ) -> Self {
        Self {
            spec,
            command: available.then(|| spec.commands[0]),
            target_dirs: resolve_target_dirs(cache_dir, spec.cache_subdirs),
            allowed_root,
        }
    }

    fn dirs_slice(&self) -> &[PathBuf] {
        &self.target_dirs
    }

    fn detect(&self) -> bool {
        self.command.is_some() || self.target_dirs.iter().any(|dir| dir.exists())
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(self.dirs_slice())
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        first_existing_dir(self.dirs_slice())
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.detect() {
            return skipped_result(self.spec.name, CleanCategory::Python, self.spec.skip_reason);
        }

        if let Some(cmd) = self.command {
            clean_with_command_or_trash(
                self.spec.name,
                CleanCategory::Python,
                self.dirs_slice(),
                mode,
                &self.allowed_root,
                cmd,
                self.spec.clean_args,
            )
        } else {
            clean_dirs_with_mode(
                self.spec.name,
                CleanCategory::Python,
                self.dirs_slice(),
                mode,
                &self.allowed_root,
            )
        }
    }
}

pub(crate) fn resolve_python_cache_dir(
    env_override: Option<&OsStr>,
    stdout: Option<&str>,
    home: Option<&Path>,
    fallback: fn(&Path) -> PathBuf,
) -> Option<PathBuf> {
    if let Some(dir) = env_override.filter(|v| !v.is_empty()).map(PathBuf::from) {
        return Some(dir);
    }

    if let Some(dir) = stdout
        .and_then(|out| out.lines().map(str::trim).find(|line| !line.is_empty()))
        .map(PathBuf::from)
    {
        return Some(dir);
    }

    home.map(fallback)
}

/// Cleans the pip wheel and HTTP cache (`PIP_CACHE_DIR`, `pip cache dir`, or OS-native fallback).
pub struct PipCleaner(PythonCleanerInner);

impl PipCleaner {
    /// Creates a cleaner by detecting `pip` or `pip3` on `PATH` and resolving the pip cache directory.
    pub fn new() -> Self {
        Self(PythonCleanerInner::detect_from_env(&PIP_SPEC))
    }

    /// Creates a cleaner with explicit availability, cache directory, and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(available: bool, cache_dir: Option<PathBuf>, allowed_root: PathBuf) -> Self {
        Self(PythonCleanerInner::with_config(
            &PIP_SPEC,
            available,
            cache_dir,
            allowed_root,
        ))
    }
}

impl Default for PipCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for PipCleaner {
    fn name(&self) -> &str {
        self.0.spec.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Python
    }

    fn detect(&self) -> bool {
        self.0.detect()
    }

    fn estimate_size(&self) -> u64 {
        self.0.estimate_size()
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        self.0.reveal_path()
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        self.0.clean(mode)
    }
}

/// Cleans the uv package cache (`UV_CACHE_DIR`, `uv cache dir`, or OS-native fallback).
pub struct UvCleaner(PythonCleanerInner);

impl UvCleaner {
    /// Creates a cleaner by detecting `uv` on `PATH` and resolving the uv cache directory.
    pub fn new() -> Self {
        Self(PythonCleanerInner::detect_from_env(&UV_SPEC))
    }

    /// Creates a cleaner with explicit availability, cache directory, and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(available: bool, cache_dir: Option<PathBuf>, allowed_root: PathBuf) -> Self {
        Self(PythonCleanerInner::with_config(
            &UV_SPEC,
            available,
            cache_dir,
            allowed_root,
        ))
    }
}

impl Default for UvCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for UvCleaner {
    fn name(&self) -> &str {
        self.0.spec.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Python
    }

    fn detect(&self) -> bool {
        self.0.detect()
    }

    fn estimate_size(&self) -> u64 {
        self.0.estimate_size()
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        self.0.reveal_path()
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        self.0.clean(mode)
    }
}

/// Cleans Poetry's `cache` and `artifacts` subdirectories (`poetry config cache-dir` or OS-native fallback), preserving `virtualenvs`.
pub struct PoetryCleaner(PythonCleanerInner);

impl PoetryCleaner {
    /// Creates a cleaner by detecting `poetry` on `PATH` and querying `poetry config cache-dir`.
    pub fn new() -> Self {
        Self(PythonCleanerInner::detect_from_env(&POETRY_SPEC))
    }

    /// Creates a cleaner with explicit availability, cache directory, and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(available: bool, cache_dir: Option<PathBuf>, allowed_root: PathBuf) -> Self {
        Self(PythonCleanerInner::with_config(
            &POETRY_SPEC,
            available,
            cache_dir,
            allowed_root,
        ))
    }
}

impl Default for PoetryCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for PoetryCleaner {
    fn name(&self) -> &str {
        self.0.spec.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Python
    }

    fn detect(&self) -> bool {
        self.0.detect()
    }

    fn estimate_size(&self) -> u64 {
        self.0.estimate_size()
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        self.0.reveal_path()
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        self.0.clean(mode)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::cleaners::{CleanCategory, CleanStatus, Cleaner};
    use crate::DeleteMode;

    #[test]
    fn python_cleaners_detect_estimate_and_preserve_on_dry_run() {
        let home = tempfile::tempdir().unwrap();
        let pip_dir = home.path().join("Library/Caches/pip");
        let uv_dir = home.path().join("Library/Caches/uv");
        let poetry_dir = home.path().join("Library/Caches/pypoetry");
        let poetry_cache = poetry_dir.join("cache");
        let poetry_artifacts = poetry_dir.join("artifacts");

        for (dir, size) in [
            (&pip_dir, 400usize),
            (&uv_dir, 650),
            (&poetry_cache, 500),
            (&poetry_artifacts, 400),
        ] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("pkg.whl"), vec![0u8; size]).unwrap();
        }

        let pip = PipCleaner::with_config(true, Some(pip_dir.clone()), home.path().to_path_buf());
        let uv = UvCleaner::with_config(true, Some(uv_dir.clone()), home.path().to_path_buf());
        let poetry =
            PoetryCleaner::with_config(true, Some(poetry_dir.clone()), home.path().to_path_buf());

        for (cleaner, sample_file, expected_bytes) in [
            (&pip as &dyn Cleaner, pip_dir.join("pkg.whl"), 400u64),
            (&uv as &dyn Cleaner, uv_dir.join("pkg.whl"), 650u64),
            (
                &poetry as &dyn Cleaner,
                poetry_cache.join("pkg.whl"),
                900u64,
            ),
        ] {
            assert_eq!(cleaner.category(), CleanCategory::Python);
            assert!(cleaner.detect());
            assert_eq!(cleaner.estimate_size(), expected_bytes);
            let res = cleaner.clean(DeleteMode::DryRun);
            assert_eq!(res.status, CleanStatus::DryRun);
            assert_eq!(res.bytes, expected_bytes);
            assert!(sample_file.exists());
        }
        assert!(poetry_artifacts.join("pkg.whl").exists());
    }

    #[test]
    fn poetry_cleaner_preserves_virtualenvs_and_targets_only_cache_and_artifacts() {
        let home = tempfile::tempdir().unwrap();
        let poetry_dir = home.path().join("Library/Caches/pypoetry");
        let venv_python = poetry_dir.join("virtualenvs/my-env/bin/python");
        std::fs::create_dir_all(venv_python.parent().unwrap()).unwrap();
        std::fs::write(&venv_python, vec![0u8; 2048]).unwrap();

        // With only virtualenvs/ present and CLI absent, PoetryCleaner must not detect or touch anything.
        let poetry_only_venv =
            PoetryCleaner::with_config(false, Some(poetry_dir.clone()), home.path().to_path_buf());
        assert!(!poetry_only_venv.detect());
        assert_eq!(poetry_only_venv.estimate_size(), 0);
        assert!(matches!(
            poetry_only_venv.clean(DeleteMode::DryRun).status,
            CleanStatus::Skipped(_)
        ));
        assert!(matches!(
            poetry_only_venv.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));
        assert!(venv_python.exists());

        // Populate cache/ and artifacts/ alongside virtualenvs/.
        let cache_dir = poetry_dir.join("cache");
        let artifacts_dir = poetry_dir.join("artifacts");
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::create_dir_all(&artifacts_dir).unwrap();
        std::fs::write(cache_dir.join("repo.whl"), vec![0u8; 400]).unwrap();
        std::fs::write(artifacts_dir.join("pkg.tar.gz"), vec![0u8; 300]).unwrap();

        // Even with CLI available, estimate and dry-run count ONLY cache/ and artifacts/.
        let poetry_cli =
            PoetryCleaner::with_config(true, Some(poetry_dir.clone()), home.path().to_path_buf());
        assert!(poetry_cli.detect());
        assert_eq!(poetry_cli.estimate_size(), 700);
        let dry_cli = poetry_cli.clean(DeleteMode::DryRun);
        assert_eq!(dry_cli.status, CleanStatus::DryRun);
        assert_eq!(dry_cli.bytes, 700);
        assert!(venv_python.exists());

        // CLI-absent permanent cleanup removes cache/ and artifacts/ contents while keeping virtualenvs/ intact.
        let poetry_dir_only =
            PoetryCleaner::with_config(false, Some(poetry_dir.clone()), home.path().to_path_buf());
        assert!(poetry_dir_only.detect());
        assert_eq!(poetry_dir_only.estimate_size(), 700);

        let dry = poetry_dir_only.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 700);
        assert!(cache_dir.join("repo.whl").exists());
        assert!(artifacts_dir.join("pkg.tar.gz").exists());
        assert!(venv_python.exists());

        let freed = poetry_dir_only.clean(DeleteMode::Permanent);
        assert_eq!(freed.status, CleanStatus::Freed);
        assert_eq!(freed.bytes, 700);
        assert!(cache_dir.exists());
        assert!(artifacts_dir.exists());
        assert!(!cache_dir.join("repo.whl").exists());
        assert!(!artifacts_dir.join("pkg.tar.gz").exists());
        assert!(venv_python.exists());
        assert_eq!(std::fs::metadata(&venv_python).unwrap().len(), 2048);
    }

    #[test]
    fn python_cleaners_skip_when_unavailable_and_cache_missing() {
        let home = tempfile::tempdir().unwrap();
        let missing_uv = home.path().join("nonexistent-uv");

        let pip = PipCleaner::with_config(false, None, home.path().to_path_buf());
        let uv = UvCleaner::with_config(false, Some(missing_uv), home.path().to_path_buf());
        let poetry = PoetryCleaner::with_config(false, None, home.path().to_path_buf());

        for cleaner in [
            &pip as &dyn Cleaner,
            &uv as &dyn Cleaner,
            &poetry as &dyn Cleaner,
        ] {
            assert!(!cleaner.detect());
            assert_eq!(cleaner.estimate_size(), 0);
            assert!(matches!(
                cleaner.clean(DeleteMode::DryRun).status,
                CleanStatus::Skipped(_)
            ));
            assert!(matches!(
                cleaner.clean(DeleteMode::Permanent).status,
                CleanStatus::Skipped(_)
            ));
        }
    }

    #[test]
    fn python_cleaners_reject_paths_outside_allowed_root_and_empty_root() {
        let outside = tempfile::tempdir().unwrap();
        let allowed_root = tempfile::tempdir().unwrap();

        let pip_dir = outside.path().join("pip");
        let uv_dir = outside.path().join("uv");
        let poetry_dir = outside.path().join("pypoetry");
        let poetry_cache = poetry_dir.join("cache");
        for dir in [&pip_dir, &uv_dir, &poetry_cache] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("cached.whl"), vec![0u8; 64]).unwrap();
        }

        let pip = PipCleaner::with_config(
            true,
            Some(pip_dir.clone()),
            allowed_root.path().to_path_buf(),
        );
        let uv = UvCleaner::with_config(
            true,
            Some(uv_dir.clone()),
            allowed_root.path().to_path_buf(),
        );
        let poetry = PoetryCleaner::with_config(
            true,
            Some(poetry_dir.clone()),
            allowed_root.path().to_path_buf(),
        );
        let poetry_dir_only = PoetryCleaner::with_config(
            false,
            Some(poetry_dir.clone()),
            allowed_root.path().to_path_buf(),
        );

        assert!(matches!(
            pip.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            uv.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            poetry.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            poetry_dir_only.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));

        // Fail closed when allowed_root is empty (e.g. home_dir() unavailable).
        let pip_empty = PipCleaner::with_config(false, Some(pip_dir.clone()), PathBuf::new());
        let uv_empty = UvCleaner::with_config(false, Some(uv_dir.clone()), PathBuf::new());
        let poetry_empty =
            PoetryCleaner::with_config(false, Some(poetry_dir.clone()), PathBuf::new());
        assert!(matches!(
            pip_empty.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            uv_empty.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            poetry_empty.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));

        assert!(pip_dir.join("cached.whl").exists());
        assert!(uv_dir.join("cached.whl").exists());
        assert!(poetry_cache.join("cached.whl").exists());
    }

    #[test]
    fn python_cleaners_clean_dir_contents_when_cli_unavailable_and_dir_exists() {
        let home = tempfile::tempdir().unwrap();
        let pip_dir = home.path().join("Library/Caches/pip");
        let uv_dir = home.path().join("Library/Caches/uv");
        let poetry_dir = home.path().join("Library/Caches/pypoetry");
        let poetry_artifacts = poetry_dir.join("artifacts");

        for (dir, file, size) in [
            (&pip_dir, "wheel.whl", 256usize),
            (&uv_dir, "archive.tar.gz", 384),
            (&poetry_artifacts, "artifact.tar.gz", 512),
        ] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(file), vec![0u8; size]).unwrap();
        }

        let pip = PipCleaner::with_config(false, Some(pip_dir.clone()), home.path().to_path_buf());
        let uv = UvCleaner::with_config(false, Some(uv_dir.clone()), home.path().to_path_buf());
        let poetry =
            PoetryCleaner::with_config(false, Some(poetry_dir.clone()), home.path().to_path_buf());

        for (cleaner, dir, file, expected_bytes) in [
            (&pip as &dyn Cleaner, &pip_dir, "wheel.whl", 256u64),
            (&uv as &dyn Cleaner, &uv_dir, "archive.tar.gz", 384u64),
            (
                &poetry as &dyn Cleaner,
                &poetry_artifacts,
                "artifact.tar.gz",
                512u64,
            ),
        ] {
            assert!(cleaner.detect());
            assert_eq!(cleaner.estimate_size(), expected_bytes);

            let freed = cleaner.clean(DeleteMode::Permanent);
            assert_eq!(freed.status, CleanStatus::Freed);
            assert_eq!(freed.bytes, expected_bytes);
            assert!(dir.exists());
            assert!(!dir.join(file).exists());
        }
    }

    #[test]
    fn resolve_python_cache_dir_prefers_env_then_stdout_then_fallback() {
        let home = Path::new("/Users/tester");
        let custom_env = std::ffi::OsStr::new("/env/pip-cache");
        let empty_env = std::ffi::OsStr::new("");

        assert_eq!(
            resolve_python_cache_dir(
                Some(custom_env),
                Some("/stdout/pip-cache\n"),
                Some(home),
                crate::platform::pip_cache_fallback,
            ),
            Some(PathBuf::from("/env/pip-cache"))
        );
        assert_eq!(
            resolve_python_cache_dir(
                Some(empty_env),
                Some("/stdout/pip-cache\n"),
                Some(home),
                crate::platform::pip_cache_fallback,
            ),
            Some(PathBuf::from("/stdout/pip-cache"))
        );
        assert_eq!(
            resolve_python_cache_dir(
                None,
                Some("  \n"),
                Some(home),
                crate::platform::uv_cache_fallback,
            ),
            Some(crate::platform::uv_cache_fallback(home))
        );
        assert_eq!(
            resolve_python_cache_dir(
                None,
                None,
                Some(home),
                crate::platform::poetry_cache_fallback,
            ),
            Some(crate::platform::poetry_cache_fallback(home))
        );
        assert_eq!(
            resolve_python_cache_dir(None, None, None, crate::platform::pip_cache_fallback),
            None
        );
    }
}
