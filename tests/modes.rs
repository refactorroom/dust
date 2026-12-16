mod common;
use std::process::Command;
#[test]
fn mode_matrix() {
    let t = common::fixture();
    let plan = common::plan(&t, dust::DeleteMode::Trash);
    assert_eq!(plan.preview().bytes(), 9);
    for (args, ok) in [
        ("-n --permanent -y", true),
        ("-n --trash -y", true),
        ("-n --trash --permanent", false),
        ("--trash", false),
        ("--permanent", false),
        ("-y", false),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_dust"))
            .env("HOME", t.path())
            .env("DUST_HISTORY_FILE", t.path().join("log"))
            .arg("--projects")
            .arg(t.path())
            .args(args.split_whitespace())
            .output()
            .unwrap();
        assert_eq!(out.status.success(), ok, "{args} {out:?}");
        if ok {
            assert!(String::from_utf8_lossy(&out.stdout).contains("9 B"))
        }
        assert!(t.path().join("a/target").exists());
        assert!(!t.path().join("log").exists());
    }
}
#[test]
fn no_terminal_checklist() {
    let t = common::fixture();
    let out = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", t.path())
        .arg("--projects")
        .arg(t.path())
        .arg("--tui")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("requires a terminal"));
}
#[cfg(unix)]
#[test]
fn global_pin() {
    let t = common::fixture();
    let root = t.path();
    let cache = root.join(if cfg!(target_os = "macos") {
        "Library/Caches/go-build"
    } else {
        ".cache/go-build"
    });
    let bucket = cache.join("aa");
    std::fs::create_dir_all(&bucket).unwrap();
    std::fs::write(bucket.join(format!("{}-a", "a".repeat(64))), "x").unwrap();
    let config = root.join("pins.toml");
    std::fs::write(&config, format!("exclude = ['{}']", cache.display())).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env_clear()
        .env("HOME", root)
        .env("GOCACHE", cache)
        .env("GOMODCACHE", root.join("missing"))
        .arg("--config")
        .arg(config)
        .args(["--go", "--permanent", "--yes"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(bucket.exists());
}
#[test]
fn dry_run_never_initializes_configuration() {
    let t = tempfile::tempdir().unwrap();
    let config = t.path().join("dust.toml");
    let out = Command::new(env!("CARGO_BIN_EXE_dust"))
        .args(["-n", "--permanent", "-y", "--init-config", "--config"])
        .arg(&config)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!config.exists());
}
