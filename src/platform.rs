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

fn paths_equal_os(a: &Path, b: &Path) -> bool {
    let a = strip_trailing_separators(a);
    let b = strip_trailing_separators(b);
    #[cfg(windows)]
    {
        match (a.to_str(), b.to_str()) {
            (Some(sa), Some(sb)) => sa.eq_ignore_ascii_case(sb),
            _ => a == b,
        }
    }
    #[cfg(not(windows))]
    {
        a == b
    }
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
