use crate::ui::format_bytes;
use anyhow::{anyhow, ensure, Result};
use dust::worktrees::{self, Report};
use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

#[derive(Debug, Clone, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Action,
}
#[derive(Debug, Clone, clap::Subcommand)]
enum Action {
    /// List linked worktrees under one or more explicit local roots.
    Scan {
        #[arg(required = true)]
        roots: Vec<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Review a verified build directory for Trash, e.g. target, linux-target or apps/web/.next.
    CleanBuilds(ArtifactArgs),
    /// Review one local node_modules installation for Trash.
    CleanDependencies(ArtifactArgs),
    /// Review one inactive checkout for Git removal. The branch is kept.
    Remove {
        checkout: PathBuf,
        /// A different local branch against which to check ancestry.
        #[arg(long)]
        base: String,
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    #[cfg(target_os = "macos")]
    #[command(hide = true)]
    Desktop,
}
#[derive(Debug, Clone, clap::Args)]
struct ArtifactArgs {
    checkout: PathBuf,
    /// Absolute path or directory relative to the checkout.
    target: PathBuf,
    /// Review only, without moving anything.
    #[arg(short = 'n', long)]
    dry_run: bool,
}

fn show(report: &Report) {
    for w in &report.warnings {
        eprintln!("Warning: {w:?}")
    }
    for tree in &report.worktrees {
        println!(
            "\n{}  ·  {}{}",
            tree.repository.escape_debug(),
            format_bytes(tree.bytes),
            if tree.complete { "" } else { " (partial)" }
        );
        println!(
            "  {}  ·  {}  ·  {}",
            tree.path.escape_debug(),
            tree.branch
                .as_deref()
                .unwrap_or("Detached HEAD")
                .escape_debug(),
            tree.head.escape_debug()
        );
        println!(
            "  {}  ·  {}{}{}",
            tree.activity.escape_debug(),
            tree.age_days
                .map_or("age unknown".into(), |d| format!("{d} days inactive")),
            if tree.locked { "  ·  locked" } else { "" },
            if tree.pinned { "  ·  pinned" } else { "" }
        );
        for a in &tree.artifacts {
            println!(
                "  {}  {}  {}",
                a.kind,
                format_bytes(a.bytes),
                a.path.escape_debug()
            );
            println!("    {}", a.evidence.escape_debug());
            if let Some(reason) = &a.blocked {
                println!("    Blocked: {reason:?}")
            }
        }
        if let Some(reason) = &tree.blocked {
            println!("  Removal blocked: {reason:?}")
        } else {
            println!("  Review removal against one local base: {:?}", tree.bases);
        }
    }
    println!(
        "\n{} worktrees  ·  {} detected artifacts  ·  {} eligible  ·  0 B selected",
        report.worktrees.len(),
        format_bytes(report.detected_bytes),
        format_bytes(report.eligible_bytes)
    );
}

// Escape only the terminal rendering. Git paths and refs in the review and
// machine-readable replies retain their original bytes.
fn show_review(out: &mut impl Write, s: &worktrees::Summary) -> io::Result<()> {
    writeln!(
        out,
        "{}  ·  {}\nCheckout: {}\nBranch: {}  ·  {}\n{}",
        s.repository.escape_debug(),
        format_bytes(s.bytes),
        s.path.escape_debug(),
        s.branch
            .as_deref()
            .unwrap_or("Detached HEAD")
            .escape_debug(),
        s.head.escape_debug(),
        s.activity.escape_debug()
    )?;
    for p in &s.targets {
        writeln!(out, "Selected {}: {}", s.action, p.escape_debug())?;
    }
    if let Some(base) = &s.base {
        writeln!(
            out,
            "Base: {}  ·  {}",
            base.escape_debug(),
            s.base_head.as_deref().unwrap_or_default().escape_debug()
        )?;
        if s.unmerged {
            writeln!(out, "Warning: this branch contains commits outside the base. They may exist only on this computer.")?;
        }
    }
    // The core puts each Cargo manifest on its own line and rejects newlines in paths.
    for line in s.impact.split('\n') {
        writeln!(out, "{}", line.escape_debug())?;
    }
    Ok(())
}

fn ask(prompt: &str, expected: &str) -> Result<bool> {
    print!("{prompt} Type {expected} to continue, or press Enter to cancel. ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim() == expected)
}

pub fn run(args: Args, config: Option<PathBuf>) -> Result<()> {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    ctrlc::set_handler(move || flag.store(true, Ordering::Release))?;
    let config = config.as_deref();
    let build = matches!(args.command, Action::CleanBuilds(_));
    let (checkout, action, targets, base, dry) = match args.command {
        Action::Scan { roots, json } => {
            let report = worktrees::scan(&roots, config, &cancel).map_err(|e| anyhow!("{e:?}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                show(&report);
            }
            ensure!(
                !report.worktrees.is_empty() || report.warnings.is_empty(),
                "No checkout could be inspected. See scan warnings."
            );
            return Ok(());
        }
        Action::CleanBuilds(a) | Action::CleanDependencies(a) => {
            let target = a.checkout.join(a.target);
            (
                a.checkout,
                if build { "build" } else { "dependency" },
                vec![target],
                None,
                a.dry_run,
            )
        }
        Action::Remove {
            checkout,
            base,
            dry_run,
        } => (checkout, "remove", vec![], Some(base), dry_run),
        #[cfg(target_os = "macos")]
        Action::Desktop => return desktop::run(config, &cancel),
    };
    ensure!(
        dry || (io::stdin().is_terminal() && io::stdout().is_terminal()),
        "Worktree cleanup requires an interactive terminal. Use --dry-run to inspect."
    );
    let review = worktrees::preview(&checkout, action, &targets, base.as_deref(), config)
        .map_err(|e| anyhow!("Review blocked: {e:?}"))?;
    let s = review.summary();
    show_review(&mut io::stdout().lock(), s)?;
    if dry {
        println!("Dry run. Nothing changed.");
        return Ok(());
    }
    let removing = action == "remove";
    if (s.unmerged && !ask("Acknowledge the unmerged branch warning.", "KEEP BRANCH")?)
        || !ask(
            if removing {
                "Confirm this checkout is idle and remove it permanently."
            } else {
                "Confirm these files are idle and can be rebuilt or reinstalled."
            },
            if removing {
                "REMOVE WORKTREE"
            } else {
                "MOVE TO TRASH"
            },
        )?
    {
        println!("Canceled. Nothing changed.");
        return Ok(());
    }
    let acknowledged = s.unmerged;
    let results = review
        .confirm(acknowledged, true, &cancel)
        .map_err(|e| anyhow!("{e:?}"))?;
    for r in &results {
        println!(
            "{}  {}  {}  {:?}",
            r.status,
            r.path.escape_debug(),
            format_bytes(r.bytes),
            r.message
        )
    }
    ensure!(
        results
            .iter()
            .all(|r| matches!(r.status.as_str(), "moved" | "removed")),
        "Worktree action incomplete. Rescan before another review."
    );
    Ok(())
}

#[test]
fn review_escapes_terminal_and_direction_controls_but_keeps_unicode_readable() {
    let mut summary = worktrees::Summary {
        action: "remove".into(),
        repository: "/repo/ไทย".into(),
        path: "/repo/ไทย/\u{202e}topic".into(),
        branch: Some("topic\u{9b}2J".into()),
        head: "abc".into(),
        base: Some("main\u{2028}REMOVE WORKTREE".into()),
        base_head: Some("def".into()),
        unmerged: true,
        bytes: 1024,
        targets: vec![],
        impact: "Keeps the branch.".into(),
        activity: "30 days inactive".into(),
    };
    let mut output = Vec::new();
    show_review(&mut output, &summary).unwrap();
    let text = String::from_utf8(output).unwrap();
    assert!(text.contains(r"Checkout: /repo/ไทย/\u{202e}topic"));
    assert!(text.contains(r"Branch: topic\u{9b}2J"));
    assert!(text.contains(r"Base: main\u{2028}REMOVE WORKTREE"));

    summary.action = "build".into();
    summary.base = None;
    summary.base_head = None;
    summary.unmerged = false;
    summary.targets = vec!["/ไทย/\u{2066}/target".into()];
    summary.impact = "Rebuild.\nCargo manifest: /ไทย/\u{2066}/Cargo.toml".into();
    let mut output = Vec::new();
    show_review(&mut output, &summary).unwrap();
    let text = String::from_utf8(output).unwrap();
    assert!(text.contains(r"Selected build: /ไทย/\u{2066}/target"));
    assert!(text.contains(r"Cargo manifest: /ไทย/\u{2066}/Cargo.toml"));
}

#[cfg(target_os = "macos")]
mod desktop {
    use super::*;
    use serde::Deserialize;
    use serde_json::{json, Value};
    use std::{io::BufRead, path::Path};

    #[derive(Deserialize)]
    #[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
    enum Request {
        Scan {
            roots: Vec<PathBuf>,
        },
        Preview {
            path: PathBuf,
            action: String,
            targets: Vec<PathBuf>,
            base: Option<String>,
        },
        Confirm {
            token: String,
            acknowledge_unmerged: bool,
            idle: bool,
        },
    }
    #[derive(Default)]
    struct Session {
        report: Option<Report>,
        pending: Option<(String, worktrees::Review)>,
        seq: u64,
    }

    impl Session {
        fn reply(&mut self, line: &str, cfg: Option<&Path>, cancel: &AtomicBool) -> Result<Value> {
            let previous = self.pending.take();
            match serde_json::from_str(line)? {
                Request::Scan { roots } => {
                    self.report = None;
                    let report =
                        worktrees::scan(&roots, cfg, cancel).map_err(anyhow::Error::msg)?;
                    let response = serde_json::to_value(&report)?;
                    self.report = Some(report);
                    Ok(response)
                }
                Request::Preview {
                    path,
                    action,
                    targets,
                    base,
                } => {
                    let tree = self
                        .report
                        .as_ref()
                        .and_then(|r| r.worktrees.iter().find(|t| Path::new(&t.path) == path))
                        .ok_or_else(|| anyhow!("Scan this checkout first"))?;
                    ensure!(
                        if action == "remove" {
                            tree.blocked.is_none() && targets.is_empty()
                        } else {
                            targets.len() == 1
                                && tree.artifacts.iter().any(|a| {
                                    a.blocked.is_none()
                                        && a.kind == action
                                        && Path::new(&a.path) == targets[0]
                                })
                        },
                        "Selection unavailable"
                    );
                    let review = worktrees::preview(&path, &action, &targets, base.as_deref(), cfg)
                        .map_err(anyhow::Error::msg)?;
                    self.seq += 1;
                    let token = format!("{}-{}", std::process::id(), self.seq);
                    let response = json!({"token":token,"summary":review.summary()});
                    self.pending = Some((token, review));
                    Ok(response)
                }
                Request::Confirm {
                    token,
                    acknowledge_unmerged,
                    idle,
                } => {
                    let (expected, review) =
                        previous.ok_or_else(|| anyhow!("No pending review"))?;
                    ensure!(token == expected, "Stale review");
                    ensure!(
                        crate::desktop::bundled_parent(),
                        "Confirmation requires the bundled Dust app"
                    );
                    self.report = None;
                    Ok(
                        json!({"results":review.confirm(acknowledge_unmerged,idle,cancel).map_err(anyhow::Error::msg)?}),
                    )
                }
            }
        }
    }
    pub(super) fn run(cfg: Option<&Path>, cancel: &AtomicBool) -> Result<()> {
        let mut session = Session::default();
        let mut out = io::stdout().lock();
        for line in io::stdin().lock().lines() {
            let reply = session
                .reply(&line?, cfg, cancel)
                .unwrap_or_else(|e| json!({"error":e.to_string()}));
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
        Ok(())
    }
}
