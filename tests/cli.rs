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

fn isolated_home_command(home: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dust"));
    cmd.env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("LOCALAPPDATA", home.join("AppData").join("Local"))
        .env("DUST_HISTORY_FILE", home.join("history.jsonl"));
    cmd
}

#[test]
fn cli_projects_dry_run_prints_table_and_preserves_artifacts() {
    let tmp = create_home_tempdir();
    let proj = tmp.path().join("demo");
    std::fs::create_dir_all(proj.join("target/debug")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/debug/blob.rlib"), vec![0u8; 4096]).unwrap();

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
    assert!(stdout.contains("Logical bytes:"), "stdout:\n{stdout}");
    assert!(proj.join("target/debug/blob.rlib").exists());
}

#[test]
fn cli_projects_yes_deletes_artifacts_and_reports_freed() {
    let tmp = create_home_tempdir();
    let proj = tmp.path().join("demo");
    std::fs::create_dir_all(proj.join("target/debug")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/debug/blob.rlib"), vec![0u8; 4096]).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .env("DUST_HISTORY_FILE", tmp.path().join("history.jsonl"))
        .args([
            "--projects",
            tmp.path().to_str().unwrap(),
            "--permanent",
            "--yes",
        ])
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
    assert!(stdout.contains("Deleted"), "stdout:\n{stdout}");
    assert!(stdout.contains("Logical bytes:"), "stdout:\n{stdout}");
    assert!(!proj.join("target").exists());
}

#[test]
fn cli_projects_declined_confirmation_preserves_artifacts() {
    let tmp = create_home_tempdir();
    let proj = tmp.path().join("demo");
    std::fs::create_dir_all(proj.join("target/debug")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/debug/blob.rlib"), vec![0u8; 4096]).unwrap();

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

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Noninteractive"));
    assert!(proj.join("target/debug/blob.rlib").exists());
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
            stdout.contains("Logical bytes:"),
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

#[test]
fn cli_config_respects_exclude_and_custom_caches() {
    let home = create_home_tempdir();
    let ws = home.path().join("ws");

    let keep_proj = ws.join("keep-proj");
    std::fs::create_dir_all(keep_proj.join("target/debug")).unwrap();
    std::fs::write(keep_proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(keep_proj.join("target/debug/blob.rlib"), vec![0u8; 2048]).unwrap();

    let clean_proj = ws.join("clean-proj");
    std::fs::create_dir_all(clean_proj.join("target/debug")).unwrap();
    std::fs::write(clean_proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(clean_proj.join("target/debug/blob.rlib"), vec![0u8; 4096]).unwrap();

    let custom_dir = home.path().join("my-tool-cache");
    std::fs::create_dir_all(&custom_dir).unwrap();
    std::fs::write(custom_dir.join("cached.bin"), vec![1u8; 1024]).unwrap();

    let config_path = home.path().join("dust-config.toml");
    #[cfg(unix)]
    let config_contents = r#"
exclude = ["~/ws/keep-proj"]

[[custom_caches]]
name = "My Tool Cache"
path = "~/my-tool-cache"
"#
    .to_string();
    #[cfg(windows)]
    let config_contents = format!(
        "exclude = ['{}']\n\n[[custom_caches]]\nname = \"My Tool Cache\"\npath = '{}'\n",
        keep_proj.display(),
        custom_dir.display(),
    );
    std::fs::write(&config_path, config_contents).unwrap();

    // --config with --projects only: respects exclude and does NOT implicitly include custom_caches
    let projects_only = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "--projects",
            ws.to_str().unwrap(),
            "--dry-run",
        ])
        .output()
        .unwrap();

    assert!(
        projects_only.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&projects_only.stderr)
    );
    let projects_stdout = String::from_utf8_lossy(&projects_only.stdout);
    assert!(
        projects_stdout.contains("clean-proj"),
        "stdout:\n{projects_stdout}"
    );
    assert!(
        !projects_stdout.contains("keep-proj"),
        "stdout:\n{projects_stdout}"
    );
    assert!(
        !projects_stdout.contains("My Tool Cache"),
        "custom_caches should not run without --all; stdout:\n{projects_stdout}"
    );

    // --config with --all and --projects: includes custom_caches and still respects exclude
    let with_all = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("PATH", "")
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "--all",
            "--projects",
            ws.to_str().unwrap(),
            "--dry-run",
        ])
        .output()
        .unwrap();

    assert!(
        with_all.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&with_all.stderr)
    );
    let stdout = String::from_utf8_lossy(&with_all.stdout);
    assert!(stdout.contains("My Tool Cache"), "stdout:\n{stdout}");
    assert!(stdout.contains("Custom"), "stdout:\n{stdout}");
    assert!(stdout.contains("clean-proj"), "stdout:\n{stdout}");
    assert!(!stdout.contains("keep-proj"), "stdout:\n{stdout}");
    assert!(stdout.contains("Dry-Run"), "stdout:\n{stdout}");
    assert!(keep_proj.join("target/debug/blob.rlib").exists());
    assert!(clean_proj.join("target/debug/blob.rlib").exists());
    assert!(custom_dir.join("cached.bin").exists());
}

#[test]
fn cli_malformed_config_fails_fast() {
    let home = create_home_tempdir();
    let bad_config = home.path().join("bad.toml");
    std::fs::write(&bad_config, "not valid = [toml").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .args([
            "--config",
            bad_config.to_str().unwrap(),
            "--projects",
            home.path().to_str().unwrap(),
            "--dry-run",
        ])
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to parse config file"),
        "stderr:\n{stderr}"
    );
}

#[test]
fn cli_init_config_creates_template_and_refuses_overwrite() {
    let home = create_home_tempdir();
    let target = home.path().join("nested").join("dir").join("config.toml");

    let first = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .args(["--init-config", "--config", target.to_str().unwrap()])
        .output()
        .unwrap();

    assert!(
        first.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(target.exists());
    let written = std::fs::read_to_string(&target).unwrap();
    assert_eq!(written, dust::default_config_template());

    let second = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .args(["--init-config", "--config", target.to_str().unwrap()])
        .output()
        .unwrap();

    assert!(!second.status.success());
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("already exists"), "stderr:\n{stderr}");
}

#[test]
fn cli_missing_explicit_config_fails_fast() {
    let home = create_home_tempdir();
    let missing = home.path().join("does-not-exist.toml");

    let output = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .args([
            "--config",
            missing.to_str().unwrap(),
            "--projects",
            home.path().to_str().unwrap(),
            "--dry-run",
        ])
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("config file not found"),
        "stderr:\n{stderr}"
    );
}

#[test]
fn cli_unsafe_custom_cache_reports_error_in_dry_run() {
    let home = create_home_tempdir();
    let config_path = home.path().join("unsafe-custom.toml");

    #[cfg(unix)]
    let unsafe_root = "/";
    #[cfg(windows)]
    let unsafe_root = r"C:\";

    let config_contents = format!(
        "[[custom_caches]]\nname = \"Root Cache\"\npath = '{unsafe_root}'\n\n[[custom_caches]]\nname = \"Relative Cache\"\npath = \"rel/cache\"\n"
    );
    std::fs::write(&config_path, config_contents).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("PATH", "")
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "--all",
            "--dry-run",
        ])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Root Cache"), "stdout:\n{stdout}");
    assert!(stdout.contains("Relative Cache"), "stdout:\n{stdout}");
    assert!(stdout.contains("Custom"), "stdout:\n{stdout}");
    assert!(stdout.contains("Error ("), "stdout:\n{stdout}");
    assert!(stdout.contains("must be absolute"), "stdout:\n{stdout}");
}

#[test]
fn cli_projects_dry_run_json_outputs_valid_json() {
    let tmp = create_home_tempdir();
    let proj = tmp.path().join("demo");
    std::fs::create_dir_all(proj.join("target/debug")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/debug/blob.rlib"), vec![0u8; 4096]).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .args([
            "--projects",
            tmp.path().to_str().unwrap(),
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("\x1b["),
        "unexpected ANSI codes in stdout:\n{stdout}"
    );

    let report: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|e| panic!("invalid JSON ({e}):\n{stdout}"));
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["mode"], "dry-run");
    assert_eq!(report["logical_bytes"], 4096);
    assert!(report["elapsed_secs"].as_f64().is_some());
    let results = report["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["category"], "Project");
    assert_eq!(results[0]["bytes"], 4096);
    assert_eq!(results[0]["status"], "DryRun");
    assert!(proj.join("target/debug/blob.rlib").exists());
}

#[test]
fn cli_json_with_skipped_cleaners_emits_no_skip_stdout_noise() {
    let tmp = create_home_tempdir();
    let output = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .env("PATH", "")
        .env("XDG_CACHE_HOME", tmp.path().join(".cache"))
        .env("XDG_DATA_HOME", tmp.path().join(".local/share"))
        .env("LOCALAPPDATA", tmp.path().join("AppData/Local"))
        .args(["--python", "--dry-run", "--json"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("[SKIP]"), "stdout:\n{stdout}");
    assert!(!stdout.contains("\x1b["), "stdout:\n{stdout}");

    let report: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|e| panic!("invalid JSON ({e}):\n{stdout}"));
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["logical_bytes"], 0);
    let results = report["results"].as_array().unwrap();
    assert!(!results.is_empty());
    assert!(results.iter().any(|r| r["status"]["Skipped"].is_string()));
}

#[test]
fn cli_json_destructive_without_yes_fails_cleanly_without_prompt() {
    let tmp = create_home_tempdir();
    let proj = tmp.path().join("demo");
    std::fs::create_dir_all(proj.join("target/debug")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/debug/blob.rlib"), vec![0u8; 4096]).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .args(["--projects", tmp.path().to_str().unwrap(), "--json"])
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(
        output.stdout.is_empty(),
        "stdout should be empty, got:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--json requires --dry-run or --yes when deleting items"),
        "stderr:\n{stderr}"
    );
    assert!(proj.join("target/debug/blob.rlib").exists());
}

#[test]
fn cli_json_with_yes_deletes_and_reports_freed_json() {
    let tmp = create_home_tempdir();
    let proj = tmp.path().join("demo");
    std::fs::create_dir_all(proj.join("target/debug")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/debug/blob.rlib"), vec![0u8; 4096]).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .env("DUST_HISTORY_FILE", tmp.path().join("history.jsonl"))
        .args([
            "--projects",
            tmp.path().to_str().unwrap(),
            "--permanent",
            "--yes",
            "--json",
        ])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["dry_run"], false);
    assert_eq!(report["mode"], "permanent");
    assert_eq!(report["logical_bytes"], 4096);
    assert_eq!(report["results"][0]["status"], "Deleted");
    assert!(!proj.join("target").exists());
}

#[test]
fn cli_json_without_targets_fails_cleanly_without_launching_tui() {
    let tmp = create_home_tempdir();
    for args in [&["--dry-run", "--json"][..], &["--json"][..]] {
        let output = Command::new(env!("CARGO_BIN_EXE_dust"))
            .env("HOME", tmp.path())
            .env("USERPROFILE", tmp.path())
            .args(args)
            .output()
            .unwrap();

        assert!(!output.status.success(), "args: {args:?}");
        assert!(
            output.stdout.is_empty(),
            "args: {args:?} stdout:\n{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(
                "--json requires at least one cleaner flag (e.g. --all) or --projects <PATH>"
            ),
            "args: {args:?} stderr:\n{stderr}"
        );
    }
}

#[test]
fn cli_history_ignores_dry_run_and_records_real_cleanups() {
    let tmp = create_home_tempdir();
    let proj = tmp.path().join("demo");
    std::fs::create_dir_all(proj.join("target/debug")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/debug/blob.rlib"), vec![0u8; 4096]).unwrap();

    let history_file = tmp.path().join("history.jsonl");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dust"))
            .env("HOME", tmp.path())
            .env("USERPROFILE", tmp.path())
            .env("XDG_DATA_HOME", tmp.path().join(".local/share"))
            .env("LOCALAPPDATA", tmp.path().join("AppData/Local"))
            .env("DUST_HISTORY_FILE", &history_file)
            .args(args)
            .output()
            .unwrap()
    };

    // Fresh home has empty history.
    let initial = run(&["--history"]);
    assert!(
        initial.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&initial.stderr)
    );
    let initial_stdout = String::from_utf8_lossy(&initial.stdout);
    assert!(
        initial_stdout.contains("No cleanup runs recorded yet."),
        "stdout:\n{initial_stdout}"
    );

    // Dry-run must NOT record history.
    let dry = run(&["--projects", tmp.path().to_str().unwrap(), "--dry-run"]);
    assert!(dry.status.success());

    let after_dry = run(&["--history", "--json"]);
    assert!(after_dry.status.success());
    let dry_json: serde_json::Value = serde_json::from_slice(&after_dry.stdout).unwrap();
    assert_eq!(dry_json["run_count"], 0);
    assert_eq!(dry_json["total_bytes"], 0);

    // Real cleanup records history.
    let real = run(&[
        "--projects",
        tmp.path().to_str().unwrap(),
        "--permanent",
        "--yes",
    ]);
    assert!(
        real.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&real.stderr)
    );

    let after_real_text = run(&["--history"]);
    assert!(after_real_text.status.success());
    let text_stdout = String::from_utf8_lossy(&after_real_text.stdout);
    assert!(
        text_stdout.contains("Logical bytes: 4 KiB"),
        "stdout:\n{text_stdout}"
    );
    assert!(
        text_stdout.contains("Cleanup runs:    1"),
        "stdout:\n{text_stdout}"
    );
    assert!(text_stdout.contains("permanent"), "stdout:\n{text_stdout}");

    let after_real_json = run(&["--history", "--json"]);
    assert!(after_real_json.status.success());
    let real_json: serde_json::Value = serde_json::from_slice(&after_real_json.stdout).unwrap();
    assert_eq!(real_json["run_count"], 1);
    assert_eq!(real_json["total_bytes"], 4096);
    assert_eq!(real_json["last_30_days_bytes"], 4096);
    let entries = real_json["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["mode"], "permanent");
    assert_eq!(entries[0]["reclaimed_bytes"], 4096);
    assert_eq!(entries[0]["items_cleaned"], 1);
}

#[test]
fn cli_print_schedule_outputs_current_os_dry_run_template() {
    let tmp = create_home_tempdir();
    for cadence in ["daily", "weekly"] {
        let output = Command::new(env!("CARGO_BIN_EXE_dust"))
            .env("HOME", tmp.path())
            .env("USERPROFILE", tmp.path())
            .args(["--print-schedule", cadence])
            .output()
            .unwrap();

        assert!(
            output.status.success(),
            "cadence {cadence} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("--all"), "stdout:\n{stdout}");
        assert!(!stdout.contains(" wsl "), "stdout:\n{stdout}");
        assert!(stdout.contains("--dry-run"), "stdout:\n{stdout}");
        #[cfg(target_os = "macos")]
        {
            assert!(
                stdout.contains("<plist version=\"1.0\">"),
                "stdout:\n{stdout}"
            );
            if cadence == "weekly" {
                assert!(stdout.contains("<key>Weekday</key>"), "stdout:\n{stdout}");
            }
        }
        #[cfg(target_os = "linux")]
        assert!(
            stdout.contains(&format!("OnCalendar={cadence}")),
            "stdout:\n{stdout}"
        );
        #[cfg(target_os = "windows")]
        assert!(
            stdout.contains("Register-ScheduledTask"),
            "stdout:\n{stdout}"
        );
    }
}
#[cfg(target_os = "macos")]
#[test]
fn desktop_review() {
    use std::io::{BufRead, BufReader};
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join(".cargo/registry/cache/index");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("example.crate"), "123456").unwrap();
    for stale in [true, false] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_dust"))
            .env_clear()
            .env("HOME", tmp.path())
            .env("PATH", "")
            .args(["--desktop", "--permanent", "--yes"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut read = || {
            let mut s = String::new();
            reader.read_line(&mut s).unwrap();
            serde_json::from_str::<serde_json::Value>(&s).unwrap()
        };
        let first = read();
        assert_eq!(first["version"], 1);
        let rows = first["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        let id = &rows[0]["id"];
        let input = child.stdin.as_mut().unwrap();
        let req = serde_json::json!({"preview":[id]});
        writeln!(input, "{req}").unwrap();
        let old = read();
        assert_eq!(old["bytes"], 6);
        assert_eq!(old["mode"], "permanent");
        writeln!(input, "{req}").unwrap();
        let new = read();
        assert_ne!(new["token"], old["token"]);
        let token = if stale { &old["token"] } else { &new["token"] };
        writeln!(input, "{}", serde_json::json!({"confirm":token})).unwrap();
        drop(child.stdin.take());
        if !stale {
            let reply = read();
            assert_eq!(reply["rows"][0]["impact"], "Deleted");
        }
        assert_eq!(child.wait().unwrap().success(), !stale);
        assert_eq!(cache.exists(), stale);
        assert!(cache.parent().unwrap().exists());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn desktop_go_fallback_is_read_only() {
    use std::io::{BufRead, BufReader};
    let home = tempfile::tempdir().unwrap();
    let bucket = home.path().join("Library/Caches/go-build/aa");
    let modules = home.path().join("go/pkg/mod");
    std::fs::create_dir_all(&bucket).unwrap();
    std::fs::create_dir_all(&modules).unwrap();
    std::fs::write(bucket.join(format!("{}-a", "a".repeat(64))), "abc").unwrap();
    std::fs::write(modules.join("blob"), "abcde").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env_clear()
        .env("HOME", home.path())
        .env("PATH", "")
        .args(["--desktop", "--permanent", "--yes"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    drop(child.stdin.take());
    child.wait().unwrap();
    let first: serde_json::Value = serde_json::from_str(&line).unwrap();
    let go: Vec<_> = first["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["name"].as_str().unwrap().starts_with("Go Cache / "))
        .collect();
    assert_eq!(go.len(), 2);
    assert_eq!(
        go.iter().map(|r| r["bytes"].as_u64().unwrap()).sum::<u64>(),
        8
    );
    assert!(go.iter().all(|r| r["eligible"] == false));
}

#[test]
fn projects_subcommands_scan_list_pin_and_clean_respect_policy() {
    let tmp = create_home_tempdir();
    let cfg = tmp.path().join("config.toml");
    let root1 = tmp.path().join("ws1");
    let nested = root1.join("nested");
    let root2 = tmp.path().join("ws2");

    let proj_a = root1.join("alpha");
    std::fs::create_dir_all(proj_a.join("target/debug")).unwrap();
    std::fs::write(proj_a.join("Cargo.toml"), "[package]\nname = \"alpha\"\n").unwrap();
    std::fs::write(proj_a.join("target/debug/a.rlib"), vec![0u8; 4096]).unwrap();

    let proj_b = nested.join("beta");
    std::fs::create_dir_all(proj_b.join("target/debug")).unwrap();
    std::fs::write(proj_b.join("Cargo.toml"), "[package]\nname = \"beta\"\n").unwrap();
    std::fs::write(proj_b.join("target/debug/b.rlib"), vec![0u8; 8192]).unwrap();

    let proj_c = root2.join("gamma");
    std::fs::create_dir_all(proj_c.join("node_modules/pkg")).unwrap();
    std::fs::write(proj_c.join("package.json"), "{}").unwrap();
    std::fs::write(proj_c.join("node_modules/pkg/index.js"), vec![0u8; 2048]).unwrap();

    // Windows known-folder lookup needs an existing Local AppData directory
    // and a normal drive path for the simulated user profile.
    #[cfg(windows)]
    let home = {
        std::fs::create_dir_all(tmp.path().join("AppData").join("Local")).unwrap();
        tmp.path().to_owned()
    };
    #[cfg(not(windows))]
    let home = tmp.path().canonicalize().unwrap();
    let run = |args: &[&str]| isolated_home_command(&home).args(args).output().unwrap();

    // 1. Scan multiple roots including a nested root -> deduplicates nested root.
    let scan_out = run(&[
        "projects",
        "scan",
        root1.to_str().unwrap(),
        nested.to_str().unwrap(),
        root2.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        scan_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&scan_out.stderr)
    );
    let scan_json: serde_json::Value = serde_json::from_slice(&scan_out.stdout).unwrap();
    assert_eq!(scan_json["roots"].as_array().unwrap().len(), 2);
    assert_eq!(scan_json["projects"].as_array().unwrap().len(), 3);

    // 2. Pin proj_b -> persists pin to config.
    let pin_out = run(&[
        "projects",
        "pin",
        proj_b.to_str().unwrap(),
        "--config",
        cfg.to_str().unwrap(),
    ]);
    assert!(
        pin_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&pin_out.stderr)
    );
    assert!(cfg.exists());

    // 3. List with --search, --stack, --sort, --json -> shows pinned: true for proj_b.
    let list_out = run(&[
        "projects",
        "list",
        root1.to_str().unwrap(),
        root2.to_str().unwrap(),
        "--search",
        "beta",
        "--stack",
        "rust",
        "--sort",
        "size",
        "--config",
        cfg.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        list_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let list_json: serde_json::Value = serde_json::from_slice(&list_out.stdout).unwrap();
    let listed = list_json["projects"].as_array().unwrap();
    // "beta" matches 'e', "alpha" does not; "gamma" is node, filtered out by --stack rust.
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["name"], "beta");
    assert_eq!(listed[0]["pinned"], true);

    // 4. Dry-run clean -> preview only, nothing deleted.
    let dry_out = run(&[
        "projects",
        "clean",
        root1.to_str().unwrap(),
        "--config",
        cfg.to_str().unwrap(),
        "-n",
    ]);
    assert!(
        dry_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry_out.stderr)
    );
    let dry_stdout = String::from_utf8_lossy(&dry_out.stdout);
    assert!(dry_stdout.contains("Dry-Run"), "stdout:\n{dry_stdout}");
    assert!(proj_a.join("target/debug/a.rlib").exists());
    assert!(proj_b.join("target/debug/b.rlib").exists());

    // 4b. Noninteractive clean without --yes fails cleanly without deleting.
    let no_yes_out = run(&[
        "projects",
        "clean",
        root1.to_str().unwrap(),
        "--config",
        cfg.to_str().unwrap(),
        "--trash",
    ]);
    assert!(!no_yes_out.status.success());
    assert!(String::from_utf8_lossy(&no_yes_out.stderr).contains("Noninteractive"));
    assert!(proj_a.join("target/debug/a.rlib").exists());

    // 5. Only Freedesktop Trash is redirected by the isolated XDG_DATA_HOME.
    // FileManager and the Windows shell use the signed-in account even with a
    // temporary HOME. On those hosts clean only the disposable fixture directly.
    #[cfg(target_os = "linux")]
    let mode = "--trash";
    #[cfg(not(target_os = "linux"))]
    let mode = "--permanent";
    let clean_out = run(&[
        "projects",
        "clean",
        root1.to_str().unwrap(),
        "--config",
        cfg.to_str().unwrap(),
        mode,
        "--yes",
    ]);
    assert!(
        clean_out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&clean_out.stdout),
        String::from_utf8_lossy(&clean_out.stderr)
    );
    assert!(!proj_a.join("target").exists());
    assert!(proj_b.join("target/debug/b.rlib").exists());
    #[cfg(target_os = "linux")]
    {
        let files = home.join(".local/share/Trash/files");
        let moved = std::fs::read_dir(files)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(moved.len(), 1);
        assert_eq!(
            std::fs::read(moved[0].path().join("debug/a.rlib")).unwrap(),
            vec![0; 4096]
        );
    }

    // 6. Unpin proj_b, then test relative pin/unpin across working directories.
    let unpin_out = run(&[
        "projects",
        "unpin",
        proj_b.to_str().unwrap(),
        "--config",
        cfg.to_str().unwrap(),
    ]);
    assert!(
        unpin_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&unpin_out.stderr)
    );

    let rel_pin_out = isolated_home_command(&home)
        .current_dir(&proj_b)
        .args(["projects", "pin", ".", "--config", cfg.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        rel_pin_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&rel_pin_out.stderr)
    );
    assert!(String::from_utf8_lossy(&rel_pin_out.stdout).contains("Pinned"));

    let check_rel_pin = isolated_home_command(&home)
        .current_dir(&root2)
        .args([
            "projects",
            "list",
            root1.to_str().unwrap(),
            "--search",
            "beta",
            "--config",
            cfg.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(check_rel_pin.status.success());
    let check_rel_json: serde_json::Value = serde_json::from_slice(&check_rel_pin.stdout).unwrap();
    assert_eq!(check_rel_json["projects"][0]["pinned"], true);

    let rel_unpin_out = isolated_home_command(&home)
        .current_dir(&proj_b)
        .args(["projects", "unpin", ".", "--config", cfg.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        rel_unpin_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&rel_unpin_out.stderr)
    );
    assert!(String::from_utf8_lossy(&rel_unpin_out.stdout).contains("Unpinned"));

    // Verify proj_b is no longer pinned when scanned from an unrelated cwd.
    let post_unpin_list = isolated_home_command(&home)
        .current_dir(&root2)
        .args([
            "projects",
            "list",
            root1.to_str().unwrap(),
            "--search",
            "beta",
            "--config",
            cfg.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(post_unpin_list.status.success());
    let post_unpin_json: serde_json::Value =
        serde_json::from_slice(&post_unpin_list.stdout).unwrap();
    assert_eq!(post_unpin_json["projects"][0]["pinned"], false);

    // 7. Legacy `dust --projects <root> --older-than 30 -n` still works identically.
    let legacy_out = run(&[
        "--projects",
        root2.to_str().unwrap(),
        "--older-than",
        "30",
        "-n",
    ]);
    assert!(
        legacy_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&legacy_out.stderr)
    );
    assert!(proj_c.join("node_modules/pkg/index.js").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn desktop_projects_session_scans_pins_and_rechecks_the_reviewed_target() {
    use std::io::{BufRead, BufReader};

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let workspace = tmp.path().join("workspace");
    let proj_a = workspace.join("alpha");
    let proj_b = workspace.join("beta");
    std::fs::create_dir_all(proj_a.join("target/debug")).unwrap();
    std::fs::write(proj_a.join("Cargo.toml"), "[package]\nname = \"alpha\"\n").unwrap();
    std::fs::write(proj_a.join("target/debug/a.rlib"), "abcdef").unwrap();
    std::fs::create_dir_all(proj_b.join("target/debug")).unwrap();
    std::fs::write(proj_b.join("Cargo.toml"), "[package]\nname = \"beta\"\n").unwrap();
    std::fs::write(proj_b.join("target/debug/b.rlib"), "123456").unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let home = std::fs::canonicalize(&home).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env_clear()
        .env("HOME", &home)
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("DUST_HISTORY_FILE", home.join("history.jsonl"))
        .env("PATH", "")
        .args(["--desktop-projects"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut read = || {
        let mut s = String::new();
        reader.read_line(&mut s).unwrap();
        serde_json::from_str::<serde_json::Value>(&s)
            .unwrap_or_else(|e| panic!("invalid json `{s}`: {e}"))
    };
    let input = child.stdin.as_mut().unwrap();

    // 1. Scan workspace
    writeln!(
        input,
        "{}",
        serde_json::json!({
            "scan": {
                "roots": [workspace],
                "aggressive": false,
                "older_than_days": null
            }
        })
    )
    .unwrap();
    let scan_resp = read();
    assert_eq!(scan_resp["version"], 2);
    assert_eq!(scan_resp["cancelled"], false);
    let projects = scan_resp["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);

    // 2. Pin beta and rescan -> pinned: true
    writeln!(
        input,
        "{}",
        serde_json::json!({
            "pin": proj_b,
            "pinned": true
        })
    )
    .unwrap();
    let pin_resp = read();
    assert_eq!(pin_resp["ok"], true);

    writeln!(
        input,
        "{}",
        serde_json::json!({
            "scan": {
                "roots": [workspace],
                "aggressive": false,
                "older_than_days": null
            }
        })
    )
    .unwrap();
    let rescan_resp = read();
    let rescanned = rescan_resp["projects"].as_array().unwrap();
    let beta = rescanned
        .iter()
        .find(|p| p["name"] == "beta")
        .expect("beta in rescan");
    assert_eq!(beta["pinned"], true);
    let alpha = rescanned
        .iter()
        .find(|p| p["name"] == "alpha")
        .expect("alpha in rescan");
    assert_eq!(alpha["pinned"], false);

    // 3. Exercise the real confirmation token without letting FileManager move
    // anything. Relocate the reviewed fixture before submitting the token.
    let alpha_artifact_id = alpha["artifacts"][0]["id"].as_str().unwrap().to_string();
    writeln!(
        input,
        "{}",
        serde_json::json!({
            "preview": {
                "ids": [alpha_artifact_id],
                "mode": "trash"
            }
        })
    )
    .unwrap();
    let preview_resp = read();
    assert_eq!(preview_resp["mode"], "trash");
    assert_eq!(preview_resp["count"], 1);
    assert_eq!(preview_resp["bytes"], 6);
    let token = preview_resp["token"].as_str().unwrap().to_string();
    assert!(!token.is_empty());

    let saved = tmp.path().join("saved-target");
    std::fs::rename(proj_a.join("target"), &saved).unwrap();
    writeln!(input, "{}", serde_json::json!({"confirm": token})).unwrap();
    let confirm_resp = read();
    let results = confirm_resp["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert!(
        results[0]["status"].get("Skipped").is_some(),
        "expected a missing target to be skipped, got {:?}",
        results[0]["status"]
    );
    assert!(!proj_a.join("target").exists());
    assert_eq!(
        std::fs::read(saved.join("debug/a.rlib")).unwrap(),
        b"abcdef"
    );
    assert!(proj_b.join("target/debug/b.rlib").exists());
    assert!(!home.join("Library/Application Support/dust/moves").exists());

    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());

    // 4. Assert legacy `dust --desktop --permanent --yes` still returns version: 1 global rows only.
    let cache = home.join(".cargo/registry/cache/index");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("example.crate"), "123456").unwrap();

    let mut legacy = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env_clear()
        .env("HOME", &home)
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("DUST_HISTORY_FILE", home.join("history.jsonl"))
        .env("PATH", "")
        .args(["--desktop", "--permanent", "--yes"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut legacy_reader = BufReader::new(legacy.stdout.take().unwrap());
    let mut line = String::new();
    legacy_reader.read_line(&mut line).unwrap();
    let legacy_resp: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(legacy_resp["version"], 1);
    let legacy_rows = legacy_resp["rows"].as_array().unwrap();
    assert_eq!(legacy_rows.len(), 1);
    assert_eq!(legacy_rows[0]["name"], "Rust Cargo Cache / index");
    drop(legacy.stdin.take());
    assert!(legacy.wait().unwrap().success());

    // 5. Reject previewing a pinned/ineligible artifact without issuing a 0-item token.
    let mut reject_child = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env_clear()
        .env("HOME", &home)
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("DUST_HISTORY_FILE", home.join("history.jsonl"))
        .env("PATH", "")
        .args(["--desktop-projects"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reject_reader = BufReader::new(reject_child.stdout.take().unwrap());
    let reject_in = reject_child.stdin.as_mut().unwrap();
    writeln!(
        reject_in,
        "{}",
        serde_json::json!({
            "scan": {
                "roots": [workspace],
                "aggressive": false,
                "older_than_days": null
            }
        })
    )
    .unwrap();
    let mut scan_line = String::new();
    reject_reader.read_line(&mut scan_line).unwrap();
    let scan_val: serde_json::Value = serde_json::from_str(&scan_line).unwrap();
    let beta_art_id = scan_val["projects"][0]["artifacts"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    writeln!(
        reject_in,
        "{}",
        serde_json::json!({
            "preview": {
                "ids": [beta_art_id],
                "mode": "trash"
            }
        })
    )
    .unwrap();
    drop(reject_child.stdin.take());
    let mut preview_line = String::new();
    reject_reader.read_line(&mut preview_line).unwrap();
    assert!(
        preview_line.is_empty(),
        "blocked artifact preview must not issue a token, got: {preview_line}"
    );
    let reject_status = reject_child.wait().unwrap();
    assert!(!reject_status.success());
}

#[cfg(unix)]
#[test]
fn trash_selection_requires_receipts_and_interactive_consent() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let config = home.join("config.toml");
    let cli = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_dust"))
            .current_dir(&home)
            .env("HOME", &home)
            .env("XDG_DATA_HOME", home.join("data"))
            .env("DUST_CONFIG_PATH", &config)
            .args(args)
            .output()
            .unwrap()
    };
    let out = cli(&["trash", "list", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let body = serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap();
    assert_eq!(body["items"], serde_json::json!([]));
    assert!(!home.join("data").exists() && !home.join("Library").exists());
    for args in [
        &["trash", "delete"][..],
        &["trash", "delete", "../other", "--dry-run"],
        &["trash", "delete", "all", "--yes"],
        &["trash", "delete", "123-456", "--force"],
        &["trash", "delete", "123-456", "--json"],
        &["trash", "delete", "123-456"],
    ] {
        assert!(!cli(args).status.success(), "{args:?}");
    }
    #[cfg(target_os = "linux")]
    {
        let project = home.join("demo");
        std::fs::create_dir_all(project.join("target/debug")).unwrap();
        std::fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(project.join("target/debug/a.rlib"), "output").unwrap();
        let out = cli(&["--projects", project.to_str().unwrap(), "--trash", "--yes"]);
        assert!(out.status.success(), "{out:?}");
        let out = cli(&["trash", "list", "--json"]);
        let body = serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap();
        let id = body["items"][0]["id"].as_str().unwrap();
        let dry = cli(&["trash", "delete", id, "--dry-run"]);
        assert!(dry.status.success(), "{dry:?}");
        assert!(String::from_utf8_lossy(&dry.stdout).contains("Dry run."));
        assert!(!cli(&["trash", "delete", id]).status.success());
        assert!(home
            .join("data/Trash/files")
            .join(id)
            .join("debug/a.rlib")
            .is_file());
    }
}
