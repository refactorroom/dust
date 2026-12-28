#[test]
fn forged_receipt() {
    assert!(dust::restore_destination("../arbitrary").is_err());
}
#[cfg(target_os = "linux")]
#[test]
fn headless() {
    use std::{fs, process::Command};
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let data = root.join("data");
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_dust"))
            .env_clear()
            .env("HOME", root)
            .env("XDG_DATA_HOME", &data)
            .arg("--projects")
            .arg(root)
            .args(["--trash", "--yes"])
            .output()
            .unwrap()
    };
    fs::create_dir_all(root.join("target/debug")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]").unwrap();
    let file = root.join("target/debug/a.rlib");
    fs::write(&file, b"ok").unwrap();
    fs::create_dir(&data).unwrap();
    fs::write(data.join("Trash"), "no backend").unwrap();
    run();
    assert!(file.exists());
    fs::remove_file(data.join("Trash")).unwrap();
    let out = run();
    assert!(!file.exists(), "{out:?}");
    assert_eq!(fs::read_dir(data.join("Trash/info")).unwrap().count(), 1);
    let id = fs::read_dir(data.join("Trash/files"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name();
    let verify = Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_DATA_HOME", &data)
        .env("DUST_TEST_RESTORE_RECEIPT", id)
        .args(["--exact", "restore_collision"])
        .output()
        .unwrap();
    assert!(verify.status.success(), "{verify:?}");
    assert_eq!(fs::read(file).unwrap(), b"ok");
}
#[cfg(target_os = "linux")]
#[test]
fn different_filesystem() {
    use std::{fs, os::unix::fs::MetadataExt, process::Command};
    let t = tempfile::tempdir().unwrap();
    let Ok(other) = tempfile::tempdir_in("/dev/shm") else {
        return;
    };
    if other.path().metadata().unwrap().dev() == t.path().metadata().unwrap().dev() {
        return;
    }
    let dir = t.path().join("target/debug");
    fs::create_dir_all(&dir).unwrap();
    fs::write(t.path().join("Cargo.toml"), "[package]").unwrap();
    fs::write(dir.join("a.rlib"), "keep").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env_clear()
        .env("HOME", t.path())
        .env("XDG_DATA_HOME", other.path())
        .arg("--projects")
        .arg(t.path())
        .args(["--trash", "--yes"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(dir.join("a.rlib").exists())
}

#[cfg(target_os = "linux")]
#[test]
fn restore_collision() {
    use std::fs;
    let Ok(id) = std::env::var("DUST_TEST_RESTORE_RECEIPT") else {
        return;
    };
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(dirs::home_dir().unwrap().canonicalize().unwrap(), cwd);
    assert_eq!(
        dirs::data_local_dir().unwrap().canonicalize().unwrap(),
        cwd.join("data")
    );
    let to = dust::restore_destination(&id).unwrap();
    let record = std::path::PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap())
        .join("dust/moves")
        .join(&id);
    let original = fs::read_to_string(&record).unwrap();
    let mut lines: Vec<_> = original
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .collect();
    lines[1]["source"] = serde_json::json!(to.with_file_name("other"));
    fs::write(&record, format!("{}\n{}\n", lines[0], lines[1])).unwrap();
    assert!(dust::restore_destination(&id).is_err());
    fs::write(&record, original).unwrap();
    fs::write(&to, "replacement").unwrap();
    assert!(dust::restore(&id, &to).is_err());
    assert_eq!(fs::read(&to).unwrap(), b"replacement");
    fs::remove_file(&to).unwrap();
    dust::restore(&id, &to).unwrap()
}
