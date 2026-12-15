//! TOML configuration schema, loader, and path expansion for Dust.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Errors returned when reading or parsing a Dust configuration file.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// Reading an existing configuration file failed.
    #[error("failed to read config file `{path}`: {source}")]
    Io {
        /// Path that could not be read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// Parsing or validating TOML configuration failed.
    #[error("failed to parse config file `{path}`: {source}")]
    Parse {
        /// Path whose TOML contents failed to parse.
        path: PathBuf,
        /// Underlying TOML deserialization error.
        #[source]
        source: toml::de::Error,
    },
}

/// Default CLI/TUI behavior loaded from `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DefaultsConfig {
    /// Move cleaned targets to the system Trash / Recycle Bin by default.
    pub trash: bool,
    /// Only clean project artifacts whose files are older than this many days.
    pub older_than: Option<u64>,
    /// Include aggressive project build artifacts when scanning project roots.
    pub aggressive: bool,
}

/// User-defined cache directory entry under `[[custom_caches]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CustomCacheConfig {
    /// Human-readable label shown in CLI and TUI tables.
    pub name: String,
    /// Path to the cache directory (supports leading `~`).
    pub path: PathBuf,
}

/// Top-level Dust configuration parsed from `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DustConfig {
    /// Default options applied when not overridden by CLI flags.
    pub defaults: DefaultsConfig,
    /// Workspace roots scanned for project build artifacts.
    pub project_roots: Vec<PathBuf>,
    /// Paths pinned from scanning or deletion.
    pub exclude: Vec<PathBuf>,
    /// Additional user-configured cache directories.
    pub custom_caches: Vec<CustomCacheConfig>,
}

/// Returns the OS-native default path for `config.toml`, if a config directory is known.
#[must_use]
pub fn default_config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("dust").join("config.toml"))
}

/// Expands a leading `~`, `~/`, or `~\` in `path` against `home`.
#[must_use]
pub fn expand_tilde(path: &Path, home: Option<&Path>) -> PathBuf {
    let Some(home) = home else {
        return path.to_path_buf();
    };
    if path == Path::new("~") {
        return home.to_path_buf();
    }
    if let Some(raw) = path.to_str() {
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
            let trimmed = rest.trim_start_matches(['/', '\\']);
            return if trimmed.is_empty() {
                home.to_path_buf()
            } else {
                home.join(trimmed)
            };
        }
        return path.to_path_buf();
    }
    if let Ok(rest) = path.strip_prefix("~") {
        return if rest.as_os_str().is_empty() {
            home.to_path_buf()
        } else {
            home.join(rest)
        };
    }
    path.to_path_buf()
}

/// Loads and validates a TOML configuration file from `path`.
///
/// Missing files are treated as empty configuration and return `Ok(DustConfig::default())`.
///
/// # Errors
/// Returns [`ConfigError::Io`] if an existing file cannot be read, or [`ConfigError::Parse`]
/// if the file contains invalid TOML or unknown configuration keys.
pub fn load_config_from(path: &Path) -> Result<DustConfig, ConfigError> {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(source) if source.kind() == ErrorKind::NotFound => return Ok(DustConfig::default()),
        Err(source) => {
            return Err(ConfigError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    parse_config_str(&contents, path, dirs::home_dir().as_deref())
}

fn parse_config_str(
    contents: &str,
    path: &Path,
    home: Option<&Path>,
) -> Result<DustConfig, ConfigError> {
    let mut config: DustConfig = toml::from_str(contents).map_err(|source| ConfigError::Parse {
        path: path.to_path_buf(),
        source,
    })?;
    for root in &mut config.project_roots {
        *root = expand_tilde(root, home);
    }
    for excluded in &mut config.exclude {
        *excluded = expand_tilde(excluded, home);
    }
    for custom in &mut config.custom_caches {
        custom.path = expand_tilde(&custom.path, home);
    }
    Ok(config)
}

/// Returns the starter `config.toml` template written by `--init-config`.
#[must_use]
pub fn default_config_template() -> &'static str {
    r#"# Dust configuration file
#
# Workspace roots scanned for project build artifacts when launching the TUI
# or scanning configured project roots.
# project_roots = ["~/Workspaces", "~/Projects"]

# Paths pinned against scanning or deletion. Any target matching or nested
# under an excluded path is skipped.
# exclude = ["~/Workspaces/critical-repo"]

[defaults]
# Move deleted items to the system Trash / Recycle Bin instead of permanent deletion.
# trash = false
# Only match project artifacts whose files are older than N days.
# older_than = 30
# Include aggressive project artifact directories (.next, .nuxt, dist, build, .turbo, .parcel-cache, .venv, venv).
# aggressive = false

# User-defined cache directories (must still reside inside your home directory
# and pass Dust's path safety checks).
# [[custom_caches]]
# name = "my-tool-cache"
# path = "~/Library/Caches/my-tool"
"#
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn missing_config_returns_default_and_invalid_toml_returns_err() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("config.toml");
        let cfg = load_config_from(&missing).unwrap();
        assert!(cfg.project_roots.is_empty());
        assert!(cfg.exclude.is_empty());
        assert!(cfg.custom_caches.is_empty());
        assert!(!cfg.defaults.trash);
        assert_eq!(cfg.defaults.older_than, None);
        assert!(!cfg.defaults.aggressive);

        std::fs::write(&missing, "not valid = [toml").unwrap();
        let err = load_config_from(&missing).unwrap_err();
        assert!(matches!(err, ConfigError::Parse { .. }));
    }

    #[test]
    fn non_missing_io_error_is_reported_instead_of_defaulting() {
        let tmp = tempfile::tempdir().unwrap();
        let err = load_config_from(tmp.path()).unwrap_err();
        assert!(matches!(err, ConfigError::Io { .. }));
    }

    #[test]
    fn parses_valid_config_and_expands_tilde_paths() {
        let home = Path::new("/Users/tester");
        assert_eq!(
            expand_tilde(Path::new("~"), Some(home)),
            PathBuf::from("/Users/tester")
        );
        assert_eq!(
            expand_tilde(Path::new("~/"), Some(home)),
            PathBuf::from("/Users/tester")
        );
        assert_eq!(
            expand_tilde(Path::new("~/Workspaces"), Some(home)),
            PathBuf::from("/Users/tester/Workspaces")
        );
        assert_eq!(
            expand_tilde(Path::new("~\\Workspaces"), Some(home)),
            PathBuf::from("/Users/tester/Workspaces")
        );
        assert_eq!(
            expand_tilde(Path::new("~//Workspaces"), Some(home)),
            PathBuf::from("/Users/tester/Workspaces")
        );
        assert_eq!(
            expand_tilde(Path::new("~other/Workspaces"), Some(home)),
            PathBuf::from("~other/Workspaces")
        );
        assert_eq!(
            expand_tilde(Path::new("/abs/path"), Some(home)),
            PathBuf::from("/abs/path")
        );
        assert_eq!(
            expand_tilde(Path::new("~/Workspaces"), None),
            PathBuf::from("~/Workspaces")
        );

        let raw = r#"
            project_roots = ["~/Workspaces", "/abs/projects"]
            exclude = ["~/Workspaces/critical-repo", "~"]

            [defaults]
            trash = true
            older_than = 30

            [[custom_caches]]
            name = "my-cache"
            path = "~/Library/Caches/my-tool"
        "#;
        let parsed = parse_config_str(raw, Path::new("config.toml"), Some(home)).unwrap();
        assert!(parsed.defaults.trash);
        assert_eq!(parsed.defaults.older_than, Some(30));
        assert!(!parsed.defaults.aggressive);
        assert_eq!(
            parsed.project_roots,
            vec![
                PathBuf::from("/Users/tester/Workspaces"),
                PathBuf::from("/abs/projects"),
            ]
        );
        assert_eq!(
            parsed.exclude,
            vec![
                PathBuf::from("/Users/tester/Workspaces/critical-repo"),
                PathBuf::from("/Users/tester"),
            ]
        );
        assert_eq!(
            parsed.custom_caches,
            vec![CustomCacheConfig {
                name: "my-cache".to_string(),
                path: PathBuf::from("/Users/tester/Library/Caches/my-tool"),
            }]
        );
    }

    #[test]
    fn load_config_from_reads_file_and_expands_against_host_home() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(
            &path,
            r#"
            project_roots = ["~/Workspaces"]
            exclude = ["~/Workspaces/pinned"]

            [defaults]
            aggressive = true
            "#,
        )
        .unwrap();

        let cfg = load_config_from(&path).unwrap();
        assert!(cfg.defaults.aggressive);
        if let Some(home) = dirs::home_dir() {
            assert_eq!(cfg.project_roots, vec![home.join("Workspaces")]);
            assert_eq!(cfg.exclude, vec![home.join("Workspaces/pinned")]);
        }
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");

        std::fs::write(&path, r#"excludes = ["~/Workspaces/prod"]"#).unwrap();
        assert!(matches!(
            load_config_from(&path),
            Err(ConfigError::Parse { .. })
        ));

        std::fs::write(&path, "[defaults]\nolder_then = 14\n").unwrap();
        assert!(matches!(
            load_config_from(&path),
            Err(ConfigError::Parse { .. })
        ));

        std::fs::write(
            &path,
            "[[custom_caches]]\nname = \"x\"\npath = \"~/x\"\nextra = true\n",
        )
        .unwrap();
        assert!(matches!(
            load_config_from(&path),
            Err(ConfigError::Parse { .. })
        ));
    }

    #[test]
    fn default_config_template_round_trips_cleanly() {
        let template = default_config_template();
        let parsed: DustConfig = toml::from_str(template).unwrap();
        assert_eq!(parsed, DustConfig::default());
        assert!(!template.is_empty());
    }

    #[test]
    fn default_config_path_ends_with_dust_config_toml() {
        if let Some(path) = default_config_path() {
            assert!(path.ends_with(Path::new("dust").join("config.toml")));
        }
    }
}
