//! Exercise the public worktree API against real Git registrations. Each test
//! process gets its own config, history and home, with no shared environment edits.
use dust::worktrees::{preview, scan, Review};
use std::{
    env,
    fs::{self, FileTimes, OpenOptions},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, SystemTime},
};

const CHILD: &str = "DUST_WORKTREE_REMOVAL_TEST";
const DAY: u64 = 86_400;

fn isolated(name: &str, run: impl FnOnce(&Path)) {
    if env::var(CHILD).as_deref() == Ok(name) {
        let cwd = env::current_dir().unwrap();
        assert_eq!(
            dust::default_config_path().unwrap(),
            cwd.join("config.toml")
        );
        assert_eq!(
            dust::default_history_path().unwrap(),
            cwd.join("history.jsonl")
        );
        #[cfg(windows)]
        assert_eq!(
            dirs::data_local_dir().unwrap().canonicalize().unwrap(),
            cwd.join("AppData").join("Local").canonicalize().unwrap(),
            "worktree locks must stay in the fixture profile"
        );
        let scratch = tempfile::tempdir_in(cwd).unwrap();
        run(scratch.path());
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().to_path_buf();
    #[cfg(unix)]
    let home = home.canonicalize().unwrap();
    let mut child = Command::new(env::current_exe().unwrap());
    #[cfg(windows)]
    {
        // Windows checks that the known folder exists when resolving Local
        // AppData. Keep USERPROFILE on a normal drive path for the shell.
        let local = home.join("AppData").join("Local");
        fs::create_dir_all(&local).unwrap();
        child.env("LOCALAPPDATA", local);
    }
    for (key, _) in env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            child.env_remove(key);
        }
    }
    let out = child
        .args(["--exact", name, "--nocapture"])
        .current_dir(&home)
        .env(CHILD, name)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("DUST_CONFIG_PATH", home.join("config.toml"))
        .env("DUST_HISTORY_FILE", home.join("history.jsonl"))
        .output()
        .unwrap();
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "{name}: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.org",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=disabled-hooks",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

fn touch(path: &Path, time: SystemTime) {
    OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(time))
        .unwrap();
}

fn old() -> SystemTime {
    SystemTime::now() - Duration::from_secs(35 * DAY)
}

struct Fixture {
    repo: PathBuf,
    tree: PathBuf,
    admin: PathBuf,
}

impl Fixture {
    fn new(root: &Path) -> Self {
        fs::create_dir_all(root).unwrap();
        let repo = root.join("source");
        let tree = root.join(".worktrees/feature ไทย");
        git(root, &["init", "-b", "trunk", "source"]);
        git(&repo, &["config", "core.autocrlf", "false"]);
        fs::write(repo.join(".gitignore"), "/.env\n/target/\n").unwrap();
        fs::write(repo.join("source.txt"), "tracked\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "initial"]);
        git(
            &repo,
            &["worktree", "add", "-b", "topic", tree.to_str().unwrap()],
        );
        let admin = PathBuf::from(git(&tree, &["rev-parse", "--absolute-git-dir"]));
        let fixture = Self { repo, tree, admin };
        fixture.age();
        fixture
    }

    fn age(&self) {
        for path in [
            self.tree.join("source.txt"),
            self.tree.join(".gitignore"),
            self.tree.join(".git"),
            self.admin.join("HEAD"),
            self.admin.join("logs/HEAD"),
        ] {
            touch(&path, old());
        }
        for name in ["COMMIT_EDITMSG", "FETCH_HEAD", "ORIG_HEAD"] {
            let path = self.admin.join(name);
            if path.exists() {
                touch(&path, old());
            }
        }
    }

    fn review(&self) -> Result<Review, String> {
        preview(&self.tree, "remove", &[], Some("trunk"), None)
    }

    fn assert_stale(&self, review: Review) {
        let outcomes = review.confirm(true, true, &AtomicBool::new(false)).unwrap();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].status, "skipped", "{outcomes:?}");
        assert_eq!(outcomes[0].bytes, 0);
        assert!(self.tree.is_dir());
        assert!(self.admin.is_dir());
    }
}

fn success(root: &Path, unmerged: bool) {
    let f = Fixture::new(root);
    let other = root.join("another checkout");
    git(
        &f.repo,
        &["worktree", "add", "-b", "other", other.to_str().unwrap()],
    );
    fs::write(other.join("private"), "preserve").unwrap();
    // Establish different tips. The topic either precedes trunk or is ahead of it.
    git(
        if unmerged { &f.tree } else { &f.repo },
        &["commit", "--allow-empty", "-m", "second"],
    );
    f.age();
    let head = git(&f.tree, &["rev-parse", "HEAD"]);
    let base = git(&f.repo, &["rev-parse", "HEAD"]);
    assert_ne!(head, base);
    let cancel = AtomicBool::new(false);
    let scope = [f.tree.parent().unwrap().to_owned(), f.tree.clone()];
    let report = scan(&scope, None, &cancel).unwrap();
    assert_eq!(report.worktrees.len(), 1, "{:?}", report.warnings);
    let row = &report.worktrees[0];
    assert_eq!(row.age_days, Some(35));
    assert!(row.blocked.is_none(), "{row:?}");
    assert_eq!(row.branch.as_deref(), Some("topic"));
    assert!(row.bases.iter().any(|b| b == "trunk"));
    assert!(!row.bases.iter().any(|b| b == "topic"));
    assert!(row.artifacts.is_empty());

    assert!(f.review().unwrap().confirm(true, false, &cancel).is_err());
    if unmerged {
        assert!(f.review().unwrap().confirm(false, true, &cancel).is_err());
    }
    let review = f.review().unwrap();
    let summary = review.summary();
    assert_eq!(summary.unmerged, unmerged);
    assert_eq!(summary.head, head);
    assert_eq!(summary.base_head.as_deref(), Some(base.as_str()));
    assert_eq!(summary.bytes, row.bytes);
    let history = dust::default_history_path().unwrap();
    assert!(!history.exists());
    let outcomes = review.confirm(unmerged, true, &cancel).unwrap();
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].status, "removed", "{outcomes:?}");
    assert_eq!(outcomes[0].bytes, row.bytes);
    assert!(!f.tree.exists() && !f.admin.exists());
    assert!(f.tree.parent().unwrap().is_dir());
    assert_eq!(git(&f.repo, &["rev-parse", "refs/heads/topic"]), head);
    assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(&other, &["symbolic-ref", "HEAD"]), "refs/heads/other");
    assert_eq!(
        fs::read_to_string(other.join("private")).unwrap(),
        "preserve"
    );
    let records = dust::read_history(&history);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].mode, "worktree-remove");
    assert_eq!(records[0].status.as_deref(), Some("removed"));
    assert_eq!(records[0].logical_bytes, Some(row.bytes));
    assert_eq!(records[0].reclaimed_bytes, 0);
}

#[test]
fn remove_merged_checkout() {
    isolated("remove_merged_checkout", |root| success(root, false));
}

#[test]
fn remove_unmerged_checkout() {
    isolated("remove_unmerged_checkout", |root| success(root, true));
}

#[test]
fn scope_and_activity_are_local_even_for_identical_branch_names() {
    isolated(
        "scope_and_activity_are_local_even_for_identical_branch_names",
        |root| {
            let a = Fixture::new(&root.join("a"));
            let b = Fixture::new(&root.join("b"));
            let cancel = AtomicBool::new(false);
            let outside = scan(std::slice::from_ref(&a.repo), None, &cancel).unwrap();
            assert!(outside.worktrees.is_empty());
            assert!(outside
                .warnings
                .iter()
                .any(|w| w.contains("Select separately")));
            let hidden = a.tree.parent().unwrap().to_path_buf();
            assert!(preview(&hidden, "remove", &[], Some("trunk"), None).is_err());
            let roots = [hidden, a.tree.clone(), b.tree.clone()];
            let report = scan(&roots, None, &cancel).unwrap();
            assert_eq!(report.worktrees.len(), 2);
            for (row, f) in report.worktrees.iter().zip([&a, &b]) {
                assert_eq!(row.branch.as_deref(), Some("topic"));
                assert_eq!(Path::new(&row.repository), f.repo);
                assert_eq!(Path::new(&row.path), f.tree);
                assert!(row.blocked.is_none());
            }
            // A recent ignored output changes the inventory but not the source clock.
            let target = a.tree.join("target");
            fs::create_dir(&target).unwrap();
            fs::write(target.join("generated"), "output").unwrap();
            let report = scan(&roots, None, &cancel).unwrap();
            assert_eq!(report.worktrees[0].age_days, Some(35));
            assert_eq!(report.detected_bytes, 6);
            assert_eq!(report.eligible_bytes, 0);
            assert!(report.worktrees[0].blocked.is_some());
            // Once tracked, even source inside a directory named target counts.
            git(&a.tree, &["add", "-f", "target/generated"]);
            let report = scan(&roots, None, &cancel).unwrap();
            assert_eq!(report.worktrees[0].age_days, Some(0));
            assert_eq!(report.worktrees[1].age_days, Some(35));
            assert!(!dust::default_history_path().unwrap().exists());
        },
    );
}

#[test]
fn invalid_checkout_or_base_cannot_be_approved() {
    isolated("invalid_checkout_or_base_cannot_be_approved", |root| {
        let f = Fixture::new(root);
        assert!(preview(&f.repo, "remove", &[], Some("topic"), None).is_err());
        for base in [None, Some("topic"), Some("missing"), Some("HEAD")] {
            assert!(preview(&f.tree, "remove", &[], base, None).is_err());
        }
        let shallow = f.repo.join(".git/shallow");
        fs::write(
            &shallow,
            format!("{}\n", git(&f.repo, &["rev-parse", "HEAD"])),
        )
        .unwrap();
        assert!(f.review().unwrap_err().contains("Incomplete"));
        fs::rename(shallow, root.join("saved-shallow")).unwrap();
        assert!(preview(
            &f.tree,
            "remove",
            std::slice::from_ref(&f.tree),
            Some("trunk"),
            None
        )
        .is_err());
        let before = f.review().unwrap();
        git(&f.tree, &["checkout", "--detach"]);
        f.age();
        f.assert_stale(before);
        assert!(f.review().is_err());
        assert!(f.tree.join("source.txt").exists());
    });
}

#[test]
fn age_uses_local_checkout_and_source_evidence() {
    isolated("age_uses_local_checkout_and_source_evidence", |root| {
        let f = Fixture::new(root);
        fs::write(
            dust::default_config_path().unwrap(),
            "[defaults]\nolder_than = 1\n",
        )
        .unwrap();
        for path in [
            f.tree.join("source.txt"),
            f.tree.join(".git"),
            f.admin.join("HEAD"),
            f.admin.join("logs/HEAD"),
        ] {
            touch(&path, SystemTime::now() - Duration::from_secs(29 * DAY));
            assert!(f.review().is_err(), "accepted recent {path:?}");
            touch(&path, old());
        }
        let log = f.admin.join("logs/HEAD");
        touch(&log, SystemTime::now() + Duration::from_secs(DAY));
        assert!(f.review().is_err());
        fs::rename(&log, root.join("saved-log")).unwrap();
        assert!(f.review().is_err());
        assert!(f.tree.exists());
    });
}

#[test]
fn checkout_metadata_requires_an_idle_unchanged_registration() {
    isolated(
        "checkout_metadata_requires_an_idle_unchanged_registration",
        |root| {
            let f = Fixture::new(root);
            for name in ["COMMIT_EDITMSG", "FETCH_HEAD", "ORIG_HEAD"] {
                let review = f.review().unwrap();
                let path = f.admin.join(name);
                fs::write(&path, "local activity").unwrap();
                assert!(f.review().unwrap_err().contains("30 full days"));
                // Restoring an old timestamp must not hide a new file from a
                // pending review even when another marker sets the latest time.
                touch(&path, old() - Duration::from_secs(DAY));
                f.assert_stale(review);
                assert_eq!(fs::read_to_string(&path).unwrap(), "local activity");
            }
            let review = f.review().unwrap();
            let held = fs::File::open(f.admin.join("COMMIT_EDITMSG")).unwrap();
            f.assert_stale(review);
            drop(held);
            assert!(f.review().is_ok());
        },
    );
}

#[test]
fn local_files_and_index_flags_block_removal() {
    isolated("local_files_and_index_flags_block_removal", |root| {
        let f = Fixture::new(root);
        for filename in [".env", "unique.txt"] {
            let review = f.review().unwrap();
            let p = f.tree.join(filename);
            fs::write(&p, "sensitive fixture").unwrap();
            f.assert_stale(review);
            assert!(f.review().is_err());
            assert_eq!(fs::read_to_string(&p).unwrap(), "sensitive fixture");
            fs::rename(&p, root.join(filename)).unwrap();
        }
        let path = f.tree.join("source.txt");
        git(
            &f.tree,
            &["update-index", "--assume-unchanged", "source.txt"],
        );
        assert!(f.review().is_err());
        git(
            &f.tree,
            &["update-index", "--no-assume-unchanged", "source.txt"],
        );
        let review = f.review().unwrap();
        fs::write(&path, "local edits\n").unwrap();
        touch(&path, old());
        f.assert_stale(review);
        assert!(f.review().is_err());
        git(&f.tree, &["add", "source.txt"]);
        assert!(f.review().is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "local edits\n");
        let history = fs::read_to_string(dust::default_history_path().unwrap()).unwrap();
        assert!(!history.contains("sensitive fixture"));
    });
}

#[test]
fn changed_protection_or_base_revokes_review() {
    isolated("changed_protection_or_base_revokes_review", |root| {
        let f = Fixture::new(root);
        let config = dust::default_config_path().unwrap();
        for key in ["pins", "exclude"] {
            for protected in [f.tree.join("source.txt"), f.admin.join("HEAD")] {
                let review = f.review().unwrap();
                fs::write(
                    &config,
                    format!("{key} = [{}]\n", serde_json::to_string(&protected).unwrap()),
                )
                .unwrap();
                f.assert_stale(review);
                assert!(f.review().is_err());
                fs::write(&config, "").unwrap();
            }
        }
        let review = f.review().unwrap();
        git(&f.repo, &["commit", "--allow-empty", "-m", "move base"]);
        f.assert_stale(review);
        let review = f.review().unwrap();
        git(&f.repo, &["worktree", "lock", f.tree.to_str().unwrap()]);
        f.assert_stale(review);
        assert!(f.review().is_err());
        assert!(f.admin.join("locked").exists());
    });
}

#[test]
fn cancellation_and_replacement_cannot_remove_new_data() {
    isolated(
        "cancellation_and_replacement_cannot_remove_new_data",
        |root| {
            let f = Fixture::new(root);
            let result = f
                .review()
                .unwrap()
                .confirm(false, true, &AtomicBool::new(true))
                .unwrap();
            assert_eq!(result[0].status, "canceled");
            assert_eq!(result[0].bytes, 0);
            let review = f.review().unwrap();
            let moved = root.join("original checkout");
            fs::rename(&f.tree, &moved).unwrap();
            fs::create_dir(&f.tree).unwrap();
            fs::write(f.tree.join("replacement"), "do not delete").unwrap();
            f.assert_stale(review);
            assert!(f.review().is_err());
            assert!(moved.join("source.txt").exists());
            assert!(f.tree.join("replacement").exists());
        },
    );
}

#[test]
fn nested_repository_and_pending_git_state_are_protected() {
    isolated(
        "nested_repository_and_pending_git_state_are_protected",
        |root| {
            let f = Fixture::new(root);
            let review = f.review().unwrap();
            let lock = f.admin.join("index.lock");
            fs::write(&lock, "").unwrap();
            f.assert_stale(review);
            assert!(f.review().is_err());
            fs::rename(lock, root.join("saved-lock")).unwrap();
            let review = f.review().unwrap();
            git(&f.tree, &["init", "nested"]);
            f.assert_stale(review);
            assert!(f.review().is_err());
            assert!(f.tree.join("nested/.git").is_dir());
        },
    );
}

#[test]
fn active_checkout_and_lost_registration_are_protected() {
    isolated(
        "active_checkout_and_lost_registration_are_protected",
        |root| {
            let f = Fixture::new(root);
            let home = env::current_dir().unwrap();
            // This child has one test. Changing its current directory cannot affect
            // any other fixture or the developer's shell.
            let review = f.review().unwrap();
            env::set_current_dir(&f.tree).unwrap();
            assert!(f.review().is_err());
            f.assert_stale(review);
            env::set_current_dir(home).unwrap();

            let review = f.review().unwrap();
            let moved = root.join("moved");
            fs::rename(&f.tree, &moved).unwrap();
            let scan = scan(std::slice::from_ref(&f.repo), None, &AtomicBool::new(false)).unwrap();
            assert!(scan.worktrees.is_empty());
            assert!(!scan.warnings.is_empty());
            let results = review
                .confirm(false, true, &AtomicBool::new(false))
                .unwrap();
            assert_eq!(results[0].status, "skipped");
            assert!(preview(&moved, "remove", &[], Some("trunk"), None).is_err());
            assert!(moved.join("source.txt").exists() && f.admin.exists());
        },
    );
}

#[test]
fn history_failure_does_not_misrepresent_removal() {
    isolated("history_failure_does_not_misrepresent_removal", |root| {
        let f = Fixture::new(root);
        let review = f.review().unwrap();
        // Occupy the isolated history pathname with a directory.
        fs::create_dir(dust::default_history_path().unwrap()).unwrap();
        let results = review
            .confirm(false, true, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(results[0].status, "removed");
        assert!(results[0].message.to_lowercase().contains("history"));
        assert!(!f.tree.exists() && !f.admin.exists());
        assert!(!git(&f.repo, &["rev-parse", "refs/heads/topic"]).is_empty());
    });
}

#[cfg(feature = "frontend")]
#[test]
fn cli_scan_and_preview_are_read_only_and_confirmation_requires_a_terminal() {
    isolated(
        "cli_scan_and_preview_are_read_only_and_confirmation_requires_a_terminal",
        |root| {
            let f = Fixture::new(root);
            let checkout = f.tree.to_str().unwrap();
            let cli = |args: &[&str]| {
                Command::new(env!("CARGO_BIN_EXE_dust"))
                    .arg("worktrees")
                    .args(args)
                    .output()
                    .unwrap()
            };
            let scan = cli(&["scan", checkout, "--json"]);
            assert!(scan.status.success(), "{scan:?}");
            let rows = serde_json::from_slice::<serde_json::Value>(&scan.stdout).unwrap();
            assert_eq!(rows["worktrees"][0]["branch"], "topic");
            let dry = cli(&["remove", checkout, "--base", "trunk", "--dry-run"]);
            assert!(
                dry.status.success() && String::from_utf8_lossy(&dry.stdout).contains("Dry run."),
                "{dry:?}"
            );
            for flags in [
                &[][..],
                &["--yes"][..],
                &["--force"][..],
                &["--older-than", "2"][..],
            ] {
                let mut args = vec!["remove", checkout, "--base", "trunk"];
                args.extend_from_slice(flags);
                assert!(!cli(&args).status.success());
            }
            assert!(!dust::default_history_path().unwrap().exists());
            assert!(f.tree.exists() && f.admin.exists());
        },
    );
}

#[cfg(target_os = "linux")]
fn cargo_output(owner: &Path) -> PathBuf {
    let target = owner.join("target");
    fs::create_dir_all(target.join("debug")).unwrap();
    fs::write(owner.join("Cargo.toml"), "[package]\nname=\"test\"").unwrap();
    fs::write(
        target.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55",
    )
    .unwrap();
    fs::write(target.join("debug/.cargo-lock"), "").unwrap();
    fs::write(target.join("debug/libfixture.rlib"), "output").unwrap();
    target
}

#[cfg(target_os = "linux")]
#[test]
fn canceled_and_partially_failed_batches_preserve_each_outcome() {
    use std::os::unix::fs::PermissionsExt;
    isolated(
        "canceled_and_partially_failed_batches_preserve_each_outcome",
        |root| {
            // Root can rename inside read-only directories, so the permission
            // failure below needs an ordinary user.
            if unsafe { libc::geteuid() } == 0 {
                return;
            }
            let f = Fixture::new(root);
            let second = f.tree.join("another");
            fs::write(f.tree.join(".gitignore"), "target/\n").unwrap();
            let targets = [cargo_output(&f.tree), cargo_output(&second)];
            let review = || preview(&f.tree, "build", &targets, None, None).unwrap();
            let canceled = review().confirm(false, true, &true.into()).unwrap();
            assert_eq!(canceled.len(), 2);
            assert!(canceled
                .iter()
                .all(|r| r.status == "canceled" && r.bytes == 0));
            assert!(targets.iter().all(|p| p.is_dir()));

            let batch = review();
            let permissions = second.metadata().unwrap().permissions();
            fs::set_permissions(&second, fs::Permissions::from_mode(0o555)).unwrap();
            let results = batch.confirm(false, true, &false.into());
            fs::set_permissions(&second, permissions).unwrap();
            let results = results.unwrap();
            assert_eq!(results.len(), 2);
            assert_eq!(results[0].status, "moved", "{results:?}");
            assert_eq!(results[1].status, "failed", "{results:?}");
            assert!(results[0].bytes > 0 && results[1].bytes == 0);
            assert!(!targets[0].exists() && targets[1].is_dir());
            let history = dust::read_history(&dust::default_history_path().unwrap());
            assert_eq!(history.len(), 4);
            assert_eq!(history[2].status.as_deref(), Some("moved"));
            assert_eq!(history[3].status.as_deref(), Some("failed"));
            assert_eq!(history[3].run_complete, Some(false));
        },
    );
}

#[cfg(target_os = "linux")]
#[test]
fn custom_cargo_trash_rechecks_the_owner_and_preserves_neighbors() {
    isolated(
        "custom_cargo_trash_rechecks_the_owner_and_preserves_neighbors",
        |root| {
            let f = Fixture::new(root);
            fs::write(f.tree.join(".gitignore"), "/.scratch/\n").unwrap();
            let scratch = f.tree.join(".scratch/ci");
            let target = scratch.join("linux-target");
            let fp = target.join("debug/.fingerprint/test-0123456789abcdef");
            fs::create_dir_all(&fp).unwrap();
            fs::write(scratch.join("notes.txt"), "keep").unwrap();
            let manifest = f.tree.join("Cargo.toml");
            fs::write(&manifest, "[package]\nname='test'\n").unwrap();
            fs::write(
                target.join(".rustc_info.json"),
                r#"{"rustc_fingerprint":1}"#,
            )
            .unwrap();
            fs::write(target.join("debug/.cargo-lock"), "").unwrap();
            fs::write(target.join("debug/test.d"), "test: src/main.rs").unwrap();
            fs::write(target.join("debug/test"), "binary").unwrap();
            fs::write(fp.join("invoked.timestamp"), "").unwrap();
            fs::write(fp.join("bin-test"), "hash").unwrap();
            fs::write(
                fp.join("bin-test.json"),
                r#"{"rustc":1,"target":2,"profile":3}"#,
            )
            .unwrap();
            let review =
                || preview(&f.tree, "build", std::slice::from_ref(&target), None, None).unwrap();
            let stale = review();
            fs::write(&manifest, "[package]\nname='test'\nversion='1.0.0'\n").unwrap();
            assert_eq!(
                stale.confirm(false, true, &false.into()).unwrap()[0].status,
                "skipped"
            );
            assert!(target.is_dir());
            let results = review().confirm(false, true, &false.into()).unwrap();
            assert_eq!(results[0].status, "moved", "{results:?}");
            assert!(!target.exists());
            assert!(manifest.is_file() && f.admin.is_dir());
            assert_eq!(fs::read(scratch.join("notes.txt")).unwrap(), b"keep");
            let receipt = results[0].message.strip_prefix("dust restore ").unwrap();
            dust::restore(receipt, &target).unwrap();
            assert_eq!(fs::read(target.join("debug/test")).unwrap(), b"binary");
        },
    );
}

#[cfg(target_os = "linux")]
#[test]
fn trash_moves_a_verified_build_and_restores_only_its_original_path() {
    isolated(
        "trash_moves_a_verified_build_and_restores_only_its_original_path",
        |root| {
            let f = Fixture::new(root);
            let target = cargo_output(&f.tree);
            let review =
                preview(&f.tree, "build", std::slice::from_ref(&target), None, None).unwrap();
            let results = review.confirm(false, false, &false.into()).unwrap();
            assert_eq!(results[0].status, "moved", "{results:?}");
            assert!(!target.exists());
            let receipt = results[0].message.strip_prefix("dust restore ").unwrap();
            fs::create_dir(&target).unwrap();
            fs::write(target.join("replacement"), "keep").unwrap();
            assert!(dust::restore(receipt, &target).is_err());
            assert_eq!(fs::read(target.join("replacement")).unwrap(), b"keep");
            fs::rename(&target, root.join("replacement")).unwrap();
            dust::restore(receipt, &target).unwrap();
            assert_eq!(
                fs::read(target.join("debug/libfixture.rlib")).unwrap(),
                b"output"
            );
            assert!(f.admin.exists());
        },
    );
}
