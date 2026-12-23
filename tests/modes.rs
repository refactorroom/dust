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

#[cfg(target_os = "macos")]
#[test]
fn desktop_go_purge_reviews_one_live_cache_and_keeps_modules() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let build = home.join("Library/Caches/go-build");
    let modules = home.join("go/pkg/mod");
    let bin = home.join("bin");
    for dir in [&bin, &modules, &build.join("aa"), &build.join("fuzz")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let go = bin.join("go");
    std::fs::write(
        &go,
        r#"#!/bin/sh
echo "$*" >> "$HOME/calls"
[ "$*" = "clean -cache" ] && [ "$GOENV" = off ] && [ -z "$GOFLAGS" ] || exit 9
[ ! -f "$HOME/fail" ] || { echo 'busy cache' >&2; exit 1; }
/bin/rm -rf "$GOCACHE/aa" "$GOCACHE/bb"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&go, std::fs::Permissions::from_mode(0o755)).unwrap();
    let blob = build.join("aa").join(format!("{}-a", "a".repeat(64)));
    std::fs::write(&blob, b"abc").unwrap();
    std::fs::write(modules.join("download"), b"keep").unwrap();
    std::fs::write(build.join("fuzz/input"), b"keep").unwrap();
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dust"));
        cmd.env_clear()
            .env("HOME", &home)
            .env("PATH", &bin)
            .env("GOCACHE", &build)
            .env("GOMODCACHE", &modules)
            .env("GOFLAGS", "-modcache")
            .env("DUST_HISTORY_FILE", home.join("history"));
        cmd
    };
    let dry = command()
        .args(["--go", "--permanent", "-n"])
        .output()
        .unwrap();
    assert!(dry.status.success());
    let pins = home.join("pins.toml");
    std::fs::write(&pins, format!("pins = ['{}']", blob.display())).unwrap();
    let pinned = command()
        .arg("--config")
        .arg(pins)
        .args(["--go", "--permanent", "--yes"])
        .output()
        .unwrap();
    assert!(pinned.status.success(), "{pinned:?}");
    assert!(!home.join("calls").exists());
    let mut child = command()
        .args(["--desktop", "--permanent", "--yes"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut read =
        || serde_json::from_str::<serde_json::Value>(&lines.next().unwrap().unwrap()).unwrap();
    let scan = read();
    let rows: Vec<_> = scan["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["eligible"] == true)
        .collect();
    assert_eq!(rows.len(), 1, "{scan}");
    writeln!(input, "{}", serde_json::json!({"preview":[rows[0]["id"]]})).unwrap();
    let preview = read();
    assert_eq!(preview["bytes"], 3);
    std::fs::write(&blob, b"changed").unwrap();
    let binary = build.join("bb").join(format!("{}-d", "b".repeat(64)));
    std::fs::create_dir_all(&binary).unwrap();
    std::fs::write(binary.join("tool"), b"new").unwrap();
    writeln!(input, "{}", serde_json::json!({"confirm":preview["token"]})).unwrap();
    let result = read();
    assert!(child.wait().unwrap().success());
    assert_eq!(result["rows"][0]["bytes"], 10, "{result}");
    assert_eq!(result["rows"][0]["error"], "");
    assert!(!blob.exists() && !binary.exists());
    assert!(modules.join("download").exists() && build.join("fuzz/input").exists());
    assert_eq!(
        std::fs::read_to_string(home.join("calls")).unwrap(),
        "clean -cache\n"
    );

    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(&blob, b"abc").unwrap();
    std::fs::write(home.join("fail"), b"").unwrap();
    let error = command()
        .args(["--go", "--permanent", "--yes", "--json"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&error.stdout).contains("busy cache"),
        "{error:?}"
    );
    assert!(blob.exists());
}
