use std::fmt;
use std::path::PathBuf;

use std::sync::atomic::AtomicBool;

use crate::{platform, utils::dir_size};

const SKIP_MTIME_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".next",
    ".nuxt",
    "dist",
    "build",
    ".git",
];

/// Kind of cleanable project build or dependency artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    NodeModules,
    CargoTarget,
    Next,
    Nuxt,
    Dist,
    Build,
}

impl fmt::Display for ArtifactKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            ArtifactKind::NodeModules => "node_modules",
            ArtifactKind::CargoTarget => "target",
            ArtifactKind::Next => ".next",
            ArtifactKind::Nuxt => ".nuxt",
            ArtifactKind::Dist => "dist",
            ArtifactKind::Build => "build",
        };
        f.write_str(label)
    }
}

/// Configuration controlling local project artifact scanning.
#[derive(Debug, Clone)]
pub struct ScanConfig {
    /// Directory to search.
    pub root: PathBuf,
    /// Include additional build outputs.
    pub aggressive: bool,
    /// Optional minimum project inactivity in days.
    pub older_than_days: Option<u64>,
}

/// A discovered project artifact directory with its measured size.
#[derive(Debug, Clone)]
pub struct ProjectArtifact {
    pub path: PathBuf,
    #[allow(dead_code)]
    pub project_root: PathBuf,
    #[allow(dead_code)]
    pub kind: ArtifactKind,
    pub size: u64,
}

fn candidate_kind(name: &str, aggressive: bool) -> Option<(ArtifactKind, &'static str)> {
    match name {
        "node_modules" => Some((ArtifactKind::NodeModules, "package.json")),
        "target" => Some((ArtifactKind::CargoTarget, "Cargo.toml")),
        ".next" if aggressive => Some((ArtifactKind::Next, "package.json")),
        ".nuxt" if aggressive => Some((ArtifactKind::Nuxt, "package.json")),
        "dist" if aggressive => Some((ArtifactKind::Dist, "package.json")),
        "build" if aggressive => Some((ArtifactKind::Build, "package.json")),
        _ => None,
    }
}

pub(crate) fn discover(
    config: &ScanConfig,
    cancel: &AtomicBool,
    warnings: &mut Vec<String>,
) -> Vec<ProjectArtifact> {
    let mut found = Vec::new();
    let root = match std::path::absolute(&config.root) {
        Ok(p) => p,
        Err(e) => {
            warnings.push(e.to_string());
            return found;
        }
    };
    if let Err(e) = platform::validate_root(&root) {
        warnings.push(e);
        return found;
    }
    let errors = crate::walk::visit(&root, cancel, |path, meta| {
        if path == root {
            return true;
        }
        if !meta.is_dir() {
            return false;
        }
        let name = path.file_name().unwrap().to_string_lossy();
        if let Some((kind, marker)) = candidate_kind(&name, config.aggressive) {
            let parent = path.parent().unwrap();
            let manifest = parent.join(marker);
            match manifest.symlink_metadata() {
                Ok(m) if m.is_file() && !platform::link(&m) => {
                    if let Some(days) = config.older_than_days {
                        if !crate::utils::inactive(parent, days, SKIP_MTIME_DIRS, cancel, warnings)
                        {
                            return false;
                        }
                    }
                    found.push(ProjectArtifact {
                        path: config.root.join(path.strip_prefix(&root).unwrap()),
                        project_root: parent.to_owned(),
                        kind,
                        size: 0,
                    });
                    return false;
                }
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    warnings.push(format!("{}: {e}", manifest.display()))
                }
                _ => {}
            }
        }
        !name.starts_with('.')
    });
    warnings.extend(errors);
    found
}

pub fn scan_projects(config: &ScanConfig) -> Vec<ProjectArtifact> {
    let mut artifacts = discover(config, &AtomicBool::new(false), &mut Vec::new());
    for artifact in &mut artifacts {
        artifact.size = dir_size(&artifact.path)
    }
    artifacts.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    artifacts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::test_helpers::create_dir_symlink;

    #[test]
    fn matches_verified_artifacts_only_and_never_descends_into_matched() {
        let root = tempfile::tempdir().unwrap();

        // Valid Rust project
        let rust_proj = root.path().join("rust-app");
        std::fs::create_dir_all(rust_proj.join("target/debug/target")).unwrap();
        std::fs::write(rust_proj.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(rust_proj.join("target/debug/bin"), vec![0u8; 2000]).unwrap();

        // Non-Rust target (must NOT match)
        let java_proj = root.path().join("java-app");
        std::fs::create_dir_all(java_proj.join("target")).unwrap();
        std::fs::write(java_proj.join("pom.xml"), "<project/>").unwrap();
        std::fs::write(java_proj.join("target/app.jar"), vec![0u8; 5000]).unwrap();

        // Valid Node project with nested node_modules + aggressive .next
        let node_proj = root.path().join("web-app");
        std::fs::create_dir_all(node_proj.join("node_modules/pkg/node_modules")).unwrap();
        std::fs::create_dir_all(node_proj.join(".next")).unwrap();
        std::fs::write(node_proj.join("package.json"), "{}").unwrap();
        std::fs::write(node_proj.join("node_modules/pkg/index.js"), vec![0u8; 1000]).unwrap();
        std::fs::write(node_proj.join(".next/chunk.js"), vec![0u8; 500]).unwrap();

        // Hidden .git dir with node_modules inside (must NOT match)
        let git_dir = root.path().join(".git/node_modules");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(root.path().join(".git/package.json"), "{}").unwrap();

        // Non-aggressive: only rust-app/target (2000) and web-app/node_modules (1000), sorted largest-first
        let results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: false,
            older_than_days: None,
        });
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].kind, ArtifactKind::CargoTarget);
        assert_eq!(results[0].size, 2000);
        assert_eq!(results[0].project_root, rust_proj);
        assert_eq!(results[1].kind, ArtifactKind::NodeModules);
        assert_eq!(results[1].size, 1000);
        assert_eq!(results[1].project_root, node_proj);

        // Aggressive: also includes web-app/.next (500)
        let agg = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: true,
            older_than_days: None,
        });
        assert_eq!(agg.len(), 3);
        assert_eq!(agg[2].kind, ArtifactKind::Next);
        assert_eq!(agg[2].size, 500);
    }

    #[test]
    fn older_than_filters_out_recently_modified_projects() {
        let root = tempfile::tempdir().unwrap();
        let proj = root.path().join("fresh");
        std::fs::create_dir_all(proj.join("target")).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(proj.join("target/out"), vec![0u8; 100]).unwrap();

        let results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: false,
            older_than_days: Some(30),
        });
        assert!(results.is_empty());
    }

    #[test]
    fn aggressive_matches_nuxt_dist_and_build_only_with_package_json() {
        let root = tempfile::tempdir().unwrap();

        let node_proj = root.path().join("nuxt-app");
        std::fs::create_dir_all(node_proj.join(".nuxt")).unwrap();
        std::fs::create_dir_all(node_proj.join("dist")).unwrap();
        std::fs::create_dir_all(node_proj.join("build")).unwrap();
        std::fs::write(node_proj.join("package.json"), "{}").unwrap();
        std::fs::write(node_proj.join(".nuxt/a"), vec![0u8; 300]).unwrap();
        std::fs::write(node_proj.join("dist/b"), vec![0u8; 200]).unwrap();
        std::fs::write(node_proj.join("build/c"), vec![0u8; 100]).unwrap();

        // Plain directory with dist/build without package.json (must NOT match)
        let other = root.path().join("other");
        std::fs::create_dir_all(other.join("dist")).unwrap();
        std::fs::create_dir_all(other.join("build")).unwrap();
        std::fs::write(other.join("dist/x"), vec![0u8; 400]).unwrap();

        let results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: true,
            older_than_days: None,
        });
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].kind, ArtifactKind::Nuxt);
        assert_eq!(results[1].kind, ArtifactKind::Dist);
        assert_eq!(results[2].kind, ArtifactKind::Build);
    }

    #[test]
    fn does_not_follow_symlinks_during_scan() {
        let root = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();

        // External valid project pointed to by symlink inside root
        let ext_proj = external.path().join("ext-proj");
        std::fs::create_dir_all(ext_proj.join("target")).unwrap();
        std::fs::write(ext_proj.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(ext_proj.join("target/bin"), vec![0u8; 1024]).unwrap();

        create_dir_symlink(&ext_proj, &root.path().join("linked-proj")).unwrap();

        // Symlinked node_modules inside a valid node project
        let local_node = root.path().join("local-node");
        std::fs::create_dir_all(&local_node).unwrap();
        std::fs::write(local_node.join("package.json"), "{}").unwrap();
        create_dir_symlink(&ext_proj.join("target"), &local_node.join("node_modules")).unwrap();

        let results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: false,
            older_than_days: None,
        });
        assert!(results.is_empty());
    }

    #[test]
    fn sorts_equal_sizes_ascending_by_path() {
        let root = tempfile::tempdir().unwrap();

        let proj_b = root.path().join("b-proj");
        std::fs::create_dir_all(proj_b.join("target")).unwrap();
        std::fs::write(proj_b.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(proj_b.join("target/bin"), vec![0u8; 512]).unwrap();

        let proj_a = root.path().join("a-proj");
        std::fs::create_dir_all(proj_a.join("target")).unwrap();
        std::fs::write(proj_a.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(proj_a.join("target/bin"), vec![0u8; 512]).unwrap();

        let results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: false,
            older_than_days: None,
        });
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].path, proj_a.join("target"));
        assert_eq!(results[1].path, proj_b.join("target"));
    }

    #[test]
    fn artifact_kind_display_formats_expected_names() {
        assert_eq!(ArtifactKind::NodeModules.to_string(), "node_modules");
        assert_eq!(ArtifactKind::CargoTarget.to_string(), "target");
        assert_eq!(ArtifactKind::Next.to_string(), ".next");
        assert_eq!(ArtifactKind::Nuxt.to_string(), ".nuxt");
        assert_eq!(ArtifactKind::Dist.to_string(), "dist");
        assert_eq!(ArtifactKind::Build.to_string(), "build");
    }

    #[test]
    fn returns_empty_for_missing_or_non_directory_root() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("does-not-exist");
        assert!(scan_projects(&ScanConfig {
            root: missing,
            aggressive: true,
            older_than_days: None,
        })
        .is_empty());

        let file_path = root.path().join("file.txt");
        std::fs::write(&file_path, b"hello").unwrap();
        assert!(scan_projects(&ScanConfig {
            root: file_path,
            aggressive: true,
            older_than_days: None,
        })
        .is_empty());
    }
}
