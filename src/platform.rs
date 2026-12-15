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

#[allow(dead_code)]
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
#[allow(dead_code)]
pub fn is_blocked_macos_path(path: &Path) -> bool {
    path == Path::new("/")
        || MACOS_BLOCKED_PREFIXES
            .iter()
            .any(|prefix| path.starts_with(prefix))
}

/// Returns `true` if `path` is on the hardcoded Linux safety blocklist.
#[allow(dead_code)]
pub fn is_blocked_linux_path(path: &Path) -> bool {
    path == Path::new("/")
        || LINUX_BLOCKED_PREFIXES
            .iter()
            .any(|prefix| path.starts_with(prefix))
}

/// Returns `true` if `path_str` is a Windows drive root or on the hardcoded Windows safety blocklist.
#[allow(dead_code)]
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

    PathBuf::from(stripped)
}

#[allow(dead_code)]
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
        let pathext_env = std::env::var("PATHEXT").ok();
        let exts = parse_pathext(pathext_env.as_deref());
        exts.iter().any(|allowed| allowed == &dotted)
    }

    #[cfg(not(any(unix, windows)))]
    {
        std::fs::metadata(path)
            .map(|meta| meta.is_file())
            .unwrap_or(false)
    }
}

#[cfg(windows)]
fn windows_candidate_exists(base: &Path, exts: &[String]) -> bool {
    if is_executable_file(base) {
        return true;
    }
    for ext in exts {
        let mut candidate = base.as_os_str().to_os_string();
        candidate.push(ext);
        if is_executable_file(Path::new(&candidate)) {
            return true;
        }
    }
    false
}

/// Returns `true` if `cmd` resolves to an executable file on `PATH` (or directly if it contains a separator).
pub fn find_command_in_path(cmd: &str) -> bool {
    if cmd.is_empty() {
        return false;
    }

    let cmd_path = Path::new(cmd);

    #[cfg(windows)]
    {
        let pathext_env = std::env::var("PATHEXT").ok();
        let exts = parse_pathext(pathext_env.as_deref());
        if cmd_path.components().count() > 1 {
            return windows_candidate_exists(cmd_path, &exts);
        }
        let Some(path_var) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&path_var).any(|dir| windows_candidate_exists(&dir.join(cmd), &exts))
    }

    #[cfg(not(windows))]
    {
        if cmd_path.components().count() > 1 {
            return is_executable_file(cmd_path);
        }
        let Some(path_var) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&path_var).any(|dir| is_executable_file(&dir.join(cmd)))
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

#[cfg(target_os = "linux")]
fn xdg_dir(env_var: &str, home: &Path, default_rel: &str) -> PathBuf {
    std::env::var_os(env_var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(default_rel))
}

#[cfg(windows)]
fn windows_local_app_data(home: &Path) -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Local"))
}

/// Returns the platform-appropriate fallback Go build cache directory.
#[allow(dead_code)]
pub fn go_cache_fallback(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("Caches").join("go-build")
    }
    #[cfg(target_os = "linux")]
    {
        xdg_dir("XDG_CACHE_HOME", home, ".cache").join("go-build")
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
#[allow(dead_code)]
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
#[allow(dead_code)]
pub fn pnpm_store_fallback(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("pnpm").join("store")
    }
    #[cfg(target_os = "linux")]
    {
        xdg_dir("XDG_DATA_HOME", home, ".local/share")
            .join("pnpm")
            .join("store")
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
#[allow(dead_code)]
pub fn yarn_cache_fallback(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library").join("Caches").join("Yarn")
    }
    #[cfg(target_os = "linux")]
    {
        xdg_dir("XDG_CACHE_HOME", home, ".cache").join("yarn")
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
    }
}
