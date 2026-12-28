//! Line-delimited desktop review session. Legacy tab-separated requests are read-only.

use crate::cli::Cli;
use dust::{desktop_caches, CleanStatus, DesktopAction};

/// Only a helper launched by its sibling app can confirm a desktop review.
pub(crate) fn bundled_parent() -> bool {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Path};
    let Ok(helper) = std::env::current_exe() else {
        return false;
    };
    let mut path = [0u8; 4096];
    // SAFETY: proc_pidpath writes at most the supplied buffer length.
    let len =
        unsafe { libc::proc_pidpath(libc::getppid(), path.as_mut_ptr().cast(), path.len() as u32) };
    len > 0
        && helper.ends_with("Contents/MacOS/dust-cli")
        && helper.with_file_name("Dust") == Path::new(OsStr::from_bytes(&path[..len as usize]))
}

pub(crate) fn run(cli: &Cli) -> anyhow::Result<()> {
    if !cli.dry_run && cli.permanent && cli.yes && cli.cache.is_empty() {
        anyhow::ensure!(
            cli.projects.is_none() && !cli.has_any_cleaner_flag() && !cli.tui,
            "Desktop is global only"
        );
        return session(cli);
    }
    let action = if cli.dry_run && cli.details {
        DesktopAction::PreviewDetails
    } else if cli.dry_run {
        DesktopAction::Preview
    } else if cli.trash && cli.yes {
        DesktopAction::TrashConfirmed
    } else {
        anyhow::bail!("Desktop cleanup requires a live review session");
    };

    for result in desktop_caches(&cli.cache, action)? {
        let error = match result.status {
            CleanStatus::Freed => String::new(),
            CleanStatus::DryRun if cli.dry_run => String::new(),
            CleanStatus::DryRun => anyhow::bail!("Unexpected preview"),
            CleanStatus::Error(e) | CleanStatus::Skipped(e) => e.replace(['\r', '\n', '\t'], " "),
            _ => anyhow::bail!("Unexpected status"),
        };
        println!("{}\t{}\t{error}", result.target, result.bytes);
    }
    Ok(())
}

use dust::{Caches, DeleteMode, Plan, Recovery};
use serde_json::json;
use std::{
    collections::HashSet,
    hash::BuildHasher,
    io::{self, BufRead, Write},
};
#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Request {
    Preview(Vec<String>),
    Confirm(String),
}
fn send(value: serde_json::Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{value}")?;
    out.flush()
}
fn session(cli: &Cli) -> anyhow::Result<()> {
    let config = cli.load_config()?;
    let mut review = Plan::scan_for_mode(Caches::ALL, &[], &[], DeleteMode::Permanent)
        .with_exclusions(&config.exclude)
        .with_exclusions(&config.pins)
        .review(DeleteMode::Permanent);
    let session = std::collections::hash_map::RandomState::new().hash_one(std::process::id());
    let ids: Vec<_> = (0..review.items().len())
        .map(|i| format!("{session:x}-{i}"))
        .collect();
    let rows: Vec<_> = review
        .items()
        .iter()
        .zip(&ids)
        .map(|(t, id)| {
            let path = t.reveal_path().unwrap_or_default();
            let impact = format!(
                "{} — {} — {}",
                path.display(),
                t.evidence(),
                t.recovery().impact()
            );
            json!({
                "id":id, "name":t.label(), "bytes":t.size(),
                "eligible":t.selectable(), "individual":t.recovery()==Recovery::Expensive,
                "impact":impact,"error":""
            })
        })
        .collect();
    send(json!({"version":1,"rows":rows}))?;
    let mut pending = None;
    for (n, line) in io::stdin().lock().lines().enumerate() {
        match serde_json::from_str(&line?)? {
            Request::Preview(selected) => {
                let set: HashSet<_> = selected.iter().collect();
                anyhow::ensure!(
                    set.len() == selected.len()
                        && !set.is_empty()
                        && set.iter().all(|id| ids.contains(id)),
                    "Unknown or duplicate row"
                );
                for (i, id) in ids.iter().enumerate() {
                    review
                        .select(i, set.contains(id), selected.len() == 1)
                        .map_err(anyhow::Error::msg)?;
                }
                let preview = review.preview();
                let token = format!("{session:x}.{n}");
                send(
                    json!({"mode":"permanent","token":token,"bytes":preview.bytes(),"count":preview.count()}),
                )?;
                pending = Some((token, preview));
            }
            Request::Confirm(token) => {
                let (expected, p) = pending
                    .take()
                    .ok_or_else(|| anyhow::anyhow!("Missing review"))?;
                anyhow::ensure!(token == expected, "Stale review");
                let results = review
                    .confirm(&p)
                    .map_err(anyhow::Error::msg)?
                    .execute(&false.into());
                let rows: Vec<_> = results
                    .iter()
                    .map(|r| {
                        let outcome = format!("{:?}", r.status);
                        let error = if matches!(r.status, CleanStatus::Deleted) {
                            ""
                        } else {
                            &outcome
                        };
                        json!({
                            "id":r.target,"name":r.target,"bytes":r.bytes,"impact":outcome,
                            "eligible":false,"individual":false,"error":error
                        })
                    })
                    .collect();
                send(json!({"version":1,"rows":rows}))?;
                break;
            }
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct ScanPayload {
    roots: Vec<std::path::PathBuf>,
    #[serde(default)]
    aggressive: bool,
    #[serde(default)]
    older_than_days: Option<u64>,
}

#[derive(serde::Deserialize)]
struct PreviewPayload {
    ids: Vec<String>,
    mode: String,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum ProjectRequest {
    Scan {
        scan: ScanPayload,
    },
    Cancel {
        cancel: bool,
    },
    Pin {
        pin: std::path::PathBuf,
        pinned: bool,
    },
    Preview {
        preview: PreviewPayload,
    },
    Confirm {
        confirm: String,
    },
}

pub(crate) fn run_projects(cli: &Cli) -> anyhow::Result<()> {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    };
    use std::time::SystemTime;

    let session = std::collections::hash_map::RandomState::new().hash_one(std::process::id());
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_reader = Arc::clone(&cancel);
    let (tx, rx) = mpsc::channel::<anyhow::Result<ProjectRequest>>();

    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let parsed = match line {
                Ok(raw) => {
                    serde_json::from_str::<ProjectRequest>(&raw).map_err(anyhow::Error::from)
                }
                Err(err) => Err(anyhow::Error::from(err)),
            };
            match parsed {
                Ok(ProjectRequest::Cancel { cancel: true }) => {
                    cancel_reader.store(true, Ordering::Relaxed);
                }
                Ok(ProjectRequest::Cancel { cancel: false }) => {}
                other => {
                    if tx.send(other).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut last_scan: Option<(dust::ProjectExplorerReport, dust::ProjectScanOptions)> = None;
    let mut pending: Option<(String, dust::CleanupPlan, dust::Preview)> = None;
    let mut seq = 0usize;

    for msg in rx {
        match msg? {
            ProjectRequest::Scan { scan } => {
                pending = None;
                cancel.store(false, Ordering::Relaxed);
                let config = cli.load_config()?;
                let options = dust::ProjectScanOptions {
                    roots: scan.roots,
                    aggressive: scan.aggressive,
                    older_than_days: scan.older_than_days,
                    pins: config.pins,
                    excludes: config.exclude,
                    now: SystemTime::now(),
                };
                match dust::explore_projects(&options, &cancel) {
                    Ok(report) => {
                        send(json!({
                            "version": 2,
                            "projects": report.projects,
                            "warnings": report.warnings,
                            "cancelled": report.cancelled,
                        }))?;
                        last_scan = Some((report, options));
                    }
                    Err(err) => {
                        send(json!({
                            "version": 2,
                            "projects": [],
                            "warnings": [err],
                            "cancelled": false,
                        }))?;
                        last_scan = None;
                    }
                }
            }
            ProjectRequest::Cancel { .. } => {}
            ProjectRequest::Pin { pin, pinned } => {
                let mut config = cli.load_config()?;
                let config_path = cli
                    .config_path()
                    .ok_or_else(|| anyhow::anyhow!("No config path available"))?;
                if pinned {
                    dust::pin_path(&mut config, pin);
                } else {
                    dust::unpin_path(&mut config, &pin);
                }
                dust::save_config_to(&config_path, &config)?;
                send(json!({"ok": true}))?;
            }
            ProjectRequest::Preview { preview } => {
                anyhow::ensure!(
                    preview.mode == "trash",
                    "Project Explorer desktop cleanup only supports trash mode"
                );
                let (report, options) = last_scan
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Scan before previewing"))?;
                let known_ids: HashSet<&str> = report
                    .projects
                    .iter()
                    .flat_map(|p| p.artifacts.iter().map(|a| a.id.as_str()))
                    .collect();
                let selected: HashSet<&str> = preview.ids.iter().map(String::as_str).collect();
                anyhow::ensure!(
                    !selected.is_empty()
                        && selected.len() == preview.ids.len()
                        && selected.iter().all(|id| known_ids.contains(id)),
                    "Unknown or duplicate artifact"
                );
                let plan = dust::plan_from_project_artifacts(report, &preview.ids, options);
                let mut review = plan.review(DeleteMode::Trash);
                let single = preview.ids.len() == 1;
                for i in 0..review.items().len() {
                    review.select(i, true, single).map_err(anyhow::Error::msg)?;
                }
                let summary = review.preview();
                anyhow::ensure!(
                    summary.count() > 0,
                    "No eligible artifacts available to review"
                );
                seq += 1;
                let token = format!("{session:x}.{seq}");
                send(json!({
                    "token": token,
                    "mode": "trash",
                    "count": summary.count(),
                    "bytes": summary.bytes(),
                }))?;
                pending = Some((token, review, summary));
            }
            ProjectRequest::Confirm { confirm } => {
                let (expected, mut review, summary) = pending
                    .take()
                    .ok_or_else(|| anyhow::anyhow!("Missing review"))?;
                anyhow::ensure!(confirm == expected, "Stale review");
                let config = cli.load_config()?;
                let cancel_exec = AtomicBool::new(false);
                let results = review
                    .confirm(&summary)
                    .map_err(anyhow::Error::msg)?
                    .execute_with_pins(&cancel_exec, &config.pins);
                dust::record_cleanup_history(DeleteMode::Trash, &results);
                send(json!({"results": results}))?;
            }
        }
    }
    Ok(())
}
