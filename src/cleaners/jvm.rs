use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::cleaners::{
    clean_dirs_with_mode, first_existing_dir, skipped_result, sum_existing_dir_sizes,
    CleanCategory, CleanResult, Cleaner,
};
use crate::platform::pub_cache_fallback;
use crate::DeleteMode;

#[derive(Debug)]
struct JvmCleanerSpec {
    name: &'static str,
    skip_reason: &'static str,
}

const GRADLE_SPEC: JvmCleanerSpec = JvmCleanerSpec {
    name: "Gradle Cache",
    skip_reason: "Gradle cache not found",
};

const MAVEN_SPEC: JvmCleanerSpec = JvmCleanerSpec {
    name: "Maven Cache",
    skip_reason: "Maven repository not found",
};

const FLUTTER_PUB_SPEC: JvmCleanerSpec = JvmCleanerSpec {
    name: "Flutter Pub Cache",
    skip_reason: "Flutter pub-cache not found",
};

#[derive(Debug, Clone)]
struct JvmCleanerInner {
    spec: &'static JvmCleanerSpec,
    cache_dir: Option<PathBuf>,
    allowed_root: PathBuf,
}

impl JvmCleanerInner {
    fn new(
        spec: &'static JvmCleanerSpec,
        cache_dir: Option<PathBuf>,
        home: Option<PathBuf>,
    ) -> Self {
        Self {
            spec,
            cache_dir,
            allowed_root: home.unwrap_or_default(),
        }
    }

    #[cfg(test)]
    fn with_config(
        spec: &'static JvmCleanerSpec,
        cache_dir: Option<PathBuf>,
        allowed_root: PathBuf,
    ) -> Self {
        Self {
            spec,
            cache_dir,
            allowed_root,
        }
    }

    fn dirs_slice(&self) -> &[PathBuf] {
        self.cache_dir.as_slice()
    }

    fn detect(&self) -> bool {
        self.cache_dir.as_ref().is_some_and(|dir| dir.exists())
    }

    fn estimate_size(&self) -> u64 {
        sum_existing_dir_sizes(self.dirs_slice())
    }

    fn reveal_path(&self) -> Option<PathBuf> {
        first_existing_dir(self.dirs_slice())
    }

    fn clean(&self, mode: DeleteMode) -> CleanResult {
        if !self.detect() {
            return skipped_result(self.spec.name, CleanCategory::Jvm, self.spec.skip_reason);
        }

        clean_dirs_with_mode(
            self.spec.name,
            CleanCategory::Jvm,
            self.dirs_slice(),
            mode,
            &self.allowed_root,
        )
    }
}

pub(crate) fn resolve_gradle_cache_dir(
    env_override: Option<&OsStr>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(gradle_home) = env_override.filter(|v| !v.is_empty()).map(PathBuf::from) {
        return Some(gradle_home.join("caches"));
    }
    home.map(|h| h.join(".gradle").join("caches"))
}

pub(crate) fn resolve_maven_repo_dir(home: Option<&Path>) -> Option<PathBuf> {
    home.map(|h| h.join(".m2").join("repository"))
}

pub(crate) fn resolve_pub_cache_dir(
    env_override: Option<&OsStr>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(pub_cache) = env_override.filter(|v| !v.is_empty()).map(PathBuf::from) {
        return Some(pub_cache);
    }
    home.map(pub_cache_fallback)
}

/// Cleans Gradle build/dependency caches (`GRADLE_USER_HOME/caches` or `~/.gradle/caches`), preserving `gradle.properties`.
pub struct GradleCleaner(JvmCleanerInner);

impl GradleCleaner {
    /// Creates a cleaner targeting `GRADLE_USER_HOME/caches` or `~/.gradle/caches` within `$HOME`.
    pub fn new() -> Self {
        let home = dirs::home_dir();
        let env_override = std::env::var_os("GRADLE_USER_HOME");
        let cache_dir = resolve_gradle_cache_dir(env_override.as_deref(), home.as_deref());
        Self(JvmCleanerInner::new(&GRADLE_SPEC, cache_dir, home))
    }

    /// Creates a cleaner with explicit cache directory and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(cache_dir: Option<PathBuf>, allowed_root: PathBuf) -> Self {
        Self(JvmCleanerInner::with_config(
            &GRADLE_SPEC,
            cache_dir,
            allowed_root,
        ))
    }
}

impl Default for GradleCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for GradleCleaner {
    fn name(&self) -> &str {
        self.0.spec.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Jvm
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

/// Cleans the Maven local artifact repository (`~/.m2/repository`), preserving `settings.xml`.
pub struct MavenCleaner(JvmCleanerInner);

impl MavenCleaner {
    /// Creates a cleaner targeting `~/.m2/repository` within `$HOME`.
    pub fn new() -> Self {
        let home = dirs::home_dir();
        let cache_dir = resolve_maven_repo_dir(home.as_deref());
        Self(JvmCleanerInner::new(&MAVEN_SPEC, cache_dir, home))
    }

    /// Creates a cleaner with explicit repository directory and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(cache_dir: Option<PathBuf>, allowed_root: PathBuf) -> Self {
        Self(JvmCleanerInner::with_config(
            &MAVEN_SPEC,
            cache_dir,
            allowed_root,
        ))
    }
}

impl Default for MavenCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for MavenCleaner {
    fn name(&self) -> &str {
        self.0.spec.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Jvm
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

/// Cleans the Flutter/Dart pub package cache (`PUB_CACHE` or OS-native fallback).
pub struct FlutterPubCacheCleaner(JvmCleanerInner);

impl FlutterPubCacheCleaner {
    /// Creates a cleaner targeting `PUB_CACHE` or the OS-native pub-cache fallback within `$HOME`.
    pub fn new() -> Self {
        let home = dirs::home_dir();
        let env_override = std::env::var_os("PUB_CACHE");
        let cache_dir = resolve_pub_cache_dir(env_override.as_deref(), home.as_deref());
        Self(JvmCleanerInner::new(&FLUTTER_PUB_SPEC, cache_dir, home))
    }

    /// Creates a cleaner with explicit pub-cache directory and safety root (used in tests).
    #[cfg(test)]
    pub fn with_config(cache_dir: Option<PathBuf>, allowed_root: PathBuf) -> Self {
        Self(JvmCleanerInner::with_config(
            &FLUTTER_PUB_SPEC,
            cache_dir,
            allowed_root,
        ))
    }
}

impl Default for FlutterPubCacheCleaner {
    fn default() -> Self {
        Self::new()
    }
}

impl Cleaner for FlutterPubCacheCleaner {
    fn name(&self) -> &str {
        self.0.spec.name
    }

    fn category(&self) -> CleanCategory {
        CleanCategory::Jvm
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
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::cleaners::{CleanCategory, CleanStatus, Cleaner};
    use crate::DeleteMode;

    #[test]
    fn gradle_cleaner_cleans_only_caches_and_preserves_gradle_properties() {
        let home = tempfile::tempdir().unwrap();
        let gradle_home = home.path().join(".gradle");
        let caches_dir = gradle_home.join("caches");
        let modules_dir = caches_dir.join("modules-2");
        let wrapper_dir = gradle_home.join("wrapper");
        std::fs::create_dir_all(&modules_dir).unwrap();
        std::fs::create_dir_all(&wrapper_dir).unwrap();
        std::fs::write(modules_dir.join("artifact.jar"), vec![0u8; 600]).unwrap();
        std::fs::write(
            gradle_home.join("gradle.properties"),
            b"org.gradle.daemon=true",
        )
        .unwrap();
        std::fs::write(wrapper_dir.join("wrapper.jar"), vec![1u8; 128]).unwrap();

        let cleaner =
            GradleCleaner::with_config(Some(caches_dir.clone()), home.path().to_path_buf());
        assert_eq!(cleaner.category(), CleanCategory::Jvm);
        assert!(cleaner.detect());
        assert_eq!(cleaner.estimate_size(), 600);

        let dry = cleaner.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 600);
        assert!(modules_dir.join("artifact.jar").exists());
        assert!(gradle_home.join("gradle.properties").exists());

        let freed = cleaner.clean(DeleteMode::Permanent);
        assert_eq!(freed.status, CleanStatus::Freed);
        assert_eq!(freed.bytes, 600);
        assert!(caches_dir.exists());
        assert_eq!(cleaner.estimate_size(), 0);
        assert_eq!(
            std::fs::read(gradle_home.join("gradle.properties")).unwrap(),
            b"org.gradle.daemon=true"
        );
        assert!(wrapper_dir.join("wrapper.jar").exists());
    }

    #[test]
    fn maven_cleaner_cleans_only_repository_and_preserves_settings_xml() {
        let home = tempfile::tempdir().unwrap();
        let m2_dir = home.path().join(".m2");
        let repo_dir = m2_dir.join("repository");
        let group_dir = repo_dir.join("com/example");
        std::fs::create_dir_all(&group_dir).unwrap();
        std::fs::write(group_dir.join("lib.jar"), vec![0u8; 750]).unwrap();
        std::fs::write(m2_dir.join("settings.xml"), b"<settings/>").unwrap();

        let cleaner = MavenCleaner::with_config(Some(repo_dir.clone()), home.path().to_path_buf());
        assert_eq!(cleaner.category(), CleanCategory::Jvm);
        assert!(cleaner.detect());
        assert_eq!(cleaner.estimate_size(), 750);

        let dry = cleaner.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 750);
        assert!(group_dir.join("lib.jar").exists());

        let freed = cleaner.clean(DeleteMode::Permanent);
        assert_eq!(freed.status, CleanStatus::Freed);
        assert_eq!(freed.bytes, 750);
        assert!(repo_dir.exists());
        assert_eq!(cleaner.estimate_size(), 0);
        assert_eq!(
            std::fs::read(m2_dir.join("settings.xml")).unwrap(),
            b"<settings/>"
        );
    }

    #[test]
    fn flutter_pub_cache_cleaner_dry_run_clean_skip_and_boundary() {
        let home = tempfile::tempdir().unwrap();
        let pub_cache = home.path().join(".pub-cache");
        let hosted = pub_cache.join("hosted");
        std::fs::create_dir_all(&hosted).unwrap();
        std::fs::write(hosted.join("pkg.tar.gz"), vec![0u8; 512]).unwrap();

        let cleaner =
            FlutterPubCacheCleaner::with_config(Some(pub_cache.clone()), home.path().to_path_buf());
        assert_eq!(cleaner.category(), CleanCategory::Jvm);
        assert!(cleaner.detect());
        assert_eq!(cleaner.estimate_size(), 512);

        let dry = cleaner.clean(DeleteMode::DryRun);
        assert_eq!(dry.status, CleanStatus::DryRun);
        assert_eq!(dry.bytes, 512);
        assert!(hosted.join("pkg.tar.gz").exists());

        let freed = cleaner.clean(DeleteMode::Permanent);
        assert_eq!(freed.status, CleanStatus::Freed);
        assert_eq!(freed.bytes, 512);
        assert!(pub_cache.exists());
        assert_eq!(cleaner.estimate_size(), 0);

        let missing = FlutterPubCacheCleaner::with_config(
            Some(home.path().join("missing-pub-cache")),
            home.path().to_path_buf(),
        );
        assert!(!missing.detect());
        assert_eq!(missing.estimate_size(), 0);
        assert!(matches!(
            missing.clean(DeleteMode::DryRun).status,
            CleanStatus::Skipped(_)
        ));
        assert!(matches!(
            missing.clean(DeleteMode::Permanent).status,
            CleanStatus::Skipped(_)
        ));

        let outside = tempfile::tempdir().unwrap();
        let allowed_root = tempfile::tempdir().unwrap();
        let outside_pub = outside.path().join("pub-cache");
        std::fs::create_dir_all(&outside_pub).unwrap();
        std::fs::write(outside_pub.join("pkg.tar.gz"), vec![0u8; 64]).unwrap();

        let outside_cleaner = FlutterPubCacheCleaner::with_config(
            Some(outside_pub.clone()),
            allowed_root.path().to_path_buf(),
        );
        assert!(matches!(
            outside_cleaner.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            outside_cleaner.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(outside_pub.join("pkg.tar.gz").exists());

        let empty_root_cleaner =
            FlutterPubCacheCleaner::with_config(Some(outside_pub.clone()), PathBuf::new());
        assert!(matches!(
            empty_root_cleaner.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(outside_pub.join("pkg.tar.gz").exists());
    }

    #[test]
    fn gradle_and_maven_cleaners_skip_when_missing_and_reject_outside_allowed_root() {
        let home = tempfile::tempdir().unwrap();
        let missing_gradle = GradleCleaner::with_config(
            Some(home.path().join(".gradle/caches")),
            home.path().to_path_buf(),
        );
        let missing_maven = MavenCleaner::with_config(None, home.path().to_path_buf());

        for cleaner in [
            &missing_gradle as &dyn Cleaner,
            &missing_maven as &dyn Cleaner,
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

        let outside = tempfile::tempdir().unwrap();
        let allowed_root = tempfile::tempdir().unwrap();
        let gradle_caches = outside.path().join(".gradle/caches");
        let maven_repo = outside.path().join(".m2/repository");
        for dir in [&gradle_caches, &maven_repo] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("item.jar"), vec![0u8; 64]).unwrap();
        }

        let gradle_outside = GradleCleaner::with_config(
            Some(gradle_caches.clone()),
            allowed_root.path().to_path_buf(),
        );
        let maven_outside =
            MavenCleaner::with_config(Some(maven_repo.clone()), allowed_root.path().to_path_buf());
        let gradle_empty_root =
            GradleCleaner::with_config(Some(gradle_caches.clone()), PathBuf::new());

        assert!(matches!(
            gradle_outside.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            gradle_outside.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            maven_outside.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            maven_outside.clean(DeleteMode::Trash).status,
            CleanStatus::Error(_)
        ));
        assert!(matches!(
            gradle_empty_root.clean(DeleteMode::Permanent).status,
            CleanStatus::Error(_)
        ));
        assert!(gradle_caches.join("item.jar").exists());
        assert!(maven_repo.join("item.jar").exists());
    }

    #[test]
    fn resolve_jvm_cache_dirs_handle_env_overrides_and_fallbacks() {
        let home = Path::new("/Users/tester");

        assert_eq!(
            resolve_gradle_cache_dir(Some(OsStr::new("/custom/gradle")), Some(home)),
            Some(PathBuf::from("/custom/gradle/caches"))
        );
        assert_eq!(
            resolve_gradle_cache_dir(Some(OsStr::new("")), Some(home)),
            Some(home.join(".gradle/caches"))
        );
        assert_eq!(
            resolve_gradle_cache_dir(None, Some(home)),
            Some(home.join(".gradle/caches"))
        );
        assert_eq!(resolve_gradle_cache_dir(None, None), None);

        assert_eq!(
            resolve_maven_repo_dir(Some(home)),
            Some(home.join(".m2/repository"))
        );
        assert_eq!(resolve_maven_repo_dir(None), None);

        assert_eq!(
            resolve_pub_cache_dir(Some(OsStr::new("/custom/pub-cache")), Some(home)),
            Some(PathBuf::from("/custom/pub-cache"))
        );
        assert_eq!(
            resolve_pub_cache_dir(Some(OsStr::new("")), Some(home)),
            Some(crate::platform::pub_cache_fallback(home))
        );
        assert_eq!(
            resolve_pub_cache_dir(None, Some(home)),
            Some(crate::platform::pub_cache_fallback(home))
        );
        assert_eq!(resolve_pub_cache_dir(None, None), None);
    }
}
