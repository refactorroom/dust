use std::path::PathBuf;
use std::time::Instant;

use clap::Parser;

use dust::{Caches, CleanStatus, DeleteMode, Plan, ScanConfig};

use crate::ui;

/// Command-line arguments for `dust`.
#[derive(Parser, Debug, Clone)]
#[command(
    name = "dust",
    args_conflicts_with_subcommands = true,
    version,
    about = "A cross-platform CLI & TUI cache cleaner for developer and system caches"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<crate::inspect::Command>,
    /// Private protocol for the bundled macOS app.
    #[arg(long, hide = true)]
    pub desktop: bool,

    #[arg(long, hide = true, requires = "desktop")]
    pub cache: Vec<String>,

    #[arg(long, hide = true, requires_all = ["desktop", "dry_run"])]
    pub details: bool,

    /// Select Go, Rust, Node, Python, Docker, JVM and macOS caches where available
    #[arg(long)]
    pub all: bool,

    /// Clean Go caches (module cache and build cache)
    #[arg(long)]
    pub go: bool,

    /// Clean global Rust Cargo caches (`~/.cargo/registry` and `~/.cargo/git`)
    #[arg(long)]
    pub rust: bool,

    /// Clean global Node.js and JS runtime caches (npm, pnpm, and yarn, plus Bun and Deno)
    #[arg(long)]
    pub node: bool,

    /// Clean global Python package manager caches (pip, uv, and Poetry)
    #[arg(long)]
    pub python: bool,

    /// Clean Docker build cache and dangling images
    #[arg(long)]
    pub docker: bool,

    /// Clean global JVM and mobile caches (Gradle, Maven, and Flutter pub-cache)
    #[arg(long)]
    pub jvm: bool,

    /// Clean OS-specific developer and system caches (macOS: Xcode DerivedData, Homebrew, and CocoaPods; Linux: Linuxbrew, Flatpak, XDG; Windows: NuGet, Scoop, Chocolatey, WinGet)
    #[arg(long)]
    pub system: bool,
    /// Select macOS caches (unsupported on other hosts)
    #[arg(long)]
    pub macos: bool,

    /// Scan a project root directory for build artifacts (target, node_modules, etc.)
    #[arg(long, value_name = "PATH")]
    pub projects: Option<PathBuf>,

    /// Include aggressive project build artifacts (.next, .nuxt, dist, build, .turbo, .parcel-cache, .venv, venv) under --projects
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
    fn caches(&self) -> Caches {
        if self.all {
            return Caches::ALL;
        }
        Caches {
            go: self.go,
            rust: self.rust,
            node: self.node,
            python: self.python,
            docker: self.docker,
            jvm: self.jvm,
            system: self.system || (self.macos && cfg!(target_os = "macos")),
        }
    }

    pub(crate) fn projects_config(&self) -> Option<ScanConfig> {
        self.projects.as_ref().map(|root| ScanConfig {
            root: root.clone(),
            aggressive: self.aggressive,
            older_than_days: self.older_than,
        })
    }

    /// Returns true if any explicit category cleaner flag was provided.
    pub fn has_any_cleaner_flag(&self) -> bool {
        self.all
            || self.go
            || self.rust
            || self.node
            || self.python
            || self.docker
            || self.jvm
            || self.system
            || self.macos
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

pub(crate) fn run_cli(cli: &Cli) -> anyhow::Result<()> {
    let start = Instant::now();
    let mode = cli.delete_mode();
    let spinner = ui::create_spinner("Scanning caches and project artifacts...");

    let plan = Plan::scan(cli.caches(), cli.projects_config().as_ref());
    for result in &plan.skipped {
        if let CleanStatus::Skipped(reason) = &result.status {
            spinner.suspend(|| ui::print_skip(&result.target, reason));
        }
    }
    spinner.finish_and_clear();

    let actionable_count = plan.targets.len();
    if mode != DeleteMode::DryRun
        && !cli.yes
        && actionable_count > 0
        && !ui::confirm_execution(plan.estimated_bytes(), actionable_count, mode)?
    {
        println!("Aborted.");
        return Ok(());
    }

    let mut results = plan.skipped;
    results.extend(plan.targets.iter().map(|target| target.execute(mode)));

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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, Parser};

    #[test]
    fn help_text_describes_global_cleaners_and_aggressive_accurately() {
        let help = Cli::command().render_help().to_string();
        assert!(help.contains("~/.cargo/registry"));
        assert!(help.contains("npm, pnpm, and yarn"));
        assert!(help.contains("Bun and Deno"));
        assert!(help.contains("--python"));
        assert!(help.contains("pip, uv, and Poetry"));
        assert!(help.contains("--docker"));
        assert!(help.contains("Docker build cache and dangling images"));
        assert!(help.contains("--jvm"));
        assert!(help.contains("Gradle, Maven, and Flutter pub-cache"));
        assert!(help.contains("Xcode DerivedData, Homebrew, and CocoaPods"));
        assert!(help.contains(".next, .nuxt, dist, build, .turbo, .parcel-cache, .venv, venv"));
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
    fn legacy_flags() {
        for flag in ["--go", "--rust", "--node", "--macos", "--system", "--all"] {
            let cli = Cli::try_parse_from(["dust", flag, "-n", "--trash"]).unwrap();
            assert!(!cli.should_launch_tui());
            assert_eq!(cli.delete_mode(), DeleteMode::DryRun);
            assert_eq!(cli.system, flag == "--system");
            let c = cli.caches();
            assert_eq!(
                (c.go, c.rust, c.node),
                (
                    matches!(flag, "--go" | "--all"),
                    matches!(flag, "--rust" | "--all"),
                    matches!(flag, "--node" | "--all")
                )
            );
            assert_eq!(
                c.system,
                flag == "--system"
                    || (cfg!(target_os = "macos") && matches!(flag, "--macos" | "--all"))
            );
        }
        assert!(Cli::try_parse_from(["dust", "-n"])
            .unwrap()
            .should_launch_tui());
        let p = Cli::try_parse_from(["dust", "--projects", ".", "--aggressive"]).unwrap();
        assert!(!p.should_launch_tui());
        assert!(p.projects_config().unwrap().aggressive);
    }

    #[test]
    fn python_flag_enables_python_cleaners_and_disables_default_tui() {
        let cli = Cli::try_parse_from(["dust", "--python", "--dry-run"]).unwrap();
        assert!(cli.python);
        assert!(cli.has_any_cleaner_flag());
        assert!(!cli.should_launch_tui());
        assert!(cli.caches().python);
        assert!(!cli.caches().go);
    }

    #[test]
    fn docker_flag_enables_docker_cleaners_and_disables_default_tui() {
        let cli = Cli::try_parse_from(["dust", "--docker", "--dry-run"]).unwrap();
        assert!(cli.docker);
        assert!(cli.has_any_cleaner_flag());
        assert!(!cli.should_launch_tui());
        assert!(cli.caches().docker);
        assert!(!cli.caches().go);
    }

    #[test]
    fn jvm_flag_enables_jvm_cleaners_and_disables_default_tui() {
        let cli = Cli::try_parse_from(["dust", "--jvm", "--dry-run"]).unwrap();
        assert!(cli.jvm);
        assert!(cli.has_any_cleaner_flag());
        assert!(!cli.should_launch_tui());
        assert!(cli.caches().jvm);
        assert!(!cli.caches().go);
    }
}
