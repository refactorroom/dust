use std::path::{Path, PathBuf};

use crate::cleaners::{
    clean_dirs_within, first_existing_dir, sum_existing_dir_sizes, CleanCategory, CleanResult,
    CleanStatus, Cleaner,
};
use crate::utils::command_exists;
use crate::DeleteMode;

pub(crate) fn build_entry(name: &std::ffi::OsStr) -> bool {
    name == "log.txt"
        || name.to_str().is_some_and(|s| {
            s.len() == 2
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

pub(crate) fn purge(build: &Path) -> Result<(), String> {
    let (exe, path) = crate::query::tool_path("go", None, None)?;
    let cwd = tempfile::tempdir().map_err(|e| e.to_string())?;
    // Bind the command to the reviewed directory. In particular, GOFLAGS
    // and the user's GOENV file must not add -modcache or -fuzzcache.
    let output = std::process::Command::new(exe)
        .args(["clean", "-cache"])
        .current_dir(cwd.path())
        .env("PATH", path)
        .env("GOCACHE", build)
        .env("GOENV", "off")
        .env("GOTOOLCHAIN", "local")
        .env("GOWORK", "off")
        .env_remove("GOFLAGS")
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .output()
        .map_err(|e| format!("go clean -cache: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "go clean -cache ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

/// Discovers Go caches. Permanent cleanup preserves downloaded modules.
pub struct GoCleaner {
    go_available: bool,
    cache_dirs: Vec<PathBuf>,
    allowed_root: PathBuf,
}

impl GoCleaner {
    /// Creates a cleaner by detecting `go` on `PATH` and querying `go env GOCACHE GOMODCACHE`.
    pub fn new() -> Self {
        let go_available = command_exists("go");
        let home = dirs::home_dir().unwrap_or_default();
        let cache_dirs = if go_available && !home.as_os_str().is_empty() {
            resolve_go_cache_dirs(&home)
        } else {
            Vec::new()
        };
        Self {
            go_available,
            cache_dirs,
            allowed_root: home,
        }
    }

    /// Creates a cleaner with explicit availability, cache directories, and safety root (used in tests).
    #[cfg(test)]
    pub fn with_paths(go_available: bool, cache_dirs: Vec<PathBuf>, allowed_root: PathBuf) -> Self {
        Self {
            go_available,
            cache_dirs,
            allowed_root,
        }
    }
}

impl Default for GoCleaner {
    fn default() -> Self {
        Self::new()
    }
}

fn resolve_go_cache_dirs(home: &Path) -> Vec<PathBuf> {
    let output = crate::query::query("go", &["env", "GOCACHE", "GOMODCACHE"], None, &false.into())
        .unwrap_or_default();
    parse_go_env_paths(&output, home)
}

fn parse_go_env_paths(output: &str, home: &Path) -> Vec<PathBuf> {
    let mut lines = output.lines().map(str::trim);
    let gocache = lines
        .next()
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("off"))
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::platform::go_cache_fallback(home));
    let gomodcache = lines
        .next()
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("off"))
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("go/pkg/mod"));

    let mut dirs = Vec::with_capacity(2);
    dirs.push(gocache);
    if !dirs.contains(&gomodcache) {
        dirs.push(gomodcache);
    }
    dirs
}

impl Cleaner for GoCleaner {
    fn name(&self) -> &str {
        "Go Cache"
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Go
    }

    fn detect(&self) -> bool {
        self.go_available
    }

    fn parts(&self) -> Vec<super::CachePart<'_>> {
        use super::CachePart;
        let [build, modules] = self.cache_dirs.as_slice() else {
            return vec![];
        };
        // A custom nested cache cannot safely be cleaned independently.
        if build.starts_with(modules) || modules.starts_with(build) {
            return vec![];
        }
        vec![
            CachePart::new("Module cache", modules, &self.allowed_root),
            CachePart::new("Build and test cache", build, &self.allowed_root)
                .matching(|n| n != "fuzz"),
            CachePart::new("Fuzz cache", build, &self.allowed_root).matching(|n| n == "fuzz"),
        ]
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(&self.cache_dirs)
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        first_existing_dir(&self.cache_dirs)
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.detect() {
            return CleanResult {
                target: self.name().to_string(),
                category: self.category(),
                bytes: 0,
                status: CleanStatus::Skipped("go not installed".to_string()),
            };
        }

        let before = self.estimate_size();
        match mode {
            DeleteMode::DryRun => CleanResult {
                target: self.name().to_string(),
                category: self.category(),
                bytes: before,
                status: CleanStatus::DryRun,
            },
            DeleteMode::Trash => clean_dirs_within(
                self.name(),
                self.category(),
                &self.cache_dirs,
                DeleteMode::Trash,
                &self.allowed_root,
            ),
            DeleteMode::Permanent => {
                let result = match self.cache_dirs.as_slice() {
                    [build, modules]
                        if build.starts_with(&self.allowed_root)
                            && !self.allowed_root.as_os_str().is_empty()
                            && !build.starts_with(modules)
                            && !modules.starts_with(build) =>
                    {
                        crate::policy::Snapshot::go_build(build, &self.allowed_root)
                            .map_err(|e| e.to_string())
                            .and_then(|s| purge(&s.path))
                    }
                    _ => Err("unverified Go cache paths".into()),
                };
                match result {
                    Ok(_) => {
                        let after = self.estimate_size();
                        CleanResult {
                            target: self.name().to_string(),
                            category: self.category(),
                            bytes: before.saturating_sub(after),
                            status: CleanStatus::Freed,
                        }
                    }
                    Err(err) => CleanResult {
                        target: self.name().to_string(),
                        category: self.category(),
                        bytes: 0,
                        status: CleanStatus::Error(err.to_string()),
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_parts_preserve_unselected_go_caches() {
        let home = tempfile::tempdir().unwrap();
        let build = home.path().join("build");
        let modules = home.path().join("mod");
        let fuzz = build.join("fuzz");
        std::fs::create_dir_all(&fuzz).unwrap();
        std::fs::create_dir_all(&modules).unwrap();
        std::fs::write(build.join("object"), b"123").unwrap();
        std::fs::write(fuzz.join("corpus"), b"12345").unwrap();
        std::fs::write(modules.join("package"), b"1234567").unwrap();
        let cleaner = GoCleaner::with_paths(
            true,
            vec![build.clone(), modules.clone()],
            home.path().into(),
        );
        let parts = cleaner.parts();
        let sizes: Vec<_> = parts
            .iter()
            .map(|p| p.run(&cleaner, DeleteMode::DryRun).bytes)
            .collect();
        assert_eq!(sizes, [7, 3, 5]);
        assert_eq!(sizes.iter().sum::<u64>(), cleaner.estimate_size());
        for (index, remaining) in [(1, 12), (2, 7), (0, 0)] {
            let result = parts[index].run(&cleaner, DeleteMode::Permanent);
            assert_eq!(result.status, CleanStatus::Freed);
            assert_eq!(result.bytes, sizes[index]);
            assert_eq!(cleaner.estimate_size(), remaining);
        }
        assert!(build.exists() && modules.exists());
    }

    #[test]
    fn go_cleaner_skips_when_not_installed_and_dry_run_never_deletes() {
        let home = tempfile::tempdir().unwrap();
        let absent = GoCleaner::with_paths(false, vec![], home.path().to_path_buf());
        assert!(!absent.detect());
        assert!(matches!(
            absent.clean(DeleteMode::DryRun).status,
            CleanStatus::Skipped(_)
        ));

        let gocache = home.path().join("go-build");
        std::fs::create_dir_all(&gocache).unwrap();
        std::fs::write(gocache.join("obj"), vec![0u8; 512]).unwrap();
        let present = GoCleaner::with_paths(true, vec![gocache.clone()], home.path().to_path_buf());
        assert!(present.detect());
        assert_eq!(present.estimate_size(), 512);
        let dry = present.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 512);
        assert!(gocache.join("obj").exists());
    }

    #[test]
    fn parse_go_env_paths_uses_env_values_and_falls_back_when_empty() {
        let home = Path::new("/Users/tester");
        let parsed = parse_go_env_paths("/custom/gocache\n/custom/modcache\n", home);
        assert_eq!(
            parsed,
            vec![
                PathBuf::from("/custom/gocache"),
                PathBuf::from("/custom/modcache")
            ]
        );

        let fallback = parse_go_env_paths("", home);
        assert_eq!(
            fallback,
            vec![
                crate::platform::go_cache_fallback(home),
                home.join("go/pkg/mod")
            ]
        );

        let partial = parse_go_env_paths("/custom/gocache\n\n", home);
        assert_eq!(
            partial,
            vec![PathBuf::from("/custom/gocache"), home.join("go/pkg/mod")]
        );

        let off_cache = parse_go_env_paths("off\n/custom/modcache\n", home);
        assert_eq!(
            off_cache,
            vec![
                crate::platform::go_cache_fallback(home),
                PathBuf::from("/custom/modcache")
            ]
        );
    }

    #[test]
    fn go_cleaner_fails_closed_when_allowed_root_is_empty() {
        let home = tempfile::tempdir().unwrap();
        let gocache = home.path().join("go-build");
        std::fs::create_dir_all(&gocache).unwrap();
        std::fs::write(gocache.join("obj"), vec![0u8; 256]).unwrap();

        let cleaner = GoCleaner::with_paths(true, vec![gocache.clone()], PathBuf::new());
        let res = cleaner.clean(DeleteMode::Trash);
        assert!(matches!(res.status, CleanStatus::Error(_)));
        assert!(gocache.join("obj").exists());
    }

    #[test]
    fn go_cleaner_trash_reports_error_when_cache_outside_allowed_root() {
        let outside = tempfile::tempdir().unwrap();
        let allowed_root = tempfile::tempdir().unwrap();
        let gocache = outside.path().join("go-build");
        std::fs::create_dir_all(&gocache).unwrap();
        std::fs::write(gocache.join("obj"), vec![0u8; 256]).unwrap();

        let cleaner = GoCleaner::with_paths(
            true,
            vec![gocache.clone()],
            allowed_root.path().to_path_buf(),
        );
        let res = cleaner.clean(DeleteMode::Trash);
        assert!(matches!(res.status, CleanStatus::Error(_)));
        assert!(gocache.join("obj").exists());
    }
}
