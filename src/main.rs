mod cleaners;
mod cli;
mod scanner;
mod tui;
mod ui;
mod utils;

use std::time::Instant;

use clap::Parser;

use crate::cleaners::{clean_project_path, CleanStatus, Cleaner};
use crate::cli::{Cli, DeleteMode};
use crate::scanner::{scan_projects, ProjectArtifact, ScanConfig};

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    if cli.desktop {
        return run_desktop(&cli);
    }

    if cli.should_launch_tui() {
        return tui::run_tui(&cli);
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
        results.push(clean_project_path(&artifact.path, mode));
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

/// The GUI reads tab-separated name, bytes and error fields. Only explicitly
/// confirmed names may be moved to Trash. There is no permanent delete mode.
fn run_desktop(cli: &Cli) -> anyhow::Result<()> {
    let scan = cli.dry_run;
    anyhow::ensure!(
        scan || (cli.trash && cli.yes && !cli.cache.is_empty()),
        "Desktop cleanup requires confirmed cache names and Trash mode"
    );
    let cleaners = cleaners::all_cleaners();
    for name in &cli.cache {
        anyhow::ensure!(cleaners.iter().any(|c| c.name() == name), "Unknown cache");
    }
    for cleaner in cleaners {
        let name = cleaner.name();
        if !cli.cache.is_empty() && !cli.cache.iter().any(|n| n == name) {
            continue;
        }
        if !cleaner.detect() {
            if !scan {
                println!("{name}\t0\tCache unavailable");
            }
            continue;
        }
        if scan {
            println!("{name}\t{}\t", cleaner.estimate_size());
        } else {
            let result = cleaner.clean(DeleteMode::Trash);
            let error = match result.status {
                CleanStatus::Freed => String::new(),
                CleanStatus::Error(e) | CleanStatus::Skipped(e) => e,
                CleanStatus::DryRun => anyhow::bail!("Unexpected preview"),
            };
            println!(
                "{name}\t{}\t{}",
                result.bytes,
                error.replace(['\r', '\n', '\t'], " ")
            );
        }
    }
    Ok(())
}
