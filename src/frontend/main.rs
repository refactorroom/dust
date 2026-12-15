mod cli;
mod desktop;
mod tui;
mod ui;

use clap::Parser;
use cli::Cli;

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if cli.desktop {
        desktop::run(&cli)
    } else if cli.should_launch_tui() {
        tui::run_tui(&cli)
    } else {
        cli::run_cli(&cli)
    }
}
