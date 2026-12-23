use super::wire::{
    decode_request, display_text, read_frame, write_frame, ErrorCode, Reply, Request, Row, Status,
    PROTOCOL, VERSION,
};
use anyhow::{ensure, Result};
use dust::{Plan, Recovery, ScanReport};
use std::{
    ffi::CStr,
    io::{BufRead, Write},
    mem::MaybeUninit,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub(super) fn serve(input: impl BufRead + Send + 'static, output: impl Write) -> Result<()> {
    serve_session(input, output, identity, || {
        Plan::wsl_globals(&AtomicBool::new(false))
    })
}

fn serve_session(
    mut input: impl BufRead + Send + 'static,
    mut output: impl Write,
    identity: impl Fn() -> Result<(u32, String)>,
    scan: impl Fn() -> std::io::Result<(Plan, ScanReport)>,
) -> Result<()> {
    let mut last_seq = 0;
    let mut plan: Option<dust::CleanupPlan> = None;
    let mut saved: Option<(u64, dust::Preview, Vec<u64>)> = None;
    let mut user = None;
    while let Some(frame) = read_frame(&mut input)? {
        let request = decode_request(&frame)?;
        let (protocol, version, seq) = request.header();
        if seq <= last_seq {
            write_frame(
                &mut output,
                &error(
                    seq,
                    ErrorCode::InvalidRequest,
                    "WSL request sequence must increase",
                ),
            )?;
            break;
        }
        last_seq = seq;
        if protocol != PROTOCOL || version != VERSION {
            write_frame(
                &mut output,
                &error(
                    seq,
                    ErrorCode::Incompatible,
                    "Incompatible WSL protocol or package version",
                ),
            )?;
            break;
        }
        if let Request::Execute { revision, .. } = request {
            // Execute is terminal, even on rejection. The only further input
            // allowed on this pipe is cancellation.
            let Some((_, preview, ids)) = saved.take().filter(|(r, _, _)| *r == revision) else {
                return write_frame(
                    &mut output,
                    &error(seq, ErrorCode::InvalidRequest, "Stale or missing preview"),
                );
            };
            if identity().ok() != user {
                return write_frame(
                    &mut output,
                    &error(seq, ErrorCode::Identity, "WSL identity changed"),
                );
            }
            let confirmed = match plan
                .as_mut()
                .expect("preview requires scan")
                .confirm(&preview)
            {
                Ok(confirmed) => confirmed,
                Err(reason) => {
                    return write_frame(&mut output, &error(seq, ErrorCode::InvalidRequest, reason))
                }
            };
            let cancel = Arc::new(AtomicBool::new(false));
            let flag = cancel.clone();
            // EOF, malformed frames or a second execute also revoke authority.
            // Do not join a blocked stdin reader when the last outcome is sent.
            std::thread::Builder::new().spawn(move || {
                let _ = read_frame(&mut input);
                flag.store(true, Ordering::Relaxed);
            })?;
            let mut ids = ids.into_iter();
            let mut sent = Ok(());
            confirmed.execute_observed(&cancel, |result, logical_bytes| {
                if sent.is_err() {
                    return;
                }
                let (status, reason) = Status::from_result(result);
                sent = write_frame(
                    &mut output,
                    &Reply::Outcome {
                        protocol: PROTOCOL,
                        version: VERSION.into(),
                        seq,
                        id: ids.next().expect("confirmed preview row"),
                        status,
                        logical_bytes,
                        reason,
                    },
                );
                if sent.is_err() {
                    cancel.store(true, Ordering::Relaxed);
                }
            });
            return sent;
        }
        if matches!(request, Request::Cancel { .. }) {
            break;
        }
        saved = None;
        if let Request::Preview { mode, selected, .. } = request {
            // Plan order is scan order, regardless of client sorting.
            let mut ids: Vec<_> = selected.iter().map(|row| row.id).collect();
            ids.sort_unstable();
            let reply = match plan
                .as_mut()
                .ok_or("Scan required")
                .and_then(|plan| preview(plan, mode, selected))
            {
                Ok(value) => {
                    let bytes = value.bytes();
                    saved = Some((seq, value, ids));
                    Reply::Preview {
                        protocol: PROTOCOL,
                        version: VERSION.into(),
                        seq,
                        revision: seq,
                        bytes,
                    }
                }
                Err(reason) => error(seq, ErrorCode::InvalidRequest, reason),
            };
            write_frame(&mut output, &reply)?;
            continue;
        }
        if plan.is_some() {
            write_frame(
                &mut output,
                &error(
                    seq,
                    ErrorCode::InvalidRequest,
                    "WSL session already scanned",
                ),
            )?;
            continue;
        }

        let (uid, username) = match identity() {
            Ok((uid, name)) if uid != 0 && !name.trim().is_empty() => (uid, name),
            Ok(_) => {
                write_frame(
                    &mut output,
                    &error(
                        seq,
                        ErrorCode::Identity,
                        "WSL helper requires a non-root Linux user with a username",
                    ),
                )?;
                break;
            }
            Err(reason) => {
                write_frame(
                    &mut output,
                    &error(seq, ErrorCode::Identity, &reason.to_string()),
                )?;
                break;
            }
        };
        if matches!(request, Request::Storage { .. }) {
            ensure!(seq == 1, "Storage requires a fresh session");
            let usage = dust::wsl_usage(&AtomicBool::new(false))?;
            ensure!(
                identity()? == (uid, username.clone()),
                "WSL identity changed"
            );
            return write_frame(
                &mut output,
                &Reply::Storage {
                    protocol: PROTOCOL,
                    version: VERSION.into(),
                    seq,
                    uid,
                    username,
                    usage,
                },
            );
        }
        user = Some((uid, username.clone()));
        let (discovered, reply) =
            match scan()
                .map_err(anyhow::Error::from)
                .and_then(|(plan, report)| {
                    let reply = scan_reply(&plan, report, seq, uid, username)?;
                    Ok((plan, reply))
                }) {
                Ok(pair) => pair,
                Err(reason) => {
                    write_frame(
                        &mut output,
                        &error(seq, ErrorCode::ScanFailed, &reason.to_string()),
                    )?;
                    break;
                }
            };
        write_frame(&mut output, &reply)?;
        // Row IDs are one-based indices into this plan for the life of the pipe.
        plan = Some(discovered.review(dust::DeleteMode::Trash));
    }
    Ok(())
}

fn preview(
    plan: &mut dust::CleanupPlan,
    mode: super::wire::Mode,
    selected: Vec<super::wire::Selection>,
) -> Result<dust::Preview, &'static str> {
    plan.set_mode(mode.into());
    for index in 0..plan.items().len() {
        plan.select(index, false, false)?;
    }
    let mut seen = std::collections::HashSet::new();
    for item in selected {
        if !seen.insert(item.id) {
            return Err("Duplicate row ID");
        }
        let index = usize::try_from(item.id)
            .ok()
            .and_then(|i| i.checked_sub(1))
            .ok_or("Invalid row ID")?;
        plan.select(index, true, item.individual)?;
    }
    Ok(plan.preview())
}

fn error(seq: u64, code: ErrorCode, message: &str) -> Reply {
    Reply::Error {
        protocol: PROTOCOL,
        version: VERSION.into(),
        seq,
        code,
        message: display_text(message),
    }
}

fn scan_reply(
    plan: &Plan,
    report: ScanReport,
    seq: u64,
    uid: u32,
    username: String,
) -> Result<Reply> {
    ensure!(!report.cancelled, "WSL scan was canceled");
    let rows = plan
        .targets
        .iter()
        .enumerate()
        .map(|(index, target)| {
            let measured = target
                .wsl_row_index()
                .and_then(|i| report.rows.get(i))
                .ok_or_else(|| anyhow::anyhow!("Missing WSL measurement for row {}", index + 1))?;
            let path = target
                .reveal_path()
                .ok_or_else(|| anyhow::anyhow!("Missing WSL path for row {}", index + 1))?;
            let logical_bytes = measured.bytes.map(|_| target.size());
            let complete = measured.complete && logical_bytes.is_some();
            let eligible = complete && target.selectable();
            let recovery = target.recovery();
            Ok(Row {
                id: index as u64 + 1,
                provider: measured.provider.into(),
                path: display_text(&path.to_string_lossy()),
                logical_bytes,
                complete,
                eligible,
                impact: recovery.impact().into(),
                individual: eligible && recovery == Recovery::Expensive,
            })
        })
        .collect::<Result<_>>()?;
    let warnings = report
        .warnings
        .into_iter()
        .map(|s| display_text(&s))
        .chain(report.rows.iter().flat_map(|row| {
            row.warnings
                .iter()
                .map(|warning| display_text(&format!("{}: {warning}", row.path.display())))
        }))
        .collect();
    Ok(Reply::Scan {
        protocol: PROTOCOL,
        version: VERSION.into(),
        seq,
        uid,
        username: display_text(&username),
        warnings,
        rows,
    })
}

fn identity() -> Result<(u32, String)> {
    // SAFETY: geteuid has no pointer arguments.
    let uid = unsafe { libc::geteuid() };
    ensure!(uid != 0, "WSL helper cannot run as root");
    let mut passwd = MaybeUninit::<libc::passwd>::uninit();
    let mut entry = ptr::null_mut();
    let mut buffer = vec![0u8; 4096];
    loop {
        // SAFETY: all pointers refer to writable storage of the declared sizes.
        let result = unsafe {
            libc::getpwuid_r(
                uid,
                passwd.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut entry,
            )
        };
        if result == libc::ERANGE && buffer.len() < 1024 * 1024 {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        ensure!(
            result == 0 && !entry.is_null(),
            "WSL effective UID has no verified username"
        );
        // SAFETY: a successful lookup returned a passwd entry whose pw_name is
        // NUL-terminated and stored in the live buffer.
        let name = unsafe { CStr::from_ptr((*entry).pw_name) };
        return Ok((uid, name.to_str()?.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use super::super::wire::decode;
    use super::*;

    #[test]
    fn reclaim_guest_one_shot() {
        let mut input = vec![];
        write_frame(
            &mut input,
            &Request::Storage {
                protocol: PROTOCOL,
                version: VERSION.into(),
                seq: 1,
            },
        )
        .unwrap();
        write_frame(
            &mut input,
            &Request::Execute {
                protocol: PROTOCOL,
                version: VERSION.into(),
                seq: 2,
                revision: 1,
            },
        )
        .unwrap();
        for uid in [0, 1000] {
            let mut output = vec![];
            serve_session(
                std::io::Cursor::new(input.clone()),
                &mut output,
                || Ok((uid, "tester".into())),
                || panic!("unexpected cleanup scan"),
            )
            .unwrap();
            let mut reader = output.as_slice();
            let reply = decode(&read_frame(&mut reader).unwrap().unwrap(), 1).unwrap();
            assert!(reader.is_empty());
            if uid == 0 {
                assert!(matches!(
                    reply,
                    Reply::Error {
                        code: ErrorCode::Identity,
                        ..
                    }
                ));
            } else {
                assert!(matches!(reply, Reply::Storage { uid: 1000, .. }));
            }
        }
    }

    #[test]
    fn wsl_review_revision_helper() {
        use super::super::wire::{Mode, Selection};
        let mut requests = Vec::new();
        write_frame(&mut requests, &Request::scan(1)).unwrap();
        for (seq, selected) in [
            (
                2,
                vec![Selection {
                    id: 1,
                    individual: true,
                }],
            ),
            (3, vec![]),
        ] {
            write_frame(
                &mut requests,
                &Request::Preview {
                    protocol: PROTOCOL,
                    version: VERSION.into(),
                    seq,
                    mode: Mode::DryRun,
                    selected,
                },
            )
            .unwrap();
        }
        let mut output = Vec::new();
        serve_session(
            std::io::Cursor::new(requests),
            &mut output,
            || Ok((1000, "tester".into())),
            || Ok((Plan::default(), ScanReport::default())),
        )
        .unwrap();
        let mut lines = output.split(|b| *b == b'\n').skip(1);
        assert!(matches!(
            decode(lines.next().unwrap(), 2).unwrap(),
            Reply::Error {
                code: ErrorCode::InvalidRequest,
                ..
            }
        ));
        assert!(matches!(
            decode(lines.next().unwrap(), 3).unwrap(),
            Reply::Preview {
                revision: 3,
                bytes: 0,
                ..
            }
        ));
    }

    #[test]
    fn wsl_helper_keeps_one_scan_per_session() {
        let mut requests = Vec::new();
        for seq in [1, 2, 2] {
            write_frame(&mut requests, &Request::scan(seq)).unwrap();
        }
        let mut output = Vec::new();
        serve_session(
            std::io::Cursor::new(requests),
            &mut output,
            || Ok((1000, "u\n\u{202e}ser".into())),
            || {
                Ok((
                    Plan::default(),
                    ScanReport {
                        warnings: vec!["notice\nConfirm".into()],
                        ..Default::default()
                    },
                ))
            },
        )
        .unwrap();
        let mut lines = output
            .strip_suffix(b"\n")
            .unwrap()
            .split(|byte| *byte == b'\n');
        let Reply::Scan {
            username,
            warnings,
            rows,
            ..
        } = decode(lines.next().unwrap(), 1).unwrap()
        else {
            panic!("expected scan reply");
        };
        assert_eq!(username, "u\\u{a}\\u{202e}ser");
        assert_eq!(warnings, ["notice\\u{a}Confirm"]);
        assert!(rows.is_empty());
        for _ in 0..2 {
            assert!(matches!(
                decode(lines.next().unwrap(), 2).unwrap(),
                Reply::Error {
                    code: ErrorCode::InvalidRequest,
                    ..
                }
            ));
        }
        assert!(lines.next().is_none());
    }

    #[test]
    fn wsl_helper_rejects_root_mismatches_and_bad_frames_before_scanning() {
        let mut root_request = Vec::new();
        write_frame(&mut root_request, &Request::scan(1)).unwrap();
        let mut output = Vec::new();
        serve_session(
            std::io::Cursor::new(root_request.clone()),
            &mut output,
            || Ok((0, "root".into())),
            || panic!("scan invoked"),
        )
        .unwrap();
        assert!(matches!(
            decode(&output, 1).unwrap(),
            Reply::Error {
                code: ErrorCode::Identity,
                ..
            }
        ));

        let mut incompatible = Vec::new();
        write_frame(
            &mut incompatible,
            &Request::Scan {
                protocol: 2,
                version: VERSION.into(),
                seq: 1,
            },
        )
        .unwrap();
        output.clear();
        serve_session(
            std::io::Cursor::new(incompatible),
            &mut output,
            || panic!("identity invoked"),
            || panic!("scan invoked"),
        )
        .unwrap();
        assert!(matches!(
            decode(&output, 1).unwrap(),
            Reply::Error {
                code: ErrorCode::Incompatible,
                ..
            }
        ));

        let oversized = vec![b' '; 8 * 1024 * 1024 + 2];
        for invalid in [
            b"{}\n".as_slice(),
            b"\xff\n",
            &root_request[..root_request.len() - 1],
            &oversized,
        ] {
            output.clear();
            assert!(serve_session(
                std::io::Cursor::new(invalid.to_vec()),
                &mut output,
                || panic!("identity invoked"),
                || panic!("scan invoked")
            )
            .is_err());
            assert!(output.is_empty());
        }
    }

    #[test]
    fn wsl_helper_requires_local_home() {
        const CHILD: &str = "DUST_WSL_HOME_TEST";
        if std::env::var_os(CHILD).is_some() {
            let mut requests = Vec::new();
            write_frame(&mut requests, &Request::scan(1)).unwrap();
            let mut output = Vec::new();
            serve_session(
                std::io::Cursor::new(requests),
                &mut output,
                || Ok((1000, "tester".into())),
                || Plan::wsl_globals(&false.into()),
            )
            .unwrap();
            assert!(matches!(
                decode(&output, 1).unwrap(),
                Reply::Error {
                    code: ErrorCode::ScanFailed,
                    ..
                }
            ));
            return;
        }
        let Some(dir) = crate::wsl::fixture() else {
            return;
        };
        for home in [dir.path().join("missing"), "/proc".into()] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "wsl::helper::tests::wsl_helper_requires_local_home",
                    "--nocapture",
                ])
                .env_clear()
                .env(CHILD, "1")
                .env("HOME", home)
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
        }
    }

    #[test]
    fn wsl_execute_isolated() {
        use crate::wsl::wire::{Mode, Selection};
        use std::{
            cell::Cell,
            fs,
            io::BufReader,
            os::unix::{fs::symlink, net::UnixStream},
            path::Path,
            process::Command,
            thread,
        };

        // A separate process confines discovery, the move journal and Trash
        // to the fixture without changing HOME in concurrent tests.
        const CHILD: &str = "DUST_WSL_EXECUTE_TEST";
        if std::env::var_os(CHILD).is_none() {
            let Some(home) = crate::wsl::fixture() else {
                return;
            };
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "wsl::helper::tests::wsl_execute_isolated",
                    "--nocapture",
                ])
                .env_clear()
                .env(CHILD, "1")
                .env("PATH", "")
                .env("HOME", home.path())
                .current_dir(home.path())
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
            return;
        }
        assert_eq!(
            std::env::current_dir().unwrap(),
            Path::new(&std::env::var_os("HOME").unwrap())
        );
        assert!(fs::read_dir(".").unwrap().next().is_none());
        let bucket = Path::new(".cargo/registry/cache/example");
        let archive = bucket.join("a.crate");
        for case in [
            "pinned",
            "invalid",
            "config_link",
            "stale",
            "user",
            "content",
            "preserved_mtime",
            "duplicate_link",
            "swap",
            "unavailable",
            "trash",
            "permanent",
        ] {
            fs::create_dir_all(bucket).unwrap();
            fs::write(&archive, b"abc").unwrap();
            if case == "duplicate_link" {
                fs::hard_link(&archive, bucket.join("b.crate")).unwrap();
            } else if case == "permanent" {
                fs::hard_link(&archive, "outside.crate").unwrap();
            }
            let config = Path::new(".config/dust/config.toml");
            fs::create_dir_all(config.parent().unwrap()).unwrap();
            match case {
                "pinned" => fs::write(
                    config,
                    r#"exclude = ["~/.cargo/registry/cache/example/a.crate"]"#,
                )
                .unwrap(),
                "invalid" => fs::write(config, "bad = 1").unwrap(),
                "config_link" => symlink("/dev/null", config).unwrap(),
                _ => {}
            }
            let (mut client, server) = UnixStream::pair().unwrap();
            let worker = thread::spawn(move || {
                let repeat = Cell::new(false);
                serve_session(
                    BufReader::new(server.try_clone().unwrap()),
                    server,
                    || {
                        let uid = if repeat.replace(true) && case == "user" {
                            1001
                        } else {
                            1000
                        };
                        Ok((uid, "tester".into()))
                    },
                    || Plan::wsl_globals(&false.into()),
                )
                .unwrap();
            });
            let mut reader = BufReader::new(client.try_clone().unwrap());
            let mut exchange = |request: Request| {
                write_frame(&mut client, &request).unwrap();
                decode(
                    &read_frame(&mut reader).unwrap().unwrap(),
                    request.header().2,
                )
                .unwrap()
            };
            let scan = exchange(Request::scan(1));
            if matches!(case, "invalid" | "config_link") {
                assert!(matches!(
                    scan,
                    Reply::Error {
                        code: ErrorCode::ScanFailed,
                        ..
                    }
                ));
                worker.join().unwrap();
                fs::remove_file(config).unwrap();
                continue;
            }
            let Reply::Scan { rows, .. } = scan else {
                panic!("scan")
            };
            if case == "duplicate_link" {
                assert!(rows.iter().all(|row| !row.eligible));
                client.shutdown(std::net::Shutdown::Write).unwrap();
                worker.join().unwrap();
                fs::remove_file(bucket.join("b.crate")).unwrap();
                continue;
            }
            assert_eq!(rows[0].eligible, case != "pinned", "{rows:?}");
            let preview = exchange(Request::Preview {
                protocol: PROTOCOL,
                version: VERSION.into(),
                seq: 2,
                mode: if case == "permanent" {
                    Mode::Permanent
                } else {
                    Mode::Trash
                },
                selected: vec![Selection {
                    id: rows[0].id,
                    individual: false,
                }],
            });
            if case == "pinned" {
                assert!(matches!(
                    preview,
                    Reply::Error {
                        code: ErrorCode::InvalidRequest,
                        ..
                    }
                ));
                client.shutdown(std::net::Shutdown::Write).unwrap();
                worker.join().unwrap();
                fs::remove_file(config).unwrap();
                continue;
            }
            assert!(matches!(preview, Reply::Preview { bytes: 3, .. }));
            let trash = Path::new(".local/share/Trash");
            match case {
                "content" => fs::write(&archive, b"changed").unwrap(),
                "preserved_mtime" => {
                    let before = archive.metadata().unwrap().modified().unwrap();
                    thread::sleep(std::time::Duration::from_millis(20));
                    fs::write(&archive, b"xyz").unwrap();
                    fs::File::open(&archive)
                        .unwrap()
                        .set_modified(before)
                        .unwrap();
                    assert_eq!(archive.metadata().unwrap().modified().unwrap(), before);
                }
                "swap" => {
                    fs::rename(bucket, "original").unwrap();
                    fs::create_dir(bucket).unwrap();
                    fs::write(&archive, b"abc").unwrap();
                }
                "unavailable" => {
                    fs::create_dir_all(trash.parent().unwrap()).unwrap();
                    fs::create_dir("outside").unwrap();
                    symlink(std::env::current_dir().unwrap().join("outside"), trash).unwrap();
                }
                _ => {}
            }
            let result = exchange(Request::Execute {
                protocol: PROTOCOL,
                version: VERSION.into(),
                seq: 3,
                revision: if case == "stale" { 1 } else { 2 },
            });
            worker.join().unwrap();
            match case {
                "user" | "stale" => assert!(matches!(result, Reply::Error { .. })),
                "unavailable" => {
                    assert!(matches!(
                        result,
                        Reply::Outcome {
                            status: Status::Failed,
                            ..
                        }
                    ));
                    assert!(fs::read_dir("outside").unwrap().next().is_none());
                    fs::remove_file(trash).unwrap();
                }
                "trash" | "permanent" => {
                    assert!(
                        matches!(
                            result,
                            Reply::Outcome {
                                status: Status::Completed,
                                logical_bytes: 3,
                                ..
                            }
                        ),
                        "{result:?}"
                    );
                    assert!(!bucket.exists());
                    if case == "trash" {
                        let moved = fs::read_dir(trash.join("files"))
                            .unwrap()
                            .next()
                            .unwrap()
                            .unwrap()
                            .path();
                        assert_eq!(fs::read(moved.join("a.crate")).unwrap(), b"abc");
                    } else {
                        assert_eq!(fs::read("outside.crate").unwrap(), b"abc");
                    }
                    continue;
                }
                _ => assert!(matches!(
                    result,
                    Reply::Outcome {
                        status: Status::Skipped,
                        ..
                    }
                )),
            }
            assert!(archive.exists());
            if case == "preserved_mtime" {
                assert_eq!(fs::read(&archive).unwrap(), b"xyz");
            }
        }
    }
}
