use dust::*;
use std::fs;
#[test]
fn policy_matrix() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    fs::create_dir_all(root.join("target/debug")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]").unwrap();
    let scan = || {
        Plan::scan(
            Caches::default(),
            Some(&ScanConfig {
                root: root.into(),
                aggressive: false,
                older_than_days: None,
                excludes: vec![],
            }),
        )
    };
    fs::write(root.join("target/debug/liba.rlib"), "123456").unwrap();
    assert!(scan().targets[0].selected());
    fs::write(root.join("target/.env"), "secret").unwrap();
    assert_eq!(scan().targets[0].recovery(), Recovery::Sensitive);
    assert!(!scan().targets[0].selectable());
    fs::write(root.join("target/.env"), "").unwrap();
    fs::remove_file(root.join("target/.env")).unwrap();
    fs::write(root.join("target/main.rs"), "").unwrap();
    assert!(!scan().targets[0].selectable());
    fs::remove_file(root.join("Cargo.toml")).unwrap();
    assert!(scan().targets.is_empty());
}

#[test]
fn unrelated_private_data() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let scan = || {
        Plan::scan(
            Caches::default(),
            Some(&ScanConfig {
                root: root.into(),
                aggressive: false,
                older_than_days: None,
                excludes: vec![],
            }),
        )
    };
    fs::create_dir_all(root.join("target/debug")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]").unwrap();
    fs::write(root.join("target/debug/backup.bin"), "private").unwrap();
    fs::create_dir_all(root.join("node_modules")).unwrap();
    fs::write(root.join("package.json"), "{}").unwrap();
    fs::write(root.join("node_modules/backup.sql"), "private").unwrap();
    assert!(scan().targets.iter().all(|t| !t.selectable()));
}

#[test]
fn legacy_aggressive_requires_untracked_git_evidence_for_dist_and_build() {
    use std::process::Command;

    let t = tempfile::tempdir().unwrap();
    let root = t.path();

    // 1. Tracked dist/ in a git repo -> blocked in legacy Plan::scan_with_config
    let tracked_repo = root.join("tracked-repo");
    fs::create_dir_all(tracked_repo.join("dist")).unwrap();
    fs::create_dir_all(tracked_repo.join(".next")).unwrap();
    fs::write(tracked_repo.join("package.json"), "{}").unwrap();
    fs::write(tracked_repo.join("dist/app.js"), "console.log(1)").unwrap();
    fs::write(tracked_repo.join(".next/chunk.js"), "console.log(2)").unwrap();
    assert!(Command::new("git")
        .args(["-C", tracked_repo.to_str().unwrap(), "init"])
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args([
            "-C",
            tracked_repo.to_str().unwrap(),
            "add",
            "dist/app.js",
            ".next/chunk.js"
        ])
        .status()
        .unwrap()
        .success());

    // 2. Untracked dist/ in a git repo -> Recovery::Expensive (selectable individually, not auto-selected)
    let untracked_repo = root.join("untracked-repo");
    fs::create_dir_all(untracked_repo.join("dist")).unwrap();
    fs::write(untracked_repo.join("package.json"), "{}").unwrap();
    fs::write(untracked_repo.join("dist/app.js"), "console.log(3)").unwrap();
    assert!(Command::new("git")
        .args(["-C", untracked_repo.to_str().unwrap(), "init"])
        .status()
        .unwrap()
        .success());

    // 3. No .git repo -> dist/ and build/ must remain blocked
    let no_git = root.join("no-git");
    fs::create_dir_all(no_git.join("dist")).unwrap();
    fs::create_dir_all(no_git.join("build")).unwrap();
    fs::write(no_git.join("package.json"), "{}").unwrap();
    fs::write(no_git.join("dist/app.js"), "console.log(4)").unwrap();
    fs::write(no_git.join("build/out.js"), "console.log(5)").unwrap();

    let plan = Plan::scan(
        Caches::default(),
        Some(&ScanConfig {
            root: root.into(),
            aggressive: true,
            older_than_days: None,
            excludes: vec![],
        }),
    );

    let find = |rel: &str| {
        plan.targets
            .iter()
            .find(|t| std::path::Path::new(t.label()) == std::path::Path::new(rel))
            .unwrap_or_else(|| panic!("missing target {rel}"))
    };

    assert!(!find("tracked-repo/dist").selectable());
    assert!(!find("tracked-repo/.next").selectable());
    assert!(!find("no-git/dist").selectable());
    assert!(!find("no-git/build").selectable());

    let untracked_dist = find("untracked-repo/dist");
    assert_eq!(untracked_dist.recovery(), Recovery::Expensive);
    assert!(untracked_dist.selectable());
    assert!(!untracked_dist.selected());
}
