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
    std::fs::write("called", b"").unwrap();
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
    check_native(home);
    assert!(!home.join("called").exists());
}
