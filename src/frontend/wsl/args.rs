#[derive(Debug, Clone, clap::Args)]
#[command(after_help = "Example: dust wsl review --distro Ubuntu --dry-run")]
pub struct Args {
    #[command(subcommand)]
    pub(super) command: Command,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub(super) enum Command {
    /// Install or update the bundled helper for one WSL 2 user.
    Setup {
        #[arg(long, value_name = "NAME")]
        distro: String,
    },
    /// Show actions attempted in combined Windows and WSL reviews.
    History {
        #[arg(long)]
        json: bool,
    },
    /// Review caches interactively. Trash is the default after confirmation.
    Review {
        #[arg(long, required = true, value_name = "NAME")]
        distro: Vec<String>,
        /// Only preview the selection.
        #[arg(long)]
        dry_run: bool,
    },
    /// List eligible WSL 2 distributions and their running status.
    List,
    /// Scan Windows and selected WSL 2 distributions without cleaning.
    Scan {
        #[arg(long, required = true, value_name = "NAME")]
        distro: Vec<String>,
        #[arg(long)]
        json: bool,
    },
}
