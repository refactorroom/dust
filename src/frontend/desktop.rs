//! Tab-separated protocol for the bundled macOS app.

use crate::cli::Cli;
use dust::{desktop_caches, CleanStatus, DesktopAction};

pub(crate) fn run(cli: &Cli) -> anyhow::Result<()> {
    let action = if cli.dry_run && cli.details {
        DesktopAction::PreviewDetails
    } else if cli.dry_run {
        DesktopAction::Preview
    } else if cli.trash && cli.yes {
        DesktopAction::TrashConfirmed
    } else {
        anyhow::bail!("Desktop cleanup requires confirmed cache names and Trash mode");
    };

    for result in desktop_caches(&cli.cache, action)? {
        let error = match result.status {
            CleanStatus::Freed => String::new(),
            CleanStatus::DryRun if cli.dry_run => String::new(),
            CleanStatus::DryRun => anyhow::bail!("Unexpected preview"),
            CleanStatus::Error(e) | CleanStatus::Skipped(e) => e.replace(['\r', '\n', '\t'], " "),
        };
        println!("{}\t{}\t{error}", result.target, result.bytes);
    }
    Ok(())
}
