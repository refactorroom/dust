use dust::{Plan, ScanConfig, ScanRequest};
use std::{fs, sync::atomic::AtomicBool};
#[test]
fn shared_files_and_cancelled_walk() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path();
    fs::write(project.join("Cargo.toml"), "").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::create_dir_all(project.join("target/sub")).unwrap();
    fs::create_dir(project.join("node_modules")).unwrap();
    fs::write(project.join("target/sub/a"), "abcdef").unwrap();
    fs::hard_link(project.join("target/sub/a"), project.join("node_modules/b")).unwrap();
    fs::write(project.join("node_modules/c"), "abc").unwrap();
    let req = ScanRequest {
        projects: Some(ScanConfig {
            root: project.into(),
            aggressive: false,
            older_than_days: None,
            excludes: Vec::new(),
        }),
        ..Default::default()
    };
    let scan = |stop| Plan::inspect(&req, &AtomicBool::new(stop));
    let report = scan(false);
    assert_eq!(report.total_bytes(), 9);
    assert_eq!(report.rows.len(), 2);
    assert_eq!(report, scan(false));
    assert!(scan(true).cancelled);
}
#[cfg(unix)]
#[test]
fn partial_walk() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("Cargo.toml"), "").unwrap();
    let denied = root.join("target/denied");
    fs::create_dir_all(&denied).unwrap();
    fs::write(root.join("target/readable"), "abc").unwrap();
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o000)).unwrap();
    let inaccessible = fs::read_dir(&denied).is_err();
    let report = Plan::inspect(
        &ScanRequest {
            projects: Some(ScanConfig {
                root: root.into(),
                aggressive: false,
                older_than_days: None,
                excludes: Vec::new(),
            }),
            ..Default::default()
        },
        &AtomicBool::new(false),
    );
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(report.total_bytes(), 3);
    if inaccessible {
        assert!(!report.rows[0].complete);
        assert!(!report.rows[0].warnings.is_empty());
    }
}
