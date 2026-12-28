use dust::{
    explore_projects, load_config_from, pin_path, plan_from_project_artifacts, save_config_to,
    Activity, CleanStatus, DeleteMode, DustConfig, ProjectScanOptions, ProjectStack,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

fn write_bytes(path: &Path, size: usize) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, vec![b'x'; size]).unwrap();
}

fn run_git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Dust Test")
        .env("GIT_AUTHOR_EMAIL", "dust@example.com")
        .env("GIT_COMMITTER_NAME", "Dust Test")
        .env("GIT_COMMITTER_EMAIL", "dust@example.com")
        .status()
        .expect("git command should execute");
    assert!(status.success(), "git {args:?} failed with {status}");
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[test]
fn acceptance_project_explorer_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let workspace = tmp.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();

    // 1. JS monorepo with two packages + hoisted node_modules + git-tracked dist/
    let js_repo = workspace.join("js-monorepo");
    fs::create_dir_all(js_repo.join("packages/web")).unwrap();
    fs::create_dir_all(js_repo.join("packages/api")).unwrap();
    fs::write(
        js_repo.join("package.json"),
        r#"{"name":"js-monorepo","private":true,"workspaces":["packages/*"]}"#,
    )
    .unwrap();
    fs::write(
        js_repo.join("packages/web/package.json"),
        r#"{"name":"@mono/web"}"#,
    )
    .unwrap();
    fs::write(
        js_repo.join("packages/api/package.json"),
        r#"{"name":"@mono/api"}"#,
    )
    .unwrap();
    write_bytes(&js_repo.join("node_modules/pkg/index.js"), 1_000);
    write_bytes(
        &js_repo.join("packages/web/node_modules/web-dep/index.js"),
        500,
    );
    write_bytes(&js_repo.join("dist/bundle.js"), 250);

    run_git(&js_repo, &["init"]);
    run_git(&js_repo, &["add", "dist/bundle.js"]);

    // 2. Rust workspace with crates/core, crates/cli, and shared target/
    let rust_ws = workspace.join("rust-ws");
    fs::create_dir_all(rust_ws.join("crates/core")).unwrap();
    fs::create_dir_all(rust_ws.join("crates/cli")).unwrap();
    fs::write(
        rust_ws.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/core\", \"crates/cli\"]\n",
    )
    .unwrap();
    fs::write(
        rust_ws.join("crates/core/Cargo.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        rust_ws.join("crates/cli/Cargo.toml"),
        "[package]\nname = \"cli\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    write_bytes(&rust_ws.join("target/debug/cli"), 2_000);

    // 4. Pinned project with nested sub-package under it
    let pinned_root = workspace.join("pinned-app");
    let pinned_sub = pinned_root.join("packages/sub");
    fs::create_dir_all(&pinned_sub).unwrap();
    fs::write(pinned_root.join("package.json"), r#"{"name":"pinned-app"}"#).unwrap();
    fs::write(pinned_sub.join("package.json"), r#"{"name":"pinned-sub"}"#).unwrap();
    write_bytes(&pinned_root.join("node_modules/a/index.js"), 300);
    write_bytes(&pinned_sub.join("node_modules/b/index.js"), 400);

    // Save & reload isolated config with pinned_root pinned
    let config_path = tmp.path().join("dust-config.toml");
    let mut cfg = DustConfig::default();
    assert!(pin_path(&mut cfg, pinned_root.clone()));
    save_config_to(&config_path, &cfg).unwrap();
    let loaded_cfg = load_config_from(&config_path).unwrap();

    // 5. Symlink loop (loop_link -> workspace)
    #[cfg(unix)]
    std::os::unix::fs::symlink(&workspace, workspace.join("loop_link")).unwrap();
    #[cfg(windows)]
    let _ = std::os::windows::fs::symlink_dir(&workspace, workspace.join("loop_link"));

    // 6. Directory with no manifest containing target/ and dist/
    let no_manifest = workspace.join("no-manifest");
    write_bytes(&no_manifest.join("target/artifact.bin"), 700);
    write_bytes(&no_manifest.join("dist/output.js"), 800);

    // 7. Project with future timestamp (now + 3600s)
    let now = SystemTime::now();
    let future_proj = workspace.join("future-proj");
    fs::create_dir_all(&future_proj).unwrap();
    let future_manifest = future_proj.join("package.json");
    fs::write(&future_manifest, r#"{"name":"future-proj"}"#).unwrap();
    fs::File::options()
        .write(true)
        .open(&future_manifest)
        .unwrap()
        .set_modified(now + Duration::from_secs(3600))
        .unwrap();
    write_bytes(&future_proj.join("node_modules/f/index.js"), 600);

    // 3. Nested scan roots passed simultaneously: [workspace, workspace/js-monorepo/packages/web]
    let options = ProjectScanOptions {
        roots: vec![workspace.clone(), js_repo.join("packages/web")],
        aggressive: true,
        older_than_days: Some(7),
        pins: loaded_cfg.pins.clone(),
        excludes: Vec::new(),
        now,
    };

    let cancel = AtomicBool::new(false);
    let report = explore_projects(&options, &cancel).expect("explore_projects should succeed");
    assert!(!report.cancelled);

    // Assert no-manifest directory is never matched
    assert!(
        !report
            .projects
            .iter()
            .any(|p| canonical(&p.root) == canonical(&no_manifest)),
        "directory without manifest must never be matched"
    );

    // Assert no duplicate sizes: exact sum of unique artifact bytes across all discovered projects
    let expected_total_bytes: u64 = 1_000 + 500 + 250 + 2_000 + 300 + 400 + 600;
    let actual_total_bytes: u64 = report.projects.iter().map(|p| p.total_bytes).sum();
    assert_eq!(
        actual_total_bytes, expected_total_bytes,
        "total bytes must equal exact sum of unique artifact files without duplication"
    );

    // Assert JS monorepo tracked dist/ is preserved (ineligible)
    let mono_entry = report
        .projects
        .iter()
        .find(|p| canonical(&p.root) == canonical(&js_repo))
        .expect("js-monorepo should be discovered");
    assert_eq!(mono_entry.stack, ProjectStack::Node);
    assert!(mono_entry.shared_workspace);
    let dist_artifact = mono_entry
        .artifacts
        .iter()
        .find(|a| a.path.file_name().and_then(|n| n.to_str()) == Some("dist"))
        .expect("tracked dist/ should be listed");
    assert!(!dist_artifact.eligible, "tracked dist/ must be ineligible");
    assert!(
        dist_artifact
            .blocked_reason
            .as_deref()
            .unwrap_or("")
            .contains("git-tracked"),
        "expected git-tracked blocked reason, got {:?}",
        dist_artifact.blocked_reason
    );

    // Assert Rust workspace shared_workspace is detected
    let rust_entry = report
        .projects
        .iter()
        .find(|p| canonical(&p.root) == canonical(&rust_ws))
        .expect("rust-ws should be discovered");
    assert_eq!(rust_entry.stack, ProjectStack::Rust);
    assert!(rust_entry.shared_workspace);

    // Assert pinned project AND nested sub-package are both pinned and ineligible
    for pinned_dir in [&pinned_root, &pinned_sub] {
        let entry = report
            .projects
            .iter()
            .find(|p| canonical(&p.root) == canonical(pinned_dir))
            .unwrap_or_else(|| panic!("expected pinned project {pinned_dir:?} in report"));
        assert!(entry.pinned, "{pinned_dir:?} must be marked pinned");
        assert!(
            entry.artifacts.iter().all(|a| !a.eligible),
            "all artifacts under pinned {pinned_dir:?} must be ineligible"
        );
    }

    // Assert future-timestamp project is Activity::Unknown and ineligible under --older-than
    let future_entry = report
        .projects
        .iter()
        .find(|p| canonical(&p.root) == canonical(&future_proj))
        .expect("future-proj should be discovered");
    assert!(
        matches!(future_entry.activity, Activity::Unknown { .. }),
        "expected Activity::Unknown, got {:?}",
        future_entry.activity
    );
    assert!(
        future_entry.artifacts.iter().all(|a| !a.eligible),
        "unknown-age project must be ineligible under --older-than"
    );

    // Verify tracked dist/ still exists on disk even if its ID is passed to plan_from_project_artifacts
    let dist_plan =
        plan_from_project_artifacts(&report, std::slice::from_ref(&dist_artifact.id), &options);
    let mut dist_review = dist_plan.review(DeleteMode::Permanent);
    assert!(
        dist_review.select(0, true, true).is_err(),
        "ineligible git-tracked dist/ must not be selectable"
    );
    assert!(js_repo.join("dist/bundle.js").exists());
}

#[test]
fn acceptance_post_preview_pin_blocks_execution() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("ws");
    let proj = root.join("post-pin-proj");
    fs::create_dir_all(&proj).unwrap();
    let manifest = proj.join("package.json");
    fs::write(&manifest, r#"{"name":"post-pin-proj"}"#).unwrap();
    let artifact_file = proj.join("node_modules/pkg/index.js");
    write_bytes(&artifact_file, 500);
    fs::write(
        proj.join("node_modules/pkg/package.json"),
        r#"{"name":"pkg"}"#,
    )
    .unwrap();

    // Scan without pins
    let options = ProjectScanOptions {
        roots: vec![root],
        aggressive: false,
        older_than_days: None,
        pins: Vec::new(),
        excludes: Vec::new(),
        now: SystemTime::now() + Duration::from_secs(60),
    };
    let cancel = AtomicBool::new(false);
    let report = explore_projects(&options, &cancel).unwrap();
    assert_eq!(report.projects.len(), 1);
    let artifact = &report.projects[0].artifacts[0];
    assert!(
        artifact.eligible,
        "expected artifact to be eligible, blocked_reason={:?}",
        artifact.blocked_reason
    );
    let artifact_id = artifact.id.clone();

    // Build plan, review, preview, and confirm BEFORE pinning
    let plan = plan_from_project_artifacts(&report, &[artifact_id], &options);
    let mut review = plan.review(DeleteMode::Permanent);
    review.select(0, true, true).unwrap_or_else(|e| {
        panic!(
            "{e}: recovery={:?}, evidence={}",
            review.items()[0].recovery(),
            review.items()[0].evidence()
        )
    });
    let preview = review.preview();
    let confirmed = review.confirm(&preview).unwrap();

    // Pin the project post-preview (simulating a concurrent config update)
    let config_path = tmp.path().join("dust-config.toml");
    let mut cfg = DustConfig::default();
    assert!(pin_path(&mut cfg, proj));
    save_config_to(&config_path, &cfg).unwrap();
    let reloaded = load_config_from(&config_path).unwrap();

    let results = confirmed.execute_with_pins(&cancel, &reloaded.pins);
    assert_eq!(results.len(), 1);
    assert!(
        matches!(results[0].status, CleanStatus::Skipped(_)),
        "post-preview pinned target must be skipped, got {:?}",
        results[0].status
    );
    assert!(
        artifact_file.exists(),
        "post-preview pinned artifact must not be deleted"
    );
}

#[cfg(windows)]
mod windows_acceptance {
    use super::*;
    use dust::reveal_in_file_manager;
    use std::io::ErrorKind;

    struct SubstGuard(Option<String>);

    impl Drop for SubstGuard {
        fn drop(&mut self) {
            if let Some(drive) = self.0.take() {
                let _ = Command::new("subst").args([&drive, "/D"]).status();
            }
        }
    }

    fn try_mount_subst(target: &Path) -> Option<(SubstGuard, PathBuf)> {
        for letter in ['Z', 'Y', 'X', 'W', 'V', 'U', 'T'] {
            let drive = format!("{letter}:");
            if Path::new(&format!("{drive}\\")).exists() {
                continue;
            }
            if let Ok(status) = Command::new("subst").arg(&drive).arg(target).status() {
                if status.success() {
                    return Some((
                        SubstGuard(Some(drive.clone())),
                        PathBuf::from(format!("{drive}\\")),
                    ));
                }
            }
        }
        None
    }

    #[test]
    fn windows_drive_alias_and_verbatim_dedup() {
        let tmp = TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        let proj = ws.join("win-proj");
        fs::create_dir_all(&proj).unwrap();
        fs::write(proj.join("package.json"), r#"{"name":"win-proj"}"#).unwrap();
        write_bytes(&proj.join("node_modules/pkg/index.js"), 1024);

        let verbatim_root = PathBuf::from(format!(r"\\?\{}", ws.display()));
        let cancel = AtomicBool::new(false);
        let options = ProjectScanOptions {
            roots: vec![ws.clone(), verbatim_root],
            aggressive: false,
            older_than_days: None,
            pins: Vec::new(),
            excludes: Vec::new(),
            now: SystemTime::now() + Duration::from_secs(60),
        };

        let report = explore_projects(&options, &cancel).unwrap();
        assert_eq!(report.projects.len(), 1);
        assert_eq!(report.projects[0].total_bytes, 1024);

        if let Some((_guard, drive_root)) = try_mount_subst(tmp.path()) {
            let bare_drive_options = ProjectScanOptions {
                roots: vec![drive_root.clone()],
                aggressive: false,
                older_than_days: None,
                pins: Vec::new(),
                excludes: Vec::new(),
                now: SystemTime::now() + Duration::from_secs(60),
            };
            assert!(
                explore_projects(&bare_drive_options, &cancel).is_err(),
                "bare drive root {drive_root:?} must stay blocked"
            );

            let alias_options = ProjectScanOptions {
                roots: vec![ws, drive_root.join("ws")],
                aggressive: false,
                older_than_days: None,
                pins: Vec::new(),
                excludes: Vec::new(),
                now: SystemTime::now() + Duration::from_secs(60),
            };
            let alias_report = explore_projects(&alias_options, &cancel).unwrap();
            assert_eq!(alias_report.projects.len(), 1);
            assert_eq!(alias_report.projects[0].total_bytes, 1024);
        }
    }

    #[test]
    fn windows_case_sensitive_dir_when_supported() {
        let tmp = TempDir::new().unwrap();
        let cs_root = tmp.path().join("cs-root");
        fs::create_dir_all(&cs_root).unwrap();

        let enabled = Command::new("fsutil")
            .args(["file", "setCaseSensitiveInfo"])
            .arg(&cs_root)
            .arg("enable")
            .status()
            .is_ok_and(|s| s.success());
        if !enabled {
            return;
        }

        let upper = cs_root.join("App");
        let lower = cs_root.join("app");
        fs::create_dir_all(&upper).unwrap();
        fs::create_dir_all(&lower).unwrap();
        fs::write(upper.join("package.json"), r#"{"name":"App"}"#).unwrap();
        fs::write(lower.join("package.json"), r#"{"name":"app"}"#).unwrap();
        write_bytes(&upper.join("node_modules/a/index.js"), 111);
        write_bytes(&lower.join("node_modules/b/index.js"), 222);

        let options = ProjectScanOptions {
            roots: vec![cs_root],
            aggressive: false,
            older_than_days: None,
            pins: Vec::new(),
            excludes: Vec::new(),
            now: SystemTime::now() + Duration::from_secs(60),
        };
        let report = explore_projects(&options, &AtomicBool::new(false)).unwrap();
        assert_eq!(report.projects.len(), 2);
        let total: u64 = report.projects.iter().map(|p| p.total_bytes).sum();
        assert_eq!(total, 333);
    }

    #[test]
    fn windows_ntfs_junction_loop_terminates_cleanly() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("ws");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("package.json"), r#"{"name":"junc-proj"}"#).unwrap();
        write_bytes(&root.join("node_modules/pkg/index.js"), 256);

        let junction = root.join("junction_loop");
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&root)
            .status()
            .expect("cmd mklink /J should execute");
        assert!(status.success(), "mklink /J failed with {status}");

        let options = ProjectScanOptions {
            roots: vec![root],
            aggressive: false,
            older_than_days: None,
            pins: Vec::new(),
            excludes: Vec::new(),
            now: SystemTime::now() + Duration::from_secs(60),
        };
        let report = explore_projects(&options, &AtomicBool::new(false)).unwrap();
        assert!(!report.cancelled);
        assert_eq!(report.projects.len(), 1);
        assert_eq!(report.projects[0].total_bytes, 256);
    }

    #[test]
    fn windows_thai_path_and_explorer_select_safety() {
        let tmp = TempDir::new().unwrap();
        let thai_dir = tmp.path().join("โปรเจกต์ทดสอบ");
        fs::create_dir_all(&thai_dir).unwrap();
        fs::write(thai_dir.join("package.json"), r#"{"name":"thai-proj"}"#).unwrap();
        write_bytes(&thai_dir.join("node_modules/thai/index.js"), 777);

        let options = ProjectScanOptions {
            roots: vec![tmp.path().to_path_buf()],
            aggressive: false,
            older_than_days: None,
            pins: Vec::new(),
            excludes: Vec::new(),
            now: SystemTime::now() + Duration::from_secs(60),
        };
        let report = explore_projects(&options, &AtomicBool::new(false)).unwrap();
        assert_eq!(report.projects.len(), 1);
        assert_eq!(report.projects[0].total_bytes, 777);

        // Explorer /select, must reject double quotes without spawning a shell or explorer.exe
        let unsafe_path = PathBuf::from(r#"C:\bad"path\โปรเจกต์ทดสอบ"#);
        let err = reveal_in_file_manager(&unsafe_path).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }
}

#[cfg(target_os = "linux")]
mod linux_acceptance {
    use super::*;
    use dust::can_reveal_in_file_manager;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvRestore {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.prev {
                Some(val) => std::env::set_var(self.key, val),
                None => std::env::remove_var(self.key),
            }
        }
    }

    #[test]
    fn linux_case_sensitive_siblings_and_non_utf8_paths() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("ws");

        let upper = root.join("App");
        let lower = root.join("app");
        fs::create_dir_all(&upper).unwrap();
        fs::create_dir_all(&lower).unwrap();
        fs::write(upper.join("package.json"), r#"{"name":"App"}"#).unwrap();
        fs::write(lower.join("package.json"), r#"{"name":"app"}"#).unwrap();
        write_bytes(&upper.join("node_modules/a/index.js"), 100);
        write_bytes(&lower.join("node_modules/b/index.js"), 200);

        let non_utf8_ff = root.join(OsStr::from_bytes(b"proj-\xff"));
        let non_utf8_fe = root.join(OsStr::from_bytes(b"proj-\xfe"));
        fs::create_dir_all(&non_utf8_ff).unwrap();
        fs::create_dir_all(&non_utf8_fe).unwrap();
        fs::write(non_utf8_ff.join("package.json"), r#"{"name":"ff"}"#).unwrap();
        fs::write(non_utf8_fe.join("package.json"), r#"{"name":"fe"}"#).unwrap();
        write_bytes(&non_utf8_ff.join("node_modules/x/index.js"), 300);
        write_bytes(&non_utf8_fe.join("node_modules/y/index.js"), 400);

        let mut cfg = DustConfig::default();
        assert!(pin_path(&mut cfg, non_utf8_ff.clone()));

        let options = ProjectScanOptions {
            roots: vec![root],
            aggressive: false,
            older_than_days: None,
            pins: cfg.pins,
            excludes: Vec::new(),
            now: SystemTime::now() + Duration::from_secs(60),
        };
        let report = explore_projects(&options, &AtomicBool::new(false)).unwrap();
        assert_eq!(report.projects.len(), 4);
        let total: u64 = report.projects.iter().map(|p| p.total_bytes).sum();
        assert_eq!(total, 100 + 200 + 300 + 400);

        let ff_entry = report
            .projects
            .iter()
            .find(|p| p.root == non_utf8_ff)
            .expect("proj-\\xff should be discovered");
        let fe_entry = report
            .projects
            .iter()
            .find(|p| p.root == non_utf8_fe)
            .expect("proj-\\xfe should be discovered");
        assert!(ff_entry.pinned);
        assert!(
            !fe_entry.pinned,
            "pinning proj-\\xff must not collide with proj-\\xfe"
        );
    }

    #[test]
    fn linux_non_utf8_artifact_ids_are_distinct_and_independently_selectable() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("ws");

        let non_utf8_ff = root.join(OsStr::from_bytes(b"proj-\xff"));
        let non_utf8_fe = root.join(OsStr::from_bytes(b"proj-\xfe"));
        for (proj, pkg) in [(&non_utf8_ff, "pkg-ff"), (&non_utf8_fe, "pkg-fe")] {
            fs::create_dir_all(proj.join("node_modules/pkg")).unwrap();
            fs::write(proj.join("package.json"), format!(r#"{{"name":"{pkg}"}}"#)).unwrap();
            fs::write(
                proj.join("node_modules/pkg/package.json"),
                format!(r#"{{"name":"{pkg}-dep"}}"#),
            )
            .unwrap();
            write_bytes(&proj.join("node_modules/pkg/index.js"), 128);
        }

        let options = ProjectScanOptions {
            roots: vec![root],
            aggressive: false,
            older_than_days: None,
            pins: Vec::new(),
            excludes: Vec::new(),
            now: SystemTime::now() + Duration::from_secs(60),
        };
        let report = explore_projects(&options, &AtomicBool::new(false)).unwrap();
        assert_eq!(report.projects.len(), 2);

        let ff_entry = report
            .projects
            .iter()
            .find(|p| p.root == non_utf8_ff)
            .expect("proj-\\xff should be discovered");
        let fe_entry = report
            .projects
            .iter()
            .find(|p| p.root == non_utf8_fe)
            .expect("proj-\\xfe should be discovered");
        let ff_art = &ff_entry.artifacts[0];
        let fe_art = &fe_entry.artifacts[0];
        assert!(ff_art.eligible);
        assert!(fe_art.eligible);
        assert_ne!(
            ff_art.id, fe_art.id,
            "non-UTF-8 sibling artifact IDs must not collide"
        );

        let fe_plan =
            plan_from_project_artifacts(&report, std::slice::from_ref(&fe_art.id), &options);
        assert_eq!(fe_plan.targets.len(), 1);
        assert_eq!(
            fe_plan.targets[0].reveal_path().as_deref(),
            Some(non_utf8_fe.join("node_modules").as_path())
        );
        let mut fe_review = fe_plan.review(DeleteMode::Permanent);
        fe_review.select(0, true, true).unwrap();
        let preview = fe_review.preview();
        assert_eq!(preview.count(), 1);

        let ff_plan =
            plan_from_project_artifacts(&report, std::slice::from_ref(&ff_art.id), &options);
        assert_eq!(ff_plan.targets.len(), 1);
        assert_eq!(
            ff_plan.targets[0].reveal_path().as_deref(),
            Some(non_utf8_ff.join("node_modules").as_path())
        );
    }

    #[test]
    fn linux_can_reveal_false_when_display_and_wayland_unset() {
        let _guard = ENV_LOCK.lock().unwrap();
        let _restore_display = EnvRestore {
            key: "DISPLAY",
            prev: std::env::var_os("DISPLAY"),
        };
        let _restore_wayland = EnvRestore {
            key: "WAYLAND_DISPLAY",
            prev: std::env::var_os("WAYLAND_DISPLAY"),
        };
        std::env::remove_var("DISPLAY");
        std::env::remove_var("WAYLAND_DISPLAY");
        assert!(!can_reveal_in_file_manager());
    }
}

#[test]
fn acceptance_eligible_items_always_build_selectable_preview() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws");

    // 1. Unverified target/ (contains binary, not .rlib/.rmeta) -> blocked in explore_projects
    let bin_rust = ws.join("bin-rust");
    fs::create_dir_all(bin_rust.join("target/debug")).unwrap();
    fs::write(bin_rust.join("Cargo.toml"), "[package]\nname=\"bin\"\n").unwrap();
    write_bytes(&bin_rust.join("target/debug/app"), 256);

    // 2. Python .venv + .turbo (aggressive) -> blocked with reason because Snapshot::project rejects
    let py_proj = ws.join("py-app");
    fs::create_dir_all(py_proj.join(".venv")).unwrap();
    fs::write(py_proj.join("pyproject.toml"), "[project]\nname=\"py\"\n").unwrap();
    write_bytes(&py_proj.join(".venv/pyvenv.cfg"), 64);

    let turbo_proj = ws.join("turbo-app");
    fs::create_dir_all(turbo_proj.join(".turbo")).unwrap();
    fs::write(turbo_proj.join("package.json"), r#"{"name":"turbo"}"#).unwrap();
    write_bytes(&turbo_proj.join(".turbo/cache.bin"), 64);

    // 3. Verified target/ (.rlib) and verified node_modules/ (has package.json + index.js)
    let ok_rust = ws.join("ok-rust");
    fs::create_dir_all(ok_rust.join("target/debug")).unwrap();
    fs::write(ok_rust.join("Cargo.toml"), "[package]\nname=\"ok\"\n").unwrap();
    write_bytes(&ok_rust.join("target/debug/libok.rlib"), 128);

    let ok_node = ws.join("ok-node");
    fs::create_dir_all(ok_node.join("node_modules/pkg")).unwrap();
    fs::write(ok_node.join("package.json"), r#"{"name":"ok-node"}"#).unwrap();
    fs::write(
        ok_node.join("node_modules/pkg/package.json"),
        r#"{"name":"pkg"}"#,
    )
    .unwrap();
    write_bytes(&ok_node.join("node_modules/pkg/index.js"), 128);

    let options = ProjectScanOptions {
        roots: vec![ws],
        aggressive: true,
        older_than_days: None,
        pins: Vec::new(),
        excludes: Vec::new(),
        now: SystemTime::now() + Duration::from_secs(60),
    };
    let report = explore_projects(&options, &AtomicBool::new(false)).unwrap();

    for proj in &report.projects {
        for art in &proj.artifacts {
            if art.eligible {
                let plan =
                    plan_from_project_artifacts(&report, std::slice::from_ref(&art.id), &options);
                let mut review = plan.review(DeleteMode::Trash);
                assert!(
                    review.select(0, true, true).is_ok(),
                    "eligible artifact {} must be selectable at preview time",
                    art.path.display()
                );
                assert_eq!(review.preview().count(), 1);
            } else {
                assert!(
                    art.blocked_reason.is_some(),
                    "ineligible artifact {} must have blocked_reason",
                    art.path.display()
                );
            }
        }
    }

    let ok_rust_entry = report
        .projects
        .iter()
        .find(|p| canonical(&p.root) == canonical(&ok_rust))
        .unwrap();
    assert!(ok_rust_entry.artifacts[0].eligible);

    let ok_node_entry = report
        .projects
        .iter()
        .find(|p| canonical(&p.root) == canonical(&ok_node))
        .unwrap();
    assert!(ok_node_entry.artifacts[0].eligible);

    for blocked_name in ["bin-rust", "py-app", "turbo-app"] {
        let entry = report
            .projects
            .iter()
            .find(|p| p.name == blocked_name)
            .unwrap();
        assert!(
            entry.artifacts.iter().all(|a| !a.eligible),
            "{blocked_name} unverified artifact must be ineligible"
        );
    }
}
