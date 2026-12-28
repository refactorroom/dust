use crate::tui::TerminalGuard;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use dust::{Plan, ScanConfig, ScanReport, ScanRequest};
use ratatui::widgets::{Paragraph, Wrap};
use std::{
    io::{self, IsTerminal},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

#[derive(Debug, Clone, clap::Subcommand)]
pub enum Command {
    /// Inspect explicitly selected WSL environments.
    #[cfg(windows)]
    Wsl(crate::wsl::Args),
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    WslHelper,
    /// Explore, filter, pin, and clean project build artifacts.
    Projects(crate::projects::Args),
    /// Inspect linked Git worktrees, review build or dependency cleanup, or retire a checkout.
    Worktrees(crate::worktrees::Args),
    /// Review and permanently delete selected items Dust moved to Trash.
    Trash(crate::trash::Args),
    /// Restore a recorded Trash move without overwriting a replacement.
    Restore { id: String },
    /// Inspect caches without cleaning. Defaults to all supported global providers.
    Scan {
        /// Select a global provider. Repeat to combine with others or with --projects.
        #[arg(long,value_parser=clap::builder::PossibleValuesParser::new(dust::PROVIDERS.iter().copied()))]
        ecosystem: Vec<String>,
        /// Only scan projects under this root unless --ecosystem is also set.
        #[arg(long)]
        projects: Option<PathBuf>,
        /// Include .next, .nuxt, dist and build beside package.json.
        #[arg(long, requires = "projects")]
        aggressive: bool,
        /// Require at least this many days of project inactivity.
        #[arg(long, requires = "projects", value_name = "DAYS")]
        older_than: Option<u64>,
        /// Open the read-only report. Press q to cancel or exit.
        #[arg(long)]
        tui: bool,
    },
}

impl Command {
    pub fn run(self, config_path: Option<PathBuf>) -> anyhow::Result<()> {
        if let Self::Trash(args) = self {
            anyhow::ensure!(
                config_path.is_none(),
                "Trash reviews use your default protections. Remove --config to continue."
            );
            return crate::trash::run(args);
        }
        if let Self::Worktrees(args) = self {
            return crate::worktrees::run(args, config_path);
        }
        if let Self::Projects(args) = self {
            return crate::projects::run(args, config_path);
        }
        #[cfg(windows)]
        if let Self::Wsl(args) = self {
            return crate::wsl::run(args);
        }
        #[cfg(target_os = "linux")]
        if let Self::WslHelper = self {
            return crate::wsl::run_helper();
        }
        let Self::Scan {
            ecosystem,
            projects,
            aggressive,
            older_than,
            tui,
        } = self
        else {
            let Self::Restore { id } = self else {
                unreachable!()
            };
            anyhow::ensure!(
                io::stdout().is_terminal() && io::stdin().is_terminal(),
                "Restore requires a terminal"
            );
            let to = dust::restore_destination(&id)?;
            println!("Restore to {to:?}? Type yes to confirm.");
            let mut line = String::new();
            io::stdin().read_line(&mut line)?;
            if line.trim() == "yes" {
                dust::restore(&id, &to)?;
            }
            return Ok(());
        };
        let request = ScanRequest {
            ecosystems: ecosystem,
            projects: projects.map(|root| ScanConfig {
                root,
                aggressive,
                older_than_days: older_than,
                excludes: Vec::new(),
            }),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
        if tui {
            anyhow::ensure!(
                io::stdout().is_terminal() && io::stdin().is_terminal(),
                "scan --tui requires a terminal. Use dust scan for plain output."
            );
            return interactive(request, cancel);
        }
        let report = Plan::inspect(&request, &cancel);
        println!("{}", render(&report));
        if report.cancelled {
            anyhow::bail!("scan cancelled")
        }
        Ok(())
    }
}

fn render(report: &ScanReport) -> String {
    use std::fmt::Write;
    let mut s = format!(
        "Total: {} B (unique logical bytes){}\n",
        report.total_bytes(),
        if report.cancelled {
            " — cancelled"
        } else {
            ""
        }
    );
    for row in &report.rows {
        let size = row
            .bytes
            .map_or_else(|| "unknown".into(), |n| format!("{n} B"));
        let _ = writeln!(
            s,
            "{}  {}{}  {}  [{}]",
            row.provider,
            size,
            if row.complete { "" } else { " partial" },
            row.path.display(),
            row.evidence
        );
        for w in &row.warnings {
            let _ = writeln!(s, "  warning: {w}");
        }
    }
    for w in &report.warnings {
        let _ = writeln!(s, "warning: {w}");
    }
    s.chars()
        .map(|c| {
            if c.is_control() && c != '\n' {
                '�'
            } else {
                c
            }
        })
        .collect()
}

fn view(text: &str, scroll: u16) -> Paragraph<'_> {
    Paragraph::new(text)
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0))
}

fn interactive(request: ScanRequest, cancel: Arc<AtomicBool>) -> anyhow::Result<()> {
    let mut screen = TerminalGuard::new()?;
    let flag = cancel.clone();
    let worker = std::thread::spawn(move || Plan::inspect(&request, &flag));
    let mut text = "Scanning…".to_owned();
    let mut scroll = 0u16;
    let mut worker = Some(worker);
    loop {
        if worker.as_ref().is_some_and(|w| w.is_finished()) {
            text = render(
                &worker
                    .take()
                    .unwrap()
                    .join()
                    .map_err(|_| anyhow::anyhow!("scan worker failed"))?,
            );
        }
        screen.terminal.draw(|f| {
            let area = f.area();
            let [header, body] = ratatui::layout::Layout::vertical([
                ratatui::layout::Constraint::Length(1),
                ratatui::layout::Constraint::Min(0),
            ])
            .areas(area);
            f.render_widget(
                Paragraph::new("Dust • Read only    ↑/↓ scroll    q exit"),
                header,
            );
            f.render_widget(view(&text, scroll), body);
        })?;
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if event::poll(Duration::from_millis(80))? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Release {
                    continue;
                }
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => break,
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                    KeyCode::Up | KeyCode::Char('k') => scroll = scroll.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => scroll = scroll.saturating_add(1),
                    _ => {}
                }
            }
        }
    }
    cancel.store(true, Ordering::Relaxed);
    if let Some(w) = worker {
        let _ = w.join();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scan_tui() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        std::fs::write(root.join("package.json"), "{}").unwrap();
        for (name, bytes) in [("node_modules", "abcdef"), ("dist", "abc")] {
            std::fs::create_dir(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("blob"), bytes).unwrap();
        }
        let report = Plan::inspect(
            &ScanRequest {
                projects: Some(ScanConfig {
                    root: root.into(),
                    aggressive: true,
                    older_than_days: None,
                    excludes: Vec::new(),
                }),
                ..Default::default()
            },
            &false.into(),
        );
        let text = render(&report);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 12)).unwrap();
        terminal
            .draw(|f| f.render_widget(view(&text, 0), f.area()))
            .unwrap();
        let line = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .take(80)
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(line.starts_with("Total: 9 B"), "{line}");
    }
}
