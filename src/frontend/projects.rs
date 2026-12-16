use std::io::{BufRead, ErrorKind, IsTerminal, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Instant, SystemTime};

use comfy_table::{modifiers::UTF8_ROUND_CORNERS, presets::UTF8_FULL, Cell, CellAlignment, Table};
use serde::Serialize;

use dust::{
    explore_projects, filter_and_sort_projects, plan_from_project_artifacts, CleanResult,
    CleanStatus, CleanupPlan, DeleteMode, DustConfig, Plan, ProjectEntry, ProjectExplorerReport,
    ProjectScanOptions, ProjectSort, ProjectStack, Recovery,
};

use crate::ui;

/// CLI arguments for `dust projects`.
#[derive(Debug, Clone, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    pub command: ProjectsCommand,
}

/// Subcommands under `dust projects`.
#[derive(Debug, Clone, clap::Subcommand)]
pub enum ProjectsCommand {
    /// Scan workspace roots for projects and build artifacts.
    Scan {
        /// Workspace root directories to scan.
        #[arg(required = true, value_name = "ROOT")]
        roots: Vec<PathBuf>,
        /// Include aggressive build artifacts (.next, .nuxt, dist, build, .turbo, .parcel-cache, .venv, venv).
        #[arg(long)]
        aggressive: bool,
        /// Only include projects inactive for at least DAYS days.
        #[arg(long, value_name = "DAYS")]
        older_than: Option<u64>,
        /// Output structured JSON report.
        #[arg(long)]
        json: bool,
    },
    /// Filter and sort discovered projects.
    List {
        /// Workspace root directories to scan.
        #[arg(required = true, value_name = "ROOT")]
        roots: Vec<PathBuf>,
        /// Filter projects by name or path substring.
        #[arg(long, default_value = "")]
        search: String,
        /// Filter by project stack.
        #[arg(long, value_enum)]
        stack: Option<StackArg>,
        /// Sort order for listed projects.
        #[arg(long, value_enum, default_value_t = SortArg::Size)]
        sort: SortArg,
        /// Include aggressive build artifacts.
        #[arg(long)]
        aggressive: bool,
        /// Only include projects inactive for at least DAYS days.
        #[arg(long, value_name = "DAYS")]
        older_than: Option<u64>,
        /// Output structured JSON report.
        #[arg(long)]
        json: bool,
    },
    /// Clean eligible project artifacts under the given workspace roots.
    Clean {
        /// Workspace root directories to scan.
        #[arg(required = true, value_name = "ROOT")]
        roots: Vec<PathBuf>,
        /// Include aggressive build artifacts.
        #[arg(long)]
        aggressive: bool,
        /// Only clean project artifacts inactive for at least DAYS days.
        #[arg(long, value_name = "DAYS")]
        older_than: Option<u64>,
        /// Preview only. Overrides --yes, --permanent and --trash.
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Move reviewed items to Trash / Recycle Bin (interactive default).
        #[arg(long)]
        trash: bool,
        /// Delete permanently. Interactive cleanup otherwise defaults to Trash.
        #[arg(long, conflicts_with = "trash")]
        permanent: bool,
        /// Skip final prompt only. Automation requires --trash or --permanent too.
        #[arg(short = 'y', long)]
        yes: bool,
        /// Output structured JSON report.
        #[arg(long)]
        json: bool,
    },
    /// Pin a project or artifact path so it is skipped during cleanup.
    Pin {
        /// Path to pin.
        path: PathBuf,
    },
    /// Unpin a previously pinned path.
    Unpin {
        /// Path to unpin.
        path: PathBuf,
    },
}

/// CLI stack filter value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum StackArg {
    Rust,
    Node,
    Python,
    Mixed,
}

impl From<StackArg> for ProjectStack {
    fn from(value: StackArg) -> Self {
        match value {
            StackArg::Rust => ProjectStack::Rust,
            StackArg::Node => ProjectStack::Node,
            StackArg::Python => ProjectStack::Python,
            StackArg::Mixed => ProjectStack::Mixed,
        }
    }
}

/// CLI sort order value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SortArg {
    Size,
    Oldest,
    Newest,
    Name,
}

impl From<SortArg> for ProjectSort {
    fn from(value: SortArg) -> Self {
        match value {
            SortArg::Size => ProjectSort::SizeDesc,
            SortArg::Oldest => ProjectSort::ActivityOldest,
            SortArg::Newest => ProjectSort::ActivityNewest,
            SortArg::Name => ProjectSort::NameAsc,
        }
    }
}

#[derive(Serialize)]
struct ListJsonReport<'a> {
    roots: &'a [PathBuf],
    projects: Vec<&'a ProjectEntry>,
    warnings: &'a [String],
    cancelled: bool,
}

/// Executes a `dust projects` subcommand.
pub fn run(args: Args, config_path: Option<PathBuf>) -> anyhow::Result<()> {
    match args.command {
        ProjectsCommand::Scan {
            roots,
            aggressive,
            older_than,
            json,
        } => run_scan(roots, aggressive, older_than, json, config_path.as_deref()),
        ProjectsCommand::List {
            roots,
            search,
            stack,
            sort,
            aggressive,
            older_than,
            json,
        } => run_list(
            roots,
            &search,
            stack.map(Into::into),
            sort.into(),
            aggressive,
            older_than,
            json,
            config_path.as_deref(),
        ),
        ProjectsCommand::Clean {
            roots,
            aggressive,
            older_than,
            dry_run,
            trash,
            permanent,
            yes,
            json,
        } => run_clean(
            roots,
            aggressive,
            older_than,
            dry_run,
            trash,
            permanent,
            yes,
            json,
            config_path.as_deref(),
        ),
        ProjectsCommand::Pin { path } => run_pin(path, config_path),
        ProjectsCommand::Unpin { path } => run_unpin(&path, config_path),
    }
}

fn load_existing_or_default_config(config_path: Option<&Path>) -> anyhow::Result<DustConfig> {
    if let Some(path) = config_path {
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

fn resolve_writable_config_path(config_path: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    config_path
        .or_else(dust::default_config_path)
        .ok_or_else(|| {
            anyhow::anyhow!("could not determine default config directory; specify --config <PATH>")
        })
}

fn build_scan_options(
    roots: Vec<PathBuf>,
    aggressive: bool,
    older_than: Option<u64>,
    config: &DustConfig,
) -> ProjectScanOptions {
    ProjectScanOptions {
        roots,
        aggressive: aggressive || config.defaults.aggressive,
        older_than_days: older_than.or(config.defaults.older_than),
        pins: config.pins.clone(),
        excludes: config.exclude.clone(),
        now: SystemTime::now(),
    }
}

fn install_cancel_handler() -> anyhow::Result<Arc<AtomicBool>> {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
    Ok(cancel)
}

fn stack_label(stack: ProjectStack) -> &'static str {
    match stack {
        ProjectStack::Rust => "rust",
        ProjectStack::Node => "node",
        ProjectStack::Python => "python",
        ProjectStack::Mixed => "mixed",
    }
}

fn status_label(project: &ProjectEntry) -> String {
    let mut tags = Vec::new();
    if project.pinned {
        tags.push("pinned");
    }
    if project.shared_workspace {
        tags.push("shared");
    }
    if tags.is_empty() {
        "eligible".to_string()
    } else {
        tags.join(", ")
    }
}

fn render_projects_table(projects: &[&ProjectEntry]) -> String {
    if projects.is_empty() {
        return "No matching projects found.".to_string();
    }
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .apply_modifier(UTF8_ROUND_CORNERS);
    table.set_header(["Project", "Stack", "Artifacts", "Size", "Status", "Path"]);
    for project in projects {
        table.add_row(vec![
            Cell::new(&project.name),
            Cell::new(stack_label(project.stack)),
            Cell::new(project.artifacts.len()).set_alignment(CellAlignment::Right),
            Cell::new(ui::format_bytes(project.total_bytes)).set_alignment(CellAlignment::Right),
            Cell::new(status_label(project)),
            Cell::new(project.root.display()),
        ]);
    }
    table.to_string()
}

fn render_scan_report(report: &ProjectExplorerReport) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Scanned {} root(s): {}",
        report.roots.len(),
        report
            .roots
            .iter()
            .map(|r| r.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    let refs: Vec<&ProjectEntry> = report.projects.iter().collect();
    let _ = writeln!(out, "{}", render_projects_table(&refs));
    let total_bytes: u64 = report.projects.iter().map(|p| p.total_bytes).sum();
    let _ = write!(
        out,
        "Projects: {} • Logical bytes: {}",
        report.projects.len(),
        ui::format_bytes(total_bytes)
    );
    for w in &report.warnings {
        let _ = write!(out, "\nwarning: {w}");
    }
    out
}

fn run_scan(
    roots: Vec<PathBuf>,
    aggressive: bool,
    older_than: Option<u64>,
    json: bool,
    config_path: Option<&Path>,
) -> anyhow::Result<()> {
    let config = load_existing_or_default_config(config_path)?;
    let options = build_scan_options(roots, aggressive, older_than, &config);
    let cancel = install_cancel_handler()?;
    let report = explore_projects(&options, &cancel).map_err(anyhow::Error::msg)?;
    if report.cancelled {
        anyhow::bail!("scan cancelled");
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", render_scan_report(&report));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_list(
    roots: Vec<PathBuf>,
    search: &str,
    stack: Option<ProjectStack>,
    sort: ProjectSort,
    aggressive: bool,
    older_than: Option<u64>,
    json: bool,
    config_path: Option<&Path>,
) -> anyhow::Result<()> {
    let config = load_existing_or_default_config(config_path)?;
    let options = build_scan_options(roots, aggressive, older_than, &config);
    let cancel = install_cancel_handler()?;
    let report = explore_projects(&options, &cancel).map_err(anyhow::Error::msg)?;
    if report.cancelled {
        anyhow::bail!("scan cancelled");
    }
    let filtered = filter_and_sort_projects(&report.projects, search, stack, sort);
    if json {
        let payload = ListJsonReport {
            roots: &report.roots,
            projects: filtered,
            warnings: &report.warnings,
            cancelled: report.cancelled,
        };
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!("{}", render_projects_table(&filtered));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_clean(
    roots: Vec<PathBuf>,
    aggressive: bool,
    older_than: Option<u64>,
    dry_run: bool,
    trash: bool,
    permanent: bool,
    yes: bool,
    json: bool,
    config_path: Option<&Path>,
) -> anyhow::Result<()> {
    let start = Instant::now();
    let mode = if dry_run {
        DeleteMode::DryRun
    } else if !permanent {
        DeleteMode::Trash
    } else {
        DeleteMode::Permanent
    };

    if json && mode != DeleteMode::DryRun && !yes {
        anyhow::bail!("--json requires --dry-run or --yes when deleting items");
    }
    let interactive = !json && std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if mode != DeleteMode::DryRun && !interactive && (!yes || !(permanent || trash)) {
        anyhow::bail!(
            "Noninteractive cleanup requires --yes and either --trash or --permanent. Use -n to preview."
        );
    }

    let config = load_existing_or_default_config(config_path)?;
    let options = build_scan_options(roots, aggressive, older_than, &config);
    let cancel = install_cancel_handler()?;
    let report = explore_projects(&options, &cancel).map_err(anyhow::Error::msg)?;
    if report.cancelled {
        anyhow::bail!("clean cancelled");
    }

    let artifact_ids: Vec<String> = report
        .projects
        .iter()
        .flat_map(|p| p.artifacts.iter().map(|a| a.id.clone()))
        .collect();
    let plan = plan_from_project_artifacts(&report, &artifact_ids, &options);
    let mut results = plan.skipped;
    let plan = Plan {
        targets: plan.targets,
        skipped: Vec::new(),
    };
    let mut cleanup_plan = plan.review(mode);

    let mut output: Box<dyn Write> = if json {
        Box::new(std::io::stderr())
    } else {
        Box::new(std::io::stdout())
    };

    let skipped_expensive = {
        let stdin = std::io::stdin();
        let mut reader = stdin.lock();
        review_project_items(
            &mut cleanup_plan,
            &mut results,
            interactive,
            yes,
            mode,
            &mut reader,
            &mut output,
        )?
    };

    let preview = cleanup_plan.preview();
    let action = if permanent {
        "Permanent deletion"
    } else {
        "Move to Trash"
    };
    writeln!(
        output,
        "{}{} — {} targets, estimated {}",
        if dry_run { "Dry-Run • " } else { "" },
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
        )?;
    }
    if skipped_expensive > 0 && (preview.count() == 0 || !interactive || yes || dry_run) {
        writeln!(
            output,
            "Note: {skipped_expensive} Expensive artifact(s) require interactive individual review and were skipped."
        )?;
    }
    output.flush()?;

    if mode == DeleteMode::DryRun {
        results.extend(preview.dry_results());
    } else if preview.count() > 0 {
        if !yes && !ui::confirm_execution(preview.bytes(), preview.count(), mode)? {
            println!("Aborted.");
            return Ok(());
        }
        let latest_config = load_existing_or_default_config(config_path)?;
        results.extend(
            cleanup_plan
                .confirm(&preview)
                .map_err(anyhow::Error::msg)?
                .execute_with_pins(&cancel, &latest_config.pins),
        );
        dust::record_cleanup_history(mode, &results);
    }

    let total_bytes = if dry_run {
        preview.bytes()
    } else {
        results.iter().map(|r| r.bytes).sum()
    };
    if json {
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

    if !dry_run
        && results
            .iter()
            .any(|r| matches!(r.status, CleanStatus::Error(_) | CleanStatus::Cancelled))
    {
        anyhow::bail!("Cleanup incomplete");
    }
    Ok(())
}

fn review_project_items<R: BufRead, W: Write>(
    cleanup_plan: &mut CleanupPlan,
    results: &mut Vec<CleanResult>,
    interactive: bool,
    yes: bool,
    mode: DeleteMode,
    reader: &mut R,
    output: &mut W,
) -> anyhow::Result<usize> {
    let mut skipped_expensive = 0usize;
    let prompt_individual = interactive && !yes && mode != DeleteMode::DryRun;
    for index in 0..cleanup_plan.items().len() {
        let item = &cleanup_plan.items()[index];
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
        if item.selectable() && prompt_individual {
            write!(
                output,
                "Include this {} item ({})? [y/N] ",
                item.category(),
                ui::format_bytes(item.size())
            )?;
            output.flush()?;
            let mut line = String::new();
            reader.read_line(&mut line)?;
            if matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                cleanup_plan
                    .select(index, true, true)
                    .map_err(anyhow::Error::msg)?;
                continue;
            }
        }
        let reason = if item.selectable() && item.recovery() == Recovery::Expensive {
            skipped_expensive += 1;
            if prompt_individual {
                format!(
                    "individual review declined ({}) — {}",
                    item.evidence(),
                    item.recovery().impact()
                )
            } else {
                format!(
                    "requires interactive individual review (Expensive): {} — {}",
                    item.evidence(),
                    item.recovery().impact()
                )
            }
        } else {
            format!("{} — {}", item.evidence(), item.recovery().impact())
        };
        results.push(CleanResult {
            target: item.label().into(),
            category: item.category(),
            bytes: 0,
            status: CleanStatus::Skipped(reason),
        });
    }
    Ok(skipped_expensive)
}

fn lexical_normalize_abs(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            _ => out.push(comp.as_os_str()),
        }
    }
    out
}

fn normalize_pin_path(path: &Path) -> anyhow::Result<PathBuf> {
    let abs = std::path::absolute(path)?;
    if abs
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Ok(std::fs::canonicalize(&abs).unwrap_or_else(|_| lexical_normalize_abs(&abs)));
    }
    Ok(abs)
}

fn run_pin(path: PathBuf, config_path: Option<PathBuf>) -> anyhow::Result<()> {
    let normalized = normalize_pin_path(&path)?;
    let target = resolve_writable_config_path(config_path)?;
    let mut config = dust::load_config_from(&target)?;
    if dust::pin_path(&mut config, normalized.clone()) {
        dust::save_config_to(&target, &config)?;
        println!("Pinned {} in {}", normalized.display(), target.display());
    } else {
        println!("Already pinned: {}", normalized.display());
    }
    Ok(())
}

fn run_unpin(path: &Path, config_path: Option<PathBuf>) -> anyhow::Result<()> {
    let normalized = normalize_pin_path(path)?;
    let target = resolve_writable_config_path(config_path)?;
    let mut config = dust::load_config_from(&target)?;
    if dust::unpin_path(&mut config, &normalized) {
        dust::save_config_to(&target, &config)?;
        println!("Unpinned {} in {}", normalized.display(), target.display());
    } else {
        println!("Not pinned: {}", normalized.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn normalize_pin_path_resolves_relative_and_parent_components() {
        let cwd = std::env::current_dir().unwrap();
        let dot = normalize_pin_path(Path::new(".")).unwrap();
        assert!(dot.is_absolute());
        assert_eq!(
            std::fs::canonicalize(&dot).unwrap(),
            std::fs::canonicalize(&cwd).unwrap()
        );

        let missing = normalize_pin_path(Path::new("nested/../nonexistent-pin-dir")).unwrap();
        assert!(missing.is_absolute());
        assert!(!missing
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir)));
        assert!(missing.ends_with("nonexistent-pin-dir"));
    }

    #[test]
    fn review_project_items_prompts_expensive_interactively_and_skips_clearly_otherwise() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let app = ws.join("node-app");
        std::fs::create_dir_all(app.join("node_modules/pkg")).unwrap();
        std::fs::write(app.join("package.json"), r#"{"name":"node-app"}"#).unwrap();
        std::fs::write(
            app.join("node_modules/pkg/package.json"),
            r#"{"name":"pkg"}"#,
        )
        .unwrap();
        std::fs::write(app.join("node_modules/pkg/index.js"), "console.log(1)").unwrap();

        let options = ProjectScanOptions {
            roots: vec![ws],
            aggressive: false,
            older_than_days: None,
            pins: Vec::new(),
            excludes: Vec::new(),
            now: SystemTime::now(),
        };
        let report = explore_projects(&options, &AtomicBool::new(false)).unwrap();
        let id = report.projects[0].artifacts[0].id.clone();

        // Non-interactive: skips Expensive clearly without auto-selecting.
        let plan_non_interactive =
            plan_from_project_artifacts(&report, std::slice::from_ref(&id), &options);
        let mut cleanup_non_interactive = plan_non_interactive.review(DeleteMode::Trash);
        let mut results_non_interactive = Vec::new();
        let mut out_buf = Vec::new();
        let skipped = review_project_items(
            &mut cleanup_non_interactive,
            &mut results_non_interactive,
            false,
            true,
            DeleteMode::Trash,
            &mut Cursor::new(b""),
            &mut out_buf,
        )
        .unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(cleanup_non_interactive.preview().count(), 0);
        assert!(matches!(
            &results_non_interactive[0].status,
            CleanStatus::Skipped(msg) if msg.contains("requires interactive individual review (Expensive)")
        ));

        // Interactive with "y": includes Expensive item with individual review.
        let plan_interactive = plan_from_project_artifacts(&report, &[id], &options);
        let mut cleanup_interactive = plan_interactive.review(DeleteMode::Trash);
        let mut results_interactive = Vec::new();
        let mut prompt_out = Vec::new();
        let skipped_yes = review_project_items(
            &mut cleanup_interactive,
            &mut results_interactive,
            true,
            false,
            DeleteMode::Trash,
            &mut Cursor::new(b"y\n"),
            &mut prompt_out,
        )
        .unwrap();
        assert_eq!(skipped_yes, 0);
        assert_eq!(cleanup_interactive.preview().count(), 1);
        assert!(results_interactive.is_empty());
        assert!(String::from_utf8_lossy(&prompt_out).contains("[y/N]"));
    }
}
