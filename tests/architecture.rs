//! Contracts exercised with all frontend dependencies disabled.

use dust::{
    desktop_caches, Caches, CleanCategory, CleanStatus, DeleteMode, DesktopAction, Plan,
    ScanConfig, SelectionError,
};
use std::fs;

#[test]
fn discovered_targets_keep_their_identity_across_worker_handoff() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    for (name, contents) in [("large", "abcdef"), ("small", "xyz")] {
        let project = root.path().join(name);
        fs::create_dir_all(project.join("target"))?;
        fs::write(project.join("Cargo.toml"), "[package]")?;
        fs::write(project.join("target/blob"), contents)?;
    }
    fs::create_dir(root.path().join("unverified"))?;
    fs::create_dir(root.path().join("unverified/target"))?;
    let config = ScanConfig {
        root: root.path().to_owned(),
        aggressive: false,
        older_than_days: None,
        excludes: Vec::new(),
    };

    let plan = Plan::scan(Caches::default(), Some(&config));
    assert!(plan.skipped.is_empty());
    assert_eq!(plan.targets.len(), 2);
    assert_eq!(plan.estimated_bytes(), 9);
    let small = &plan.targets[1];
    assert_eq!(small.category(), CleanCategory::Project);
    assert_eq!(
        std::path::Path::new(small.label()),
        std::path::Path::new("small/target")
    );

    // A worker must execute the original path even if the filesystem changes.
    fs::remove_dir_all(root.path().join("small/target"))?;
    let result = std::thread::scope(|scope| {
        scope
            .spawn(|| small.execute(DeleteMode::DryRun))
            .join()
            .unwrap()
    });
    assert!(matches!(result.status, CleanStatus::Error(_)));
    assert_eq!(
        std::path::Path::new(&result.target),
        root.path().join("small/target")
    );
    assert_eq!(fs::read(root.path().join("large/target/blob"))?, b"abcdef");
    Ok(())
}

#[test]
fn desktop_trash_requires_an_explicit_selection() {
    assert_eq!(
        desktop_caches(&[], DesktopAction::TrashConfirmed).unwrap_err(),
        SelectionError::Empty
    );
}
