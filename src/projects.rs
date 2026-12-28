use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::platform::{self, normalize_roots, path_starts_with_os};
use crate::policy::{check_git_tracked, is_pinned_or_excluded, GitGuardResult, Recovery, Snapshot};
use crate::scanner::ArtifactKind;
use crate::utils::{dir_size, is_inactive, project_activity, Activity};
use crate::{Action, CleanCategory, Plan, Target};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectStack {
    Rust,
    Node,
    Python,
    Mixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectSort {
    SizeDesc,
    ActivityOldest,
    ActivityNewest,
    NameAsc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceOwnership {
    pub workspace_root: PathBuf,
    pub members: Vec<PathBuf>,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactEntry {
    pub id: String,
    pub path: PathBuf,
    #[serde(with = "serde_artifact_kind")]
    pub kind: ArtifactKind,
    pub bytes: u64,
    pub aggressive: bool,
    pub shared: Option<WorkspaceOwnership>,
    pub recovery: Recovery,
    pub eligible: bool,
    pub blocked_reason: Option<String>,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub root: PathBuf,
    pub name: String,
    pub stack: ProjectStack,
    pub manifest: PathBuf,
    #[serde(with = "serde_activity")]
    pub activity: Activity,
    pub pinned: bool,
    pub shared_workspace: bool,
    pub artifacts: Vec<ArtifactEntry>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ProjectScanOptions {
    pub roots: Vec<PathBuf>,
    pub aggressive: bool,
    pub older_than_days: Option<u64>,
    pub pins: Vec<PathBuf>,
    pub excludes: Vec<PathBuf>,
    pub now: SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectExplorerReport {
    pub roots: Vec<PathBuf>,
    pub projects: Vec<ProjectEntry>,
    pub warnings: Vec<String>,
    pub cancelled: bool,
}

#[derive(Clone, Copy)]
enum SiblingRequirement {
    PackageJson,
    CargoToml,
    PythonManifest,
    PythonSourceOrManifest,
}

struct DiscoveredArtifact {
    path: PathBuf,
    kind: ArtifactKind,
    aggressive: bool,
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

fn first_python_manifest(parent: &Path, warnings: &mut Vec<String>) -> Option<&'static str> {
    PYTHON_MANIFESTS
        .iter()
        .copied()
        .find(|marker| has_regular_sibling(parent, marker, warnings))
}

fn has_python_source(parent: &Path) -> bool {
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

fn satisfies_requirement(
    parent: &Path,
    requirement: SiblingRequirement,
    warnings: &mut Vec<String>,
) -> bool {
    match requirement {
        SiblingRequirement::PackageJson => has_regular_sibling(parent, "package.json", warnings),
        SiblingRequirement::CargoToml => has_regular_sibling(parent, "Cargo.toml", warnings),
        SiblingRequirement::PythonManifest => first_python_manifest(parent, warnings).is_some(),
        SiblingRequirement::PythonSourceOrManifest => {
            first_python_manifest(parent, warnings).is_some() || has_python_source(parent)
        }
    }
}

fn candidate_kind(
    name: &str,
    aggressive: bool,
) -> Option<(ArtifactKind, SiblingRequirement, bool)> {
    match name {
        "node_modules" => Some((
            ArtifactKind::NodeModules,
            SiblingRequirement::PackageJson,
            false,
        )),
        "target" => Some((
            ArtifactKind::CargoTarget,
            SiblingRequirement::CargoToml,
            false,
        )),
        "__pycache__" => Some((
            ArtifactKind::PyCache,
            SiblingRequirement::PythonSourceOrManifest,
            false,
        )),
        ".next" if aggressive => Some((ArtifactKind::Next, SiblingRequirement::PackageJson, true)),
        ".nuxt" if aggressive => Some((ArtifactKind::Nuxt, SiblingRequirement::PackageJson, true)),
        ".turbo" if aggressive => {
            Some((ArtifactKind::Turbo, SiblingRequirement::PackageJson, true))
        }
        ".parcel-cache" if aggressive => Some((
            ArtifactKind::ParcelCache,
            SiblingRequirement::PackageJson,
            true,
        )),
        "dist" if aggressive => Some((ArtifactKind::Dist, SiblingRequirement::PackageJson, true)),
        "build" if aggressive => Some((ArtifactKind::Build, SiblingRequirement::PackageJson, true)),
        ".venv" | "venv" if aggressive => Some((
            ArtifactKind::PythonVenv,
            SiblingRequirement::PythonManifest,
            true,
        )),
        _ => None,
    }
}

fn detect_project_stack_and_manifest(
    project_root: &Path,
    warnings: &mut Vec<String>,
) -> (ProjectStack, PathBuf) {
    let has_rust = has_regular_sibling(project_root, "Cargo.toml", warnings);
    let has_node = has_regular_sibling(project_root, "package.json", warnings);
    let py_manifest = first_python_manifest(project_root, warnings);
    let has_python = py_manifest.is_some() || has_python_source(project_root);

    let count = usize::from(has_rust) + usize::from(has_node) + usize::from(has_python);
    let stack = if count > 1 {
        ProjectStack::Mixed
    } else if has_rust {
        ProjectStack::Rust
    } else if has_node {
        ProjectStack::Node
    } else {
        ProjectStack::Python
    };

    let manifest = if has_rust {
        project_root.join("Cargo.toml")
    } else if has_node {
        project_root.join("package.json")
    } else if let Some(m) = py_manifest {
        project_root.join(m)
    } else {
        project_root.to_path_buf()
    };

    (stack, manifest)
}

fn wildcard_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut match_ti) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            match_ti = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn expand_glob_segments(
    current: &Path,
    segments: &[&str],
    manifest_name: &str,
    out: &mut BTreeSet<PathBuf>,
) {
    if segments.is_empty() {
        if current
            .join(manifest_name)
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && !platform::link(&m))
        {
            out.insert(current.to_path_buf());
        }
        return;
    }

    let seg = segments[0];
    let rest = &segments[1..];
    if seg.is_empty() || seg == "." {
        expand_glob_segments(current, rest, manifest_name, out);
        return;
    }
    if !seg.contains('*') && !seg.contains('?') {
        let next = current.join(seg);
        if next
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && !platform::link(&m))
        {
            expand_glob_segments(&next, rest, manifest_name, out);
        }
        return;
    }

    let Ok(entries) = std::fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str == "node_modules" || name_str == "target" || name_str.starts_with('.') {
            continue;
        }
        if entry
            .file_type()
            .ok()
            .is_some_and(|ft| ft.is_dir() && !ft.is_symlink())
            && wildcard_matches(seg, name_str)
        {
            expand_glob_segments(&entry.path(), rest, manifest_name, out);
        }
    }
}

fn expand_workspace_patterns(
    workspace_root: &Path,
    patterns: &[String],
    excludes: &[String],
    manifest_name: &str,
) -> Vec<PathBuf> {
    let mut members = BTreeSet::new();
    for pat in patterns {
        let trimmed = pat.trim().trim_end_matches('/');
        if trimmed.is_empty() || trimmed.starts_with('!') {
            continue;
        }
        let segments: Vec<&str> = trimmed.split('/').collect();
        expand_glob_segments(workspace_root, &segments, manifest_name, &mut members);
    }

    if !excludes.is_empty() {
        let mut excluded = BTreeSet::new();
        for pat in excludes {
            let trimmed = pat.trim().trim_end_matches('/');
            if trimmed.is_empty() {
                continue;
            }
            let segments: Vec<&str> = trimmed.split('/').collect();
            expand_glob_segments(workspace_root, &segments, manifest_name, &mut excluded);
        }
        members.retain(|m| !excluded.contains(m));
    }

    members.into_iter().collect()
}

fn detect_cargo_workspace(project_root: &Path) -> Option<WorkspaceOwnership> {
    let manifest = project_root.join("Cargo.toml");
    let content = std::fs::read_to_string(&manifest).ok()?;
    let parsed: toml::Value = toml::from_str(&content).ok()?;
    let ws = parsed.get("workspace")?.as_table()?;

    let patterns: Vec<String> = ws
        .get("members")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let excludes: Vec<String> = ws
        .get("exclude")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default();

    let members = expand_workspace_patterns(project_root, &patterns, &excludes, "Cargo.toml");
    let evidence = format!(
        "Cargo [workspace] in {} ({} members)",
        manifest.display(),
        members.len()
    );
    Some(WorkspaceOwnership {
        workspace_root: project_root.to_path_buf(),
        members,
        evidence,
    })
}

fn detect_node_workspace(project_root: &Path) -> Option<WorkspaceOwnership> {
    let manifest = project_root.join("package.json");
    let content = std::fs::read_to_string(&manifest).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&content).ok()?;
    let ws = parsed.get("workspaces")?;

    let raw_patterns: Vec<String> = match ws {
        serde_json::Value::Array(arr) => arr
            .iter()
            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
            .collect(),
        serde_json::Value::Object(obj) => obj
            .get("packages")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        _ => return None,
    };

    let mut patterns = Vec::new();
    let mut excludes = Vec::new();
    for pat in raw_patterns {
        if let Some(neg) = pat.strip_prefix('!') {
            excludes.push(neg.to_owned());
        } else {
            patterns.push(pat);
        }
    }

    let members = expand_workspace_patterns(project_root, &patterns, &excludes, "package.json");
    let evidence = format!(
        "package.json workspaces in {} ({} packages)",
        manifest.display(),
        members.len()
    );
    Some(WorkspaceOwnership {
        workspace_root: project_root.to_path_buf(),
        members,
        evidence,
    })
}

/// Losslessly encodes raw `OsStr` path bytes into an injective UTF-8 identifier
/// by escaping `%` as `%25` and invalid UTF-8 bytes as lowercase `%xx`.
fn encode_artifact_id(path: &Path) -> String {
    let mut bytes = path.as_os_str().as_encoded_bytes();
    let mut out = String::with_capacity(bytes.len());
    while !bytes.is_empty() {
        match std::str::from_utf8(bytes) {
            Ok(valid) => {
                for ch in valid.chars() {
                    if ch == '%' {
                        out.push_str("%25");
                    } else {
                        out.push(ch);
                    }
                }
                break;
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                let valid = std::str::from_utf8(&bytes[..valid_up_to])
                    .expect("prefix up to valid_up_to is valid UTF-8");
                for ch in valid.chars() {
                    if ch == '%' {
                        out.push_str("%25");
                    } else {
                        out.push(ch);
                    }
                }
                let invalid_len = err.error_len().unwrap_or(bytes.len() - valid_up_to);
                for &b in &bytes[valid_up_to..valid_up_to + invalid_len] {
                    let _ = write!(&mut out, "%{b:02x}");
                }
                bytes = &bytes[valid_up_to + invalid_len..];
            }
        }
    }
    out
}

fn base_recovery(kind: ArtifactKind) -> Recovery {
    match kind {
        ArtifactKind::CargoTarget | ArtifactKind::PyCache => Recovery::Rebuildable,
        ArtifactKind::NodeModules
        | ArtifactKind::Next
        | ArtifactKind::Nuxt
        | ArtifactKind::Dist
        | ArtifactKind::Build
        | ArtifactKind::Turbo
        | ArtifactKind::ParcelCache
        | ArtifactKind::PythonVenv => Recovery::Expensive,
    }
}

/// Discovers projects and their build/dependency artifacts under explicit workspace roots.
pub fn explore_projects(
    options: &ProjectScanOptions,
    cancel: &AtomicBool,
) -> Result<ProjectExplorerReport, String> {
    let normalized_roots = normalize_roots(&options.roots)?;
    let mut warnings = Vec::new();
    let mut grouped: BTreeMap<PathBuf, Vec<DiscoveredArtifact>> = BTreeMap::new();

    for root in &normalized_roots {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let errors = crate::walk::visit(root, cancel, |path, meta| {
            if !meta.is_dir() {
                return false;
            }
            if path != root && is_pinned_or_excluded(path, &[], &options.excludes) {
                return false;
            }
            if path == root {
                return true;
            }
            let name = path.file_name().unwrap().to_string_lossy();
            let parent = path.parent().unwrap();
            if let Some((kind, requirement, aggressive)) = candidate_kind(&name, options.aggressive)
            {
                if satisfies_requirement(parent, requirement, &mut warnings) {
                    grouped
                        .entry(parent.to_path_buf())
                        .or_default()
                        .push(DiscoveredArtifact {
                            path: path.to_path_buf(),
                            kind,
                            aggressive,
                        });
                    return false;
                }
            } else if !options.aggressive
                && name == "venv"
                && first_python_manifest(parent, &mut warnings).is_some()
            {
                return false;
            }
            !name.starts_with('.')
        });
        warnings.extend(errors);
    }

    let mut projects = Vec::with_capacity(grouped.len());
    for (project_root, discovered) in grouped {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let (stack, manifest) = detect_project_stack_and_manifest(&project_root, &mut warnings);
        let cargo_ws = if matches!(stack, ProjectStack::Rust | ProjectStack::Mixed) {
            detect_cargo_workspace(&project_root)
        } else {
            None
        };
        let node_ws = if matches!(stack, ProjectStack::Node | ProjectStack::Mixed) {
            detect_node_workspace(&project_root)
        } else {
            None
        };

        let activity = project_activity(
            &project_root,
            SKIP_MTIME_DIRS,
            options.now,
            cancel,
            &mut warnings,
        );
        let pinned = is_pinned_or_excluded(&project_root, &options.pins, &[]);

        let mut artifacts = Vec::with_capacity(discovered.len());
        let mut total_bytes = 0u64;
        let mut shared_workspace = false;

        for item in discovered {
            let bytes = dir_size(&item.path);
            total_bytes = total_bytes.saturating_add(bytes);

            let shared = match item.kind {
                ArtifactKind::CargoTarget => cargo_ws.clone(),
                ArtifactKind::NodeModules | ArtifactKind::Turbo => node_ws.clone(),
                _ => None,
            };
            if shared.is_some() {
                shared_workspace = true;
            }

            let mut recovery = base_recovery(item.kind);
            let mut eligible = true;
            let mut blocked_reason = None;
            let mut git_guard = None;

            if pinned || is_pinned_or_excluded(&item.path, &options.pins, &options.excludes) {
                eligible = false;
                blocked_reason = Some("pinned path".to_string());
            } else if matches!(
                item.kind,
                ArtifactKind::Dist | ArtifactKind::Build | ArtifactKind::Next | ArtifactKind::Nuxt
            ) {
                let guard = check_git_tracked(&item.path);
                git_guard = Some(guard);
                match guard {
                    GitGuardResult::Tracked => {
                        eligible = false;
                        blocked_reason = Some("contains git-tracked files".to_string());
                    }
                    GitGuardResult::Unavailable
                        if matches!(item.kind, ArtifactKind::Dist | ArtifactKind::Build) =>
                    {
                        eligible = false;
                        blocked_reason = Some(
                            "repository evidence unavailable for aggressive match".to_string(),
                        );
                    }
                    GitGuardResult::Untracked | GitGuardResult::Unavailable => {}
                }
            }

            if eligible {
                if let Some(days) = options.older_than_days {
                    if !is_inactive(&activity, days) {
                        eligible = false;
                        blocked_reason = Some(match &activity {
                            Activity::Known { age_days, .. } => {
                                format!("project active ({age_days}d < {days}d)")
                            }
                            Activity::Unknown { reason } => {
                                format!("project activity unknown: {reason}")
                            }
                        });
                    }
                }
            }

            if eligible {
                let fallback_root = project_root.parent().unwrap_or(&project_root);
                let scan_root = normalized_roots
                    .iter()
                    .find(|r| path_starts_with_os(&item.path, r))
                    .map(PathBuf::as_path)
                    .unwrap_or(fallback_root);
                match Snapshot::project_with_git(
                    &item.path,
                    scan_root,
                    &options.excludes,
                    git_guard,
                ) {
                    Ok(snap) => {
                        recovery = snap.risk();
                        if !snap.selectable() {
                            eligible = false;
                            blocked_reason = Some(recovery.impact().to_string());
                        }
                    }
                    Err(err) => {
                        eligible = false;
                        recovery = Recovery::Unknown;
                        blocked_reason = Some(err);
                    }
                }
            }

            let evidence = if let Some(ref ws) = shared {
                ws.evidence.clone()
            } else {
                format!(
                    "{} next to {}",
                    item.kind,
                    manifest
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| manifest.display().to_string())
                )
            };

            artifacts.push(ArtifactEntry {
                id: encode_artifact_id(&item.path),
                path: item.path,
                kind: item.kind,
                bytes,
                aggressive: item.aggressive,
                shared,
                recovery,
                eligible,
                blocked_reason,
                evidence,
            });
        }

        artifacts.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
        let name = project_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| project_root.display().to_string());

        projects.push(ProjectEntry {
            root: project_root,
            name,
            stack,
            manifest,
            activity,
            pinned,
            shared_workspace,
            artifacts,
            total_bytes,
        });
    }

    projects.sort_by(|a, b| {
        b.total_bytes
            .cmp(&a.total_bytes)
            .then_with(|| a.root.cmp(&b.root))
    });

    Ok(ProjectExplorerReport {
        roots: normalized_roots,
        projects,
        warnings,
        cancelled: cancel.load(Ordering::Relaxed),
    })
}

fn activity_cmp_oldest_first(a: &Activity, b: &Activity) -> std::cmp::Ordering {
    match (a, b) {
        (Activity::Known { latest: la, .. }, Activity::Known { latest: lb, .. }) => la.cmp(lb),
        (Activity::Known { .. }, Activity::Unknown { .. }) => std::cmp::Ordering::Less,
        (Activity::Unknown { .. }, Activity::Known { .. }) => std::cmp::Ordering::Greater,
        (Activity::Unknown { .. }, Activity::Unknown { .. }) => std::cmp::Ordering::Equal,
    }
}

/// Filters projects by search query and stack, then sorts them according to `sort`.
pub fn filter_and_sort_projects<'a>(
    projects: &'a [ProjectEntry],
    query: &str,
    stack: Option<ProjectStack>,
    sort: ProjectSort,
) -> Vec<&'a ProjectEntry> {
    let q = query.trim().to_lowercase();
    let mut filtered: Vec<&'a ProjectEntry> = projects
        .iter()
        .filter(|p| stack.is_none_or(|s| p.stack == s))
        .filter(|p| {
            q.is_empty()
                || p.name.to_lowercase().contains(&q)
                || p.root.to_string_lossy().to_lowercase().contains(&q)
        })
        .collect();

    filtered.sort_by(|a, b| match sort {
        ProjectSort::SizeDesc => b
            .total_bytes
            .cmp(&a.total_bytes)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.root.cmp(&b.root)),
        ProjectSort::NameAsc => a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.root.cmp(&b.root)),
        ProjectSort::ActivityOldest => {
            activity_cmp_oldest_first(&a.activity, &b.activity).then_with(|| a.root.cmp(&b.root))
        }
        ProjectSort::ActivityNewest => {
            activity_cmp_oldest_first(&b.activity, &a.activity).then_with(|| a.root.cmp(&b.root))
        }
    });

    filtered
}

/// Builds a verified cleanup [`Plan`] for the selected artifact IDs from a [`ProjectExplorerReport`].
pub fn plan_from_project_artifacts(
    report: &ProjectExplorerReport,
    artifact_ids: &[String],
    options: &ProjectScanOptions,
) -> Plan {
    let wanted: HashSet<&str> = artifact_ids.iter().map(String::as_str).collect();
    let multi_root = report.roots.len() > 1;
    let mut plan = Plan::default();

    for project in &report.projects {
        for artifact in &project.artifacts {
            if !wanted.contains(artifact.id.as_str()) {
                continue;
            }
            let scan_root = report
                .roots
                .iter()
                .find(|r| path_starts_with_os(&artifact.path, r))
                .map(PathBuf::as_path)
                .unwrap_or_else(|| project.root.parent().unwrap_or(&project.root));

            let label = if multi_root {
                match (scan_root.file_name(), artifact.path.strip_prefix(scan_root)) {
                    (Some(root_name), Ok(rel)) => {
                        PathBuf::from(root_name).join(rel).display().to_string()
                    }
                    (_, Ok(rel)) => rel.display().to_string(),
                    _ => artifact.path.display().to_string(),
                }
            } else {
                artifact
                    .path
                    .strip_prefix(scan_root)
                    .unwrap_or(&artifact.path)
                    .display()
                    .to_string()
            };

            let snapshot = if !artifact.eligible {
                Err(artifact
                    .blocked_reason
                    .clone()
                    .unwrap_or_else(|| "ineligible artifact".to_string()))
            } else if is_pinned_or_excluded(&artifact.path, &options.pins, &options.excludes) {
                Err("pinned path".to_string())
            } else {
                Snapshot::project(&artifact.path, scan_root, &options.excludes)
            };

            plan.targets.push(Target {
                wsl_row: None,
                label,
                category: CleanCategory::Project,
                size: artifact.bytes,
                snapshot,
                action: Action::Project(artifact.path.clone()),
            });
        }
    }

    crate::policy::finish(&mut plan, &[]);
    plan
}

mod serde_artifact_kind {
    use super::ArtifactKind;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(kind: &ArtifactKind, serializer: S) -> Result<S::Ok, S::Error> {
        let s = match kind {
            ArtifactKind::NodeModules => "NodeModules",
            ArtifactKind::CargoTarget => "CargoTarget",
            ArtifactKind::Next => "Next",
            ArtifactKind::Nuxt => "Nuxt",
            ArtifactKind::Dist => "Dist",
            ArtifactKind::Build => "Build",
            ArtifactKind::PyCache => "PyCache",
            ArtifactKind::PythonVenv => "PythonVenv",
            ArtifactKind::Turbo => "Turbo",
            ArtifactKind::ParcelCache => "ParcelCache",
        };
        serializer.serialize_str(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<ArtifactKind, D::Error> {
        let s = String::deserialize(deserializer)?;
        match s.as_str() {
            "NodeModules" | "node_modules" => Ok(ArtifactKind::NodeModules),
            "CargoTarget" | "target" => Ok(ArtifactKind::CargoTarget),
            "Next" | ".next" => Ok(ArtifactKind::Next),
            "Nuxt" | ".nuxt" => Ok(ArtifactKind::Nuxt),
            "Dist" | "dist" => Ok(ArtifactKind::Dist),
            "Build" | "build" => Ok(ArtifactKind::Build),
            "PyCache" | "__pycache__" => Ok(ArtifactKind::PyCache),
            "PythonVenv" | ".venv" | "venv" => Ok(ArtifactKind::PythonVenv),
            "Turbo" | ".turbo" => Ok(ArtifactKind::Turbo),
            "ParcelCache" | ".parcel-cache" => Ok(ArtifactKind::ParcelCache),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &[
                    "NodeModules",
                    "CargoTarget",
                    "Next",
                    "Nuxt",
                    "Dist",
                    "Build",
                    "PyCache",
                    "PythonVenv",
                    "Turbo",
                    "ParcelCache",
                ],
            )),
        }
    }
}

mod serde_activity {
    use super::Activity;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::time::SystemTime;

    #[derive(Serialize, Deserialize)]
    #[serde(tag = "status", rename_all = "snake_case")]
    enum ActivityRepr {
        Known { latest: SystemTime, age_days: u64 },
        Unknown { reason: String },
    }

    pub fn serialize<S: Serializer>(activity: &Activity, serializer: S) -> Result<S::Ok, S::Error> {
        let repr = match activity {
            Activity::Known { latest, age_days } => ActivityRepr::Known {
                latest: *latest,
                age_days: *age_days,
            },
            Activity::Unknown { reason } => ActivityRepr::Unknown {
                reason: reason.clone(),
            },
        };
        repr.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Activity, D::Error> {
        match ActivityRepr::deserialize(deserializer)? {
            ActivityRepr::Known { latest, age_days } => Ok(Activity::Known { latest, age_days }),
            ActivityRepr::Unknown { reason } => Ok(Activity::Unknown { reason }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeleteMode;
    use std::process::Command;

    #[test]
    fn separates_cargo_workspace_target_and_js_monorepo_packages_without_duplicate_sizes() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");

        // Rust workspace with [workspace] members = ["crates/a", "crates/b"] + root target/
        let rust_ws = ws.join("rust-mono");
        std::fs::create_dir_all(rust_ws.join("crates/a/src")).unwrap();
        std::fs::create_dir_all(rust_ws.join("crates/b/src")).unwrap();
        std::fs::create_dir_all(rust_ws.join("target/debug")).unwrap();
        std::fs::write(
            rust_ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/a\", \"crates/b\"]\n",
        )
        .unwrap();
        std::fs::write(
            rust_ws.join("crates/a/Cargo.toml"),
            "[package]\nname = \"a\"\n",
        )
        .unwrap();
        std::fs::write(rust_ws.join("crates/a/src/lib.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(
            rust_ws.join("crates/b/Cargo.toml"),
            "[package]\nname = \"b\"\n",
        )
        .unwrap();
        std::fs::write(rust_ws.join("crates/b/src/lib.rs"), "pub fn b() {}\n").unwrap();
        std::fs::write(rust_ws.join("target/debug/app.rlib"), vec![0u8; 100]).unwrap();

        // JS monorepo with workspaces = ["packages/*"] + hoisted node_modules/ + packages/{web,api}/node_modules
        let js_ws = ws.join("js-mono");
        std::fs::create_dir_all(js_ws.join("node_modules/shared-pkg")).unwrap();
        std::fs::create_dir_all(js_ws.join("packages/web/node_modules/web-pkg")).unwrap();
        std::fs::create_dir_all(js_ws.join("packages/api/node_modules/api-pkg")).unwrap();
        std::fs::write(
            js_ws.join("package.json"),
            r#"{"name":"js-mono","workspaces":["packages/*"]}"#,
        )
        .unwrap();
        std::fs::write(
            js_ws.join("node_modules/shared-pkg/package.json"),
            r#"{"name":"shared-pkg"}"#,
        )
        .unwrap();
        std::fs::write(
            js_ws.join("node_modules/shared-pkg/index.js"),
            vec![0u8; 200],
        )
        .unwrap();
        std::fs::write(js_ws.join("packages/web/package.json"), r#"{"name":"web"}"#).unwrap();
        std::fs::write(
            js_ws.join("packages/web/node_modules/web-pkg/package.json"),
            r#"{"name":"web-pkg"}"#,
        )
        .unwrap();
        std::fs::write(
            js_ws.join("packages/web/node_modules/web-pkg/index.js"),
            vec![0u8; 300],
        )
        .unwrap();
        std::fs::write(js_ws.join("packages/api/package.json"), r#"{"name":"api"}"#).unwrap();
        std::fs::write(
            js_ws.join("packages/api/node_modules/api-pkg/package.json"),
            r#"{"name":"api-pkg"}"#,
        )
        .unwrap();
        std::fs::write(
            js_ws.join("packages/api/node_modules/api-pkg/index.js"),
            vec![0u8; 400],
        )
        .unwrap();

        let options = ProjectScanOptions {
            roots: vec![ws],
            aggressive: false,
            older_than_days: None,
            pins: Vec::new(),
            excludes: Vec::new(),
            now: SystemTime::now(),
        };
        let report = explore_projects(&options, &AtomicBool::new(false)).unwrap();

        let rust_proj = report
            .projects
            .iter()
            .find(|p| p.name == "rust-mono")
            .expect("rust-mono project");
        assert!(rust_proj.shared_workspace);
        assert_eq!(rust_proj.stack, ProjectStack::Rust);
        assert_eq!(rust_proj.artifacts.len(), 1);
        let shared = rust_proj.artifacts[0]
            .shared
            .as_ref()
            .expect("shared workspace ownership");
        assert_eq!(shared.members.len(), 2);
        assert!(shared
            .members
            .iter()
            .any(|m| m.ends_with("crates/a") || m.ends_with(r"crates\a")));
        assert!(shared
            .members
            .iter()
            .any(|m| m.ends_with("crates/b") || m.ends_with(r"crates\b")));

        let js_root = report
            .projects
            .iter()
            .find(|p| p.name == "js-mono")
            .expect("js-mono project");
        assert!(js_root.shared_workspace);
        assert!(js_root.artifacts[0].shared.is_some());

        let web_proj = report
            .projects
            .iter()
            .find(|p| p.name == "web")
            .expect("web package");
        assert!(!web_proj.shared_workspace);
        assert!(web_proj.artifacts[0].shared.is_none());

        let api_proj = report
            .projects
            .iter()
            .find(|p| p.name == "api")
            .expect("api package");
        assert!(!api_proj.shared_workspace);
        assert!(api_proj.artifacts[0].shared.is_none());

        let total_unique: u64 = report
            .projects
            .iter()
            .flat_map(|p| &p.artifacts)
            .map(|a| a.bytes)
            .sum();
        let expected_js_pkg_json = r#"{"name":"shared-pkg"}"#.len()
            + r#"{"name":"web-pkg"}"#.len()
            + r#"{"name":"api-pkg"}"#.len();
        assert_eq!(
            total_unique,
            100 + 200 + 300 + 400 + expected_js_pkg_json as u64
        );
    }

    #[test]
    fn preserves_git_tracked_dist_and_blocks_aggressive_when_git_unavailable() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");

        // Project A: git init + git add dist/bundle.js -> dist/ is blocked
        let proj_a = ws.join("proj-a");
        std::fs::create_dir_all(proj_a.join("dist")).unwrap();
        std::fs::write(proj_a.join("package.json"), r#"{"name":"proj-a"}"#).unwrap();
        std::fs::write(proj_a.join("dist/bundle.js"), "console.log('a');").unwrap();
        let status = Command::new("git")
            .args(["-C", proj_a.to_str().unwrap(), "init"])
            .status()
            .unwrap();
        assert!(status.success());
        let status = Command::new("git")
            .args(["-C", proj_a.to_str().unwrap(), "add", "dist/bundle.js"])
            .status()
            .unwrap();
        assert!(status.success());

        // Project B: git init + untracked dist/bundle.js -> Recovery::Expensive, eligible == true
        let proj_b = ws.join("proj-b");
        std::fs::create_dir_all(proj_b.join("dist")).unwrap();
        std::fs::write(proj_b.join("package.json"), r#"{"name":"proj-b"}"#).unwrap();
        std::fs::write(proj_b.join("dist/bundle.js"), "console.log('b');").unwrap();
        let status = Command::new("git")
            .args(["-C", proj_b.to_str().unwrap(), "init"])
            .status()
            .unwrap();
        assert!(status.success());

        // Project C: no .git -> dist/ and build/ are blocked
        let proj_c = ws.join("proj-c");
        std::fs::create_dir_all(proj_c.join("dist")).unwrap();
        std::fs::create_dir_all(proj_c.join("build")).unwrap();
        std::fs::write(proj_c.join("package.json"), r#"{"name":"proj-c"}"#).unwrap();
        std::fs::write(proj_c.join("dist/bundle.js"), "console.log('c1');").unwrap();
        std::fs::write(proj_c.join("build/output.js"), "console.log('c2');").unwrap();

        let options = ProjectScanOptions {
            roots: vec![ws],
            aggressive: true,
            older_than_days: None,
            pins: Vec::new(),
            excludes: Vec::new(),
            now: SystemTime::now(),
        };
        let report = explore_projects(&options, &AtomicBool::new(false)).unwrap();

        let a = report.projects.iter().find(|p| p.name == "proj-a").unwrap();
        assert!(!a.artifacts[0].eligible);
        assert!(a.artifacts[0]
            .blocked_reason
            .as_deref()
            .unwrap_or("")
            .contains("tracked"));

        let b = report.projects.iter().find(|p| p.name == "proj-b").unwrap();
        assert!(b.artifacts[0].eligible);
        assert_eq!(b.artifacts[0].recovery, Recovery::Expensive);

        let c = report.projects.iter().find(|p| p.name == "proj-c").unwrap();
        assert_eq!(c.artifacts.len(), 2);
        for art in &c.artifacts {
            assert!(!art.eligible);
            assert!(art
                .blocked_reason
                .as_deref()
                .unwrap_or("")
                .contains("repository evidence unavailable"));
        }

        // Verify plan_from_project_artifacts enforces individual review for untracked dist/
        let plan = plan_from_project_artifacts(&report, &[b.artifacts[0].id.clone()], &options);
        assert_eq!(plan.targets.len(), 1);
        assert_eq!(plan.targets[0].recovery(), Recovery::Expensive);
        assert!(plan.targets[0].selectable());
        assert!(!plan.targets[0].selected());
        let mut review = plan.review(DeleteMode::DryRun);
        assert!(review.select(0, true, false).is_err());
        assert!(review.select(0, true, true).is_ok());
    }

    #[test]
    fn filters_sorts_and_respects_older_than_and_pins() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");

        let rust_proj = ws.join("alpha-rust");
        std::fs::create_dir_all(rust_proj.join("target/debug")).unwrap();
        std::fs::write(rust_proj.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(rust_proj.join("target/debug/bin.rlib"), vec![0u8; 50]).unwrap();

        let mixed_proj = ws.join("beta-mixed");
        std::fs::create_dir_all(mixed_proj.join("target/debug")).unwrap();
        std::fs::create_dir_all(mixed_proj.join("node_modules/pkg")).unwrap();
        std::fs::write(mixed_proj.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(mixed_proj.join("package.json"), r#"{"name":"beta"}"#).unwrap();
        std::fs::write(mixed_proj.join("target/debug/bin.rlib"), vec![0u8; 100]).unwrap();
        std::fs::write(
            mixed_proj.join("node_modules/pkg/package.json"),
            r#"{"name":"pkg"}"#,
        )
        .unwrap();

        let options = ProjectScanOptions {
            roots: vec![ws],
            aggressive: false,
            older_than_days: Some(30),
            pins: vec![rust_proj.clone()],
            excludes: Vec::new(),
            // `now` is current time, so newly created files are 0 days old (< 30d).
            now: SystemTime::now(),
        };
        let report = explore_projects(&options, &AtomicBool::new(false)).unwrap();
        assert_eq!(report.projects.len(), 2);

        let alpha = report
            .projects
            .iter()
            .find(|p| p.name == "alpha-rust")
            .unwrap();
        assert!(alpha.pinned);
        assert!(!alpha.artifacts[0].eligible);
        assert_eq!(
            alpha.artifacts[0].blocked_reason.as_deref(),
            Some("pinned path")
        );

        let beta = report
            .projects
            .iter()
            .find(|p| p.name == "beta-mixed")
            .unwrap();
        assert_eq!(beta.stack, ProjectStack::Mixed);
        assert!(!beta.pinned);
        assert!(beta.artifacts.iter().all(|a| !a.eligible));
        assert!(beta.artifacts[0]
            .blocked_reason
            .as_deref()
            .unwrap_or("")
            .contains("project active"));

        let by_name = filter_and_sort_projects(&report.projects, "", None, ProjectSort::NameAsc);
        assert_eq!(by_name[0].name, "alpha-rust");
        assert_eq!(by_name[1].name, "beta-mixed");

        let only_mixed = filter_and_sort_projects(
            &report.projects,
            "beta",
            Some(ProjectStack::Mixed),
            ProjectSort::SizeDesc,
        );
        assert_eq!(only_mixed.len(), 1);
        assert_eq!(only_mixed[0].name, "beta-mixed");
    }

    #[test]
    fn rejects_empty_or_home_roots_and_serializes_report() {
        let empty = ProjectScanOptions {
            roots: Vec::new(),
            aggressive: false,
            older_than_days: None,
            pins: Vec::new(),
            excludes: Vec::new(),
            now: SystemTime::now(),
        };
        assert!(explore_projects(&empty, &AtomicBool::new(false)).is_err());

        if let Some(home) = dirs::home_dir() {
            let home_opts = ProjectScanOptions {
                roots: vec![home],
                aggressive: false,
                older_than_days: None,
                pins: Vec::new(),
                excludes: Vec::new(),
                now: SystemTime::now(),
            };
            assert!(explore_projects(&home_opts, &AtomicBool::new(false)).is_err());
        }

        let report = ProjectExplorerReport {
            roots: vec![PathBuf::from("/tmp/ws")],
            projects: Vec::new(),
            warnings: Vec::new(),
            cancelled: false,
        };
        let json = serde_json::to_string(&report).unwrap();
        let roundtrip: ProjectExplorerReport = serde_json::from_str(&json).unwrap();
        assert_eq!(report, roundtrip);
    }

    #[cfg(unix)]
    #[test]
    fn encode_artifact_id_distinguishes_non_utf8_and_literal_percent_paths() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let ff = Path::new(OsStr::from_bytes(b"/ws/proj-\xff/node_modules"));
        let fe = Path::new(OsStr::from_bytes(b"/ws/proj-\xfe/node_modules"));
        let lit = Path::new("/ws/proj-%ff/node_modules");

        let id_ff = encode_artifact_id(ff);
        let id_fe = encode_artifact_id(fe);
        let id_lit = encode_artifact_id(lit);

        assert_ne!(id_ff, id_fe);
        assert_ne!(id_ff, id_lit);
        assert_ne!(id_fe, id_lit);
        assert_eq!(id_ff, "/ws/proj-%ff/node_modules");
        assert_eq!(id_fe, "/ws/proj-%fe/node_modules");
        assert_eq!(id_lit, "/ws/proj-%25ff/node_modules");
    }
}
