//! Line-delimited desktop review session. Legacy tab-separated requests are read-only.

use crate::cli::Cli;
use dust::{desktop_caches, CleanStatus, DesktopAction};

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
    let mut review = Plan::scan(Caches::ALL, None)
        .with_exclusions(&cli.load_config()?.exclude)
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
