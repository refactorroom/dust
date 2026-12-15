use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn cli_projects_dry_run_prints_table_and_preserves_artifacts() {
    let tmp = tempfile::tempdir().unwrap();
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
    let tmp = tempfile::tempdir().unwrap();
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
    let tmp = tempfile::tempdir().unwrap();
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
