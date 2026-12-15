use std::io::Write;
use std::process::{Command, Stdio};

fn create_home_tempdir() -> tempfile::TempDir {
    #[cfg(windows)]
    {
        if let Some(home) = dirs::home_dir() {
            if let Ok(dir) = tempfile::tempdir_in(home) {
                return dir;
            }
        }
    }
    tempfile::tempdir().unwrap()
}

#[test]
fn cli_projects_dry_run_prints_table_and_preserves_artifacts() {
    let tmp = create_home_tempdir();
    let proj = tmp.path().join("demo");
    std::fs::create_dir_all(proj.join("target")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/blob"), vec![0u8; 4096]).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .args(["--projects", tmp.path().to_str().unwrap(), "--dry-run"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Target"), "stdout:\n{stdout}");
    assert!(stdout.contains("Dry-Run"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("Total space reclaimed:"),
        "stdout:\n{stdout}"
    );
    assert!(proj.join("target/blob").exists());
}

#[test]
fn cli_projects_yes_deletes_artifacts_and_reports_freed() {
    let tmp = create_home_tempdir();
    let proj = tmp.path().join("demo");
    std::fs::create_dir_all(proj.join("target")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/blob"), vec![0u8; 4096]).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .args(["--projects", tmp.path().to_str().unwrap(), "--yes"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Target"), "stdout:\n{stdout}");
    assert!(stdout.contains("Project"), "stdout:\n{stdout}");
    assert!(stdout.contains("Freed"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("Total space reclaimed:"),
        "stdout:\n{stdout}"
    );
    assert!(!proj.join("target").exists());
}

#[test]
fn cli_projects_declined_confirmation_preserves_artifacts() {
    let tmp = create_home_tempdir();
    let proj = tmp.path().join("demo");
    std::fs::create_dir_all(proj.join("target")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/blob"), vec![0u8; 4096]).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .args(["--projects", tmp.path().to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    child.stdin.take().unwrap().write_all(b"n\n").unwrap();
    let output = child.wait_with_output().unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Aborted"), "stdout:\n{stdout}");
    assert!(proj.join("target/blob").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn desktop_filters_by_name_and_rejects_unconfirmed_changes() {
    let home = create_home_tempdir();
    let cargo = home.path().join(".cargo");
    let cache = cargo.join("registry/cache");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("example"), b"sample").unwrap();
    std::fs::create_dir_all(home.path().join("Library/Caches/CocoaPods")).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dust"))
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("CARGO_HOME", &cargo)
            .env("PATH", "")
            .arg("--desktop")
            .args(args)
            .output()
            .unwrap()
    };
    let all = run(&["--dry-run"]);
    let output = String::from_utf8(all.stdout).unwrap();
    assert!(output.contains("Rust Cargo Cache\t6\t"));
    #[cfg(target_os = "macos")]
    assert!(output.contains("CocoaPods Cache"));
    let details = run(&["--dry-run", "--details"]);
    let rows = String::from_utf8(details.stdout).unwrap();
    assert!(rows.contains("Rust Cargo Cache / Crate archives\t6\t"));
    assert!(!rows.contains("Rust Cargo Cache\t"));
    let overlap = run(&[
        "--trash",
        "--yes",
        "--cache",
        "Rust Cargo Cache",
        "--cache",
        "Rust Cargo Cache / Crate archives",
    ]);
    assert!(!overlap.status.success());
    assert!(String::from_utf8_lossy(&overlap.stderr).contains("Overlapping cache"));
    let one = run(&["--dry-run", "--cache", "Rust Cargo Cache"]);
    assert_eq!(one.stdout, b"Rust Cargo Cache\t6\t\n");
    assert!(!run(&["--trash", "--yes"]).status.success());
    assert!(!run(&["--cache", "Rust Cargo Cache", "--trash"])
        .status
        .success());
    assert!(!run(&["--cache", "Rust Cargo Cache", "--yes"])
        .status
        .success());
    assert!(!run(&["--cache", "Unknown", "--trash", "--yes"])
        .status
        .success());
    let mixed = run(&[
        "--cache",
        "Rust Cargo Cache",
        "--cache",
        "Unknown",
        "--trash",
        "--yes",
    ]);
    assert!(!mixed.status.success());
    assert!(mixed.stdout.is_empty());
    assert!(String::from_utf8_lossy(&mixed.stderr).contains("Unknown cache"));
    assert_eq!(std::fs::read(cache.join("example")).unwrap(), b"sample");
}

#[test]
fn unsupported_macos_is_explicit() {
    let tmp = create_home_tempdir();
    for flag in ["--system", "--macos", "--python", "--docker", "--jvm"] {
        let output = Command::new(env!("CARGO_BIN_EXE_dust"))
            .env("HOME", tmp.path())
            .env("USERPROFILE", tmp.path())
            .env("XDG_CACHE_HOME", tmp.path().join(".cache"))
            .env("XDG_DATA_HOME", tmp.path().join(".local/share"))
            .env("LOCALAPPDATA", tmp.path().join("AppData/Local"))
            .args([flag, "--dry-run"])
            .output()
            .unwrap();

        if flag == "--macos" && !cfg!(target_os = "macos") {
            assert!(!output.status.success());
            assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported"));
            continue;
        }
        assert!(
            output.status.success(),
            "flag {flag} failed, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("Target"), "flag {flag} stdout:\n{stdout}");
        assert!(
            stdout.contains("Total space reclaimed:"),
            "flag {flag} stdout:\n{stdout}"
        );
    }
}

#[test]
fn scan_contract() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    std::fs::write(root.join("package.json"), "{}").unwrap();
    for (name, bytes) in [("node_modules", "abcdef"), ("dist", "abc")] {
        std::fs::create_dir(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("blob"), bytes).unwrap();
    }
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dust"))
            .env("PATH", "")
            .env("HOME", root)
            .args(["scan", "--projects"])
            .arg(root)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(String::from_utf8_lossy(&run(&["--aggressive"]).stdout).contains("Total: 9 B"));
    assert!(String::from_utf8_lossy(&run(&[]).stdout).contains("Total: 6 B"));
    for flag in ["--trash", "--yes", "--all"] {
        assert!(!run(&[flag]).status.success())
    }
    assert!(root.join("dist/blob").exists());
}
