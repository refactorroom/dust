use super::wire::display_text;
use anyhow::{bail, ensure, Context, Result};
use std::{collections::HashSet, path::Path, process::Command};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Distro {
    pub name: String,
    pub running: bool,
}

#[cfg(windows)]
pub(super) fn list() -> Result<Vec<Distro>> {
    Ok(list_with_legacy()?.0)
}

#[cfg(windows)]
pub(super) fn list_with_legacy() -> Result<(Vec<Distro>, HashSet<String>)> {
    let snapshot = list_from(&executable()?)?;
    Ok((snapshot.eligible, snapshot.legacy))
}

#[cfg(windows)]
pub(super) fn workloads() -> Result<Vec<String>> {
    Ok(list_from(&executable()?)?.active)
}

#[derive(Debug)]
struct Snapshot {
    eligible: Vec<Distro>,
    legacy: HashSet<String>,
    active: Vec<String>,
}

#[cfg(windows)]
pub(super) fn executable() -> Result<std::path::PathBuf> {
    #[cfg(test)]
    WSL_RESOLUTIONS.set(WSL_RESOLUTIONS.get() + 1);
    let root = std::env::var_os("SystemRoot").context("Windows system directory is unavailable")?;
    let root = Path::new(&root);
    ensure!(
        root.is_absolute(),
        "Windows system directory path is not absolute"
    );
    // Sysnative bypasses filesystem redirection for a 32-bit process on 64-bit Windows.
    #[cfg(target_pointer_width = "32")]
    {
        let native = root.join("Sysnative").join("wsl.exe");
        if native.is_file() {
            return Ok(native);
        }
    }
    Ok(root.join("System32").join("wsl.exe"))
}

#[cfg(test)]
thread_local! {
    pub(super) static WSL_RESOLUTIONS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static INVENTORY_CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn list_from(exe: &Path) -> Result<Snapshot> {
    #[cfg(test)]
    INVENTORY_CALLS.set(INVENTORY_CALLS.get() + 1);

    let query = |args: &[&str]| -> Result<_> {
        let output = Command::new(exe)
            .args(args)
            .output()
            .with_context(|| format!("Could not run {}", display_text(&exe.to_string_lossy())))?;
        ensure!(
            output.status.success(),
            "wsl.exe {} failed with {}",
            args.join(" "),
            output.status
        );
        Ok(output.stdout)
    };
    let all = query(&["--list", "--verbose"])?;
    let running = query(&["--list", "--running", "--quiet"])?;
    parse_snapshot(&all, &running)
}

#[cfg(test)]
fn parse_list(all: &[u8], running: &[u8]) -> Result<Vec<Distro>> {
    Ok(parse_with_legacy(all, running)?.0)
}

#[cfg(test)]
pub(super) fn parse_with_legacy(
    all: &[u8],
    running: &[u8],
) -> Result<(Vec<Distro>, HashSet<String>)> {
    let snapshot = parse_snapshot(all, running)?;
    Ok((snapshot.eligible, snapshot.legacy))
}

fn parse_snapshot(all: &[u8], running: &[u8]) -> Result<Snapshot> {
    let mut legacy = HashSet::new();
    let all = decode(all).context("Invalid encoding in WSL distribution list")?;
    let running = decode(running).context("Invalid encoding in WSL running list")?;
    let mut running_names = HashSet::new();
    for name in running
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        ensure!(
            running_names.insert(name),
            "Duplicate WSL running name {}",
            display_text(name)
        );
    }

    // Global shutdown also affects distributions ineligible for maintenance.
    let mut active: Vec<_> = running_names.iter().map(|s| s.to_string()).collect();
    active.sort();
    let mut rows = all.lines().filter(|line| !line.trim().is_empty());
    if let Some(header) = rows.next() {
        let [_, _, version] = columns(header)?;
        ensure!(
            !version.bytes().all(|byte| byte.is_ascii_digit()),
            "Missing WSL list header"
        );
    }

    let mut defaults = 0;
    let mut seen = HashSet::new();
    let mut distros = Vec::new();
    for row in rows {
        let row = row.trim();
        let row = if let Some(stripped) = row.strip_prefix("* ") {
            defaults += 1;
            ensure!(defaults == 1, "Multiple default distributions in WSL list");
            stripped
        } else {
            row
        };
        let [name, _, version] = columns(row)?;
        ensure!(
            seen.insert(name),
            "Duplicate WSL distribution name {}",
            display_text(name)
        );
        let running = running_names.remove(name);
        match version {
            "2" if !matches!(name, "docker-desktop" | "docker-desktop-data") => {
                distros.push(Distro {
                    name: name.to_owned(),
                    running,
                });
            }
            "1" => {
                legacy.insert(name.to_owned());
            }
            "2" => {}
            _ => bail!(
                "Unrecognized WSL version {} for {}",
                display_text(version),
                display_text(name)
            ),
        }
    }
    ensure!(
        running_names.is_empty(),
        "WSL running names do not match the distribution list"
    );
    Ok(Snapshot {
        eligible: distros,
        legacy,
        active,
    })
}

fn columns(row: &str) -> Result<[&str; 3]> {
    // WSL pads columns with spaces. Single spaces are part of names or localized labels.
    let fields: Vec<_> = row
        .trim()
        .split('\t')
        .flat_map(|field| field.split("  "))
        .map(str::trim)
        .filter(|field| !field.is_empty())
        .collect();
    ensure!(
        fields
            .iter()
            .all(|field| !field.chars().any(char::is_control)),
        "Control character in WSL list row"
    );
    fields
        .try_into()
        .map_err(|_| anyhow::anyhow!("Ambiguous WSL list row {}", display_text(row)))
}

fn decode(bytes: &[u8]) -> Result<String> {
    let bom = bytes.strip_prefix(&[0xff, 0xfe]);
    let output = if bom.is_some() || bytes.contains(&0) {
        let bytes = bom.unwrap_or(bytes);
        let (pairs, trailing) = bytes.as_chunks::<2>();
        ensure!(trailing.is_empty(), "Truncated UTF-16LE code unit");
        let units = pairs.iter().copied().map(u16::from_le_bytes);
        char::decode_utf16(units).collect::<std::result::Result<String, _>>()?
    } else {
        let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        std::str::from_utf8(bytes)?.to_owned()
    };
    ensure!(!output.contains('\0'), "Unexpected NUL in WSL output");
    Ok(output)
}

pub(super) fn select(ds: &[Distro], name: &str) -> Result<Distro> {
    ds.iter()
        .find(|distro| distro.name == name)
        .cloned()
        .with_context(|| format!("No eligible WSL distribution named {}", display_text(name)))
}

// Lxss registrations are per Windows user. Names can be reused after unregistering.
#[cfg(windows)]
pub(super) fn registration(name: &str) -> Result<String> {
    let registrations = registrations(&HashSet::new())?;
    let mut found = registrations.into_iter().filter(|reg| reg.name == name);
    let registration = found.next().context("Cannot verify WSL registration")?;
    ensure!(found.next().is_none(), "Ambiguous WSL registration");
    Ok(registration.id)
}

pub(super) struct Registration {
    pub name: String,
    pub id: String,
    // Ok(None) is a confirmed WSL 1 registration without an explicit disk.
    pub path: Result<Option<String>>,
}

pub(super) fn disk_path(
    legacy: bool,
    base: Result<Option<String>>,
    file: Result<Option<String>>,
) -> Result<Option<String>> {
    let file = file?;
    if legacy && file.is_none() {
        return Ok(None);
    }
    let base = base?.context("Missing BasePath")?;
    let file = file.as_deref().unwrap_or("ext4.vhdx");
    let drive = base.strip_prefix(r"\\?\").unwrap_or(&base);
    ensure!(
        drive
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && drive.get(1..3) == Some(r":\"),
        "Invalid absolute BasePath"
    );
    ensure!(!file.contains(['/', '\\', ':']), "Invalid disk name");
    Ok(Some(format!(
        r"{}\{}",
        base.strip_suffix('\\').unwrap_or(&base),
        file
    )))
}

#[cfg(windows)]
pub(super) fn registrations(legacy: &HashSet<String>) -> Result<Vec<Registration>> {
    use std::ptr::{null, null_mut};
    use windows_sys::{
        core::w,
        Win32::{
            Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS},
            System::Registry::*,
        },
    };
    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: this wrapper owns one successfully opened registry handle.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
    let mut key = null_mut();
    // SAFETY: constant NUL-terminated key and writable output handle.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Lxss"),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    ensure!(
        status == ERROR_SUCCESS,
        "Cannot open WSL registrations ({status})"
    );
    let key = Key(key);
    let mut registrations = Vec::new();
    for index in 0.. {
        let mut id = [0u16; 256];
        let mut len = id.len() as u32;
        // SAFETY: live handle and writable buffer sized in UTF-16 units.
        let status = unsafe {
            RegEnumKeyExW(
                key.0,
                index,
                id.as_mut_ptr(),
                &mut len,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        ensure!(
            status == ERROR_SUCCESS,
            "Cannot enumerate WSL registrations ({status})"
        );
        let read = |field: *const u16| -> Result<Option<String>> {
            let mut value = vec![0u16; 32768];
            let mut size = std::mem::size_of_val(&*value) as u32;
            // SAFETY: terminated subkey and static field name, byte-sized output.
            let status = unsafe {
                RegGetValueW(
                    key.0,
                    id.as_ptr(),
                    field,
                    RRF_RT_REG_SZ,
                    null_mut(),
                    value.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            if status == windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            ensure!(
                status == ERROR_SUCCESS && size.is_multiple_of(2),
                "Invalid registration value"
            );
            let units = value[..size as usize / 2]
                .strip_suffix(&[0])
                .context("Missing terminator")?;
            ensure!(!units.contains(&0), "Embedded terminator");
            Ok(Some(String::from_utf16(units)?))
        };
        let name = read(w!("DistributionName"))
            .ok()
            .flatten()
            .unwrap_or_default();
        let path = disk_path(
            legacy.contains(&name),
            read(w!("BasePath")),
            read(w!("VhdFileName")),
        );
        registrations.push(Registration {
            id: String::from_utf16(&id[..len as usize])?,
            name,
            path,
        });
    }
    Ok(registrations)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::fs;

    fn names(parsed: &[Distro]) -> Vec<&str> {
        parsed.iter().map(|distro| distro.name.as_str()).collect()
    }

    #[test]
    fn inventory_names() {
        let all = "  名前               状態        バージョン\r\n* Ubuntu Dev        停止中      2\r\n  日本語            実行中      2\r\n  docker-desktop    実行中      2\r\n  docker-desktop-data    停止中  2\r\n  古い環境          実行中      1\r\n";
        let running = "\u{feff}日本語\r\ndocker-desktop\r\n古い環境\r\n";
        let running: Vec<u8> = running.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let snapshot = parse_snapshot(all.as_bytes(), &running).unwrap();
        assert_eq!(snapshot.active, ["docker-desktop", "古い環境", "日本語"]);
        let parsed = snapshot.eligible;
        assert_eq!(names(&parsed), ["Ubuntu Dev", "日本語"]);
        assert!(!parsed[0].running);
        assert!(select(&parsed, "missing").is_err());
        assert!(parsed[1].running);
        assert!(select(&parsed, "ubuntu dev").is_err());
        let error = select(&parsed, "missing\u{202e}\nConfirm").unwrap_err();
        assert!(error.to_string().contains("missing\\u{202e}\\u{a}Confirm"));
    }

    #[test]
    fn inventory_names_reject_ambiguous_rows() {
        let ambiguous = b"  NAME       STATE    VERSION\n  Ubuntu  Dev     Running  2\n";
        let error = parse_list(ambiguous, b"Ubuntu  Dev\n").unwrap_err();
        assert!(error.to_string().contains("Ambiguous WSL list row"));

        let duplicate =
            b"  NAME       STATE    VERSION\n* Ubuntu     Stopped  2\n  Ubuntu     Running  2\n";
        assert!(parse_list(duplicate, b"Ubuntu\n").is_err());
        let row = b"  NAME       STATE    VERSION\n  Ubuntu Dev     Running  2\n";
        assert!(parse_list(row, b"Ubuntu\n").is_err());
        assert!(parse_list(row, b"").is_ok());
        assert!(parse_list(
            b"  NAME       STATE    VERSION\n  Ubuntu     Running  ?\n",
            b""
        )
        .is_err());
    }

    #[test]
    fn inventory_names_decode_unmarked_utf16le() {
        let all = "  NOM    ÉTAT    VERSION\r\n* Debian    Arrêtée    2\r\n";
        let all: Vec<u8> = all.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(names(&parse_list(&all, b"").unwrap()), ["Debian"]);
        assert!(parse_list(&all[..all.len() - 1], b"").is_err());
    }

    #[test]
    fn inventory_names_missing_executable() {
        let temp = tempfile::tempdir().unwrap();
        let error = list_from(&temp.path().join("wsl.exe")).unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::NotFound,
        );
    }

    #[test]
    fn inventory_names_native_all_makes_no_inventory_calls() {
        const CHILD_ROOT: &str = "DUST_TEST_NATIVE_ALL_ROOT";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let root = Path::new(&root);
            let config = root.join("dust.toml");
            let args = crate::cli::Cli::try_parse_from([
                std::ffi::OsStr::new("dust"),
                std::ffi::OsStr::new("--all"),
                std::ffi::OsStr::new("--dry-run"),
                std::ffi::OsStr::new("--config"),
                config.as_os_str(),
                std::ffi::OsStr::new("--projects"),
                root.as_os_str(),
            ])
            .unwrap();

            assert!(list_from(&root.join("missing-wsl.exe")).is_err());
            assert_eq!(INVENTORY_CALLS.replace(0), 1);
            crate::run(args).unwrap();
            assert_eq!(INVENTORY_CALLS.get(), 0);
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let project = root.join("native-dry-run-fixture");
        let artifact = project.join("target/debug/blob.rlib");
        fs::create_dir_all(artifact.parent().unwrap()).unwrap();
        fs::write(&artifact, b"native fixture").unwrap();
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        fs::write(root.join("dust.toml"), "").unwrap();

        // A child gives the native scan temporary home and cache paths without mutating
        // the environment of other concurrently executing tests.
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "wsl::inventory::tests::inventory_names_native_all_makes_no_inventory_calls",
                "--nocapture",
            ])
            .env(CHILD_ROOT, root)
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("LOCALAPPDATA", root)
            .env("XDG_CACHE_HOME", root)
            .env("PATH", "")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(stdout.contains("native-dry-run-fixture"), "{stdout}");
        assert!(stdout.contains("Dry-Run"), "{stdout}");
        assert_eq!(fs::read(artifact).unwrap(), b"native fixture");
    }
}
