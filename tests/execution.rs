mod common;
use common::*;
use dust::*;
use std::fs;
#[test]
fn replaced_after_confirmation() {
    let t = fixture();
    let mut p = plan(&t, DeleteMode::Permanent);
    let c = p.confirm(&p.preview()).unwrap();
    let a = t.path().join("a/target");
    let b = t.path().join("b/target");
    fs::rename(&a, t.path().join("old")).unwrap();
    let sentinel = t.path().join("sentinel");
    fs::write(&sentinel, b"safe").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(t.path(), a).unwrap();
    #[cfg(windows)]
    fs::create_dir(a).unwrap();
    fs::write(b.join("new"), "x").unwrap();
    let results = c.execute(&false.into());
    assert_eq!(results.len(), 2);
    assert!(results
        .iter()
        .all(|r| matches!(r.status, CleanStatus::Skipped(_))));
    assert_eq!(fs::read(sentinel).unwrap(), b"safe");
    assert!(b.join("new").exists());
}
#[test]
fn cancel_remaining() {
    let t = fixture();
    let mut p = plan(&t, DeleteMode::Permanent);
    assert!(p
        .confirm(&p.preview())
        .unwrap()
        .execute(&true.into())
        .iter()
        .all(|r| r.status == CleanStatus::Cancelled));
    assert!(t.path().join("a/target").exists());
}

#[test]
fn protected_parent() {
    let t = fixture();
    let mut p = plan(&t, DeleteMode::Permanent);
    let c = p.confirm(&p.preview()).unwrap();
    let a = t.path().join("a");
    let old = t.path().join("original");
    fs::rename(&a, &old).unwrap();
    fs::create_dir(&a).unwrap();
    for name in ["Cargo.toml", "target"] {
        fs::rename(old.join(name), a.join(name)).unwrap()
    }
    let b = t.path().join("b/target");
    fs::rename(&b, t.path().join("previous")).unwrap();
    fs::create_dir_all(b.join("debug")).unwrap();
    for (name, data) in [("liba.rlib", "123456"), ("libb.rlib", "789")] {
        fs::write(b.join("debug").join(name), data).unwrap()
    }
    assert!(c
        .execute(&false.into())
        .iter()
        .all(|r| matches!(r.status, CleanStatus::Skipped(_))));
}

#[test]
fn pin_added_after_preview_blocks_execution() {
    let t = fixture();
    let mut p = plan(&t, DeleteMode::Permanent);
    let preview = p.preview();
    let c = p.confirm(&preview).unwrap();

    let project_a = t.path().join("a");
    let target_a = project_a.join("target");
    let canonical_a = target_a.canonicalize().unwrap();
    let target_b = t.path().join("b/target");
    let canonical_b = target_b.canonicalize().unwrap();

    let results = c.execute_with_pins(&false.into(), &[project_a]);
    assert_eq!(results.len(), 2);
    let result_a = results
        .iter()
        .find(|r| r.target == canonical_a.display().to_string())
        .unwrap();
    assert_eq!(result_a.status, CleanStatus::Skipped("pinned path".into()));
    assert!(target_a.exists());

    let result_b = results
        .iter()
        .find(|r| r.target == canonical_b.display().to_string())
        .unwrap();
    assert_eq!(result_b.status, CleanStatus::Deleted);
    assert!(!target_b.exists());

    let t_workspace = fixture();
    let mut p_workspace = plan(&t_workspace, DeleteMode::Permanent);
    let preview_workspace = p_workspace.preview();
    let c_workspace = p_workspace.confirm(&preview_workspace).unwrap();
    let workspace_results =
        c_workspace.execute_with_pins(&false.into(), &[t_workspace.path().to_path_buf()]);
    assert_eq!(workspace_results.len(), 2);
    assert!(workspace_results
        .iter()
        .all(|r| r.status == CleanStatus::Skipped("pinned path".into())));
    assert!(t_workspace.path().join("a/target").exists());
    assert!(t_workspace.path().join("b/target").exists());
}
