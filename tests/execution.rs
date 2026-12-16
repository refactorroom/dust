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
