mod cleaners;
mod cli;
mod scanner;
mod ui;
mod utils;

use std::time::Instant;

use clap::Parser;

use crate::cleaners::{CleanCategory, CleanResult, CleanStatus, Cleaner};
use crate::cli::{Cli, DeleteMode};
use crate::scanner::{scan_projects, ProjectArtifact, ScanConfig};
use crate::utils::safe_delete_path;

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    if cli.should_launch_tui() {
        anyhow::bail!("TUI mode is not yet wired; pass a cleaner flag or --projects");
    }

    run_cli(&cli)
}

fn run_cli(cli: &Cli) -> anyhow::Result<()> {
    let start = Instant::now();
    let mode = cli.delete_mode();
    let spinner = ui::create_spinner("Scanning caches and project artifacts...");

    let selected_cleaners = cleaners::build_cleaners(
        cli.all || cli.go,
        cli.all || cli.rust,
        cli.all || cli.node,
        cli.all || cli.macos,
    );

    let mut results = Vec::new();
    let mut active_cleaners: Vec<Box<dyn Cleaner>> = Vec::new();
    let mut estimated_bytes = 0u64;

    for cleaner in selected_cleaners {
        if cleaner.detect() {
            estimated_bytes = estimated_bytes.saturating_add(cleaner.estimate_size());
            active_cleaners.push(cleaner);
        } else {
            let skipped = cleaner.clean(DeleteMode::DryRun);
            if let CleanStatus::Skipped(ref reason) = skipped.status {
                spinner.suspend(|| ui::print_skip(&skipped.target, reason));
            }
            results.push(skipped);
        }
    }

    let artifacts: Vec<ProjectArtifact> = match &cli.projects {
        Some(root) => scan_projects(&ScanConfig {
            root: root.clone(),
            aggressive: cli.aggressive,
            older_than_days: cli.older_than,
        }),
        None => Vec::new(),
    };

    for artifact in &artifacts {
        estimated_bytes = estimated_bytes.saturating_add(artifact.size);
    }

    spinner.finish_and_clear();

    let actionable_count = active_cleaners.len() + artifacts.len();
    if mode != DeleteMode::DryRun
        && !cli.yes
        && actionable_count > 0
        && !ui::confirm_execution(estimated_bytes, actionable_count, mode)?
    {
        println!("Aborted.");
        return Ok(());
    }

    for cleaner in &active_cleaners {
        results.push(cleaner.clean(mode));
    }

    for artifact in &artifacts {
        results.push(clean_project_artifact(artifact, mode));
    }

    let total_bytes: u64 = results
        .iter()
        .filter(|r| matches!(r.status, CleanStatus::Freed | CleanStatus::DryRun))
        .map(|r| r.bytes)
        .sum();

    println!("{}", ui::render_summary_table(&results));
    println!(
        "{}",
        ui::format_footer(total_bytes, start.elapsed(), mode == DeleteMode::DryRun)
    );

    Ok(())
}

fn clean_project_artifact(artifact: &ProjectArtifact, mode: DeleteMode) -> CleanResult {
    let target = artifact.path.display().to_string();
    match safe_delete_path(&artifact.path, mode) {
        Ok(bytes) => CleanResult {
            target,
            category: CleanCategory::Project,
            bytes,
            status: if mode == DeleteMode::DryRun {
                CleanStatus::DryRun
            } else {
                CleanStatus::Freed
            },
        },
        Err(err) => CleanResult {
            target,
            category: CleanCategory::Project,
            bytes: 0,
            status: CleanStatus::Error(err.to_string()),
        },
    }
}
