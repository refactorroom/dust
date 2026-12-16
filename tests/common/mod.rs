use dust::*;
use std::fs;
pub fn fixture() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    for d in ["a", "b"] {
        let root = t.path().join(d);
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::write(root.join("Cargo.toml"), "[package]").unwrap();
    }
    let a = t.path().join("a/target/debug/liba.rlib");
    fs::write(&a, "123456").unwrap();
    fs::hard_link(a, t.path().join("b/target/debug/liba.rlib")).unwrap();
    fs::write(t.path().join("b/target/debug/libb.rlib"), "789").unwrap();
    t
}
pub fn plan(t: &tempfile::TempDir, mode: DeleteMode) -> CleanupPlan {
    Plan::scan(
        Caches::default(),
        Some(&ScanConfig {
            root: t.path().into(),
            aggressive: false,
            older_than_days: None,
            excludes: vec![],
        }),
    )
    .review(mode)
}
