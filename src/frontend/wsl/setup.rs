use super::{
    inventory::Distro,
    wire::{display_text, VERSION},
};
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
};

#[cfg(windows)]
fn confirm(question: &str) -> Result<bool> {
    use std::io;

    eprint!("{question} [y/N] ");
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

#[cfg(windows)]
pub(super) fn request_setup(d: &Distro, bundle: &Path) -> Result<()> {
    use std::io::{self, IsTerminal};
    ensure!(
        io::stdin().is_terminal() && io::stderr().is_terminal(),
        "Setup requires an interactive terminal"
    );
    ensure!(
        bundle.join("SHA256SUMS.txt").is_file(),
        "Missing WSL helper bundle. Extract the complete Windows release zip."
    );
    let state = if d.running { "running" } else { "stopped" };
    let startup = confirm(&format!(
        "Inspect {} ({state}) and allow WSL to start it if needed?",
        display_text(&d.name)
    ))?;
    install(d, bundle, startup)
}

#[cfg(windows)]
pub(super) fn install(d: &Distro, bundle: &Path, approved: bool) -> Result<()> {
    use super::inventory;
    ensure!(approved, "WSL startup declined");
    let registration = inventory::registration(&d.name)?;
    let verify = || {
        inventory::select(&inventory::list()?, &d.name)?;
        ensure!(
            registration == inventory::registration(&d.name)?,
            "WSL registration changed"
        );
        Ok(())
    };
    provision(
        d,
        bundle,
        approved,
        || {
            verify()?;
            let mut cmd = Command::new(inventory::executable()?);
            cmd.args([
                "--distribution",
                &d.name,
                "--cd",
                "~",
                "--exec",
                "/bin/sh",
                "-c",
                INSTALL,
            ]);
            Ok(cmd)
        },
        verify,
        confirm,
    )?;
    eprintln!("Installed Dust {VERSION} in {}", display_text(&d.name));
    Ok(())
}

struct Identity<'a> {
    arch: &'a str,
    uid: u32,
    user: &'a str,
    home: &'a str,
}

impl<'a> Identity<'a> {
    fn parse(line: &'a str) -> Result<Self> {
        let mut fields = line.split(':');
        let arch = fields.next().unwrap_or_default();
        ensure!(
            matches!(arch, "x86_64" | "aarch64"),
            "Missing or unsupported WSL architecture"
        );
        let uid = fields.next().context("Missing Linux UID")?.parse::<u32>()?;
        ensure!(uid != 0, "WSL setup cannot run as root");
        let user = fields.next().context("Missing Linux username")?;
        let home = fields.next().context("Missing Linux home")?;
        ensure!(
            !user.trim().is_empty()
                && home.starts_with('/')
                && home != "/"
                && fields.next().is_none(),
            "Invalid Linux identity"
        );
        Ok(Self {
            arch,
            uid,
            user,
            home,
        })
    }
}

fn payload(bundle: &Path, arch: &str) -> Result<(String, fs::File)> {
    ensure!(
        matches!(arch, "x86_64" | "aarch64"),
        "Unsupported Linux architecture"
    );
    let manifest =
        fs::read_to_string(bundle.join("SHA256SUMS.txt")).context("Missing WSL helper manifest")?;
    let suffix = format!("  {arch}/dust");
    let mut matches = manifest
        .lines()
        .filter_map(|line| line.strip_suffix(&suffix));
    let sum = matches.next().context("Missing WSL helper checksum")?;
    ensure!(
        matches.next().is_none() && sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid WSL helper checksum"
    );
    let file =
        fs::File::open(bundle.join(arch).join("dust")).context("Missing bundled Linux helper")?;
    Ok((sum.to_owned(), file))
}

// Keep one process for inspection and installation. Closing stdin before the
// second confirmation ends the read-only probe without creating any directories.
fn provision(
    d: &Distro,
    bundle: &Path,
    startup: bool,
    launch: impl FnOnce() -> Result<Command>,
    verify: impl Fn() -> Result<()>,
    confirm: impl FnOnce(&str) -> Result<bool>,
) -> Result<()> {
    ensure!(startup, "WSL startup declined");
    let mut child = launch()?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result: Result<()> = (|| {
        verify()?;
        let mut output = BufReader::new(child.stdout.take().unwrap().take(4096));
        let mut line = String::new();
        output.read_line(&mut line)?;
        let identity = Identity::parse(
            line.strip_suffix('\n')
                .context("Cannot verify the Linux user and home directory")?,
        )?;
        let (sum, mut file) = payload(bundle, identity.arch)?;
        let question = format!(
            "Install or update Dust {VERSION} ({}) in {} for {} (uid {}, home {}) at ~/.local/lib/dust/dust?",
            identity.arch, display_text(&d.name), display_text(identity.user), identity.uid, display_text(identity.home)
        );
        ensure!(confirm(&question)?, "WSL setup declined");
        verify()?;
        let mut input = child.stdin.take().unwrap();
        writeln!(input, "{sum}\n{VERSION}")?;
        std::io::copy(&mut file, &mut input)?;
        Ok(())
    })();
    drop(child.stdin.take());
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    ensure!(
        status.success(),
        "WSL setup failed. Check destination ownership, mounts, checksum and helper version."
    );
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
const INSTALL: &str = r#"
set -eu
export PATH=/usr/bin:/bin LC_ALL=C
umask 077
identity() {
    uid=$(id -u)
    user=$(id -un)
    account=$(getent passwd "$uid")
    [ "$(printf '%s\n' "$account" | cut -d: -f1,3,6)" = "$user:$uid:$HOME" ] || exit 1
    printf '%s:%s:%s:%s\n' "$(uname -m)" "$uid" "$user" "$HOME"
}
who=$(identity)
printf '%s\n' "$who"
read -r sum
read -r version
uid=$(id -u)
[ "$uid" != 0 ] && [ "$(identity)" = "$who" ] || exit 1

# Check each ancestor, including bind mounts on the same filesystem.
root=$(findmnt -nro ID -T /)
local_path() {
    [ ! -L "$1" ] && [ "$(findmnt -nro ID -T "$1")" = "$root" ] || exit 1
}
owned() {
    local_path "$1"
    [ "$(stat -c %u "$1")" = "$uid" ] || exit 1
    [ -z "$(find "$1" -maxdepth 0 -perm /022 -print)" ] || exit 1
}
[ "$(pwd -P)" = "$HOME" ] || exit 1
path=$HOME
while [ "$path" != / ]; do
    local_path "$path"
    path=$(dirname "$path")
done
owned .
for dir in .local lib dust; do
    [ ! -L "$dir" ] || exit 1
    if [ ! -e "$dir" ]; then mkdir "$dir"; fi
    owned "$dir"
    cd -P "$dir"
done

# Never execute or replace an unrelated binary. Keep the previous and
# incoming hashes valid across the two atomic renames.
receipt=.dust-sha256
managed() {
    owned "$1"
    [ -f "$1" ] && [ "$(stat -c %h "$1")" = 1 ] || exit 1
}
previous=
[ ! -L dust ] && [ ! -L "$receipt" ] || exit 1
if [ -e dust ]; then
    managed dust
    managed "$receipt"
    previous=$(sha256sum dust)
    grep -Fxq "$previous" "$receipt" || exit 1
elif [ -e "$receipt" ]; then
    # Recover a first install interrupted between the two renames.
    managed "$receipt"
    grep -Eq '^[0-9a-f]{64}  dust$' "$receipt" || exit 1
fi

stage=$(mktemp -d .install.XXXXXXXX)
trap 'rm -f "$stage/dust" "$stage/receipt"; rmdir "$stage"' EXIT
cat > "$stage/dust"
printf '%s  %s\n' "$sum" "$stage/dust" | sha256sum -c --status -
chmod 700 "$stage/dust"
actual=$("$stage/dust" --version)
[ "$actual" = "dust $version" ] || exit 1
[ "$(identity)" = "$who" ] || exit 1
[ "$(pwd -P)" = "$HOME/.local/lib/dust" ] || exit 1
printf '%s\n%s  dust\n' "$previous" "$sum" > "$stage/receipt"
mv -T "$stage/receipt" "$receipt"
mv -T "$stage/dust" dust
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_setup_consent() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        let d = Distro {
            name: "Ubuntu Dev".to_owned(),
            running: true,
        };
        let mut writes_after_decline = 0;
        assert!(provision(
            &d,
            bundle,
            false,
            || {
                writes_after_decline += 1;
                unreachable!()
            },
            || Ok(()),
            |_| unreachable!()
        )
        .is_err());
        assert_eq!(writes_after_decline, 0);
        assert!(payload(bundle, "x86_64").is_err());
        assert!(payload(bundle, "../other").is_err());
        assert!(Identity::parse("x86_64:0:root:/root").is_err());
        assert!(Identity::parse("other:1000:guest:/home/guest").is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wsl_setup_consent_linux() -> Result<()> {
        use std::os::unix::fs::symlink;
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("Skipping WSL setup test because it requires a regular Linux user");
            return Ok(());
        }
        let Some(dir) = crate::wsl::fixture() else {
            return Ok(());
        };
        let home = dir.path();
        let arch = std::env::consts::ARCH;
        let bundle = home.join("helpers");
        let source = bundle.join(arch).join("dust");
        let destination = home.join(".local/lib/dust/dust");
        let manifest = bundle.join("SHA256SUMS.txt");
        fs::create_dir_all(source.parent().unwrap())?;
        let host_version = VERSION;
        let package = |version: &str| -> Result<()> {
            fs::write(&source, format!("#!/bin/sh\necho dust {version}\n"))?;
            let sum = Command::new("sha256sum")
                .current_dir(&bundle)
                .arg(format!("{arch}/dust"))
                .output()?;
            fs::write(&manifest, sum.stdout)?;
            Ok(())
        };
        // The test user may have no passwd entry in a container. Give the
        // shell a disposable passwd home without ever writing to the real one.
        let launch = || {
            let mut cmd = Command::new("/bin/sh");
            let account = r#"
id() { if [ "$1" = -un ]; then echo guest; else /usr/bin/id "$@"; fi; }
getent() { echo "guest:x:$(id -u):1000::$HOME:/bin/sh"; }
"#;
            cmd.env("HOME", home)
                .current_dir(home)
                .args(["-c", &format!("{account}{INSTALL}")]);
            Ok(cmd)
        };
        let d = Distro {
            name: "Ubuntu Dev".into(),
            running: true,
        };
        let run = |yes| {
            provision(
                &d,
                &bundle,
                true,
                launch,
                || Ok(()),
                |question| {
                    assert!(
                        question.contains("guest")
                            && question.contains(VERSION)
                            && question.contains("~/.local/lib/dust/dust")
                    );
                    Ok(yes)
                },
            )
        };
        package(VERSION)?;
        assert!(run(false).is_err());
        assert!(!home.join(".local").exists());
        let outside = home.join("outside");
        fs::create_dir(&outside)?;
        symlink(&outside, home.join(".local"))?;
        assert!(run(true).is_err());
        assert!(fs::read_dir(outside)?.next().is_none());
        fs::remove_file(home.join(".local"))?;
        fs::create_dir_all(destination.parent().unwrap())?;
        fs::write(&destination, "user file")?;
        assert!(run(true).is_err());
        assert_eq!(fs::read_to_string(&destination)?, "user file");
        fs::remove_file(&destination)?;
        run(true)?;
        let output = Command::new(&destination).arg("--version").output()?;
        let line = String::from_utf8(output.stdout)?;
        let installed_version = line.trim().strip_prefix("dust ").unwrap();
        assert_eq!(installed_version, host_version);
        let prior_bytes = fs::read(&destination)?;
        package("0.0.1")?;
        assert!(run(true).is_err());
        package(VERSION)?;
        // Simulate a sender disconnecting partway through the payload.
        let (sum, _) = payload(&bundle, arch)?;
        let mut interrupted = launch()?
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        write!(interrupted.stdin.take().unwrap(), "{sum}\n{VERSION}\n#!")?;
        assert!(!interrupted.wait()?.success());
        assert_eq!(prior_bytes, fs::read(&destination)?);

        fs::write(&source, "wrong checksum")?;
        assert!(run(true).is_err());
        let bytes_after_failed_update = fs::read(&destination)?;
        assert_eq!(prior_bytes, bytes_after_failed_update);
        package(VERSION)?;
        run(true)?;
        Ok(())
    }
}
