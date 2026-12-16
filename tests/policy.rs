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
