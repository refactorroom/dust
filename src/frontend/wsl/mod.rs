#[cfg(any(windows, test))]
mod backend;
#[cfg(any(windows, test))]
mod disk;
#[cfg(any(windows, test))]
mod execute;
#[cfg(target_os = "linux")]
mod helper;
#[cfg(any(windows, test))]
mod inventory;
#[cfg(any(windows, test))]
mod maintenance;
#[cfg(any(windows, test))]
mod reclaim;
#[cfg(any(windows, test))]
mod report;
#[cfg(any(windows, test))]
pub(crate) mod review;
#[cfg(any(windows, test))]
mod setup;
#[cfg(any(windows, test))]
mod storage;
#[cfg(any(windows, test))]
mod transport;
#[cfg(test)]
mod windows_reclaim;
mod wire;

#[cfg(target_os = "linux")]
pub fn run_helper() -> anyhow::Result<()> {
    helper::serve(
        std::io::BufReader::new(std::io::stdin()),
        std::io::stdout().lock(),
    )
}

#[cfg(windows)]
mod args;
#[cfg(windows)]
pub use args::Args;
#[cfg(windows)]
use args::Command;

#[cfg(windows)]
pub fn run(args: Args) -> anyhow::Result<()> {
    match args.command {
        Command::Storage { distro, json } => storage::run(distro.as_deref(), false, json)?,
        Command::Reclaim {
            distro,
            dry_run,
            json,
        } => {
            if !dry_run {
                use std::io::{self, IsTerminal};
                anyhow::ensure!(
                    io::stdin().is_terminal()
                        && io::stdout().is_terminal()
                        && io::stderr().is_terminal(),
                    "Live reclaim requires an interactive terminal. Use --dry-run."
                );
                reclaim::require_live(&reclaim::Platform::default())?;
                anyhow::bail!("No validated compaction backend");
            }
            storage::run(Some(&distro), true, json)?;
        }
        Command::Setup { distro } => {
            let selected = inventory::select(&inventory::list()?, &distro)?;
            let bundle = std::env::current_exe()?.with_file_name("helpers");
            setup::request_setup(&selected, &bundle)?;
        }
        Command::History { json } => report::history(json)?,
        Command::Review { distro, dry_run } => {
            use std::io::{self, IsTerminal};
            anyhow::ensure!(
                io::stdin().is_terminal()
                    && io::stdout().is_terminal()
                    && io::stderr().is_terminal(),
                "Review requires an interactive terminal"
            );
            let (native, groups) = transport::scan(&distro)?;
            let mut review = review::Review::new(native, groups);
            crate::tui::environments::run(
                &mut review,
                dry_run,
                io::stdin().lock(),
                io::stdout().lock(),
                |review, ticket| {
                    let items = execute::execute(review, ticket, &transport::CANCELLED);
                    report::finish(&items)
                },
            )?;
            anyhow::ensure!(
                !review.cancelled() && review.groups.iter().all(transport::Group::complete),
                "Review incomplete"
            );
        }
        Command::Scan { distro, json } => {
            let (_native, groups) = transport::scan(&distro)?;
            transport::print(&groups, json)?;
        }
        Command::List => {
            for distro in inventory::list()? {
                let state = if distro.running { "running" } else { "stopped" };
                println!("{}\t{state}", wire::display_text(&distro.name));
            }
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
fn fixture() -> Option<tempfile::TempDir> {
    use std::{path::Path, process::Command};
    let mount = |path: &Path| {
        let result = Command::new("findmnt")
            .args(["-nro", "ID", "-T"])
            .arg(path)
            .output()
            .ok()?;
        result.status.success().then_some(result.stdout)
    };
    let root = mount(Path::new("/"));
    for path in [std::env::temp_dir(), "/var/tmp".into(), "/tmp".into()] {
        if root.is_some()
            && path.is_absolute()
            && path
                .ancestors()
                .all(|p| !p.is_symlink() && mount(p) == root)
        {
            if let Ok(dir) = tempfile::tempdir_in(path) {
                return Some(dir);
            }
        }
    }
    assert!(
        std::env::var_os("CI").is_none(),
        "CI requires a writable root-mounted test directory"
    );
    eprintln!("Skipping WSL test because no writable root-mounted test directory is available");
    None
}
