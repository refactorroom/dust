use std::fmt;
use std::path::{Path, PathBuf};

use std::sync::atomic::AtomicBool;

use crate::{platform, utils::dir_size};

const SKIP_MTIME_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".next",
    ".nuxt",
    "dist",
    "build",
    "__pycache__",
    ".venv",
    "venv",
    ".turbo",
    ".parcel-cache",
    ".git",
];

const PYTHON_MANIFESTS: &[&str] = &["pyproject.toml", "requirements.txt", "setup.py", "Pipfile"];

/// Kind of cleanable project build or dependency artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    NodeModules,
    CargoTarget,
    Next,
    Nuxt,
    Dist,
    Build,
    PyCache,
    PythonVenv,
    Turbo,
    ParcelCache,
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
            ArtifactKind::PyCache => "__pycache__",
            ArtifactKind::PythonVenv => ".venv",
            ArtifactKind::Turbo => ".turbo",
            ArtifactKind::ParcelCache => ".parcel-cache",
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
    /// Paths pinned from scanning or matching.
    pub excludes: Vec<PathBuf>,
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

#[derive(Clone, Copy)]
enum SiblingRequirement {
    PackageJson,
    CargoToml,
    PythonManifest,
    PythonSourceOrManifest,
}

fn has_regular_sibling(parent: &Path, name: &str, warnings: &mut Vec<String>) -> bool {
    let manifest = parent.join(name);
    match manifest.symlink_metadata() {
        Ok(m) if m.is_file() && !platform::link(&m) => true,
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            warnings.push(format!("{}: {e}", manifest.display()));
            false
        }
        _ => false,
    }
}

fn has_python_manifest(parent: &Path, warnings: &mut Vec<String>) -> bool {
    PYTHON_MANIFESTS
        .iter()
        .any(|marker| has_regular_sibling(parent, marker, warnings))
}

fn satisfies_requirement(
    parent: &Path,
    requirement: SiblingRequirement,
    warnings: &mut Vec<String>,
) -> bool {
    match requirement {
        SiblingRequirement::PackageJson => has_regular_sibling(parent, "package.json", warnings),
        SiblingRequirement::CargoToml => has_regular_sibling(parent, "Cargo.toml", warnings),
        SiblingRequirement::PythonManifest => has_python_manifest(parent, warnings),
        SiblingRequirement::PythonSourceOrManifest => {
            if has_python_manifest(parent, warnings) {
                return true;
            }
            let Ok(entries) = std::fs::read_dir(parent) else {
                return false;
            };
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                if file_name.to_str().is_some_and(|n| n.ends_with(".py"))
                    && entry
                        .file_type()
                        .ok()
                        .is_some_and(|ft| ft.is_file() && !ft.is_symlink())
                {
                    return true;
                }
            }
            false
        }
    }
}

fn candidate_kind(name: &str, aggressive: bool) -> Option<(ArtifactKind, SiblingRequirement)> {
    match name {
        "node_modules" => Some((ArtifactKind::NodeModules, SiblingRequirement::PackageJson)),
        "target" => Some((ArtifactKind::CargoTarget, SiblingRequirement::CargoToml)),
        "__pycache__" => Some((
            ArtifactKind::PyCache,
            SiblingRequirement::PythonSourceOrManifest,
        )),
        ".next" if aggressive => Some((ArtifactKind::Next, SiblingRequirement::PackageJson)),
        ".nuxt" if aggressive => Some((ArtifactKind::Nuxt, SiblingRequirement::PackageJson)),
        ".turbo" if aggressive => Some((ArtifactKind::Turbo, SiblingRequirement::PackageJson)),
        ".parcel-cache" if aggressive => {
            Some((ArtifactKind::ParcelCache, SiblingRequirement::PackageJson))
        }
        "dist" if aggressive => Some((ArtifactKind::Dist, SiblingRequirement::PackageJson)),
        "build" if aggressive => Some((ArtifactKind::Build, SiblingRequirement::PackageJson)),
        ".venv" | "venv" if aggressive => {
            Some((ArtifactKind::PythonVenv, SiblingRequirement::PythonManifest))
        }
        _ => None,
    }
}

fn normalize_excludes(excludes: &[PathBuf]) -> Vec<PathBuf> {
    let mut normalized = Vec::with_capacity(excludes.len());
    for excl in excludes {
        if excl.as_os_str().is_empty() {
            continue;
        }
        if let Ok(canon) = std::fs::canonicalize(excl) {
            let canon_norm = platform::normalize_for_comparison(&canon);
            if !normalized.contains(&canon_norm) {
                normalized.push(canon_norm);
            }
        }
        let raw_abs = std::path::absolute(excl).unwrap_or_else(|_| excl.clone());
        let raw_norm = platform::normalize_for_comparison(&raw_abs);
        if !normalized.contains(&raw_norm) {
            normalized.push(raw_norm);
        }
    }
    normalized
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
    let normalized_excludes = normalize_excludes(&config.excludes);
    let norm_root = platform::normalize_for_comparison(&root);
    let canon_root = std::fs::canonicalize(&root)
        .ok()
        .map(|p| platform::normalize_for_comparison(&p))
        .filter(|p| p != &norm_root);

    let is_excluded = |path: &Path| -> bool {
        if normalized_excludes.is_empty() {
            return false;
        }
        let norm_path = platform::normalize_for_comparison(path);
        if normalized_excludes
            .iter()
            .any(|excl| norm_path.starts_with(excl))
        {
            return true;
        }
        if let Some(cr) = &canon_root {
            if let Ok(rel) = path.strip_prefix(&root) {
                let canon_path = if rel.as_os_str().is_empty() {
                    cr.clone()
                } else {
                    cr.join(rel)
                };
                if normalized_excludes
                    .iter()
                    .any(|excl| canon_path.starts_with(excl))
                {
                    return true;
                }
            }
        }
        false
    };

    let errors = crate::walk::visit(&root, cancel, |path, meta| {
        if !meta.is_dir() {
            return false;
        }
        if is_excluded(path) {
            return false;
        }
        if path == root {
            return true;
        }
        let name = path.file_name().unwrap().to_string_lossy();
        let parent = path.parent().unwrap();
        if let Some((kind, requirement)) = candidate_kind(&name, config.aggressive) {
            if satisfies_requirement(parent, requirement, warnings) {
                if let Some(days) = config.older_than_days {
                    if !crate::utils::inactive(parent, days, SKIP_MTIME_DIRS, cancel, warnings) {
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
        } else if !config.aggressive && name == "venv" && has_python_manifest(parent, warnings) {
            return false;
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
            excludes: Vec::new(),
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
            excludes: Vec::new(),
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
            excludes: Vec::new(),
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
            excludes: Vec::new(),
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
            excludes: Vec::new(),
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
            excludes: Vec::new(),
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
        assert_eq!(ArtifactKind::PyCache.to_string(), "__pycache__");
        assert_eq!(ArtifactKind::PythonVenv.to_string(), ".venv");
        assert_eq!(ArtifactKind::Turbo.to_string(), ".turbo");
        assert_eq!(ArtifactKind::ParcelCache.to_string(), ".parcel-cache");
    }

    #[test]
    fn python_pycache_matches_in_default_scan_with_py_sibling_or_manifest() {
        let root = tempfile::tempdir().unwrap();

        // Sibling .py file
        let py_script = root.path().join("py-script");
        std::fs::create_dir_all(py_script.join("__pycache__")).unwrap();
        std::fs::write(py_script.join("main.py"), "print('hi')").unwrap();
        std::fs::write(
            py_script.join("__pycache__/main.cpython-312.pyc"),
            vec![0u8; 400],
        )
        .unwrap();

        // Sibling Python manifest without top-level .py
        let py_manifest = root.path().join("py-manifest");
        std::fs::create_dir_all(py_manifest.join("__pycache__")).unwrap();
        std::fs::write(py_manifest.join("requirements.txt"), "pytest\n").unwrap();
        std::fs::write(py_manifest.join("__pycache__/mod.pyc"), vec![0u8; 300]).unwrap();

        // Unrelated directory with __pycache__ and no .py or manifest (must NOT match)
        let unrelated = root.path().join("unrelated");
        std::fs::create_dir_all(unrelated.join("__pycache__")).unwrap();
        std::fs::write(unrelated.join("notes.txt"), "hello").unwrap();
        std::fs::write(unrelated.join("__pycache__/stale.pyc"), vec![0u8; 500]).unwrap();

        let results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: false,
            older_than_days: None,
            excludes: Vec::new(),
        });
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].kind, ArtifactKind::PyCache);
        assert_eq!(results[0].project_root, py_script);
        assert_eq!(results[0].size, 400);
        assert_eq!(results[1].kind, ArtifactKind::PyCache);
        assert_eq!(results[1].project_root, py_manifest);
        assert_eq!(results[1].size, 300);
    }

    #[test]
    fn python_venv_matches_only_in_aggressive_mode_with_manifest() {
        let root = tempfile::tempdir().unwrap();

        // .venv with pyproject.toml
        let pyproject_app = root.path().join("pyproject-app");
        std::fs::create_dir_all(pyproject_app.join(".venv/lib/__pycache__")).unwrap();
        std::fs::write(pyproject_app.join("pyproject.toml"), "[project]").unwrap();
        std::fs::write(pyproject_app.join(".venv/lib/site.py"), vec![0u8; 800]).unwrap();
        std::fs::write(
            pyproject_app.join(".venv/lib/__pycache__/site.pyc"),
            vec![0u8; 200],
        )
        .unwrap();

        // venv with requirements.txt
        let reqs_app = root.path().join("reqs-app");
        std::fs::create_dir_all(reqs_app.join("venv/lib/__pycache__")).unwrap();
        std::fs::write(reqs_app.join("requirements.txt"), "requests\n").unwrap();
        std::fs::write(reqs_app.join("venv/lib/site.py"), vec![0u8; 600]).unwrap();
        std::fs::write(
            reqs_app.join("venv/lib/__pycache__/site.pyc"),
            vec![0u8; 100],
        )
        .unwrap();

        // .venv with setup.py and venv with Pipfile
        let setup_app = root.path().join("setup-app");
        std::fs::create_dir_all(setup_app.join(".venv")).unwrap();
        std::fs::write(setup_app.join("setup.py"), "from setuptools import setup").unwrap();
        std::fs::write(setup_app.join(".venv/pyvenv.cfg"), vec![0u8; 400]).unwrap();

        let pipenv_app = root.path().join("pipenv-app");
        std::fs::create_dir_all(pipenv_app.join("venv")).unwrap();
        std::fs::write(pipenv_app.join("Pipfile"), "[packages]").unwrap();
        std::fs::write(pipenv_app.join("venv/pyvenv.cfg"), vec![0u8; 300]).unwrap();

        // .venv and venv with only a .py file and NO Python manifest (must NEVER match)
        let no_manifest = root.path().join("no-manifest");
        std::fs::create_dir_all(no_manifest.join(".venv")).unwrap();
        std::fs::create_dir_all(no_manifest.join("venv")).unwrap();
        std::fs::write(no_manifest.join("script.py"), "print(1)").unwrap();
        std::fs::write(no_manifest.join(".venv/pyvenv.cfg"), vec![0u8; 900]).unwrap();
        std::fs::write(no_manifest.join("venv/pyvenv.cfg"), vec![0u8; 900]).unwrap();

        // Non-aggressive mode: neither .venv nor venv is matched
        let default_results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: false,
            older_than_days: None,
            excludes: Vec::new(),
        });
        assert!(
            default_results
                .iter()
                .all(|artifact| artifact.kind != ArtifactKind::PythonVenv),
            "default scan must not match PythonVenv: {default_results:?}"
        );
        assert!(
            default_results.is_empty(),
            "default scan should not descend into venv/ or match .venv/: {default_results:?}"
        );

        // Aggressive mode: only the 4 manifest-backed venvs match, and we never descend into .venv/venv
        let agg_results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: true,
            older_than_days: None,
            excludes: Vec::new(),
        });
        assert_eq!(agg_results.len(), 4);
        assert_eq!(agg_results[0].kind, ArtifactKind::PythonVenv);
        assert_eq!(agg_results[0].project_root, pyproject_app);
        assert_eq!(agg_results[0].size, 1000);
        assert_eq!(agg_results[1].kind, ArtifactKind::PythonVenv);
        assert_eq!(agg_results[1].project_root, reqs_app);
        assert_eq!(agg_results[1].size, 700);
        assert_eq!(agg_results[2].kind, ArtifactKind::PythonVenv);
        assert_eq!(agg_results[2].project_root, setup_app);
        assert_eq!(agg_results[2].size, 400);
        assert_eq!(agg_results[3].kind, ArtifactKind::PythonVenv);
        assert_eq!(agg_results[3].project_root, pipenv_app);
        assert_eq!(agg_results[3].size, 300);
    }

    #[test]
    fn aggressive_matches_turbo_and_parcel_cache_only_with_package_json() {
        let root = tempfile::tempdir().unwrap();

        let js_app = root.path().join("js-app");
        std::fs::create_dir_all(js_app.join(".turbo")).unwrap();
        std::fs::create_dir_all(js_app.join(".parcel-cache")).unwrap();
        std::fs::write(js_app.join("package.json"), "{}").unwrap();
        std::fs::write(js_app.join(".turbo/cache.bin"), vec![0u8; 450]).unwrap();
        std::fs::write(js_app.join(".parcel-cache/data.bin"), vec![0u8; 250]).unwrap();

        // Without package.json (must NOT match)
        let plain = root.path().join("plain");
        std::fs::create_dir_all(plain.join(".turbo")).unwrap();
        std::fs::create_dir_all(plain.join(".parcel-cache")).unwrap();
        std::fs::write(plain.join(".turbo/cache.bin"), vec![0u8; 900]).unwrap();
        std::fs::write(plain.join(".parcel-cache/data.bin"), vec![0u8; 900]).unwrap();

        let default_results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: false,
            older_than_days: None,
            excludes: Vec::new(),
        });
        assert!(default_results.is_empty());

        let agg_results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: true,
            older_than_days: None,
            excludes: Vec::new(),
        });
        assert_eq!(agg_results.len(), 2);
        assert_eq!(agg_results[0].kind, ArtifactKind::Turbo);
        assert_eq!(agg_results[0].project_root, js_app);
        assert_eq!(agg_results[0].size, 450);
        assert_eq!(agg_results[1].kind, ArtifactKind::ParcelCache);
        assert_eq!(agg_results[1].project_root, js_app);
        assert_eq!(agg_results[1].size, 250);
    }

    #[test]
    fn older_than_skips_python_and_modern_js_artifact_dirs() {
        let root = tempfile::tempdir().unwrap();
        let proj = root.path().join("polyglot-app");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("pyproject.toml"), "[project]\nname = 'demo'\n").unwrap();
        std::fs::write(proj.join("package.json"), "{}").unwrap();

        let artifact_dirs = ["__pycache__", ".venv", "venv", ".turbo", ".parcel-cache"];
        for dir_name in artifact_dirs {
            std::fs::create_dir_all(proj.join(dir_name)).unwrap();
        }

        let before = crate::utils::latest_mtime(&proj, SKIP_MTIME_DIRS).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));

        // Modifying files inside Python and modern JS artifact dirs must NOT bump project mtime.
        for dir_name in artifact_dirs {
            std::fs::write(proj.join(dir_name).join("fresh.bin"), vec![0u8; 64]).unwrap();
        }

        let after_skipped = crate::utils::latest_mtime(&proj, SKIP_MTIME_DIRS).unwrap();
        assert_eq!(after_skipped, before);

        let after_unskipped = crate::utils::latest_mtime(&proj, &[]).unwrap();
        assert!(after_unskipped > before);

        // Behavioral scan_projects check: 0-day threshold includes all 5 artifacts, 1-day filters them out.
        let matched = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: true,
            older_than_days: Some(0),
            excludes: Vec::new(),
        });
        assert_eq!(matched.len(), 5);

        let filtered = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: true,
            older_than_days: Some(1),
            excludes: Vec::new(),
        });
        assert!(filtered.is_empty());
    }

    #[test]
    fn returns_empty_for_missing_or_non_directory_root() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("does-not-exist");
        assert!(scan_projects(&ScanConfig {
            root: missing,
            aggressive: true,
            older_than_days: None,
            excludes: Vec::new(),
        })
        .is_empty());

        let file_path = root.path().join("file.txt");
        std::fs::write(&file_path, b"hello").unwrap();
        assert!(scan_projects(&ScanConfig {
            root: file_path,
            aggressive: true,
            older_than_days: None,
            excludes: Vec::new(),
        })
        .is_empty());
    }

    #[test]
    fn excluded_project_paths_are_never_scanned_or_matched() {
        let root = tempfile::tempdir().unwrap();
        let keep = root.path().join("critical-app");
        let clean = root.path().join("old-app");
        for p in [&keep, &clean] {
            std::fs::create_dir_all(p.join("target")).unwrap();
            std::fs::write(p.join("Cargo.toml"), "[package]").unwrap();
            std::fs::write(p.join("target/bin"), vec![0u8; 500]).unwrap();
        }
        let results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: false,
            older_than_days: None,
            excludes: vec![keep.clone()],
        });
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].project_root, clean);
    }

    #[test]
    fn excluded_nested_canonical_and_prefix_boundary_paths_behave_accurately() {
        let root = tempfile::tempdir().unwrap();
        let monorepo = root.path().join("monorepo");
        let pinned_pkg = monorepo.join("packages/pinned-pkg");
        let pinned_sibling_prefix = monorepo.join("packages/pinned-pkg-extra");
        let nested_under_pinned = pinned_pkg.join("sub/nested-app");

        for proj in [&pinned_pkg, &pinned_sibling_prefix, &nested_under_pinned] {
            std::fs::create_dir_all(proj.join("target")).unwrap();
            std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
            std::fs::write(proj.join("target/bin"), vec![0u8; 256]).unwrap();
        }

        // Canonicalizing `pinned_pkg` resolves `/var` -> `/private/var` on macOS while
        // `root.path()` retains the non-canonical path.
        let canonical_pinned = std::fs::canonicalize(&pinned_pkg).unwrap();
        let nonexistent_exclude = root.path().join("does-not-exist");

        let results = scan_projects(&ScanConfig {
            root: root.path().to_path_buf(),
            aggressive: false,
            older_than_days: None,
            excludes: vec![canonical_pinned, nonexistent_exclude],
        });
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].project_root, pinned_sibling_prefix);
    }

    #[cfg(unix)]
    #[test]
    fn excluded_symlinked_ancestor_matches_canonical_and_raw_excludes() {
        let root = tempfile::tempdir().unwrap();
        let real_parent = root.path().join("real-parent");
        let workspace = real_parent.join("workspace");
        let keep = workspace.join("critical-app");
        let clean = workspace.join("clean-app");

        for proj in [&keep, &clean] {
            std::fs::create_dir_all(proj.join("target")).unwrap();
            std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
            std::fs::write(proj.join("target/bin"), vec![0u8; 300]).unwrap();
        }

        let link_parent = root.path().join("link-parent");
        create_dir_symlink(&real_parent, &link_parent).unwrap();

        // Symlinked ancestor in root, real path in excludes.
        let via_symlink_root = scan_projects(&ScanConfig {
            root: link_parent.join("workspace"),
            aggressive: false,
            older_than_days: None,
            excludes: vec![keep.clone()],
        });
        assert_eq!(via_symlink_root.len(), 1);
        assert_eq!(
            via_symlink_root[0].project_root,
            link_parent.join("workspace/clean-app")
        );

        // Real path in root, symlinked path in excludes.
        let via_symlink_exclude = scan_projects(&ScanConfig {
            root: workspace.clone(),
            aggressive: false,
            older_than_days: None,
            excludes: vec![link_parent.join("workspace/critical-app")],
        });
        assert_eq!(via_symlink_exclude.len(), 1);
        assert_eq!(via_symlink_exclude[0].project_root, clean);
    }

    #[test]
    fn excluded_scan_root_or_ancestor_returns_empty() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let proj = workspace.join("app");
        std::fs::create_dir_all(proj.join("target")).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(proj.join("target/bin"), vec![0u8; 128]).unwrap();

        let excluded_self = scan_projects(&ScanConfig {
            root: workspace.clone(),
            aggressive: false,
            older_than_days: None,
            excludes: vec![workspace.clone()],
        });
        assert!(excluded_self.is_empty());

        let excluded_ancestor = scan_projects(&ScanConfig {
            root: workspace,
            aggressive: false,
            older_than_days: None,
            excludes: vec![root.path().to_path_buf()],
        });
        assert!(excluded_ancestor.is_empty());
    }
}
