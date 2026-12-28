use crate::{platform, query::query_guarded, ScanConfig};
use std::{
    env,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg(target_os = "macos")]
pub(crate) const GO_FALLBACK: &str = "Go default (unverified)";

pub const PROVIDERS: &[&str] = &[
    "go",
    "cargo",
    "npm",
    "pnpm",
    "yarn",
    "bun",
    "pip",
    "uv",
    "gopls",
    "golangci-lint",
    "playwright",
    "macos",
];

#[derive(Default, Clone)]
pub struct ScanRequest {
    pub ecosystems: Vec<String>,
    pub projects: Option<ScanConfig>,
}

#[derive(Debug)]
pub(crate) struct Candidate {
    pub provider: &'static str,
    pub path: PathBuf,
    pub evidence: String,
}

pub(crate) struct Context<'a> {
    home: PathBuf,
    project: Option<PathBuf>,
    cancel: &'a AtomicBool,
    guard: crate::walk::Guard<'a>,
}
trait Provider {
    fn discover(
        &self,
        ctx: &Context<'_>,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<Candidate>, String>;
}

fn configured(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn one(output: String) -> Result<PathBuf, String> {
    let mut lines = output.lines();
    let path = PathBuf::from(lines.next().unwrap_or_default());
    if lines.next().is_some() || !path.is_absolute() || output.contains('\0') {
        return Err("invalid or ambiguous query output".into());
    }
    Ok(path)
}

impl Provider for &'static str {
    fn discover(
        &self,
        ctx: &Context<'_>,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<Candidate>, String> {
        let home = &ctx.home;
        let cache = platform::go_cache_fallback(home)
            .parent()
            .unwrap()
            .to_owned();
        let mut found = vec![];
        let mut add = |path: PathBuf, evidence: &str| {
            found.push(Candidate {
                provider: self,
                path,
                evidence: evidence.into(),
            })
        };
        let ask = |args: &[&str]| {
            query_guarded(self, args, ctx.project.as_deref(), ctx.cancel, ctx.guard)
        };
        let mut override_or = |key: &str, default: PathBuf| {
            if let Some(path) = configured(key) {
                add(path, key)
            } else {
                add(default, "platform default")
            }
        };
        match *self {
            "cargo" => {
                let root = configured("CARGO_HOME");
                for sub in crate::cleaners::CACHE_SUBDIRS {
                    add(
                        root.clone()
                            .unwrap_or_else(|| home.join(".cargo"))
                            .join(sub),
                        if root.is_some() {
                            "CARGO_HOME"
                        } else {
                            "Cargo default"
                        },
                    )
                }
            }
            "go" => {
                let mut paths = [configured("GOCACHE"), configured("GOMODCACHE")];
                let mut evidence = ["GOCACHE", "GOMODCACHE"];
                if paths.contains(&None) {
                    let result = ask(&["env", "GOCACHE", "GOMODCACHE"]).and_then(|out| {
                        if out.lines().count() == 2 {
                            Ok(out)
                        } else {
                            Err("invalid go env output".to_string())
                        }
                    });
                    for i in 0..2 {
                        if paths[i].is_some() {
                            continue;
                        }
                        match &result {
                            Err(e) => {
                                warnings.push(format!("go {}: {e}", evidence[i]));
                                #[cfg(target_os = "macos")]
                                if !ctx.cancel.load(Ordering::Relaxed) {
                                    let path = if i == 0 {
                                        platform::go_cache_fallback(home)
                                    } else {
                                        home.join("go/pkg/mod")
                                    };
                                    if path
                                        .symlink_metadata()
                                        .is_ok_and(|m| m.is_dir() && !platform::link(&m))
                                    {
                                        paths[i] = Some(path);
                                        evidence[i] = GO_FALLBACK;
                                    }
                                }
                            }
                            Ok(out) => {
                                let line = out.lines().nth(i).unwrap();
                                paths[i] = Some(if line.is_empty() {
                                    evidence[i] = "Go default";
                                    if i == 0 {
                                        platform::go_cache_fallback(home)
                                    } else {
                                        home.join("go/pkg/mod")
                                    }
                                } else {
                                    evidence[i] = if i == 0 {
                                        "go env"
                                    } else {
                                        "go env GOMODCACHE"
                                    };
                                    PathBuf::from(line)
                                });
                            }
                        }
                    }
                }
                for (p, e) in paths.into_iter().zip(evidence) {
                    if let Some(path) = p {
                        add(path, e)
                    }
                }
            }
            "gopls" => {
                let base = configured("GOPLSCACHE");
                add(
                    base.clone().unwrap_or(cache).join("gopls"),
                    if base.is_some() {
                        "GOPLSCACHE/gopls"
                    } else {
                        "UserCacheDir/gopls"
                    },
                )
            }
            "golangci-lint" => override_or("GOLANGCI_LINT_CACHE", cache.join("golangci-lint")),
            "playwright" => {
                if configured("PLAYWRIGHT_BROWSERS_PATH").as_deref() == Some(Path::new("0")) {
                    return Err("hermetic browsers have no global root".into());
                }
                override_or("PLAYWRIGHT_BROWSERS_PATH", cache.join("ms-playwright"))
            }
            "macos" => {
                #[cfg(target_os = "macos")]
                {
                    override_or("HOMEBREW_CACHE", home.join("Library/Caches/Homebrew"));
                    for sub in [
                        "Library/Developer/Xcode/DerivedData",
                        "Library/Caches/CocoaPods",
                    ] {
                        add(home.join(sub), "macOS default")
                    }
                }
                #[cfg(not(target_os = "macos"))]
                return Err("unsupported on this host".into());
            }
            "npm" | "pnpm" | "yarn" | "pip" | "uv" | "bun" => {
                let (key, args): (&str, &[&str]) = match *self {
                    "npm" => ("npm_config_cache", &["config", "get", "cache"]),
                    "pnpm" => ("", &["store", "path"]),
                    "yarn" => ("", &["cache", "dir"]),
                    "pip" => ("PIP_CACHE_DIR", &["cache", "dir"]),
                    "uv" => ("UV_CACHE_DIR", &["cache", "dir"]),
                    _ => ("BUN_INSTALL_CACHE_DIR", &["pm", "cache"]),
                };
                if (*self == "pip" && configured("PIP_NO_CACHE_DIR").is_some())
                    || (*self == "uv" && configured("UV_NO_CACHE").is_some())
                {
                    return Err("cache disabled or conflicting overrides".into());
                }
                let mut root = if key.is_empty() {
                    None
                } else {
                    configured(key)
                };
                if *self == "npm" {
                    let upper = configured("NPM_CONFIG_CACHE");
                    if root.is_some() && upper.is_some() && root != upper {
                        return Err("conflicting npm cache overrides".into());
                    }
                    root = root.or(upper)
                }
                if let Some(path) = root {
                    add(path, key)
                } else if *self == "yarn" {
                    let version = ask(&["--version"])?;
                    match version.trim().split('.').next() {
                        Some("1") => add(one(ask(args)?)?, "yarn cache dir"),
                        Some("2" | "3" | "4") => {
                            if ask(&["config", "get", "enableGlobalCache"])?.trim() != "true" {
                                return Err("project-local Yarn cache".into());
                            }
                            add(
                                one(ask(&["config", "get", "globalFolder"])?)?.join("cache"),
                                "Yarn globalFolder/cache",
                            )
                        }
                        _ => return Err("unknown Yarn version".into()),
                    }
                } else {
                    add(one(ask(args)?)?, &format!("{} {}", self, args.join(" ")))
                }
            }
            _ => return Err("unsupported provider".into()),
        }
        Ok(found)
    }
}

pub(crate) fn home(guard: crate::walk::Guard<'_>) -> std::io::Result<PathBuf> {
    let home = dirs::home_dir()
        .filter(|p| p.is_absolute())
        .ok_or_else(|| std::io::Error::other("missing user home"))?;
    if !platform::local_path(&home)
        || guard.is_some_and(|check| check(&home).is_err() || !home.is_dir())
    {
        return Err(std::io::Error::other("excluded user home"));
    }
    Ok(home)
}

pub(crate) fn discover(
    request: &ScanRequest,
    guard: crate::walk::Guard<'_>,
    cancel: &AtomicBool,
    warnings: &mut Vec<String>,
) -> Vec<Candidate> {
    let mut out = Vec::new();
    let home = match home(guard) {
        Ok(home) => home,
        Err(err) => {
            warnings.push(err.to_string());
            return out;
        }
    };
    let project = request
        .projects
        .as_ref()
        .and_then(|p| std::path::absolute(&p.root).ok())
        .filter(|p| platform::validate_root(p).is_ok())
        .and_then(|p| p.canonicalize().ok());
    let ctx = Context {
        home,
        project,
        cancel,
        guard,
    };
    for id in PROVIDERS {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if request.ecosystems.is_empty() {
            if request.projects.is_some() || (*id == "macos" && !cfg!(target_os = "macos")) {
                continue;
            }
        } else if !request.ecosystems.iter().any(|s| s == id) {
            continue;
        }
        match id.discover(&ctx, warnings) {
            Ok(rows) => out.extend(rows),
            Err(e) => warnings.push(format!("{id}: {e}")),
        }
    }
    out.retain(|row| {
        let path = &row.path;
        let reason = platform::validate_root(path).and_then(|_| {
            if let Some(check) = guard {
                check(path).map_err(|e| e.to_string())?;
            }
            let real = path.canonicalize().map_err(|e| e.to_string())?;
            if !real.is_dir()
                || ctx.home.canonicalize().is_ok_and(|h| h.starts_with(&real))
                || platform::is_blocked_system_path(&real)
            {
                return Err("ambiguous or unsafe cache directory".into());
            }
            Ok(())
        });
        if let Err(e) = reason {
            warnings.push(format!("{} {}: {e}", row.provider, path.display()));
            false
        } else {
            true
        }
    });
    out
}
