mod common;
use common::*;
use dust::*;
#[test]
fn stale_review() {
    let t = fixture();
    let mut p = plan(&t, DeleteMode::Trash);
    let old = p.preview();
    assert_eq!(old.count(), 2);
    assert_eq!(old.bytes(), 9);
    assert!(plan(&t, DeleteMode::Trash).confirm(&old).is_err());
    p.set_mode(DeleteMode::Permanent);
    p.set_mode(DeleteMode::Trash);
    assert!(p.confirm(&old).is_err());
    let old = p.preview();
    p.select(0, false, false).unwrap();
    assert_eq!(p.preview().bytes(), 6);
    p.select(0, true, false).unwrap();
    assert!(p.confirm(&old).is_err());
    let new = p.preview();
    assert!(p.confirm(&new).is_ok());
    assert!(p.confirm(&new).is_err());
}

#[test]
fn edits_revoke_issued_confirmation() {
    let t = fixture();
    let mut p = plan(&t, DeleteMode::Permanent);
    let confirmed = p.confirm(&p.preview()).unwrap();
    p.set_mode(DeleteMode::Trash);
    p.set_mode(DeleteMode::Permanent);
    assert!(confirmed
        .execute(&false.into())
        .iter()
        .all(|r| r.status == CleanStatus::Cancelled));
    assert!(t.path().join("a/target").exists());
}
#[test]
fn expensive_requires_individual_review() {
    let t = fixture();
    let d = t.path().join("js");
    std::fs::create_dir_all(d.join("node_modules/pkg")).unwrap();
    std::fs::write(d.join("package.json"), "{}").unwrap();
    std::fs::write(d.join("node_modules/pkg/package.json"), "{}").unwrap();
    let mut p = plan(&t, DeleteMode::Trash);
    let i = p
        .items()
        .iter()
        .position(|t| t.recovery() == Recovery::Expensive)
        .unwrap();
    assert!(!p.items()[i].selected());
    assert!(p.select(i, true, false).is_err());
    p.select(i, true, true).unwrap();
    p.set_mode(DeleteMode::Permanent);
    assert_eq!(p.preview().count(), 2);
}
#[test]
fn dry_rows_match_unique_total() {
    let t = fixture();
    let preview = plan(&t, DeleteMode::DryRun).preview();
    assert_eq!(
        preview.dry_results().iter().map(|r| r.bytes).sum::<u64>(),
        9
    );
}
