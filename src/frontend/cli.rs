use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{ErrorKind, IsTerminal, Write};
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use clap::Parser;

use dust::{Caches, CleanStatus, DeleteMode, DustConfig, Plan, ScanConfig, ScheduleCadence};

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

    /// Private project explorer protocol for the bundled macOS app.
    #[arg(
        long,
        hide = true,
        conflicts_with_all = ["desktop", "tui", "json", "history", "print_schedule", "init_config"]
    )]
    pub desktop_projects: bool,

    #[arg(long, hide = true, requires = "desktop")]
    pub cache: Vec<String>,

    #[arg(long, hide = true, requires_all = ["desktop", "dry_run"])]
    pub details: bool,

    /// Select Go, Rust, Node, Python, Docker, JVM and macOS caches where available
    #[arg(long)]
    pub all: bool,

    /// Review Go caches. Permanent cleanup runs `go clean -cache` and keeps modules.
    #[arg(long)]
    pub go: bool,

    /// Review global Rust Cargo caches (`~/.cargo/registry` and `~/.cargo/git`)
    #[arg(long)]
    pub rust: bool,

    /// Review global Node.js and JS runtime caches (npm, pnpm, and yarn, plus Bun and Playwright)
    #[arg(long)]
    pub node: bool,

    /// Review global Python package manager caches (pip and uv)
    #[arg(long)]
    pub python: bool,

    /// Blocked external scope for Docker build cache and dangling images
    #[arg(long)]
    pub docker: bool,

    /// Blocked external scope for JVM and mobile caches (Gradle, Maven, and Flutter pub-cache)
    #[arg(long)]
    pub jvm: bool,

    /// Inspect Xcode DerivedData, Homebrew, and CocoaPods on macOS. Other system cleanup stays blocked.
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

    /// Preview only. Overrides --yes, --permanent and --trash
    #[arg(short = 'n', long)]
    pub dry_run: bool,

    /// Move reviewed items to Trash / Recycle Bin (interactive default)
    #[arg(long)]
    pub trash: bool,

    /// Delete permanently. Interactive cleanup otherwise defaults to Trash.
    #[arg(long, conflicts_with = "trash")]
    pub permanent: bool,

    /// Skip final prompt only. Automation requires --trash or --permanent too.
    #[arg(short = 'y', long)]
    pub yes: bool,

    /// Output structured JSON report instead of human-readable tables
    #[arg(long, conflicts_with_all = ["tui", "desktop", "init_config"])]
    pub json: bool,

    /// Load configuration from an explicit TOML file instead of the default config path
    #[arg(long, value_name = "PATH", global = true)]
    pub config: Option<PathBuf>,

    /// Write a starter config.toml template and exit (refuses to overwrite existing files)
    #[arg(long)]
    pub init_config: bool,

    /// Show logical deletion totals and recent cleanup history, then exit
    #[arg(long, conflicts_with_all = ["tui", "desktop", "print_schedule", "init_config"])]
    pub history: bool,

    /// Print an OS-native scheduled cleanup template (daily or weekly, dry-run by default) and exit
    #[arg(
        long,
        value_enum,
        value_name = "CADENCE",
        ignore_case = true,
        conflicts_with_all = ["tui", "desktop", "history", "json", "init_config"]
    )]
    pub print_schedule: Option<ScheduleCadence>,
}

impl Cli {
    pub(crate) fn caches(&self) -> Caches {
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

    #[cfg(test)]
    pub(crate) fn projects_config(&self) -> Option<ScanConfig> {
        self.projects.as_ref().map(|root| ScanConfig {
            root: root.clone(),
            aggressive: self.aggressive,
            older_than_days: self.older_than,
            excludes: Vec::new(),
        })
    }

    /// Resolves the target config path (`--config` if set, otherwise the OS-native default).
    pub fn config_path(&self) -> Option<PathBuf> {
        self.config.clone().or_else(dust::default_config_path)
    }

    /// Loads configuration from `--config` (must exist and parse) or the default path (optional if missing).
    pub fn load_config(&self) -> anyhow::Result<DustConfig> {
        if let Some(path) = &self.config {
            match std::fs::symlink_metadata(path) {
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    anyhow::bail!("config file not found: {}", path.display());
                }
                Ok(_) | Err(_) => {}
            }
            return Ok(dust::load_config_from(path)?);
        }
        if let Some(default_path) = dust::default_config_path() {
            return Ok(dust::load_config_from(&default_path)?);
        }
        Ok(DustConfig::default())
    }

    /// Writes the starter `config.toml` template to the target path atomically without overwriting an existing file.
    pub fn init_config_file(&self) -> anyhow::Result<PathBuf> {
        let target = self.config_path().ok_or_else(|| {
            anyhow::anyhow!("could not determine default config directory; specify --config <PATH>")
        })?;
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                anyhow::bail!(
                    "config file already exists at `{}`; refusing to overwrite",
                    target.display()
                );
            }
            Err(err) => return Err(err.into()),
        };
        file.write_all(dust::default_config_template().as_bytes())?;
        Ok(target)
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
        if self.history || self.print_schedule.is_some() || self.init_config {
            return false;
        }
        self.tui || (!self.json && !self.has_any_cleaner_flag() && self.projects.is_none())
    }

    /// Resolves the deletion mode from CLI flags alone; `--dry-run` takes precedence over `--trash`.
    #[cfg(test)]
    pub fn delete_mode(&self) -> DeleteMode {
        self.effective_delete_mode(&DustConfig::default())
    }

    /// Resolves the effective deletion mode; `--dry-run` takes precedence over `--trash` and config defaults.
    pub fn effective_delete_mode(&self, _config: &DustConfig) -> DeleteMode {
        if self.dry_run {
            DeleteMode::DryRun
        } else if !self.permanent {
            DeleteMode::Trash
        } else {
            DeleteMode::Permanent
        }
    }

    /// Resolves whether aggressive project scanning is enabled (CLI flag overrides config default).
    pub fn effective_aggressive(&self, config: &DustConfig) -> bool {
        self.aggressive || config.defaults.aggressive
    }

    /// Resolves the minimum inactivity age filter in days (CLI flag overrides config default).
    pub fn effective_older_than(&self, config: &DustConfig) -> Option<u64> {
        self.older_than.or(config.defaults.older_than)
    }

    /// Builds project scan configs with effective settings and config excludes.
    ///
    /// When `include_config_roots` is true (TUI mode) and `--projects` is not set,
    /// returns all existing, deduplicated `config.project_roots`.
    pub(crate) fn projects_configs(
        &self,
        config: &DustConfig,
        include_config_roots: bool,
    ) -> Vec<ScanConfig> {
        let aggressive = self.effective_aggressive(config);
        let older_than_days = self.effective_older_than(config);
        let excludes = config.exclude.clone();

        if let Some(root) = &self.projects {
            return vec![ScanConfig {
                root: root.clone(),
                aggressive,
                older_than_days,
                excludes,
            }];
        }

        if !include_config_roots {
            return Vec::new();
        }

        let mut seen = HashSet::new();
        let mut configs = Vec::new();
        for root in &config.project_roots {
            if !root.exists() {
                continue;
            }
            let key = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
            if !seen.insert(key) {
                continue;
            }
            configs.push(ScanConfig {
                root: root.clone(),
                aggressive,
                older_than_days,
                excludes: excludes.clone(),
            });
        }
        configs
    }
}

pub(crate) fn run_cli(cli: &Cli, config: &DustConfig) -> anyhow::Result<()> {
    let start = Instant::now();
    let mode = cli.effective_delete_mode(config);
    if cli.json && !cli.has_any_cleaner_flag() && cli.projects.is_none() {
        anyhow::bail!(
            "--json requires at least one cleaner flag (e.g. --all) or --projects <PATH>"
        );
    }
    if cli.json && mode != DeleteMode::DryRun && !cli.yes {
        anyhow::bail!("--json requires --dry-run or --yes when deleting items");
    }

    let interactive =
        !cli.json && std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if mode != DeleteMode::DryRun && !interactive && (!cli.yes || !(cli.permanent || cli.trash)) {
        anyhow::bail!("Noninteractive cleanup requires --yes and either --trash or --permanent. Use -n to preview.");
    }
    let spinner = if cli.json {
        None
    } else {
        Some(ui::create_spinner(
            "Scanning caches and project artifacts...",
        ))
    };

    let project_configs = cli.projects_configs(config, false);
    let custom_caches = if cli.all {
        config.custom_caches.as_slice()
    } else {
        &[]
    };
    let plan = Plan::scan_for_mode(
        cli.caches(),
        custom_caches,
        &project_configs,
        if cli.permanent {
            DeleteMode::Permanent
        } else {
            mode
        },
    )
    .with_exclusions(&config.exclude)
    .with_exclusions(&config.pins);
    if let Some(spinner) = spinner {
        for result in &plan.skipped {
            if let CleanStatus::Skipped(reason) = &result.status {
                spinner.suspend(|| ui::print_skip(&result.target, reason));
            }
        }
        spinner.finish_and_clear();
    }

    let mut results = plan.skipped;
    let mut review = dust::CleanupPlan::new(
        plan.targets.into_iter().map(std::sync::Arc::new).collect(),
        mode,
    );
    let mut output: Box<dyn Write> = if cli.json {
        Box::new(std::io::stderr())
    } else {
        Box::new(std::io::stdout())
    };
    for index in 0..review.items().len() {
        let item = &review.items()[index];
        let path = item
            .reveal_path()
            .map(|v| v.display().to_string())
            .unwrap_or_default();
        writeln!(
            output,
            "{} {:?} — {}. {}",
            item.label(),
            path,
            item.evidence(),
            item.recovery().impact()
        )?;
        if item.selected() {
            continue;
        }
        if item.selectable() && interactive && !cli.yes && mode != DeleteMode::DryRun {
            write!(
                output,
                "Include this {} item ({})? [y/N] ",
                item.category(),
                ui::format_bytes(item.size())
            )?;
            output.flush()?;
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            if matches!(line.trim().to_lowercase().as_str(), "y" | "yes") {
                review
                    .select(index, true, true)
                    .map_err(anyhow::Error::msg)?;
                continue;
            }
        }
        results.push(dust::CleanResult {
            target: item.label().into(),
            category: item.category(),
            bytes: 0,
            status: CleanStatus::Skipped(format!(
                "{} — {}",
                item.evidence(),
                item.recovery().impact()
            )),
        });
    }
    let preview = review.preview();
    let action = if cli.permanent {
        "Permanent deletion"
    } else {
        "Move to Trash"
    };
    writeln!(
        output,
        "{}{} — {} targets, estimated {}",
        if cli.dry_run { "Dry-Run • " } else { "" },
        action,
        preview.count(),
        ui::format_bytes(preview.bytes())
    )?;
    for item in preview.items() {
        writeln!(
            output,
            "  {:?} ({})",
            item.path().unwrap(),
            ui::format_bytes(item.size())
        )?
    }
    output.flush()?;
    if mode == DeleteMode::DryRun {
        results.extend(preview.dry_results());
    } else if preview.count() > 0 {
        if !cli.yes && !ui::confirm_execution(preview.bytes(), preview.count(), mode)? {
            println!("Aborted.");
            return Ok(());
        }
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = cancel.clone();
        ctrlc::set_handler(move || flag.store(true, std::sync::atomic::Ordering::Relaxed))?;
        results.extend(
            review
                .confirm(&preview)
                .map_err(anyhow::Error::msg)?
                .execute(&cancel),
        );
        dust::record_cleanup_history(mode, &results);
    }
    let total_bytes = if cli.dry_run {
        preview.bytes()
    } else {
        results.iter().map(|r| r.bytes).sum()
    };
    if cli.json {
        println!(
            "{}",
            ui::render_json_report(&results, total_bytes, start.elapsed(), mode)?
        );
    } else {
        println!("{}", ui::render_summary_table(&results));
        println!(
            "{}",
            ui::format_footer(total_bytes, start.elapsed(), mode == DeleteMode::DryRun)
        );
    }

    if !cli.dry_run
        && results
            .iter()
            .any(|r| matches!(r.status, CleanStatus::Error(_) | CleanStatus::Cancelled))
    {
        anyhow::bail!("Cleanup incomplete")
    }
    Ok(())
}

pub(crate) fn run_history(json: bool) -> anyhow::Result<()> {
    let mut entries = dust::default_history_path()
        .map(|path| dust::read_history(&path))
        .unwrap_or_default();
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    // Combined reviews log individual attempts, unlike the native run log.
    entries.retain(|entry| entry.environment.is_none() || entry.mode.starts_with("worktree-"));
    let summary = dust::summarize_history(&entries, now_unix);

    if json {
        println!("{}", ui::render_history_json(&entries, &summary)?);
    } else {
        println!("{}", ui::render_history_report(&entries, &summary));
    }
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
        assert!(help.contains("Bun and Playwright"));
        assert!(help.contains("--python"));
        assert!(help.contains("pip and uv"));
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
        assert_eq!(cli.delete_mode(), DeleteMode::Trash);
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

    #[test]
    fn effective_settings_merge_cli_overrides_config_defaults() {
        let config = DustConfig {
            defaults: dust::DefaultsConfig {
                trash: true,
                older_than: Some(30),
                aggressive: true,
            },
            project_roots: Vec::new(),
            exclude: vec![PathBuf::from("/tmp/pinned")],
            pins: Vec::new(),
            custom_caches: Vec::new(),
        };

        let bare = Cli::try_parse_from(["dust"]).unwrap();
        assert_eq!(bare.effective_delete_mode(&config), DeleteMode::Trash);
        assert!(bare.effective_aggressive(&config));
        assert_eq!(bare.effective_older_than(&config), Some(30));

        let dry = Cli::try_parse_from(["dust", "--dry-run", "--older-than", "7"]).unwrap();
        assert_eq!(dry.effective_delete_mode(&config), DeleteMode::DryRun);
        assert_eq!(dry.effective_older_than(&config), Some(7));

        let init =
            Cli::try_parse_from(["dust", "--init-config", "--config", "/tmp/c.toml"]).unwrap();
        assert!(init.init_config);
        assert_eq!(init.config, Some(PathBuf::from("/tmp/c.toml")));
    }

    #[test]
    fn projects_configs_deduplicates_existing_roots_and_prefers_cli_projects() {
        let tmp = tempfile::tempdir().unwrap();
        let root_a = tmp.path().join("a");
        let root_b = tmp.path().join("b");
        let missing = tmp.path().join("missing");
        std::fs::create_dir(&root_a).unwrap();
        std::fs::create_dir(&root_b).unwrap();

        let config = DustConfig {
            defaults: dust::DefaultsConfig {
                trash: false,
                older_than: Some(14),
                aggressive: true,
            },
            project_roots: vec![root_a.clone(), missing, root_a.clone(), root_b.clone()],
            exclude: vec![root_a.join("keep")],
            pins: Vec::new(),
            custom_caches: Vec::new(),
        };

        let tui_cli = Cli::try_parse_from(["dust"]).unwrap();
        let tui_configs = tui_cli.projects_configs(&config, true);
        assert_eq!(tui_configs.len(), 2);
        assert_eq!(tui_configs[0].root, root_a);
        assert_eq!(tui_configs[1].root, root_b);
        assert!(tui_configs[0].aggressive);
        assert_eq!(tui_configs[0].older_than_days, Some(14));
        assert_eq!(tui_configs[0].excludes, vec![root_a.join("keep")]);

        let explicit_cli =
            Cli::try_parse_from(["dust", "--projects", root_b.to_str().unwrap()]).unwrap();
        let explicit_configs = explicit_cli.projects_configs(&config, true);
        assert_eq!(explicit_configs.len(), 1);
        assert_eq!(explicit_configs[0].root, root_b);
    }

    #[test]
    fn json_flag_routing_and_conflicts() {
        let json_only = Cli::try_parse_from(["dust", "--json"]).unwrap();
        assert!(json_only.json);
        assert!(!json_only.should_launch_tui());

        let json_dry_run = Cli::try_parse_from(["dust", "--dry-run", "--json"]).unwrap();
        assert!(json_dry_run.json);
        assert!(!json_dry_run.should_launch_tui());

        let json_projects =
            Cli::try_parse_from(["dust", "--projects", ".", "--dry-run", "--json"]).unwrap();
        assert!(json_projects.json);
        assert!(!json_projects.should_launch_tui());

        assert!(Cli::try_parse_from(["dust", "--tui", "--json"]).is_err());
        assert!(Cli::try_parse_from(["dust", "--desktop", "--json"]).is_err());
    }

    #[test]
    fn history_and_print_schedule_flags_never_launch_tui() {
        let history = Cli::try_parse_from(["dust", "--history"]).unwrap();
        assert!(history.history);
        assert!(!history.should_launch_tui());

        let history_json = Cli::try_parse_from(["dust", "--history", "--json"]).unwrap();
        assert!(history_json.history);
        assert!(history_json.json);
        assert!(!history_json.should_launch_tui());

        let daily = Cli::try_parse_from(["dust", "--print-schedule", "daily"]).unwrap();
        assert_eq!(daily.print_schedule, Some(ScheduleCadence::Daily));
        assert!(!daily.should_launch_tui());

        let weekly = Cli::try_parse_from(["dust", "--print-schedule", "WEEKLY"]).unwrap();
        assert_eq!(weekly.print_schedule, Some(ScheduleCadence::Weekly));
        assert!(!weekly.should_launch_tui());

        assert!(Cli::try_parse_from(["dust", "--history", "--tui"]).is_err());
        assert!(Cli::try_parse_from(["dust", "--history", "--desktop"]).is_err());
        assert!(Cli::try_parse_from(["dust", "--history", "--print-schedule", "daily"]).is_err());
        assert!(Cli::try_parse_from(["dust", "--print-schedule", "daily", "--tui"]).is_err());
        assert!(Cli::try_parse_from(["dust", "--print-schedule", "daily", "--desktop"]).is_err());
        assert!(Cli::try_parse_from(["dust", "--print-schedule", "daily", "--json"]).is_err());
    }

    #[test]
    fn init_config_conflicts_with_json_history_and_print_schedule() {
        assert!(Cli::try_parse_from(["dust", "--init-config", "--json"]).is_err());
        assert!(Cli::try_parse_from(["dust", "--init-config", "--history"]).is_err());
        assert!(
            Cli::try_parse_from(["dust", "--init-config", "--print-schedule", "daily"]).is_err()
        );
    }
}
