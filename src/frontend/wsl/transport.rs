use super::{
    inventory::Distro,
    wire::{self, display_text, Reply, Request, Row},
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::HashSet,
    io::{self, BufReader},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub(super) static CANCELLED: AtomicBool = AtomicBool::new(false);

fn permitted(d: &Distro, consent: bool) -> bool {
    d.running || consent
}

fn arguments(name: &str) -> [&str; 7] {
    [
        "--distribution",
        name,
        "--cd",
        "~",
        "--exec",
        ".local/lib/dust/dust",
        "wsl-helper",
    ]
}

pub(super) struct Session {
    child: Child,
    requests: mpsc::SyncSender<Request>,
    replies: mpsc::Receiver<Result<Vec<u8>>>,
    #[cfg(windows)]
    pub registration: String,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Session {
    #[cfg(windows)]
    pub(super) fn open(d: &Distro, consent: bool) -> Result<Self> {
        use super::inventory;
        let mut command = Command::new(inventory::executable()?);
        command.args(arguments(&d.name));
        let registration = inventory::registration(&d.name)?;
        let current = inventory::select(&inventory::list()?, &d.name)?;
        ensure!(permitted(&current, consent), Stopped);
        ensure!(!CANCELLED.load(Ordering::Relaxed), "Scan canceled");
        let mut session = Self::spawn(command)?;
        ensure!(
            registration == inventory::registration(&d.name)?,
            "WSL registration changed during launch"
        );
        session.registration = registration;
        Ok(session)
    }

    #[cfg(windows)]
    pub(super) fn open_storage(bound: &super::disk::Binding) -> Result<Self> {
        let mut command = Command::new(super::inventory::executable()?);
        command.args(arguments(&bound.name));
        ensure!(!CANCELLED.load(Ordering::Relaxed), "Inspection canceled");
        ensure!(
            bound.registration_id == super::inventory::registration(&bound.name)?,
            "WSL registration changed before launch"
        );
        let mut session = Self::spawn(command)?;
        session.registration = bound.registration_id.clone();
        Ok(session)
    }

    pub(super) fn spawn(mut command: Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stderr = child.stderr.take().unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        // Never forward untrusted diagnostics to the terminal. Keep draining while
        // the helper runs so even a full stderr pipe cannot block protocol I/O.
        thread::spawn(move || {
            let _ = io::copy(&mut stderr, &mut io::sink());
        });
        let (requests, rx) = mpsc::sync_channel::<Request>(1);
        let (tx, replies) = mpsc::sync_channel(1);
        // Cancellation must be writable even while the helper is processing an item.
        let errors = tx.clone();
        thread::spawn(move || {
            for request in rx {
                if let Err(error) = wire::write_frame(&mut input, &request) {
                    let _ = errors.send(Err(error.context("WSL helper missing or pipe closed")));
                    break;
                }
            }
        });
        thread::spawn(move || loop {
            let result = wire::read_frame(&mut output).and_then(|frame| {
                frame.context("Missing WSL helper or closed pipe at .local/lib/dust/dust")
            });
            let failed = result.is_err();
            if tx.send(result).is_err() || failed {
                break;
            }
        });
        Ok(Self {
            child,
            requests,
            replies,
            #[cfg(windows)]
            registration: String::new(),
        })
    }

    pub(super) fn exchange(&mut self, request: Request) -> Result<Reply> {
        self.exchange_with(request, &CANCELLED)
    }

    fn exchange_with(&mut self, request: Request, cancel: &AtomicBool) -> Result<Reply> {
        let seq = request.header().2;
        ensure!(!cancel.load(Ordering::Relaxed), "Scan canceled");
        self.send(request)?;
        self.receive(seq, || {
            ensure!(!cancel.load(Ordering::Relaxed), "Scan canceled");
            Ok(())
        })
    }

    pub(super) fn verify(&mut self, environment: &str) -> Result<()> {
        #[cfg(windows)]
        {
            use super::inventory;
            let current = inventory::select(&inventory::list()?, environment)?;
            ensure!(current.running, Stopped);
            ensure!(
                !self.registration.is_empty()
                    && self.registration == inventory::registration(environment)?,
                "WSL registration changed"
            );
        }
        #[cfg(not(windows))]
        let _ = environment;
        ensure!(self.child.try_wait()?.is_none(), "WSL helper stopped");
        Ok(())
    }

    pub(super) fn send(&self, request: Request) -> Result<()> {
        self.requests
            .try_send(request)
            .context("WSL helper pipe unavailable")
    }

    pub(super) fn receive(&self, seq: u64, mut poll: impl FnMut() -> Result<()>) -> Result<Reply> {
        let start = Instant::now();
        loop {
            poll()?;
            ensure!(
                start.elapsed() < Duration::from_secs(300),
                "WSL helper timeout"
            );
            match self.replies.recv_timeout(Duration::from_millis(100)) {
                Ok(frame) => return wire::decode(&frame?, seq),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => anyhow::bail!("WSL helper disconnected"),
            }
        }
    }
}

#[cfg(windows)]
#[derive(Debug, thiserror::Error)]
#[error("Distribution stopped before launch")]
struct Stopped;

#[derive(serde::Serialize)]
pub(crate) struct Group {
    pub environment: String,
    pub status: &'static str,
    pub username: Option<String>,
    pub uid: Option<u32>,
    pub warnings: Vec<String>,
    pub rows: Vec<Row>,
    #[serde(skip)]
    pub(super) session: Option<Session>,
}
impl Group {
    pub(super) fn new(name: &str) -> Self {
        Self {
            environment: display_text(name),
            status: "empty",
            username: None,
            uid: None,
            warnings: vec![],
            rows: vec![],
            session: None,
        }
    }
    pub(super) fn complete(&self) -> bool {
        matches!(self.status, "scanned" | "empty") && self.rows.iter().all(|r| r.complete)
    }
    fn scanned(&mut self) {
        if !self.rows.is_empty() {
            self.status = "scanned"
        }
    }
}

fn collect(
    native: Group,
    names: &[String],
    mut launch: impl FnMut(&str, Request) -> Result<Option<(Reply, Option<Session>)>>,
) -> Vec<Group> {
    let mut seen = HashSet::new();
    let mut groups = vec![native];
    for name in names.iter().filter(|n| seen.insert(*n)) {
        let mut g = Group::new(name);
        match launch(name, Request::scan(1)) {
            Ok(Some((
                Reply::Storage { .. } | Reply::Preview { .. } | Reply::Outcome { .. },
                _,
            ))) => {
                g.status = "unavailable";
                g.warnings.push("Unexpected WSL reply".into());
            }
            Ok(None) => {
                g.status = "skipped";
                g.warnings.push(
                    "Scan declined or distribution stopped without startup permission".into(),
                );
            }
            Err(e) => {
                g.status = "unavailable";
                g.warnings.push(display_text(&format!("{e:#}")));
            }
            Ok(Some((Reply::Error { code, message, .. }, _))) => {
                g.status = "unavailable";
                g.warnings.push(format!("{code:?}: {message}"));
            }
            Ok(Some((
                Reply::Scan {
                    uid,
                    username,
                    warnings,
                    rows,
                    ..
                },
                session,
            ))) => {
                g.username = Some(username);
                g.uid = Some(uid);
                g.warnings = warnings;
                g.rows = rows;
                g.session = session;
                g.scanned();
            }
        }
        groups.push(g);
    }
    groups
}

#[cfg(windows)]
pub(super) fn scan(names: &[String]) -> Result<(dust::CleanupPlan, Vec<Group>)> {
    use super::inventory;
    use std::io::{IsTerminal, Write};
    ctrlc::set_handler(|| CANCELLED.store(true, Ordering::Relaxed))?;
    let interactive = io::stdin().is_terminal() && io::stderr().is_terminal();
    scan_with(names, |name, request| {
        ensure!(!CANCELLED.load(Ordering::Relaxed), "Scan canceled");
        let d = inventory::select(&inventory::list()?, name)?;
        if interactive {
            let state = if d.running { "running" } else { "stopped" };
            eprint!(
                "Scan {} ({state}) and allow WSL to start it if needed? [y/N] ",
                display_text(name)
            );
            io::stderr().flush()?;
            let mut answer = String::new();
            io::stdin().read_line(&mut answer)?;
            if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                return Ok(None);
            }
        } else if !d.running {
            return Ok(None);
        }
        let mut session = match Session::open(&d, interactive) {
            Err(e) if e.is::<Stopped>() => return Ok(None),
            other => other?,
        };
        Ok(Some((session.exchange(request)?, Some(session))))
    })
}

fn scan_with(
    names: &[String],
    launch: impl FnMut(&str, Request) -> Result<Option<(Reply, Option<Session>)>>,
) -> Result<(dust::CleanupPlan, Vec<Group>)> {
    use dust::{DeleteMode, Plan, Recovery};
    let config = dust::default_config_path()
        .as_deref()
        .map(dust::load_config_from)
        .transpose()?
        .unwrap_or_default();
    let (plan, report) = Plan::combined_globals(&CANCELLED)?;
    let plan = plan.with_exclusions(&config.exclude);
    let mut windows = Group::new("Windows");
    windows.warnings = plan
        .skipped
        .iter()
        .map(|s| display_text(&format!("{}: {:?}", s.target, s.status)))
        .collect();
    let native = plan.review(DeleteMode::Trash);
    windows.rows = native
        .items()
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let measured = &report.rows[t.wsl_row_index().expect("combined measurement")];
            Row {
                id: i as u64 + 1,
                provider: display_text(t.label()),
                path: display_text(&t.reveal_path().unwrap_or_default().to_string_lossy()),
                logical_bytes: measured.bytes.map(|_| t.size()),
                complete: measured.complete && measured.bytes.is_some(),
                eligible: t.selectable(),
                impact: t.recovery().impact().into(),
                individual: t.selectable() && t.recovery() == Recovery::Expensive,
            }
        })
        .collect();
    windows.scanned();
    let groups = collect(windows, names, launch);
    ensure!(!CANCELLED.load(Ordering::Relaxed), "Scan canceled");
    Ok((native, groups))
}

#[cfg(windows)]
pub(super) fn print(groups: &[Group], json: bool) -> Result<()> {
    let complete = groups.iter().all(Group::complete);
    if json {
        println!(
            "{}",
            serde_json::json!({"groups":groups,"complete":complete})
        );
    } else {
        for (i, g) in groups.iter().enumerate() {
            let prefix = if i == 0 { "" } else { "WSL " };
            println!("{prefix}{} [{}]", g.environment, g.status);
            if let (Some(user), Some(uid)) = (&g.username, g.uid) {
                println!("  {user} (uid {uid})")
            }
            for warning in &g.warnings {
                println!("  Warning: {warning}")
            }
            for r in &g.rows {
                let bytes = r
                    .logical_bytes
                    .map_or_else(|| "unknown".into(), |b| format!("{b} logical bytes"));
                let state = if !r.complete {
                    "partial, blocked"
                } else if !r.eligible {
                    "blocked"
                } else if r.individual {
                    "individual selection"
                } else {
                    "eligible"
                };
                println!(
                    "  {} | {} | {bytes} | {state} | {}",
                    r.provider, r.path, r.impact
                );
            }
        }
    }
    ensure!(complete, "Scan incomplete");
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::super::wire::{ErrorCode, PROTOCOL, VERSION};
    use super::*;

    fn empty() -> Reply {
        Reply::Scan {
            protocol: PROTOCOL,
            version: VERSION.into(),
            seq: 1,
            uid: 1000,
            username: "tester".into(),
            warnings: vec![],
            rows: vec![],
        }
    }

    #[test]
    fn wsl_start_consent() {
        let names = ["Ubuntu Dev".into(), "Ubuntu Dev".into(), "Stopped".into()];
        let mut launches = vec![];
        // Run real native discovery in a child so history and cache locations
        // are isolated from both the developer and concurrent tests.
        const CHILD: &str = "DUST_WSL_SCAN_TEST_ROOT";
        if let Some(root) = std::env::var_os(CHILD) {
            assert_eq!(
                dust::default_history_path().unwrap(),
                std::path::Path::new(&root).join("history.jsonl")
            );
        } else {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let file = root.join("history.jsonl");
            std::fs::write(&file, []).unwrap();
            let cargo = root.join(".cargo/registry/cache");
            let pip = root.join("pip");
            std::fs::create_dir_all(&cargo).unwrap();
            std::fs::create_dir(&pip).unwrap();
            std::fs::write(cargo.join("unverified.txt"), "abcd").unwrap();
            std::fs::write(pip.join("blob"), "abc").unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "wsl::transport::tests::wsl_start_consent",
                    "--nocapture",
                ])
                .env(CHILD, root)
                .env("DUST_HISTORY_FILE", &file)
                .env("HOME", root)
                .env("CARGO_HOME", root.join(".cargo"))
                .env("PIP_CACHE_DIR", pip)
                .env_remove("PIP_NO_CACHE_DIR")
                .env("USERPROFILE", root)
                .env("LOCALAPPDATA", root)
                .env("XDG_CONFIG_HOME", root)
                .env("XDG_CACHE_HOME", root)
                .env("PATH", "")
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
            let history = std::fs::read(&file).unwrap();
            assert!(history.is_empty());
            return;
        }
        let (_native, groups) = scan_with(&names, |name, request| {
            let d = Distro {
                name: name.into(),
                running: false,
            };
            if !permitted(&d, name == "Ubuntu Dev") {
                return Ok(None);
            }
            launches.push(name.to_owned());
            assert!(matches!(request, Request::Scan { seq: 1, .. }));
            Ok(Some((empty(), None)))
        })
        .unwrap();
        let assert_measured = |suffix: &str, size| {
            let row = groups[0]
                .rows
                .iter()
                .find(|r| r.path.ends_with(suffix))
                .unwrap();
            assert!(row.complete && !row.eligible, "{row:?}");
            assert_eq!(row.logical_bytes, Some(size));
        };
        assert_measured("pip", 3);
        // Windows uses a known folder for home even with USERPROFILE set.
        #[cfg(unix)]
        assert_measured("unverified.txt", 4);
        assert_eq!(launches, ["Ubuntu Dev"]);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[2].status, "skipped");
        assert!(!groups[2].complete());
        assert_eq!(groups[1].status, "empty");
        assert_eq!(
            arguments("Ubuntu Dev"),
            [
                "--distribution",
                "Ubuntu Dev",
                "--cd",
                "~",
                "--exec",
                ".local/lib/dust/dust",
                "wsl-helper"
            ]
        );
    }

    #[test]
    fn wsl_start_consent_isolates_failures() {
        for code in [
            ErrorCode::Incompatible,
            ErrorCode::Identity,
            ErrorCode::ScanFailed,
            ErrorCode::InvalidRequest,
        ] {
            let groups = collect(
                Group::new("Windows"),
                &["missing".into(), "bad".into(), "healthy".into()],
                |name, _| match name {
                    "missing" => anyhow::bail!("Missing helper"),
                    "bad" => Ok(Some((
                        Reply::Error {
                            protocol: PROTOCOL,
                            version: VERSION.into(),
                            seq: 1,
                            code,
                            message: "failed".into(),
                        },
                        None,
                    ))),
                    _ => Ok(Some((empty(), None))),
                },
            );
            assert_eq!(groups[1].status, "unavailable");
            assert_eq!(groups[2].status, "unavailable");
            assert_eq!(groups[3].username.as_deref(), Some("tester"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn wsl_start_consent_cancel_blocked_read() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "read -r request; read -r next"]);
        let cancel = AtomicBool::new(false);
        thread::scope(|scope| {
            let mut session = Session::spawn(command).unwrap();
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(50));
                cancel.store(true, Ordering::Relaxed);
            });
            let err = session
                .exchange_with(Request::scan(1), &cancel)
                .unwrap_err();
            assert_eq!(err.to_string(), "Scan canceled");
        });
    }

    #[cfg(unix)]
    #[test]
    fn wsl_start_consent_pipes() {
        let mut command = Command::new("/bin/sh");
        command
            .env("REPLY", serde_json::to_string(&empty()).unwrap())
            .args([
                "-c",
                r#"read -r request
            test "$request" = "$EXPECTED" || exit 1
            head -c 300000 /dev/zero >&2
            echo "$REPLY"
            read -r request
            echo malformed"#,
            ])
            .env(
                "EXPECTED",
                serde_json::to_string(&Request::scan(1)).unwrap(),
            );
        let mut session = Session::spawn(command).unwrap();
        assert!(matches!(
            session.exchange(Request::scan(1)).unwrap(),
            Reply::Scan { uid: 1000, .. }
        ));
        assert!(session.exchange(Request::scan(2)).is_err());
        for script in [
            "read -r request; exit 127",
            "read -r request; head -c 8388610 /dev/zero",
        ] {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            let mut session = Session::spawn(command).unwrap();
            let error = session.exchange(Request::scan(1)).unwrap_err().to_string();
            assert!(
                error.contains(if script.contains("127") {
                    "Missing"
                } else {
                    "8 MiB"
                }),
                "{error}"
            );
        }
    }
}
