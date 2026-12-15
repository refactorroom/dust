use std::path::PathBuf;

use clap::Parser;

/// Controls how matched cache paths are handled during cleaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteMode {
    DryRun,
    Permanent,
    Trash,
}

/// Command-line arguments for `dust`.
#[derive(Parser, Debug, Clone)]
#[command(
    name = "dust",
    version,
    about = "A cross-platform CLI & TUI cache cleaner for developer and system caches"
)]
pub struct Cli {
    /// Clean all supported developer and system caches
    #[arg(long)]
    pub all: bool,

    /// Clean Go caches (module cache and build cache)
    #[arg(long)]
    pub go: bool,

    /// Clean global Rust Cargo caches (`~/.cargo/registry` and `~/.cargo/git`)
    #[arg(long)]
    pub rust: bool,

    /// Clean global Node.js package manager caches (npm, pnpm, and yarn)
    #[arg(long)]
    pub node: bool,

    /// Clean OS-specific developer and system caches (macOS: Xcode DerivedData, Homebrew, and CocoaPods; Linux: Linuxbrew, Flatpak, XDG; Windows: NuGet, Scoop, Chocolatey, WinGet)
    #[arg(long, alias = "macos")]
    pub system: bool,

    /// Scan a project root directory for build artifacts (target, node_modules, etc.)
    #[arg(long, value_name = "PATH")]
    pub projects: Option<PathBuf>,

    /// Include aggressive project build artifacts (.next, .nuxt, dist, build) under --projects
    #[arg(long)]
    pub aggressive: bool,

    /// Only clean project artifacts whose files are older than DAYS days
    #[arg(long, value_name = "DAYS")]
    pub older_than: Option<u64>,

    /// Launch the interactive TUI even when other flags are provided
    #[arg(long)]
    pub tui: bool,

    /// Preview what would be deleted and report exact bytes without modifying disk
    #[arg(short = 'n', long)]
    pub dry_run: bool,

    /// Move deleted items to the system Trash / Recycle Bin instead of permanently deleting them
    #[arg(long)]
    pub trash: bool,

    /// Skip interactive confirmation prompts
    #[arg(short = 'y', long)]
    pub yes: bool,
}

impl Cli {
    /// Returns true if any explicit category cleaner flag was provided.
    pub fn has_any_cleaner_flag(&self) -> bool {
        self.all || self.go || self.rust || self.node || self.system
    }

    /// Returns true when the interactive TUI should be launched.
    pub fn should_launch_tui(&self) -> bool {
        self.tui || (!self.has_any_cleaner_flag() && self.projects.is_none())
    }

    /// Resolves the effective deletion mode; `--dry-run` takes precedence over `--trash`.
    pub fn delete_mode(&self) -> DeleteMode {
        if self.dry_run {
            DeleteMode::DryRun
        } else if self.trash {
            DeleteMode::Trash
        } else {
            DeleteMode::Permanent
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, Parser};

    #[test]
    fn help_text_describes_global_cleaners_and_aggressive_accurately() {
        let help = Cli::command().render_help().to_string();
        assert!(help.contains("~/.cargo/registry"));
        assert!(help.contains("npm, pnpm, and yarn"));
        assert!(help.contains("Xcode DerivedData, Homebrew, and CocoaPods"));
        assert!(help.contains(".next, .nuxt, dist, build"));
    }

    #[test]
    fn no_args_launches_tui() {
        let cli = Cli::try_parse_from(["dust"]).unwrap();
        assert!(cli.should_launch_tui());
        assert_eq!(cli.delete_mode(), DeleteMode::Permanent);
    }

    #[test]
    fn explicit_tui_flag_launches_tui_even_with_projects() {
        let cli = Cli::try_parse_from(["dust", "--tui", "--projects", "/tmp"]).unwrap();
        assert!(cli.should_launch_tui());
    }

    #[test]
    fn cleaner_flag_disables_default_tui_and_dry_run_wins_over_trash() {
        let cli = Cli::try_parse_from(["dust", "--go", "-n", "--trash", "-y"]).unwrap();
        assert!(!cli.should_launch_tui());
        assert_eq!(cli.delete_mode(), DeleteMode::DryRun);
        assert!(cli.yes);
    }

    #[test]
    fn system_flag_and_macos_alias_both_enable_system_cleaners() {
        let with_system = Cli::try_parse_from(["dust", "--system"]).unwrap();
        assert!(with_system.system);
        assert!(with_system.has_any_cleaner_flag());
        assert!(!with_system.should_launch_tui());

        let with_macos_alias = Cli::try_parse_from(["dust", "--macos"]).unwrap();
        assert!(with_macos_alias.system);
        assert!(with_macos_alias.has_any_cleaner_flag());
        assert!(!with_macos_alias.should_launch_tui());
    }
}
