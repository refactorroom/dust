//! Exercise real linked Git checkouts and a local Cargo build. No confirmation,
//! Trash access, global configuration writes or network access are needed.
use dust::{worktrees, Caches, Plan, ScanConfig};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn git(dir: &Path, args: &[&str]) {
    let mut cmd = Command::new("git");
    for (var, _) in std::env::vars_os() {
        if var.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(var);
        }
    }
    let output = cmd
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "user.name=Dust Test",
            "-c",
            "user.email=dust@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn node_fixture(path: &Path) {
    // Reproduce npm's on-disk records without contacting a registry.
    let package = json!({"version":"1.0.0","resolved":"https://registry.npmjs.org/pkg/-/pkg-1.0.0.tgz",
        "integrity":format!("sha512-{}==","A".repeat(86))});
    let project = json!({"dependencies":{"pkg":"1.0.0"}});
    let modules = path.join("node_modules");
    fs::create_dir_all(modules.join("pkg")).unwrap();
    fs::write(path.join("package.json"), project.to_string()).unwrap();
    fs::write(
        path.join("package-lock.json"),
        json!({"lockfileVersion":3,"packages":{"":project,"node_modules/pkg":package}}).to_string(),
    )
    .unwrap();
    fs::write(
        modules.join("pkg/package.json"),
        r#"{"name":"pkg","version":"1.0.0"}"#,
    )
    .unwrap();
    fs::write(modules.join("pkg/index.js"), "module.exports = 1").unwrap();
    fs::write(
        modules.join(".package-lock.json"),
        json!({"lockfileVersion":3,"packages":{"node_modules/pkg":package}}).to_string(),
    )
    .unwrap();
}

fn linked_checkout(temp: &tempfile::TempDir) -> (PathBuf, PathBuf) {
    #[cfg(windows)]
    let root = temp.path().to_path_buf();
    #[cfg(not(windows))]
    let root = temp.path().canonicalize().unwrap();
    let cfg = root.join("test.toml");
    fs::write(&cfg, "").unwrap();
    let repo = root.join("repository");
    let container = repo.join(".worktrees");
    let linked = container.join("feature branch");
    fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-b", "main"]);
    fs::write(
        repo.join(".gitignore"),
        ".worktrees/\ntarget/\nnode_modules/\n.next/\n.scratch/\n",
    )
    .unwrap();
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = 'fixture'\nversion = '0.1.0'\nedition = '2021'\n",
    )
    .unwrap();
    fs::write(repo.join("src/main.rs"), "fn main() {}\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "fixture"]);
    git(
        &repo,
        &["worktree", "add", "-b", "feature", linked.to_str().unwrap()],
    );
    (linked, cfg)
}

fn cargo_build(linked: &Path, target: &Path, home: &Path) {
    let build = Command::new(env!("CARGO"))
        .current_dir(linked)
        .env("CARGO_HOME", home)
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .args(["build", "--offline", "--quiet", "--target-dir"])
        .arg(target)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
}

#[test]
fn linked_artifacts_require_a_separate_worktree_review() {
    let temp = tempfile::tempdir().unwrap();
    let (linked, cfg) = linked_checkout(&temp);
    let container = linked.parent().unwrap();
    let repo = container.parent().unwrap();
    let target = linked.join("target");
    let modules = linked.join("web/node_modules");
    let next = linked.join("admin/.next");
    cargo_build(&linked, &target, &temp.path().join("cargo-home"));
    node_fixture(&linked.join("web"));
    fs::create_dir_all(next.join("server")).unwrap();
    fs::write(
        linked.join("admin/package.json"),
        r#"{"dependencies":{"next":"16"}}"#,
    )
    .unwrap();
    fs::write(next.join("build-manifest.json"), r#"{"pages":{}}"#).unwrap();
    fs::write(next.join("server/main.js"), "export {}").unwrap();
    fs::write(linked.join("src/main.rs"), "// local edits\nfn main() {}\n").unwrap();

    let report = worktrees::scan(
        &[repo.to_owned(), container.to_owned()],
        Some(&cfg),
        &false.into(),
    )
    .unwrap();
    assert_eq!(report.worktrees.len(), 1, "{report:?}");
    let tree = &report.worktrees[0];
    assert!(tree.blocked.is_some());
    assert_eq!(tree.artifacts.len(), 3, "{tree:?}");
    assert!(
        tree.artifacts.iter().all(|a| a.blocked.is_none()),
        "{:?}",
        tree.artifacts
    );
    for (path, action) in [
        (&target, "build"),
        (&next, "build"),
        (&modules, "dependency"),
    ] {
        let review = worktrees::preview(
            &linked,
            action,
            std::slice::from_ref(path),
            None,
            Some(&cfg),
        )
        .unwrap();
        assert_eq!(review.summary().targets.len(), 1);
        assert!(review.summary().bytes > 0);
        assert!(path.is_dir());
    }
    assert!(worktrees::preview(
        &linked,
        "build",
        &[target.clone(), next.clone()],
        None,
        Some(&cfg)
    )
    .is_err());
    let legacy = Plan::scan(
        Caches::default(),
        Some(&ScanConfig {
            root: linked.clone(),
            aggressive: true,
            older_than_days: None,
            excludes: vec![],
        }),
    );
    assert_eq!(legacy.targets.len(), 3);
    assert!(legacy
        .targets
        .iter()
        .all(|t| !t.selectable() && t.evidence().contains("Worktree Cleaner")));

    git(&linked, &["add", "--force", "admin/.next/server/main.js"]);
    assert!(worktrees::preview(&linked, "build", &[next], None, Some(&cfg)).is_err());
    assert!(target.is_dir() && modules.is_dir());
}

#[test]
fn custom_cargo_output_requires_a_real_build_inside_the_owning_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let (linked, cfg) = linked_checkout(&temp);
    let scratch = linked.join(".scratch/ci");
    let target = scratch.join("linux-target");
    cargo_build(&linked, &target, &temp.path().join("cargo-home"));
    let preview =
        |path: &Path| worktrees::preview(&linked, "build", &[path.to_owned()], None, Some(&cfg));
    let report = worktrees::scan(std::slice::from_ref(&linked), Some(&cfg), &false.into()).unwrap();
    assert_eq!(report.worktrees.len(), 1, "{report:?}");
    let tree = &report.worktrees[0];
    assert_eq!(tree.artifacts.len(), 1, "{tree:?}");
    let item = &tree.artifacts[0];
    assert_eq!(Path::new(&item.path), target);
    assert_eq!(item.kind, "build");
    assert!(item.blocked.is_none(), "{item:?}");
    assert!(
        item.evidence
            .contains(linked.join("Cargo.toml").to_str().unwrap()),
        "{item:?}"
    );
    assert!(item.bytes > 0);
    assert_eq!(report.eligible_bytes, item.bytes);
    let review = preview(&target).unwrap();
    assert_eq!(review.summary().bytes, item.bytes);
    assert_eq!(review.summary().targets, std::slice::from_ref(&item.path));
    assert!(preview(&scratch).is_err());
    let legacy = Plan::scan(
        Caches::default(),
        Some(&ScanConfig {
            root: linked.clone(),
            aggressive: true,
            older_than_days: None,
            excludes: vec![],
        }),
    );
    assert!(legacy.targets.iter().all(|t| !t.selectable()));

    let pin = serde_json::to_string(&target.join("debug")).unwrap();
    fs::write(&cfg, format!("pins = [{pin}]\n")).unwrap();
    assert!(preview(&target).is_err());
    fs::write(&cfg, "").unwrap();

    // Preserve ignored user data both beside and inside real output.
    let unrelated = scratch.join("notes-target");
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("notes.txt"), "private").unwrap();
    assert!(preview(&unrelated).is_err());
    for name in [".env", "notes.txt", "personal.so"] {
        let file = target.join("debug").join(name);
        fs::write(&file, "keep").unwrap();
        assert!(preview(&target).is_err());
        fs::rename(file, unrelated.join(format!("saved-{name}"))).unwrap();
    }
    fs::create_dir_all(target.join("debug/build/private/out")).unwrap();
    fs::write(target.join("debug/build/private/out/source.rs"), "keep").unwrap();
    assert!(preview(&target).is_err());
    fs::rename(
        target.join("debug/build/private"),
        unrelated.join("private"),
    )
    .unwrap();
    let lock = ".scratch/ci/linux-target/debug/.cargo-lock";
    let handle = fs::File::options()
        .write(true)
        .open(linked.join(lock))
        .unwrap();
    fs2::FileExt::try_lock_exclusive(&handle).unwrap();
    assert!(preview(&target).is_err());
    drop(handle);
    assert!(preview(&target).is_ok());
    git(&linked, &["add", "--force", lock]);
    assert!(preview(&target).is_err());
    git(&linked, &["restore", "--staged", lock]);
    assert!(preview(&target).is_ok());
    git(&scratch, &["init", "-b", "nested"]);
    assert!(preview(&target).is_err());
    assert!(target.join("debug/.cargo-lock").is_file());
}
