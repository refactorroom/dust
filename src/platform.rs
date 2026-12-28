use std::borrow::Cow;
use std::path::{Path, PathBuf};

const MACOS_BLOCKED_PREFIXES: &[&str] = &["/System", "/Applications", "/usr"];

const LINUX_BLOCKED_PREFIXES: &[&str] = &[
    "/usr", "/etc", "/var", "/boot", "/bin", "/sbin", "/lib", "/proc", "/sys",
];

const WINDOWS_BLOCKED_DIRS: &[&str] = &[
    r"c:\windows",
    r"c:\program files",
    r"c:\program files (x86)",
    r"c:\programdata",
];

#[cfg_attr(not(windows), allow(dead_code))]
const DEFAULT_WINDOWS_PATHEXT: &[&str] = &[".exe", ".cmd", ".bat", ".com"];

fn strip_verbatim_prefix(path_str: &str) -> Cow<'_, str> {
    if let Some(rest) = path_str.strip_prefix(r"\\?\UNC\") {
        Cow::Owned(format!(r"\\{rest}"))
    } else if let Some(rest) = path_str.strip_prefix(r"\\?\") {
        Cow::Borrowed(rest)
    } else {
        Cow::Borrowed(path_str)
    }
}

/// Normalizes a path for cross-platform safety comparisons by stripping Windows `\\?\` verbatim prefixes.
pub fn normalize_for_comparison(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(s) => match strip_verbatim_prefix(s) {
            Cow::Borrowed(stripped) if stripped.len() == s.len() => path.to_path_buf(),
            Cow::Borrowed(stripped) => PathBuf::from(stripped),
            Cow::Owned(owned) => PathBuf::from(owned),
        },
        None => path.to_path_buf(),
    }
}

/// Returns `true` if `path` is on the hardcoded macOS safety blocklist.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn is_blocked_macos_path(path: &Path) -> bool {
    path == Path::new("/")
        || MACOS_BLOCKED_PREFIXES
            .iter()
            .any(|prefix| path.starts_with(prefix))
}

/// Returns `true` if `path` is on the hardcoded Linux safety blocklist.
#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
pub fn is_blocked_linux_path(path: &Path) -> bool {
    path == Path::new("/")
        || LINUX_BLOCKED_PREFIXES
            .iter()
            .any(|prefix| path.starts_with(prefix))
}

/// Returns `true` if `path_str` is a Windows drive root or on the hardcoded Windows safety blocklist.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn is_blocked_windows_str(path_str: &str) -> bool {
    let stripped = strip_verbatim_prefix(path_str);
    let normalized = stripped.replace('/', "\\");
    let trimmed = normalized.trim_end_matches('\\');

    if trimmed.is_empty() {
        return true;
    }

    let bytes = trimmed.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }

    let lower = trimmed.to_ascii_lowercase();
    WINDOWS_BLOCKED_DIRS.iter().any(|blocked| {
        lower == *blocked
            || (lower.starts_with(blocked) && lower.as_bytes().get(blocked.len()) == Some(&b'\\'))
    })
}

#[cfg(windows)]
fn dir_is_case_sensitive(dir: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileCaseSensitiveInfo, GetFileInformationByHandleEx, FILE_CASE_SENSITIVE_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
    };

    const FILE_CS_FLAG_CASE_SENSITIVE_DIR: u32 = 1;

    let Ok(file) = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
    else {
        return false;
    };
    let mut info = FILE_CASE_SENSITIVE_INFO::default();
    // SAFETY: `file.as_raw_handle()` is a valid open directory handle for the duration of this
    // call, and `info` is a properly sized `FILE_CASE_SENSITIVE_INFO` buffer.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as _,
            FileCaseSensitiveInfo,
            (&raw mut info).cast(),
            std::mem::size_of::<FILE_CASE_SENSITIVE_INFO>() as u32,
        )
    };
    ok != 0 && (info.Flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR != 0)
}

#[cfg(windows)]
fn windows_prefixes_equal(
    a: std::path::PrefixComponent<'_>,
    b: std::path::PrefixComponent<'_>,
) -> bool {
    use std::path::Prefix;

    match (a.kind(), b.kind()) {
        (
            Prefix::Disk(d1) | Prefix::VerbatimDisk(d1),
            Prefix::Disk(d2) | Prefix::VerbatimDisk(d2),
        ) => d1.eq_ignore_ascii_case(&d2),
        (
            Prefix::UNC(s1, sh1) | Prefix::VerbatimUNC(s1, sh1),
            Prefix::UNC(s2, sh2) | Prefix::VerbatimUNC(s2, sh2),
        ) => {
            s1.as_encoded_bytes()
                .eq_ignore_ascii_case(s2.as_encoded_bytes())
                && sh1
                    .as_encoded_bytes()
                    .eq_ignore_ascii_case(sh2.as_encoded_bytes())
        }
        _ => a
            .as_os_str()
            .as_encoded_bytes()
            .eq_ignore_ascii_case(b.as_os_str().as_encoded_bytes()),
    }
}

/// Checks whether `path` starts with `prefix` using OS-native path identity semantics.
///
/// On Unix this compares raw `OsStr` byte components without lossy UTF-8 conversion.
/// On Windows this strips `\\?\` verbatim prefixes and compares ASCII case-insensitively
/// unless the parent directory is marked case-sensitive.
#[allow(dead_code)]
pub(crate) fn path_starts_with_os(path: &Path, prefix: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Component;

        let norm_path = normalize_for_comparison(path);
        let norm_prefix = normalize_for_comparison(prefix);

        let mut path_comps = norm_path.components();
        let mut acc = PathBuf::new();

        for p_comp in norm_prefix.components() {
            let Some(a_comp) = path_comps.next() else {
                return false;
            };
            let matched = match (a_comp, p_comp) {
                (Component::Prefix(a_pre), Component::Prefix(p_pre)) => {
                    windows_prefixes_equal(a_pre, p_pre)
                }
                (Component::RootDir, Component::RootDir)
                | (Component::CurDir, Component::CurDir)
                | (Component::ParentDir, Component::ParentDir) => true,
                (Component::Normal(a_seg), Component::Normal(p_seg)) => {
                    if !acc.as_os_str().is_empty() && dir_is_case_sensitive(&acc) {
                        a_seg == p_seg
                    } else {
                        a_seg
                            .as_encoded_bytes()
                            .eq_ignore_ascii_case(p_seg.as_encoded_bytes())
                    }
                }
                _ => false,
            };
            if !matched {
                return false;
            }
            acc.push(p_comp.as_os_str());
        }
        true
    }

    #[cfg(not(windows))]
    {
        path.starts_with(prefix)
    }
}

fn paths_equal_os(a: &Path, b: &Path) -> bool {
    let a = strip_trailing_separators(a);
    let b = strip_trailing_separators(b);
    path_starts_with_os(&a, &b) && path_starts_with_os(&b, &a)
}

/// Returns `true` if `canonical` is a filesystem root or on the current OS's hardcoded system blocklist
/// (excluding the exact `$HOME` / `%USERPROFILE%` check).
pub fn is_blocked_system_path(canonical: &Path) -> bool {
    let normalized = normalize_for_comparison(canonical);

    #[cfg(target_os = "macos")]
    {
        is_blocked_macos_path(&normalized)
    }

    #[cfg(target_os = "linux")]
    {
        is_blocked_linux_path(&normalized)
    }

    #[cfg(windows)]
    {
        match normalized.to_str() {
            Some(s) => is_blocked_windows_str(s),
            None => true,
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        is_blocked_linux_path(&normalized)
    }
}

/// Returns `true` if `canonical` is on the current OS's safety blocklist or equals the user's home directory.
pub fn is_blocked_path(canonical: &Path) -> bool {
    let normalized = normalize_for_comparison(canonical);

    if is_blocked_system_path(&normalized) {
        return true;
    }

    if let Some(home) = dirs::home_dir() {
        let norm_home = normalize_for_comparison(&home);
        if paths_equal_os(&normalized, &norm_home) {
            return true;
        }
        if let Ok(canon_home) = std::fs::canonicalize(&home) {
            let norm_canon_home = normalize_for_comparison(&canon_home);
            if paths_equal_os(&normalized, &norm_canon_home) {
                return true;
            }
        }
    }

    false
}

/// Strips trailing path separators while preserving filesystem and drive roots.
pub fn strip_trailing_separators(path: &Path) -> PathBuf {
    let Some(s) = path.to_str() else {
        return path.components().collect();
    };
    if s.is_empty() {
        return PathBuf::new();
    }

    let stripped = s.trim_end_matches(std::path::is_separator);
    if stripped.is_empty() {
        let first = s.chars().next().unwrap_or(std::path::MAIN_SEPARATOR);
        return PathBuf::from(first.to_string());
    }

    let bytes = stripped.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && s.len() > 2 {
        return PathBuf::from(&s[..3]);
    }
    if let Some(rest) = stripped.strip_prefix(r"\\?\") {
        let rest_bytes = rest.as_bytes();
        if rest_bytes.len() == 2
            && rest_bytes[0].is_ascii_alphabetic()
            && rest_bytes[1] == b':'
            && s.len() > stripped.len()
        {
            return PathBuf::from(&s[..stripped.len() + 1]);
        }
    }

    PathBuf::from(stripped)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_pathext(pathext: Option<&str>) -> Vec<String> {
    let parsed: Vec<String> = pathext
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|ext| !ext.is_empty())
        .map(|ext| {
            let lower = ext.to_ascii_lowercase();
            if lower.starts_with('.') {
                lower
            } else {
                format!(".{lower}")
            }
        })
        .collect();

    if parsed.is_empty() {
        DEFAULT_WINDOWS_PATHEXT
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    } else {
        parsed
    }
}

#[cfg(windows)]
fn is_executable_file_with_exts(path: &Path, exts: &[String]) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let dotted = format!(".{}", ext.to_ascii_lowercase());
    exts.iter().any(|allowed| allowed == &dotted)
}

/// Returns `true` if `path` is an existing executable file on the current platform.
pub fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
            .unwrap_or(false)
    }

    #[cfg(windows)]
    {
        let pathext_env = std::env::var("PATHEXT").ok();
        let exts = parse_pathext(pathext_env.as_deref());
        is_executable_file_with_exts(path, &exts)
    }

    #[cfg(not(any(unix, windows)))]
    {
        std::fs::metadata(path)
            .map(|meta| meta.is_file())
            .unwrap_or(false)
    }
}

#[cfg(windows)]
fn resolve_windows_candidate(base: &Path, exts: &[String]) -> Option<PathBuf> {
    if is_executable_file_with_exts(base, exts) {
        return Some(base.to_path_buf());
    }
    for ext in exts {
        let mut candidate = base.as_os_str().to_os_string();
        candidate.push(ext);
        let candidate_path = PathBuf::from(candidate);
        if is_executable_file_with_exts(&candidate_path, exts) {
            return Some(candidate_path);
        }
    }
    None
}

/// Resolves `cmd` to an executable path on `PATH` (or directly if it contains a path separator),
/// including Windows `PATHEXT` shims such as `.exe`, `.cmd`, and `.bat`.
pub fn resolve_command_path(cmd: &str) -> Option<PathBuf> {
    if cmd.is_empty() {
        return None;
    }

    let cmd_path = Path::new(cmd);

    #[cfg(windows)]
    {
        let pathext_env = std::env::var("PATHEXT").ok();
        let exts = parse_pathext(pathext_env.as_deref());
        if cmd_path.components().count() > 1 {
            return resolve_windows_candidate(cmd_path, &exts);
        }
        let path_var = std::env::var_os("PATH")?;
        std::env::split_paths(&path_var)
            .find_map(|dir| resolve_windows_candidate(&dir.join(cmd), &exts))
    }

    #[cfg(not(windows))]
    {
        if cmd_path.components().count() > 1 {
            return is_executable_file(cmd_path).then(|| cmd_path.to_path_buf());
        }
        let path_var = std::env::var_os("PATH")?;
        std::env::split_paths(&path_var).find_map(|dir| {
            let candidate = dir.join(cmd);
            is_executable_file(&candidate).then_some(candidate)
        })
    }
}

#[cfg(any(windows, test))]
fn windows_explorer_select_arg(path: &Path) -> std::io::Result<std::ffi::OsString> {
    if path.as_os_str().as_encoded_bytes().contains(&b'"') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path contains double quote and cannot be passed to explorer /select",
        ));
    }
    let mut arg = std::ffi::OsString::from("/select,\"");
    arg.push(path.as_os_str());
    arg.push("\"");
    Ok(arg)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn can_reveal_linux_with(
    xdg_open: Option<&Path>,
    display: Option<&std::ffi::OsStr>,
    wayland_display: Option<&std::ffi::OsStr>,
) -> bool {
    xdg_open.is_some()
        && (display.is_some_and(|v| !v.is_empty())
            || wayland_display.is_some_and(|v| !v.is_empty()))
}

/// Returns `true` when revealing paths in the OS file manager is available in this environment.
#[allow(dead_code)]
pub fn can_reveal_in_file_manager() -> bool {
    #[cfg(target_os = "macos")]
    {
        resolve_command_path("open").is_some()
    }

    #[cfg(windows)]
    {
        resolve_command_path("explorer.exe").is_some()
    }

    #[cfg(target_os = "linux")]
    {
        let xdg_open = resolve_command_path("xdg-open");
        let display = std::env::var_os("DISPLAY");
        let wayland_display = std::env::var_os("WAYLAND_DISPLAY");
        can_reveal_linux_with(
            xdg_open.as_deref(),
            display.as_deref(),
            wayland_display.as_deref(),
        )
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        false
    }
}

/// Reveals `path` in the OS file manager without blocking or inheriting terminal stdio.
///
/// # Errors
/// Returns an [`std::io::Error`] if the platform file-manager command cannot be spawned.
pub fn reveal_in_file_manager(path: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    use std::process::{Command, Stdio};

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        let target = if path.is_dir() {
            path
        } else {
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(path)
        };
        Command::new("xdg-open")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let raw_arg = windows_explorer_select_arg(path)?;
        Command::new("explorer")
            .raw_arg(raw_arg)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = path;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "reveal in file manager is unsupported on this platform",
        ))
    }
}

/// Removes a symlink (or Windows directory symlink / junction) without following it.
pub fn remove_symlink_path(link_path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

        let meta = std::fs::symlink_metadata(link_path)?;
        if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
            std::fs::remove_dir(link_path)
        } else {
            std::fs::remove_file(link_path).or_else(|err| {
                if err.kind() == std::io::ErrorKind::PermissionDenied {
                    std::fs::remove_dir(link_path)
                } else {
                    Err(err)
                }
            })
        }
    }

    #[cfg(not(windows))]
    {
        std::fs::remove_file(link_path)
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn resolve_xdg_dir(value: Option<std::ffi::OsString>, home: &Path, default_rel: &str) -> PathBuf {
    value
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(default_rel))
}

/// Returns `$XDG_CACHE_HOME` when set to a non-empty absolute path, otherwise `home/.cache`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn xdg_cache_home(home: &Path) -> PathBuf {
    resolve_xdg_dir(std::env::var_os("XDG_CACHE_HOME"), home, ".cache")
}

/// Returns `$XDG_DATA_HOME` when set to a non-empty absolute path, otherwise `home/.local/share`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn xdg_data_home(home: &Path) -> PathBuf {
    resolve_xdg_dir(std::env::var_os("XDG_DATA_HOME"), home, ".local/share")
}

#[cfg(windows)]
pub fn windows_local_app_data(_home: &Path) -> PathBuf {
    dirs::data_local_dir().unwrap_or_default()
}

/// Returns the platform-appropriate fallback Go build cache directory.
pub fn go_cache_fallback(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("Caches").join("go-build")
    }
    #[cfg(target_os = "linux")]
    {
        xdg_cache_home(home).join("go-build")
    }
    #[cfg(windows)]
    {
        windows_local_app_data(home).join("go-build")
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        home.join(".cache").join("go-build")
    }
}

/// Returns the platform-appropriate fallback npm cache directory.
pub fn npm_cache_fallback(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        windows_local_app_data(home).join("npm-cache")
    }
    #[cfg(not(windows))]
    {
        home.join(".npm")
    }
}

/// Returns the platform-appropriate fallback pnpm store directory.
pub fn pnpm_store_fallback(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("pnpm").join("store")
    }
    #[cfg(target_os = "linux")]
    {
        xdg_data_home(home).join("pnpm").join("store")
    }
    #[cfg(windows)]
    {
        windows_local_app_data(home).join("pnpm").join("store")
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        home.join(".local/share").join("pnpm").join("store")
    }
}

/// Returns the platform-appropriate fallback Yarn cache directory.
pub fn yarn_cache_fallback(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("Caches").join("Yarn")
    }
    #[cfg(target_os = "linux")]
    {
        xdg_cache_home(home).join("yarn")
    }
    #[cfg(windows)]
    {
        windows_local_app_data(home).join("Yarn").join("Cache")
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        home.join(".cache").join("yarn")
    }
}

/// Returns the platform-appropriate fallback pip cache directory.
pub fn pip_cache_fallback(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("Caches").join("pip")
    }
    #[cfg(target_os = "linux")]
    {
        xdg_cache_home(home).join("pip")
    }
    #[cfg(windows)]
    {
        windows_local_app_data(home).join("pip").join("Cache")
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        home.join(".cache").join("pip")
    }
}

/// Returns the platform-appropriate fallback uv cache directory.
pub fn uv_cache_fallback(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("Caches").join("uv")
    }
    #[cfg(target_os = "linux")]
    {
        xdg_cache_home(home).join("uv")
    }
    #[cfg(windows)]
    {
        windows_local_app_data(home).join("uv").join("cache")
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        home.join(".cache").join("uv")
    }
}

/// Returns the platform-appropriate fallback Poetry cache directory.
pub fn poetry_cache_fallback(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("Caches").join("pypoetry")
    }
    #[cfg(target_os = "linux")]
    {
        xdg_cache_home(home).join("pypoetry")
    }
    #[cfg(windows)]
    {
        windows_local_app_data(home).join("pypoetry").join("Cache")
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        home.join(".cache").join("pypoetry")
    }
}

/// Returns the platform-appropriate fallback Flutter/Dart pub-cache directory.
pub fn pub_cache_fallback(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        windows_local_app_data(home).join("Pub").join("Cache")
    }
    #[cfg(not(windows))]
    {
        home.join(".pub-cache")
    }
}

/// Returns the platform-appropriate fallback Bun install cache directory.
pub fn bun_cache_fallback(home: &Path) -> PathBuf {
    home.join(".bun").join("install").join("cache")
}

/// Returns the platform-appropriate fallback Deno cache directory (`DENO_DIR`).
pub fn deno_cache_fallback(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("Caches").join("deno")
    }
    #[cfg(target_os = "linux")]
    {
        xdg_cache_home(home).join("deno")
    }
    #[cfg(windows)]
    {
        windows_local_app_data(home).join("deno")
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        home.join(".cache").join("deno")
    }
}

#[cfg(test)]
pub mod test_helpers {
    use std::path::Path;

    pub fn create_dir_symlink(original: &Path, link: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(original, link)
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(original, link)
        }
    }

    #[allow(dead_code)]
    pub fn create_file_symlink(original: &Path, link: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(original, link)
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(original, link)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn strip_trailing_separators_preserves_root_and_strips_suffixes() {
        assert_eq!(
            strip_trailing_separators(Path::new("/")),
            PathBuf::from("/")
        );
        assert_eq!(
            strip_trailing_separators(Path::new("/tmp/foo///")),
            PathBuf::from("/tmp/foo")
        );
        assert_eq!(
            strip_trailing_separators(Path::new("///")),
            PathBuf::from("/")
        );
        assert_eq!(
            strip_trailing_separators(Path::new(r"C:\")),
            PathBuf::from(r"C:\")
        );
        assert_eq!(
            strip_trailing_separators(Path::new("C:/")),
            PathBuf::from("C:/")
        );
        assert_eq!(
            strip_trailing_separators(Path::new(r"\\?\C:\")),
            PathBuf::from(r"\\?\C:\")
        );
        assert_eq!(
            strip_trailing_separators(Path::new(r"\\?\C:/")),
            PathBuf::from(r"\\?\C:/")
        );
        assert_eq!(strip_trailing_separators(Path::new("")), PathBuf::from(""));
    }

    #[test]
    fn normalize_for_comparison_strips_windows_verbatim_prefix() {
        assert_eq!(
            normalize_for_comparison(Path::new(r"\\?\C:\Users\dev\cache")),
            PathBuf::from(r"C:\Users\dev\cache")
        );
        assert_eq!(
            normalize_for_comparison(Path::new(r"\\?\UNC\server\share\dir")),
            PathBuf::from(r"\\server\share\dir")
        );
        assert_eq!(
            normalize_for_comparison(Path::new("/Users/dev/cache")),
            PathBuf::from("/Users/dev/cache")
        );
    }

    #[test]
    fn windows_blocklist_and_verbatim_prefix_logic() {
        assert!(is_blocked_windows_str(r"\\?\C:\Windows\System32"));
        assert!(is_blocked_windows_str(r"C:\Program Files\App"));
        assert!(is_blocked_windows_str(r"C:\Program Files (x86)\Tool"));
        assert!(is_blocked_windows_str(r"c:\programdata\pkg"));
        assert!(is_blocked_windows_str(r"c:\"));
        assert!(is_blocked_windows_str(r"D:\"));
        assert!(is_blocked_windows_str(r"\\?\C:\"));
        assert!(!is_blocked_windows_str(
            r"C:\Users\dev\AppData\Local\npm-cache"
        ));
        assert!(!is_blocked_windows_str(r"C:\WindowsCustom\cache"));
    }

    #[test]
    fn linux_blocklist_rejects_system_dirs() {
        assert!(is_blocked_linux_path(Path::new("/")));
        assert!(is_blocked_linux_path(Path::new("/etc")));
        assert!(is_blocked_linux_path(Path::new("/usr/local")));
        assert!(is_blocked_linux_path(Path::new("/var/log")));
        assert!(is_blocked_linux_path(Path::new("/boot")));
        assert!(is_blocked_linux_path(Path::new("/bin")));
        assert!(is_blocked_linux_path(Path::new("/sbin")));
        assert!(is_blocked_linux_path(Path::new("/lib")));
        assert!(is_blocked_linux_path(Path::new("/proc/1")));
        assert!(is_blocked_linux_path(Path::new("/sys/class")));
        assert!(!is_blocked_linux_path(Path::new("/home/dev/.cache")));
    }

    #[test]
    fn macos_blocklist_rejects_system_dirs() {
        assert!(is_blocked_macos_path(Path::new("/")));
        assert!(is_blocked_macos_path(Path::new("/System")));
        assert!(is_blocked_macos_path(Path::new("/System/Library")));
        assert!(is_blocked_macos_path(Path::new("/Applications")));
        assert!(is_blocked_macos_path(Path::new("/usr/local")));
        assert!(!is_blocked_macos_path(Path::new(
            "/Users/dev/Library/Caches"
        )));
    }

    #[test]
    fn is_blocked_path_rejects_current_user_home() {
        if let Some(home) = dirs::home_dir() {
            assert!(is_blocked_path(&home));
        }
    }

    #[test]
    fn parse_pathext_normalizes_and_falls_back_to_defaults() {
        assert_eq!(
            parse_pathext(Some(".COM;.EXE;BAT;;.CMD")),
            vec![".com", ".exe", ".bat", ".cmd"]
        );
        assert_eq!(parse_pathext(None), vec![".exe", ".cmd", ".bat", ".com"]);
        assert_eq!(
            parse_pathext(Some("  ")),
            vec![".exe", ".cmd", ".bat", ".com"]
        );
    }

    #[test]
    fn cache_fallbacks_resolve_under_expected_platform_paths() {
        let home = Path::new("/tmp/fake-home");
        assert!(go_cache_fallback(home).ends_with("go-build"));
        assert!(pnpm_store_fallback(home).ends_with("store"));
        assert!(!npm_cache_fallback(home).as_os_str().is_empty());
        assert!(!yarn_cache_fallback(home).as_os_str().is_empty());
        assert!(pip_cache_fallback(home)
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("pip")
                || n.to_string_lossy().eq_ignore_ascii_case("Cache")));
        assert!(uv_cache_fallback(home)
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("uv")
                || n.to_string_lossy().eq_ignore_ascii_case("cache")));
        assert!(poetry_cache_fallback(home)
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("pypoetry")
                || n.to_string_lossy().eq_ignore_ascii_case("Cache")));
        assert!(pub_cache_fallback(home)
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(".pub-cache")
                || n.to_string_lossy().eq_ignore_ascii_case("Cache")));
        assert!(bun_cache_fallback(home).ends_with("cache"));
        assert!(deno_cache_fallback(home).ends_with("deno"));
    }

    #[test]
    fn resolve_xdg_dir_rejects_relative_and_empty_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let custom_abs = tmp.path().join("custom-cache");
        assert_eq!(
            resolve_xdg_dir(Some(custom_abs.as_os_str().to_os_string()), &home, ".cache"),
            custom_abs
        );
        assert_eq!(
            resolve_xdg_dir(
                Some(std::ffi::OsString::from("relative/cache")),
                &home,
                ".cache"
            ),
            home.join(".cache")
        );
        assert_eq!(
            resolve_xdg_dir(Some(std::ffi::OsString::from("")), &home, ".cache"),
            home.join(".cache")
        );
        assert_eq!(
            resolve_xdg_dir(None, &home, ".local/share"),
            home.join(".local/share")
        );
    }

    #[test]
    fn resolve_command_path_returns_executable_path_or_none() {
        assert!(resolve_command_path("").is_none());
        assert!(resolve_command_path("definitely_nonexistent_dust_binary_xyz").is_none());

        #[cfg(unix)]
        {
            let resolved = resolve_command_path("sh").expect("sh should resolve on Unix");
            assert!(resolved.is_file());
        }
        #[cfg(windows)]
        {
            let resolved = resolve_command_path("cmd").expect("cmd should resolve on Windows");
            assert!(resolved.is_file());
        }
    }

    #[test]
    fn windows_explorer_select_arg_quotes_path_and_rejects_double_quotes() {
        let with_spaces = Path::new(r"C:\Users\Dev User\my project\target");
        assert_eq!(
            windows_explorer_select_arg(with_spaces).unwrap(),
            std::ffi::OsStr::new(r#"/select,"C:\Users\Dev User\my project\target""#)
        );

        let with_quote = Path::new(r#"C:\Users\bad"path\target"#);
        let err = windows_explorer_select_arg(with_quote).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[cfg(windows)]
    #[test]
    fn windows_path_starts_with_os_handles_case_verbatim_thai_and_case_sensitive_dirs() {
        // ASCII case-insensitive + component boundary.
        assert!(path_starts_with_os(
            Path::new(r"C:\Users\Dev\Workspace\Proj\target"),
            Path::new(r"c:\users\dev\workspace\proj")
        ));
        assert!(!path_starts_with_os(
            Path::new(r"C:\Users\Dev\proj-extra\target"),
            Path::new(r"C:\Users\Dev\proj")
        ));

        // \\?\ and \\?\UNC\ verbatim prefixes.
        assert!(path_starts_with_os(
            Path::new(r"\\?\C:\Users\Dev\Proj\target"),
            Path::new(r"c:\users\dev\proj")
        ));
        assert!(path_starts_with_os(
            Path::new(r"\\?\UNC\Server\Share\Workspace\app"),
            Path::new(r"\\server\share\workspace")
        ));

        // Thai-character paths alongside ASCII case-insensitivity.
        assert!(path_starts_with_os(
            Path::new(r"\\?\C:\Users\Dev\โปรเจกต์\target"),
            Path::new(r"c:\users\dev\โปรเจกต์")
        ));
        assert!(!path_starts_with_os(
            Path::new(r"C:\Users\Dev\โปรเจกต์2\target"),
            Path::new(r"C:\Users\Dev\โปรเจกต์")
        ));

        // Case-sensitive NTFS directory (when enabled by host).
        let tmp = tempfile::tempdir().unwrap();
        let cs_dir = tmp.path().join("cs_dir");
        std::fs::create_dir(&cs_dir).unwrap();
        assert!(!dir_is_case_sensitive(&cs_dir));

        let enabled = std::process::Command::new("fsutil")
            .args(["file", "setCaseSensitiveInfo"])
            .arg(&cs_dir)
            .arg("enable")
            .output()
            .is_ok_and(|out| out.status.success());
        if enabled && dir_is_case_sensitive(&cs_dir) {
            assert!(!path_starts_with_os(
                &cs_dir.join("Proj").join("target"),
                &cs_dir.join("proj")
            ));
            assert!(path_starts_with_os(
                &cs_dir.join("Proj").join("target"),
                &cs_dir.join("Proj")
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_do_not_collide_under_path_starts_with_os() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let a = PathBuf::from(OsStr::from_bytes(b"/tmp/proj-\xff"));
        let b = PathBuf::from(OsStr::from_bytes(b"/tmp/proj-\xfe"));
        assert!(!path_starts_with_os(&a, &b));
        assert!(path_starts_with_os(&a.join("target"), &a));
        assert!(!path_starts_with_os(
            &PathBuf::from(OsStr::from_bytes(b"/tmp/proj-\xff-extra")),
            &a
        ));
    }

    #[test]
    fn normalize_roots_deduplicates_nested_and_rejects_home() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("workspace");
        let child = parent.join("child");
        let sibling = tmp.path().join("workspace-other");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();

        let canon_parent = normalize_for_comparison(&std::fs::canonicalize(&parent).unwrap());
        let canon_sibling = normalize_for_comparison(&std::fs::canonicalize(&sibling).unwrap());

        let collapsed = normalize_roots(&[parent.clone(), child.clone()]).unwrap();
        assert_eq!(collapsed, vec![canon_parent.clone()]);

        let collapsed_rev = normalize_roots(&[child, parent, sibling]).unwrap();
        assert_eq!(collapsed_rev, vec![canon_parent, canon_sibling]);

        let implicit_err = normalize_roots(&[]).unwrap_err();
        assert!(
            implicit_err.contains("explicit workspace root"),
            "unexpected error: {implicit_err}"
        );

        if let Some(home) = dirs::home_dir() {
            let err = normalize_roots(&[home]).unwrap_err();
            assert!(
                err.contains("explicit workspace root"),
                "unexpected error: {err}"
            );
        }

        // Symlinked root deduplicates against canonical root, and blocked system roots fail.
        #[cfg(unix)]
        {
            let link = tmp.path().join("workspace-link");
            test_helpers::create_dir_symlink(&tmp.path().join("workspace"), &link).unwrap();
            let real_ws = tmp.path().join("workspace");
            let canon_ws = normalize_for_comparison(&std::fs::canonicalize(&real_ws).unwrap());
            let deduped = normalize_roots(&[link, real_ws]).unwrap();
            assert_eq!(deduped, vec![canon_ws]);

            assert!(normalize_roots(&[PathBuf::from("/")]).is_err());
        }
        assert!(normalize_roots(&[PathBuf::from("")]).is_err());

        // Missing child with `..` under an existing symlinked ancestor still canonicalizes cleanly.
        #[cfg(unix)]
        {
            let link = tmp.path().join("workspace-link");
            let canon_child = normalize_for_comparison(
                &std::fs::canonicalize(tmp.path().join("workspace")).unwrap(),
            )
            .join("new_sub");
            let via_parent_dir =
                canonicalize_best_effort(&link.join("missing/../new_sub")).unwrap();
            assert_eq!(via_parent_dir, canon_child);
        }
    }

    #[test]
    fn can_reveal_in_file_manager_matches_current_host_capability() {
        #[cfg(target_os = "macos")]
        assert!(can_reveal_in_file_manager());
        #[cfg(not(target_os = "macos"))]
        let _ = can_reveal_in_file_manager();
    }

    #[test]
    fn linux_reveal_availability_requires_xdg_open_and_display_server() {
        use std::ffi::OsStr;
        let xdg = Path::new("/usr/bin/xdg-open");
        assert!(!can_reveal_linux_with(None, Some(OsStr::new(":0")), None));
        assert!(!can_reveal_linux_with(Some(xdg), None, None));
        assert!(!can_reveal_linux_with(
            Some(xdg),
            Some(OsStr::new("")),
            Some(OsStr::new(""))
        ));
        assert!(can_reveal_linux_with(
            Some(xdg),
            Some(OsStr::new(":0")),
            None
        ));
        assert!(can_reveal_linux_with(
            Some(xdg),
            None,
            Some(OsStr::new("wayland-0"))
        ));
    }
}

#[cfg(not(windows))]
pub(crate) fn local_path(_: &Path) -> bool {
    true
}

#[cfg(windows)]
pub(crate) fn local_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    let drive = [letter as u16, 58, 92, 0];
    // SAFETY: drive is a null-terminated UTF-16 drive root.
    matches!(unsafe { GetDriveTypeW(drive.as_ptr()) }, 2 | 3 | 6)
        && !path.components().any(|c| {
            let part = c.as_os_str().to_string_lossy().to_ascii_lowercase();
            part == "wsl"
                || part == "lxss"
                || part.ends_with(".vhdx")
                || part.starts_with("canonicalgrouplimited.")
                || part.starts_with("thedebianproject.")
        })
}

pub(crate) fn link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

pub(crate) fn validate_root(path: &Path) -> Result<(), String> {
    if !path.is_absolute()
        || path.parent().is_none()
        || !local_path(path)
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("ambiguous, network, WSL or filesystem root".into());
    }
    #[cfg(windows)]
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if link(&part.symlink_metadata().map_err(|e| e.to_string())?) {
            return Err("reparse point".into());
        }
    }
    Ok(())
}

#[allow(dead_code)]
fn lexical_normalize(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push(comp.as_os_str());
                }
            }
            _ => out.push(comp.as_os_str()),
        }
    }
    out
}

#[allow(dead_code)]
fn canonicalize_best_effort(abs: &Path) -> Result<PathBuf, String> {
    match std::fs::canonicalize(abs) {
        Ok(c) => Ok(normalize_for_comparison(&c)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let normalized = lexical_normalize(abs);
            let mut tail = Vec::new();
            let mut cursor = normalized.as_path();
            while let (Some(name), Some(parent)) = (cursor.file_name(), cursor.parent()) {
                tail.push(name);
                match std::fs::canonicalize(parent) {
                    Ok(c) => {
                        let mut out = normalize_for_comparison(&c);
                        for comp in tail.into_iter().rev() {
                            out.push(comp);
                        }
                        return Ok(out);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        cursor = parent;
                    }
                    Err(err) => return Err(format!("{}: {err}", abs.display())),
                }
            }
            Ok(normalize_for_comparison(&normalized))
        }
        Err(e) => Err(format!("{}: {e}", abs.display())),
    }
}

/// Normalizes and validates explicit workspace roots, rejecting home/system roots and deduplicating
/// canonical and nested redundant paths.
#[allow(dead_code)]
pub(crate) fn normalize_roots(roots: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    if roots.is_empty() {
        return Err(
            "no workspace roots provided; pass an explicit workspace root instead of implicit home directory"
                .to_string(),
        );
    }

    let home_norm = dirs::home_dir().map(|home| {
        let norm = normalize_for_comparison(&home);
        let canon = std::fs::canonicalize(&home)
            .ok()
            .map(|c| normalize_for_comparison(&c));
        (norm, canon)
    });

    let mut deduped: Vec<PathBuf> = Vec::with_capacity(roots.len());

    for root in roots {
        if root.as_os_str().is_empty() {
            return Err("workspace root cannot be empty; pass an explicit workspace root".into());
        }

        let abs = std::path::absolute(root).map_err(|e| format!("{}: {e}", root.display()))?;
        let abs_norm = normalize_for_comparison(&abs);

        if abs_norm
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err("ambiguous, network, WSL or filesystem root".into());
        }

        if is_blocked_system_path(&abs_norm) {
            return Err(format!(
                "refusing to scan blocked system path {}",
                abs_norm.display()
            ));
        }

        if !local_path(&abs_norm) {
            return Err("ambiguous, network, WSL or filesystem root".into());
        }

        let canon = canonicalize_best_effort(&abs_norm)?;

        if let Some((ref home, ref canon_home)) = home_norm {
            let is_home = paths_equal_os(&abs_norm, home)
                || paths_equal_os(&canon, home)
                || canon_home
                    .as_ref()
                    .is_some_and(|ch| paths_equal_os(&abs_norm, ch) || paths_equal_os(&canon, ch));
            if is_home {
                return Err(format!(
                    "refusing to scan home directory {}; pass an explicit workspace root",
                    abs.display()
                ));
            }
        }

        if is_blocked_system_path(&canon) {
            return Err(format!(
                "refusing to scan blocked system path {}",
                canon.display()
            ));
        }

        if !local_path(&canon) {
            return Err("ambiguous, network, WSL or filesystem root".into());
        }

        if deduped
            .iter()
            .any(|existing| path_starts_with_os(&canon, existing))
        {
            continue;
        }
        deduped.retain(|existing| !path_starts_with_os(existing, &canon));
        deduped.push(canon);
    }

    Ok(deduped)
}
