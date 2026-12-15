//! Only fixed read-only commands from a neutral directory.
use std::{
    env,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

fn project_tree(dir: &Path, project: Option<&Path>) -> bool {
    project.is_some_and(|root| dir.starts_with(root))
        || dir.ancestors().any(|a| {
            a.ends_with("node_modules")
                || [
                    ".git",
                    "package.json",
                    "pyproject.toml",
                    "setup.py",
                    "requirements.txt",
                    "go.mod",
                    "Cargo.toml",
                    "pnpm-workspace.yaml",
                    ".yarnrc.yml",
                ]
                .iter()
                .any(|m| a.join(m).symlink_metadata().is_ok())
        })
}

// Package managers installed globally often symlink their launcher into bin.
// Only recognize standard package entry points outside any project.
fn global_tool(exe: &Path, program: &str, project: Option<&Path>) -> bool {
    let suffixes: &[&str] = match program {
        "npm" => &["node_modules/npm/bin/npm-cli.js"],
        "pnpm" => &[
            "node_modules/pnpm/bin/pnpm.cjs",
            "node_modules/corepack/dist/pnpm.js",
        ],
        "yarn" => &[
            "node_modules/yarn/bin/yarn.js",
            "node_modules/corepack/dist/yarn.js",
        ],
        _ => return false,
    };
    suffixes.iter().any(|suffix| {
        let suffix = Path::new(suffix);
        exe.ends_with(suffix)
            && exe
                .ancestors()
                .nth(suffix.components().count())
                .is_some_and(|prefix| !project_tree(prefix, project))
    })
}

fn tool_path(
    program: &str,
    project: Option<&Path>,
) -> Result<(PathBuf, std::ffi::OsString), String> {
    let start = env::current_dir().map_err(|e| e.to_string())?;
    if !crate::platform::local_path(&start) {
        return Err("network working directory".into());
    }
    let cwd = start.canonicalize().map_err(|e| e.to_string())?;
    let home = dirs::home_dir().and_then(|p| p.canonicalize().ok());
    let trusted = |dir: &Path| {
        if crate::platform::validate_root(dir).is_err() || project_tree(dir, project) {
            return false;
        }
        let Ok(real) = dir.canonicalize() else {
            return false;
        };
        if real == cwd
            || (cwd.parent().is_some() && Some(&cwd) != home.as_ref() && real.starts_with(&cwd))
        {
            return false;
        }
        !project_tree(&real, project)
    };
    let roots: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| trusted(p))
        .collect();
    let executable = roots
        .iter()
        .map(|p| p.join(format!("{program}{}", env::consts::EXE_SUFFIX)))
        .find(|p| {
            crate::platform::validate_root(p).is_ok()
                && crate::platform::is_executable_file(p)
                && p.canonicalize().is_ok_and(|real| {
                    real.parent().is_some_and(trusted)
                        || (!real.starts_with(&cwd)
                            && !project.is_some_and(|r| real.starts_with(r))
                            && global_tool(&real, program, project))
                })
        })
        .ok_or_else(|| format!("missing trusted {program} executable"))?;
    Ok((
        executable,
        env::join_paths(roots).map_err(|e| e.to_string())?,
    ))
}

pub(crate) fn query(
    program: &str,
    args: &[&str],
    project: Option<&Path>,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let (exe, path) = tool_path(program, project)?;
    let temp = env::temp_dir();
    crate::platform::validate_root(&temp)?;
    let base = temp.canonicalize().map_err(|e| e.to_string())?;
    if project_tree(&base, project) {
        return Err("temporary directory is inside a project".into());
    }
    let cwd = tempfile::tempdir_in(base).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .current_dir(cwd.path())
        .env("PATH", path)
        .env("COREPACK_ENABLE_NETWORK", "0")
        .env("GOTOOLCHAIN", "local")
        .env("GOWORK", "off")
        .env("YARN_IGNORE_PATH", "1")
        .env("YARN_ENABLE_NETWORK", "0")
        .env("npm_config_ignore_scripts", "true")
        .env("npm_config_logs_max", "0")
        .env("npm_config_update_notifier", "false")
        .env("PYTHONSAFEPATH", "1")
        .env("UV_OFFLINE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for key in [
        "NODE_OPTIONS",
        "NODE_PATH",
        "PYTHONPATH",
        "PYTHONHOME",
        "INIT_CWD",
        "BASH_ENV",
        "ENV",
        "CDPATH",
        "GOFLAGS",
    ] {
        cmd.env_remove(key);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let job = Job::attach(&child).inspect_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
    })?;
    let pipe = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::sync_channel(1);
    const LIMIT: u64 = 65536;
    thread::spawn(move || {
        let mut data = Vec::new();
        let result = pipe.take(LIMIT + 1).read_to_end(&mut data).map(|_| data);
        let _ = tx.send(result);
    });
    let start = Instant::now();
    let mut data = None;
    let result = loop {
        if cancel.load(Ordering::Relaxed) {
            break Err("cancelled".into());
        }
        if start.elapsed() > Duration::from_secs(2) {
            break Err("query timed out".into());
        }
        if let Ok(bytes) = rx.try_recv() {
            match bytes {
                Ok(bytes) if bytes.len() <= LIMIT as usize => data = Some(bytes),
                _ => break Err("invalid or oversized tool output".into()),
            }
        }
        match child.try_wait() {
            Ok(Some(status)) if !status.success() => {
                break Err(format!("query exited with {status}"))
            }
            Ok(Some(_)) if data.is_some() => {
                break String::from_utf8(data.take().unwrap())
                    .map_err(|_| "invalid encoding".to_string())
            }
            Err(e) => break Err(e.to_string()),
            _ => thread::sleep(Duration::from_millis(10)),
        }
    };
    #[cfg(unix)]
    // SAFETY: the child was placed in its own process group at spawn.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    #[cfg(windows)]
    drop(job);
    let _ = child.kill();
    let _ = child.wait();
    result
}

#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
impl Job {
    fn attach(child: &std::process::Child) -> Result<Self, String> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        // SAFETY: both handles remain live for the call. Job owns the new handle.
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let job = Job(handle);
            if AssignProcessToJobObject(handle, child.as_raw_handle()) == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            Ok(job)
        }
    }
}
#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: this is the unique owner of the job.
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn global_package_symlinks_are_not_project_scripts() {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("lib/node_modules/npm/bin/npm-cli.js");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(t.path().join("lib/node_modules/npm/package.json"), "{}").unwrap();
        assert!(global_tool(&exe, "npm", None));
        assert!(!global_tool(&exe, "npm", Some(t.path())));
        std::fs::write(t.path().join("package.json"), "{}").unwrap();
        assert!(!global_tool(&exe, "npm", None));
    }
}
