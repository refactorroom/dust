mod cli;
#[cfg(target_os = "macos")]
mod desktop;
mod inspect;
mod tui;
mod ui;

use clap::Parser;
use cli::Cli;

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if let Some(command) = cli.command {
        return command.run();
    }
    if cli.init_config {
        let path = cli.init_config_file()?;
        println!("Created config file at {}", path.display());
        return Ok(());
    }
    if cli.macos && !cfg!(target_os = "macos") {
        anyhow::bail!("--macos is unsupported on this host");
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
