mod cli;
#[cfg(target_os = "macos")]
mod desktop;
mod inspect;
mod projects;
mod trash;
mod tui;
mod ui;
mod worktrees;
#[cfg(any(windows, target_os = "linux", test))]
mod wsl;

use clap::Parser;
use cli::Cli;

fn main() -> anyhow::Result<()> {
    run(Cli::parse())
}

fn run(cli: Cli) -> anyhow::Result<()> {
    if let Some(command) = cli.command {
        return command.run(cli.config);
    }
    if cli.init_config {
        if cli.dry_run {
            let path = cli
                .config_path()
                .ok_or_else(|| anyhow::anyhow!("No config path available"))?;
            println!("Dry-Run • Would initialize {path:?} if absent.");
            return Ok(());
        }
        let path = cli.init_config_file()?;
        println!("Created config file at {}", path.display());
        return Ok(());
    }
    if let Some(cadence) = cli.print_schedule {
        let bin_path = std::env::current_exe()
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned))
            .unwrap_or_else(|| "dust".to_string());
        print!("{}", dust::render_current_os_schedule(cadence, &bin_path));
        return Ok(());
    }
    if cli.history {
        return cli::run_history(cli.json);
    }
    if cli.macos && !cfg!(target_os = "macos") {
        anyhow::bail!("--macos is unsupported on this host");
    }
    if cli.desktop_projects {
        #[cfg(not(target_os = "macos"))]
        anyhow::bail!("--desktop-projects is unsupported on this host");
        #[cfg(target_os = "macos")]
        return desktop::run_projects(&cli);
    }
    if cli.desktop {
        #[cfg(not(target_os = "macos"))]
        anyhow::bail!("--desktop is unsupported on this host");
        #[cfg(target_os = "macos")]
        desktop::run(&cli)
    } else {
        let config = cli.load_config()?;
        if cli.should_launch_tui() {
            tui::run_tui(&cli, &config)
        } else {
            cli::run_cli(&cli, &config)
        }
    }
}
