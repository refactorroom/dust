#![cfg(feature = "frontend")]
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};
#[test]
fn fake_queries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let bin = root.join("tools");
    fs::create_dir(&bin).unwrap();
    fs::create_dir(root.join("project")).unwrap();
    fs::write(root.join("project/package.json"), "{}").unwrap();
    let tool = bin.join(format!("pip{}", std::env::consts::EXE_SUFFIX));
    assert!(Command::new("rustc")
        .args(["tests/fixtures/tool.rs", "-o"])
        .arg(&tool)
        .status()
        .unwrap()
        .success());
    let cache = root.join("cache Ω");
    fs::create_dir(&cache).unwrap();
    fs::write(cache.join("data"), b"abcdef").unwrap();
    let run = |mode: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_dust"))
            .current_dir(root.join("project"))
            .env_clear()
            .env("HOME", root)
            .env("PATH", &bin)
            .env("TEMP", root)
            .env("TMP", root)
            .env("FIXTURE", root)
            .env("MODE", mode)
            .args(["scan", "--ecosystem", "pip"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(run("").contains("6 B"));
    for mode in ["bad", "flood", "hang", "fail"] {
        let now = Instant::now();
        let s = run(mode);
        assert!(s.contains("warning"), "{s}");
        assert!(now.elapsed() < Duration::from_secs(5));
    }
    assert_eq!(
        fs::read_to_string(root.join("log")).unwrap(),
        "pip cache dir\n".repeat(5)
    );
    let now = Instant::now();
    assert!(run("pipe").contains("warning"));
    assert!(now.elapsed() < Duration::from_secs(5));
    fs::remove_file(tool).unwrap();
    assert!(run("").contains("missing"));
    all_globals(root, &bin);
}

fn all_globals(root: &std::path::Path, bin: &std::path::Path) {
    let tool = bin.join(format!("go{}", std::env::consts::EXE_SUFFIX));
    assert!(Command::new("rustc")
        .args(["tests/fixtures/tool.rs", "-o"])
        .arg(&tool)
        .status()
        .unwrap()
        .success());
    for name in ["npm", "pnpm", "yarn", "pip", "uv", "bun"] {
        fs::copy(
            &tool,
            bin.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
        )
        .unwrap();
    }
    for sub in [
        "go-build",
        "go-mod",
        "cargo/git/db",
        "npm",
        "pnpm",
        "yarn/cache",
        "pip",
        "uv",
        "bun",
        "gopls",
        "lint",
        "browsers",
        "project/node_modules",
    ] {
        let path = root.join(sub);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("blob"), b"x").unwrap();
    }
    fs::write(root.join("log"), "").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_dust"))
        .current_dir(root.join("project"))
        .env_clear()
        .env("HOME", root)
        .env("TEMP", root)
        .env("TMP", root)
        .env("PATH", bin)
        .env("FIXTURE", root)
        .env("MODE", "all")
        .env("CARGO_HOME", root.join("cargo"))
        .env("GOPLSCACHE", root)
        .env("GOLANGCI_LINT_CACHE", root.join("lint"))
        .env("PLAYWRIGHT_BROWSERS_PATH", root.join("browsers"))
        .arg("scan")
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&result.stdout);
    assert!(
        s.contains("Total: 12 B") && !s.contains("node_modules"),
        "{s}"
    );
    assert_eq!(
        fs::read_to_string(root.join("log"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "go env GOCACHE GOMODCACHE",
            "npm config get cache",
            "pnpm store path",
            "yarn --version",
            "yarn config get enableGlobalCache",
            "yarn config get globalFolder",
            "bun pm cache",
            "pip cache dir",
            "uv cache dir"
        ]
    );
}
#[test]
fn excluded_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for path in ["bin", "registry/cache"] {
        fs::create_dir_all(root.join(path)).unwrap();
        fs::write(root.join(path).join("blob"), b"abc").unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("CARGO_HOME", root)
        .env("PLAYWRIGHT_BROWSERS_PATH", "0")
        .args(["scan", "--ecosystem", "cargo", "--ecosystem", "playwright"])
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(
        s.contains("3 B") && s.contains("hermetic") && !s.contains("6 B"),
        "{s}"
    );
}

#[test]
fn native_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let shared = root.join("shared Ω");
    let nested = shared.join("nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(shared.join("file"), b"abcdef").unwrap();
    fs::write(nested.join("blob"), b"xyz").unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dust"));
    cmd.env_clear()
        .env("HOME", root)
        .env("PATH", "")
        .env("PIP_CACHE_DIR", &shared)
        .env("UV_CACHE_DIR", &shared)
        .env("BUN_INSTALL_CACHE_DIR", &nested)
        .args([
            "scan",
            "--ecosystem",
            "pip",
            "--ecosystem",
            "uv",
            "--ecosystem",
            "bun",
        ]);
    let out = cmd.output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("Total: 9 B") && text.matches("shared with").count() == 2,
        "{text}"
    );
    let out = cmd.env("PIP_NO_CACHE_DIR", "1").output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("conflicting"));
}

#[cfg(target_os = "linux")]
#[test]
fn headless_xdg() {
    let t = tempfile::tempdir().unwrap();
    for value in [None, Some("relative"), Some("/absolute")] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dust"));
        cmd.env_clear().env("HOME", t.path()).env("PATH", "");
        let base = match value {
            Some("/absolute") => {
                let p = t.path().join("custom");
                cmd.env("XDG_CACHE_HOME", &p);
                p
            }
            other => {
                if let Some(v) = other {
                    cmd.env("XDG_CACHE_HOME", v);
                }
                t.path().join(".cache")
            }
        };
        fs::create_dir_all(base.join("gopls")).unwrap();
        fs::write(base.join("gopls/blob"), b"abc").unwrap();
        let out = cmd.args(["scan", "--ecosystem", "gopls"]).output().unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("Total: 3 B"));
    }
}

#[cfg(windows)]
#[test]
fn excluded_windows_roots() {
    for path in [
        r"C:\",
        r"\\server\share\cache",
        r"\\wsl.localhost\Ubuntu\home",
        r"C:\Users\me\AppData\Local\wsl\data",
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_dust"))
            .env("PIP_CACHE_DIR", path)
            .args(["scan", "--ecosystem", "pip"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("network"));
    }
}

#[test]
fn partial_go_override() {
    let t = tempfile::tempdir().unwrap();
    let cache = t.path().join("valid");
    fs::create_dir(&cache).unwrap();
    fs::write(cache.join("blob"), "abc").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env_clear()
        .env("HOME", t.path())
        .env("PATH", "")
        .env("GOCACHE", &cache)
        .args(["scan", "--ecosystem", "go"])
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&result.stdout);
    assert!(
        s.contains("Total: 3 B") && s.contains("GOMODCACHE") && s.contains("warning"),
        "{s}"
    );
}

#[cfg(unix)]
#[test]
fn project_scripts_are_never_queries() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cwd = root.join("project");
    let bin = cwd.join("bin");
    let outside = root.join("tools");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(cwd.join("setup.py"), "").unwrap();
    fs::write(bin.join("pip"), "#!/bin/sh\necho called > \"$SENTINEL\"\n").unwrap();
    fs::set_permissions(bin.join("pip"), fs::Permissions::from_mode(0o700)).unwrap();
    symlink(bin.join("pip"), outside.join("pip")).unwrap();
    for dir in [&bin, &outside] {
        let result = Command::new(env!("CARGO_BIN_EXE_dust"))
            .current_dir(&cwd)
            .env_clear()
            .env("HOME", root)
            .env("PATH", dir)
            .env("SENTINEL", root.join("called"))
            .args(["scan", "--ecosystem", "pip"])
            .output()
            .unwrap();
        assert!(result.status.success());
        assert!(!root.join("called").exists());
    }
}

#[cfg(windows)]
#[test]
fn junction_in_parent_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("real/cache")).unwrap();
    fs::write(root.join("real/cache/blob"), "abcdef").unwrap();
    assert!(Command::new("cmd.exe")
        .current_dir(root)
        .args(["/D", "/C", "mklink", "/J", "alias", "real"])
        .status()
        .unwrap()
        .success());
    let out = Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("UV_CACHE_DIR", root.join("alias/cache"))
        .env_remove("UV_NO_CACHE")
        .args(["scan", "--ecosystem", "uv"])
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(
        s.contains("reparse point") && s.contains("Total: 0 B"),
        "{s}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn go_missing_tool_defaults() {
    let home = tempfile::tempdir().unwrap();
    let separate = home.path().join("override");
    for (dir, data) in [
        (home.path().join("Library/Caches/go-build"), "abc"),
        (home.path().join("go/pkg/mod"), "abcde"),
        (separate.clone(), "abcdefg"),
    ] {
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("blob"), data).unwrap();
    }
    let scan = |key: Option<&str>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dust"));
        cmd.env_clear().env("HOME", home.path()).env("PATH", "");
        if let Some(key) = key {
            cmd.env(key, &separate);
        }
        let out = cmd.args(["scan", "--ecosystem", "go"]).output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let defaults = scan(None);
    let build_override = scan(Some("GOCACHE"));
    let mod_override = scan(Some("GOMODCACHE"));
    assert!(defaults.contains("Total: 8 B") && defaults.contains("warning"));
    assert_eq!(defaults.matches("[Go default (unverified)]").count(), 2);
    assert!(build_override.contains("Total: 12 B") && build_override.contains("[GOCACHE]"));
    assert!(mod_override.contains("Total: 10 B") && mod_override.contains("[GOMODCACHE]"));
}
