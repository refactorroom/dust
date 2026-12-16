use std::path::PathBuf;

use crate::cleaners::{clean_dirs_with_mode, CleanCategory, CleanResult, CleanStatus, Cleaner};
use crate::utils::{dir_size, is_safe_to_delete_within, DustError};
use crate::DeleteMode;

/// User-configured custom cache directory cleaner.
pub struct CustomCacheCleaner {
    name: String,
    path: PathBuf,
    allowed_root: PathBuf,
}

impl CustomCacheCleaner {
    /// Creates a new custom cache cleaner bounded to `allowed_root`.
    pub fn new(name: String, path: PathBuf, allowed_root: PathBuf) -> Self {
        Self {
            name,
            path,
            allowed_root,
        }
    }

    fn validate_target(&self) -> Result<PathBuf, CleanStatus> {
        if self.name.trim().is_empty() {
            return Err(CleanStatus::Error(
                "custom cache name cannot be empty".to_string(),
            ));
        }
        if self.path.as_os_str().is_empty() {
            return Err(CleanStatus::Error(
                "custom cache path cannot be empty".to_string(),
            ));
        }
        if !self.path.is_absolute() {
            return Err(CleanStatus::Error(format!(
                "custom cache path must be absolute (or start with ~/): {}",
                self.path.display()
            )));
        }

        match is_safe_to_delete_within(&self.path, &self.allowed_root) {
            Ok(canon) => {
                if !canon.is_dir() {
                    return Err(CleanStatus::Error(format!(
                        "custom cache path is not a directory: {}",
                        canon.display()
                    )));
                }
                Ok(canon)
            }
            Err(DustError::NotFound(_)) => Err(CleanStatus::Skipped(
                "custom cache directory not found".to_string(),
            )),
            Err(err) => Err(CleanStatus::Error(err.to_string())),
        }
    }

    /// Validates the custom cache target and returns its estimated byte size,
    /// or the exact `CleanStatus::Skipped` / `CleanStatus::Error` status.
    pub(crate) fn probe(&self) -> Result<u64, CleanStatus> {
        self.validate_target().map(|canon| dir_size(&canon))
    }
}

impl Cleaner for CustomCacheCleaner {
    fn name(&self) -> &str {
        &self.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Custom
    }

    fn detect(&self) -> bool {
        self.validate_target().is_ok()
    }

    fn estimate_size(&self) -> u64 {
        self.validate_target().map_or(0, |canon| dir_size(&canon))
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        self.validate_target().ok()
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        match self.validate_target() {
            Ok(canon) => clean_dirs_with_mode(
                &self.name,
                CleanCategory::Custom,
                &[canon],
                mode,
                &self.allowed_root,
            ),
            Err(status) => CleanResult {
                target: self.name.clone(),
                category: CleanCategory::Custom,
                bytes: 0,
                status,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::test_helpers::create_dir_symlink;
    use std::path::Path;

    #[test]
    fn rejects_blocklisted_and_outside_home_paths() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("keep.bin");
        std::fs::write(&outside_file, vec![1u8; 64]).unwrap();

        let escape_link = home.path().join("escape_cache");
        create_dir_symlink(outside.path(), &escape_link).unwrap();

        #[cfg(unix)]
        let blocked_paths = vec![
            PathBuf::from("/"),
            home.path().to_path_buf(),
            outside.path().to_path_buf(),
            escape_link,
        ];
        #[cfg(windows)]
        let blocked_paths = vec![
            PathBuf::from(r"C:\"),
            home.path().to_path_buf(),
            outside.path().to_path_buf(),
            escape_link,
        ];

        for path in blocked_paths {
            let cleaner = CustomCacheCleaner::new(
                "Unsafe Cache".to_string(),
                path.clone(),
                home.path().to_path_buf(),
            );
            assert!(!cleaner.detect(), "should not detect {}", path.display());
            assert_eq!(cleaner.estimate_size(), 0);
            assert!(
                matches!(
                    cleaner.clean(DeleteMode::DryRun).status,
                    CleanStatus::Error(_)
                ),
                "dry-run should reject {}",
                path.display()
            );
            assert!(
                matches!(
                    cleaner.clean(DeleteMode::Permanent).status,
                    CleanStatus::Error(_)
                ),
                "permanent clean should reject {}",
                path.display()
            );
        }

        assert!(outside_file.exists());
    }

    #[test]
    fn dry_run_preserves_files_and_permanent_cleans_contents() {
        let home = tempfile::tempdir().unwrap();
        let cache_dir = home.path().join("my-custom-cache");
        std::fs::create_dir_all(cache_dir.join("nested")).unwrap();
        std::fs::write(cache_dir.join("a.bin"), vec![0u8; 200]).unwrap();
        std::fs::write(cache_dir.join("nested/b.bin"), vec![0u8; 100]).unwrap();

        let cleaner = CustomCacheCleaner::new(
            "My Custom Cache".to_string(),
            cache_dir.clone(),
            home.path().to_path_buf(),
        );
        assert_eq!(cleaner.name(), "My Custom Cache");
        assert_eq!(cleaner.category(), CleanCategory::Custom);
        assert!(cleaner.detect());
        assert_eq!(cleaner.estimate_size(), 300);

        let dry = cleaner.clean(DeleteMode::DryRun);
        assert_eq!(dry.category, CleanCategory::Custom);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 300);
        assert!(cache_dir.join("a.bin").exists());
        assert!(cache_dir.join("nested/b.bin").exists());

        let freed = cleaner.clean(DeleteMode::Permanent);
        assert_eq!(freed.category, CleanCategory::Custom);
        assert_eq!(freed.status, CleanStatus::Freed);
        assert_eq!(freed.bytes, 300);
        assert!(cache_dir.exists());
        assert_eq!(std::fs::read_dir(&cache_dir).unwrap().count(), 0);
    }

    #[test]
    fn missing_path_returns_skipped() {
        let home = tempfile::tempdir().unwrap();
        let missing = home.path().join("does-not-exist");
        let cleaner = CustomCacheCleaner::new(
            "Missing Cache".to_string(),
            missing,
            home.path().to_path_buf(),
        );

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

    #[test]
    fn blank_name_or_empty_path_rejected_safely() {
        let home = tempfile::tempdir().unwrap();
        let valid_dir = home.path().join("valid");
        std::fs::create_dir(&valid_dir).unwrap();
        std::fs::write(valid_dir.join("keep.bin"), b"keep").unwrap();

        let blank_name = CustomCacheCleaner::new(
            "   ".to_string(),
            valid_dir.clone(),
            home.path().to_path_buf(),
        );
        assert!(!blank_name.detect());
        assert_eq!(blank_name.estimate_size(), 0);
        assert!(matches!(
            blank_name.clean(DeleteMode::DryRun).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            blank_name.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(valid_dir.join("keep.bin").exists());

        let empty_path = CustomCacheCleaner::new(
            "Empty Path".to_string(),
            PathBuf::from(Path::new("")),
            home.path().to_path_buf(),
        );
        assert!(!empty_path.detect());
        assert_eq!(empty_path.estimate_size(), 0);
        assert!(matches!(
            empty_path.clean(DeleteMode::DryRun).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            empty_path.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
    }

    #[test]
    fn rejects_relative_paths() {
        let home = tempfile::tempdir().unwrap();

        for rel in [".", "build", "../escape"] {
            let cleaner = CustomCacheCleaner::new(
                "Relative Cache".to_string(),
                PathBuf::from(rel),
                home.path().to_path_buf(),
            );
            assert!(!cleaner.detect(), "should not detect relative path `{rel}`");
            assert_eq!(cleaner.estimate_size(), 0);
            match cleaner.probe() {
                Err(CleanStatus::Error(msg)) => {
                    assert!(
                        msg.contains("must be absolute"),
                        "unexpected error message for `{rel}`: {msg}"
                    );
                }
                other => panic!("expected CleanStatus::Error for `{rel}`, got {other:?}"),
            }
            assert!(matches!(
                cleaner.clean(DeleteMode::DryRun).status,
                CleanStatus::Error(_)
            ));
            assert!(matches!(
                cleaner.clean(DeleteMode::Permanent).status,
                CleanStatus::Error(_)
            ));
        }
    }
}
