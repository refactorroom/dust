use std::path::Path;
use std::process::{Command, Output, Stdio};

// Exercise the Windows command grammar even on hosts without a WSL runtime.
#[cfg(not(windows))]
#[path = "../src/frontend/wsl/args.rs"]
mod args;

fn dust(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dust"));
    command
        .current_dir(home)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("LOCALAPPDATA", home)
        .env("APPDATA", home)
        .env("XDG_CONFIG_HOME", home)
        .env("XDG_CACHE_HOME", home)
        .env("DUST_HISTORY_FILE", home.join("history.jsonl"))
        .env("GOCACHE", home.join("go-build"))
        .env("GOMODCACHE", home.join("go-mod"))
        .env("CARGO_HOME", home.join(".cargo"))
        .env("PATH", home);
    #[cfg(windows)]
    command.env("SystemRoot", home);
    command.args(args).stdin(Stdio::piped()).output().unwrap()
}

fn assert_native_output(text: &str) {
    // Native path validation mentions WSL even when no distribution was queried.
    // The recording executable below separately detects actual launches.
    let output = text.replace("ambiguous, network, WSL or filesystem root", "");
    assert!(!output.contains("WSL"), "Unexpected WSL output: {text}");
}

fn check_native(home: &Path) {
    let bucket = home.join("go-build/aa");
    std::fs::create_dir_all(&bucket).unwrap();
    let payload = bucket.join("fixture");
    std::fs::write(&payload, b"dust").unwrap();
    for (args, expected) in [
        (vec!["--all", "--dry-run"], "Dry-Run"),
        (vec!["--print-schedule", "daily"], "--dry-run"),
        (vec!["scan"], "unique logical bytes"),
    ] {
        let native = dust(home, &args);
        assert!(native.status.success());
        let stdout = String::from_utf8_lossy(&native.stdout);
        assert_native_output(&stdout);
        assert_eq!(std::fs::read(&payload).unwrap(), b"dust");
        assert!(stdout.contains(expected), "{stdout}");
        assert_native_output(&String::from_utf8_lossy(&native.stderr));
    }
}

#[test]
fn wsl_native_compatibility() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    check_native(home);
    let unattended = dust(home, &["wsl", "review", "--distro", "Ubuntu"]);
    assert!(!unattended.status.success());
    #[cfg(windows)]
    assert!(String::from_utf8_lossy(&unattended.stderr).contains("interactive terminal"));
    #[cfg(windows)]
    let help = String::from_utf8(dust(home, &["wsl", "--help"]).stdout).unwrap();
    #[cfg(not(windows))]
    let help = <args::Args as clap::Args>::augment_args(clap::Command::new("wsl"))
        .render_long_help()
        .to_string();
    assert!(help.contains("wsl review --distro"));
}

#[test]
fn wsl_rejects_automatic_confirmation_and_projects() {
    #[cfg(windows)]
    let tmp = tempfile::tempdir().unwrap();
    for flags in [vec!["--yes"], vec!["--projects", "."]] {
        let review = ["wsl", "review", "--distro", "Ubuntu"];
        for args in [
            [&flags[..], &review].concat(),
            [&review[..], &flags].concat(),
        ] {
            #[cfg(windows)]
            assert_eq!(dust(tmp.path(), &args).status.code(), Some(2));
            #[cfg(not(windows))]
            {
                let cli = <args::Args as clap::Args>::augment_args(clap::Command::new("wsl"));
                let args = args.into_iter().filter(|arg| *arg != "wsl");
                assert!(cli
                    .try_get_matches_from(std::iter::once("wsl").chain(args))
                    .is_err());
            }
        }
    }
}

#[cfg(windows)]
#[test]
fn native_commands_ignore_inaccessible_and_available_wsl() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let system = home.join("System32");
    std::fs::create_dir(&system).unwrap();
    let exe = system.join("wsl.exe");
    std::fs::write(&exe, b"invalid executable").unwrap();
    assert!(!dust(home, &["wsl", "list"]).status.success());
    check_native(home);

    // A positive control proves the fixture can serve inventory and records each invocation.
    let source = home.join("inventory.rs");
    std::fs::write(
        &source,
        r#"
fn main() {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).create(true).open("called").unwrap();
    writeln!(file, "{}", std::env::args().skip(1).collect::<Vec<_>>().join(" ")).unwrap();
    if std::path::Path::new("empty-inventory").exists() { return; }
    if std::env::args().any(|arg| arg == "--verbose") {
        println!("NAME    STATE    VERSION\nUbuntu  Running  2");
    } else {
        println!("Ubuntu");
    }
}
"#,
    )
    .unwrap();
    assert!(Command::new("rustc")
        .current_dir(home)
        .arg(source)
        .arg("-o")
        .arg(exe)
        .status()
        .unwrap()
        .success());
    let list = dust(home, &["wsl", "list"]);
    assert!(list.status.success(), "{list:?}");
    assert!(String::from_utf8_lossy(&list.stdout).contains("Ubuntu\trunning"));
    std::fs::remove_file(home.join("called")).unwrap();
    std::fs::write(home.join("empty-inventory"), []).unwrap();
    let history = home.join("history.jsonl");
    std::fs::write(&history, b"existing history\n").unwrap();
    let maintenance = dirs::data_local_dir().unwrap().join("dust-wsl-maintenance");
    let existed = maintenance.exists();
    let live = dust(home, &["wsl", "reclaim", "--distro", "Ubuntu"]);
    assert_eq!(live.status.code(), Some(1));
    assert!(live.stdout.is_empty());
    assert!(String::from_utf8_lossy(&live.stderr).contains("interactive terminal"));
    let invalid = dust(home, &["wsl", "reclaim", "--distro", "Ubuntu", "--json"]);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(!home.join("called").exists());
    for args in [
        &["wsl", "storage", "--json"][..],
        &[
            "wsl",
            "reclaim",
            "--distro",
            "Ubuntu",
            "--dry-run",
            "--json",
        ],
    ] {
        let out = dust(home, args);
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(json["schema_version"], 1);
        assert_eq!(json["distributions"], serde_json::json!([]));
        if args.contains(&"--dry-run") {
            assert_eq!(json["operation"], "reclaim_preview");
            assert_eq!(out.status.code(), Some(1));
        } else {
            assert_eq!(json["operation"], "storage");
            assert_eq!(json["complete"], true);
            assert_eq!(out.status.code(), Some(0));
        }
        assert_eq!(maintenance.exists(), existed);
        assert!(!home.join("dust-wsl-maintenance").exists());
        assert_eq!(std::fs::read(&history).unwrap(), b"existing history\n");
        assert_eq!(
            std::fs::read_to_string(home.join("called")).unwrap(),
            "--list --verbose\n--list --running --quiet\n"
        );
        std::fs::remove_file(home.join("called")).unwrap();
    }
    let unknown = dust(home, &["wsl", "storage", "--distro", "Missing", "--json"]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(!unknown.stderr.is_empty());
    let json: serde_json::Value = serde_json::from_slice(&unknown.stdout).unwrap();
    assert_eq!(json["complete"], false);
    std::fs::remove_file(home.join("called")).unwrap();
    check_native(home);
    assert!(!home.join("called").exists());
}

#[test]
fn reclaim_cli_contract() {
    #[cfg(not(windows))]
    let parse = |argv: &[&str]| {
        <args::Args as clap::Args>::augment_args(clap::Command::new("wsl"))
            .try_get_matches_from(std::iter::once("wsl").chain(argv.iter().copied()))
    };
    #[cfg(windows)]
    let tmp = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let parse = |argv: &[&str]| {
        let out = dust(tmp.path(), &[&["wsl"][..], argv].concat());
        if out.status.code() == Some(2) {
            Err(())
        } else {
            Ok(())
        }
    };
    assert!(parse(&["storage", "--json"]).is_ok());
    assert!(parse(&["reclaim", "--distro", "Ubuntu", "--dry-run", "--json"]).is_ok());
    assert!(parse(&["reclaim", "--distro", "Ubuntu", "--json"]).is_err());
    assert!(parse(&["reclaim", "--distro", "A", "--distro", "B"]).is_err());
    assert!(parse(&["reclaim"]).is_err());
    for cmd in ["storage", "reclaim"] {
        for name in ["", " ", "..", "./Ubuntu", r"C:\Ubuntu"] {
            assert!(parse(&[cmd, "--distro", name]).is_err());
        }
        for flag in ["--yes", "--all", "--projects", "--delete"] {
            assert!(parse(&[cmd, "--distro", "Ubuntu", flag]).is_err());
        }
    }
}
