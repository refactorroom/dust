//! Interactive state, terminal lifecycle and worker coordination.

#[cfg(any(windows, test))]
pub(crate) mod environments;
mod render;

use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use crate::cli::Cli;
use crate::ui::create_spinner;
use dust::{Caches, CleanCategory, CleanResult, CleanStatus, DeleteMode, DustConfig, Plan, Target};

/// Checklist state kept alongside its discovered target.
struct TuiItem {
    target: Arc<Target>,
    selected: bool,
}

impl TuiItem {
    fn new(target: Target) -> Self {
        Self {
            selected: target.selected(),
            target: Arc::new(target),
        }
    }
}

/// Ordering applied to visible targets in the TUI checklist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    SizeDesc,
    NameAsc,
    Category,
}

impl SortMode {
    fn next(self) -> Self {
        match self {
            Self::SizeDesc => Self::NameAsc,
            Self::NameAsc => Self::Category,
            Self::Category => Self::SizeDesc,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::SizeDesc => "Size",
            Self::NameAsc => "Name",
            Self::Category => "Category",
        }
    }
}

/// Active screen state of the TUI state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TuiScreen {
    Checklist,
    ConfirmModal,
    Cleaning,
    Summary,
}

/// Action emitted by `TuiApp::handle_key` for the event loop.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TuiAction {
    None,
    StartCleaning,
    Reveal(PathBuf),
    Quit,
}

/// Progress messages sent from the background cleaning worker to the UI thread.
enum CleanProgress {
    Started { label: String },
    ItemDone { result: CleanResult },
    Finished { elapsed: Duration },
}

/// RAII guard that manages raw mode, alternate screen, and panic restoration.
pub(super) struct TerminalGuard {
    pub(super) terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    pub(super) fn new() -> anyhow::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(err.into());
        }

        let original_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic_info| {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
            original_hook(panic_info);
        }));

        let backend = CrosstermBackend::new(stdout);
        let terminal = match Terminal::new(backend) {
            Ok(t) => t,
            Err(err) => {
                let _ = disable_raw_mode();
                let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
                return Err(err.into());
            }
        };
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

/// Pure state machine driving the interactive TUI.
struct TuiApp {
    items: Vec<TuiItem>,
    cursor: usize,
    mode: DeleteMode,
    cached_bytes: std::cell::Cell<Option<u64>>,
    locked: bool,
    pending: Option<(dust::CleanupPlan, dust::Preview)>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    screen: TuiScreen,
    filter_query: String,
    filter_active: bool,
    sort_mode: SortMode,
    disk_free_bytes: Option<u64>,
    progress_done: usize,
    progress_total: usize,
    current_label: String,
    results: Vec<CleanResult>,
    elapsed: Duration,
    summary_scroll: u16,
}

impl TuiApp {
    /// Creates a new `TuiApp` initialized with scanned items and CLI delete mode.
    fn new(items: Vec<TuiItem>, initial_mode: DeleteMode) -> Self {
        Self {
            items,
            cursor: 0,
            mode: initial_mode,
            cached_bytes: std::cell::Cell::new(None),
            locked: initial_mode == DeleteMode::DryRun,
            pending: None,
            cancel: Arc::default(),
            screen: TuiScreen::Checklist,
            filter_query: String::new(),
            filter_active: false,
            sort_mode: SortMode::SizeDesc,
            disk_free_bytes: None,
            progress_done: 0,
            progress_total: 0,
            current_label: String::new(),
            results: Vec::new(),
            elapsed: Duration::ZERO,
            summary_scroll: 0,
        }
    }

    /// Returns indices of `items` matching `filter_query` sorted by `sort_mode`.
    pub(super) fn visible_indices(&self) -> Vec<usize> {
        let query = self.filter_query.to_lowercase();
        let mut indices: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                if query.is_empty() {
                    return true;
                }
                item.target.label().to_lowercase().contains(&query)
                    || item
                        .target
                        .category()
                        .to_string()
                        .to_lowercase()
                        .contains(&query)
            })
            .map(|(idx, _)| idx)
            .collect();

        indices.sort_by(|&a_idx, &b_idx| {
            let a = &self.items[a_idx].target;
            let b = &self.items[b_idx].target;
            let cmp = match self.sort_mode {
                SortMode::SizeDesc => b
                    .size()
                    .cmp(&a.size())
                    .then_with(|| a.label().to_lowercase().cmp(&b.label().to_lowercase())),
                SortMode::NameAsc => a
                    .label()
                    .to_lowercase()
                    .cmp(&b.label().to_lowercase())
                    .then_with(|| b.size().cmp(&a.size())),
                SortMode::Category => (a.category() == CleanCategory::Project)
                    .cmp(&(b.category() == CleanCategory::Project))
                    .then_with(|| {
                        a.category()
                            .to_string()
                            .to_lowercase()
                            .cmp(&b.category().to_string().to_lowercase())
                    })
                    .then_with(|| b.size().cmp(&a.size()))
                    .then_with(|| a.label().to_lowercase().cmp(&b.label().to_lowercase())),
            };
            cmp.then_with(|| a_idx.cmp(&b_idx))
        });

        indices
    }

    /// Cycles the active sort mode and keeps the cursor within bounds.
    fn cycle_sort(&mut self) {
        self.sort_mode = self.sort_mode.next();
        self.clamp_cursor();
    }

    fn clamp_cursor(&mut self) {
        let len = self.visible_indices().len();
        if len == 0 {
            self.cursor = 0;
        } else if self.cursor >= len {
            self.cursor = len - 1;
        }
    }

    /// Moves the active cursor up by one item, clamping at the top.
    fn move_up(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
        }
    }

    /// Moves the active cursor down by one item, clamping at the bottom.
    fn move_down(&mut self) {
        let len = self.visible_indices().len();
        if len > 0 && self.cursor + 1 < len {
            self.cursor += 1;
        }
    }

    /// Toggles selection of the currently highlighted visible item.
    fn toggle_current(&mut self) {
        self.cached_bytes.set(None);
        let visible = self.visible_indices();
        if let Some(&idx) = visible.get(self.cursor) {
            if let Some(item) = self.items.get_mut(idx) {
                item.selected = item.target.selectable() && !item.selected;
            }
        }
    }

    /// Selects all visible items, or deselects all visible items if every visible item is selected.
    fn toggle_select_all(&mut self) {
        self.cached_bytes.set(None);
        let visible = self.visible_indices();
        if visible.is_empty() {
            return;
        }
        let eligible: Vec<_> = visible
            .into_iter()
            .filter(|&i| {
                self.items[i].target.selectable()
                    && self.items[i].target.recovery() != dust::Recovery::Expensive
            })
            .collect();
        let all = eligible.iter().all(|&i| self.items[i].selected);
        for i in eligible {
            self.items[i].selected = !all
        }
    }
    fn change(&mut self, mode: DeleteMode) {
        if self.locked {
            return;
        }
        self.cached_bytes.set(None);
        self.mode = mode;
        self.pending = None;
        for item in &mut self.items {
            if item.target.recovery() == dust::Recovery::Expensive {
                item.selected = false
            }
        }
    }
    fn toggle_trash(&mut self) {
        if self.mode != DeleteMode::DryRun {
            self.change(if self.mode == DeleteMode::Trash {
                DeleteMode::Permanent
            } else {
                DeleteMode::Trash
            })
        }
    }
    fn toggle_dry_run(&mut self) {
        self.change(if self.mode == DeleteMode::DryRun {
            DeleteMode::Trash
        } else {
            DeleteMode::DryRun
        })
    }
    fn review(&self) -> (dust::CleanupPlan, dust::Preview) {
        let mut p = dust::CleanupPlan::new(
            self.items.iter().map(|i| i.target.clone()).collect(),
            self.mode,
        );
        for (i, item) in self.items.iter().enumerate() {
            p.select(i, item.selected, true)
                .expect("policy-filtered checklist")
        }
        let preview = p.preview();
        (p, preview)
    }
    fn selected_bytes(&self) -> u64 {
        self.cached_bytes.get().unwrap_or_else(|| {
            let bytes = self.review().1.bytes();
            self.cached_bytes.set(Some(bytes));
            bytes
        })
    }

    /// Returns the number of currently selected items.
    fn selected_count(&self) -> usize {
        self.items.iter().filter(|item| item.selected).count()
    }

    /// Processes a key press without modifiers and returns the resulting `TuiAction`.
    #[cfg(test)]
    fn handle_key(&mut self, code: KeyCode) -> TuiAction {
        self.handle_key_event(code, KeyModifiers::NONE)
    }

    /// Processes a key press with modifiers and returns the resulting `TuiAction`.
    fn handle_key_event(&mut self, code: KeyCode, modifiers: KeyModifiers) -> TuiAction {
        if modifiers.contains(KeyModifiers::CONTROL)
            && matches!(code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            return match self.screen {
                TuiScreen::Checklist | TuiScreen::ConfirmModal | TuiScreen::Summary => {
                    TuiAction::Quit
                }
                TuiScreen::Cleaning => {
                    self.cancel
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    TuiAction::None
                }
            };
        }

        match self.screen {
            TuiScreen::Checklist => self.handle_checklist_key(code, modifiers),
            TuiScreen::ConfirmModal => self.handle_confirm_key(code),
            TuiScreen::Cleaning => TuiAction::None,
            TuiScreen::Summary => match code {
                KeyCode::Up | KeyCode::Char('k') => {
                    self.summary_scroll = self.summary_scroll.saturating_sub(1);
                    TuiAction::None
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let max_scroll = self.results.len().saturating_add(1) as u16;
                    if self.summary_scroll < max_scroll {
                        self.summary_scroll = self.summary_scroll.saturating_add(1);
                    }
                    TuiAction::None
                }
                KeyCode::Enter | KeyCode::Char('q') | KeyCode::Esc => TuiAction::Quit,
                _ => TuiAction::None,
            },
        }
    }

    fn poll_progress(&mut self, rx: &mpsc::Receiver<CleanProgress>) -> bool {
        loop {
            match rx.try_recv() {
                Ok(CleanProgress::Started { label }) => {
                    self.current_label = label;
                }
                Ok(CleanProgress::ItemDone { result }) => {
                    self.progress_done += 1;
                    self.results.push(result);
                }
                Ok(CleanProgress::Finished { elapsed }) => {
                    self.elapsed = elapsed;
                    self.screen = TuiScreen::Summary;
                    return true;
                }
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.results.push(CleanResult {
                        target: "Cleaning Worker".to_string(),
                        category: CleanCategory::Project,
                        bytes: 0,
                        status: CleanStatus::Error(
                            "cleaning worker terminated unexpectedly".to_string(),
                        ),
                    });
                    self.screen = TuiScreen::Summary;
                    return true;
                }
            }
        }
    }

    fn handle_checklist_key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> TuiAction {
        if self.filter_active {
            match code {
                KeyCode::Char(c)
                    if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.filter_query.push(c);
                    self.clamp_cursor();
                }
                KeyCode::Backspace => {
                    self.filter_query.pop();
                    self.clamp_cursor();
                }
                KeyCode::Enter => {
                    self.filter_active = false;
                }
                KeyCode::Esc => {
                    self.filter_query.clear();
                    self.filter_active = false;
                    self.clamp_cursor();
                }
                _ => {}
            }
            return TuiAction::None;
        }

        match code {
            KeyCode::Char('/') => {
                self.filter_active = true;
                TuiAction::None
            }
            KeyCode::Char('s') => {
                self.cycle_sort();
                TuiAction::None
            }
            KeyCode::Char('o') => {
                let visible = self.visible_indices();
                visible
                    .get(self.cursor)
                    .and_then(|&idx| self.items.get(idx))
                    .and_then(|item| item.target.reveal_path())
                    .map_or(TuiAction::None, TuiAction::Reveal)
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_up();
                TuiAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_down();
                TuiAction::None
            }
            KeyCode::Char(' ') => {
                self.toggle_current();
                TuiAction::None
            }
            KeyCode::Char('a') => {
                self.toggle_select_all();
                TuiAction::None
            }
            KeyCode::Char('t') => {
                self.toggle_trash();
                TuiAction::None
            }
            KeyCode::Char('d') => {
                self.toggle_dry_run();
                TuiAction::None
            }
            KeyCode::Enter => {
                if self.selected_count() > 0 {
                    self.pending = Some(self.review());
                    self.summary_scroll = 0;
                    self.screen = TuiScreen::ConfirmModal;
                }
                TuiAction::None
            }
            KeyCode::Esc => {
                if !self.filter_query.is_empty() {
                    self.filter_query.clear();
                    self.clamp_cursor();
                    TuiAction::None
                } else {
                    TuiAction::Quit
                }
            }
            KeyCode::Char('q') => TuiAction::Quit,
            _ => TuiAction::None,
        }
    }

    fn handle_confirm_key(&mut self, code: KeyCode) -> TuiAction {
        match code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                self.screen = TuiScreen::Cleaning;
                TuiAction::StartCleaning
            }
            KeyCode::Down => {
                self.summary_scroll = self.summary_scroll.saturating_add(1);
                TuiAction::None
            }
            KeyCode::Up => {
                self.summary_scroll = self.summary_scroll.saturating_sub(1);
                TuiAction::None
            }
            KeyCode::Char('t' | 'd' | 'a' | ' ') => {
                self.pending = None;
                self.screen = TuiScreen::Checklist;
                self.handle_checklist_key(code, KeyModifiers::NONE)
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
                self.pending = None;
                self.screen = TuiScreen::Checklist;
                TuiAction::None
            }
            _ => TuiAction::None,
        }
    }
}

/// Scans global caches, custom caches, and `--projects` or configured project roots, then runs the interactive TUI.
pub(super) fn run_tui(cli: &Cli, config: &DustConfig) -> anyhow::Result<()> {
    let spinner = create_spinner("Scanning caches and project artifacts...");
    use std::io::IsTerminal;
    anyhow::ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "Checklist requires a terminal"
    );
    let project_configs = cli.projects_configs(config, !cli.has_any_cleaner_flag());
    let default_scope = !cli.has_any_cleaner_flag() && cli.projects.is_none();
    let caches = if default_scope {
        Caches::ALL
    } else {
        cli.caches()
    };
    let mode = cli.effective_delete_mode(config);
    let plan = Plan::scan_for_mode(
        caches,
        if default_scope || cli.all {
            &config.custom_caches
        } else {
            &[]
        },
        &project_configs,
        if cli.permanent {
            DeleteMode::Permanent
        } else {
            mode
        },
    )
    .with_exclusions(&config.exclude)
    .with_exclusions(&config.pins);
    for r in &plan.skipped {
        crate::ui::print_skip(&r.target, &format!("{:?}", r.status))
    }
    let items = plan.targets.into_iter().map(TuiItem::new).collect();

    spinner.finish_and_clear();

    let mut guard = TerminalGuard::new()?;
    let mut app = TuiApp::new(items, mode);
    app.disk_free_bytes = project_configs
        .first()
        .filter(|cfg| cfg.root.exists())
        .and_then(|cfg| dust::available_disk_space(&cfg.root))
        .or_else(|| dirs::home_dir().and_then(|home| dust::available_disk_space(&home)))
        .or_else(|| dust::available_disk_space(Path::new(".")));
    let mut progress_rx: Option<mpsc::Receiver<CleanProgress>> = None;

    loop {
        if let Some(rx) = &progress_rx {
            if app.poll_progress(rx) {
                progress_rx = None;
                dust::record_cleanup_history(app.mode, &app.results);
            }
        }

        guard.terminal.draw(|frame| render::draw_ui(frame, &app))?;

        if event::poll(Duration::from_millis(50))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                let previous = app.mode;
                let action = app.handle_key_event(key.code, key.modifiers);
                if caches.go
                    && (previous == DeleteMode::Permanent) != (app.mode == DeleteMode::Permanent)
                {
                    // A bucket selection never implies consent to purge the entire cache.
                    let go = Plan::scan_for_mode(
                        Caches {
                            go: true,
                            ..Caches::default()
                        },
                        &[],
                        &[],
                        app.mode,
                    )
                    .with_exclusions(&config.exclude)
                    .with_exclusions(&config.pins);
                    app.items
                        .retain(|item| item.target.category() != CleanCategory::Go);
                    app.items
                        .extend(go.targets.into_iter().map(|target| TuiItem {
                            target: Arc::new(target),
                            selected: false,
                        }));
                    app.clamp_cursor();
                }
                match action {
                    TuiAction::Quit => break,
                    TuiAction::Reveal(path) => {
                        let _ = dust::reveal_in_file_manager(&path);
                    }
                    TuiAction::StartCleaning => {
                        let (plan, preview) = app.pending.take().expect("review before execution");
                        app.progress_done = 0;
                        app.progress_total = preview.count();
                        app.current_label.clear();
                        app.results.clear();
                        app.summary_scroll = 0;
                        progress_rx =
                            Some(spawn_cleaning_worker(plan, preview, app.cancel.clone()));
                    }
                    TuiAction::None => {}
                }
            }
        }
    }

    Ok(())
}

fn spawn_cleaning_worker(
    mut plan: dust::CleanupPlan,
    preview: dust::Preview,
    cancel: Arc<std::sync::atomic::AtomicBool>,
) -> mpsc::Receiver<CleanProgress> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let start = Instant::now();
        let _ = tx.send(CleanProgress::Started {
            label: preview.items().next().unwrap().label().into(),
        });
        let results = if preview.mode() == DeleteMode::DryRun {
            preview.dry_results()
        } else {
            let Ok(c) = plan.confirm(&preview) else {
                return;
            };
            c.execute(&cancel)
        };
        for result in results {
            let _ = tx.send(CleanProgress::ItemDone { result });
        }
        let _ = tx.send(CleanProgress::Finished {
            elapsed: start.elapsed(),
        });
    });
    rx
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyCode;

    use super::*;
    use dust::ScanConfig;

    fn project_items(sizes: &[usize]) -> (tempfile::TempDir, Vec<TuiItem>) {
        let root = tempfile::tempdir().unwrap();
        for (index, size) in sizes.iter().enumerate() {
            let project = root.path().join(index.to_string());
            std::fs::create_dir_all(project.join("target/debug")).unwrap();
            std::fs::write(project.join("Cargo.toml"), "[package]").unwrap();
            std::fs::write(project.join("target/debug/blob.rlib"), vec![0; *size]).unwrap();
        }
        let config = ScanConfig {
            root: root.path().to_owned(),
            aggressive: false,
            older_than_days: None,
            excludes: Vec::new(),
        };
        let items = Plan::scan(Caches::default(), Some(&config))
            .targets
            .into_iter()
            .map(TuiItem::new)
            .collect();
        (root, items)
    }

    #[test]
    fn worker_reports_a_missing_target_then_finishes() {
        let (root, items) = project_items(&[10]);
        root.close().unwrap();
        let (plan, preview) = TuiApp::new(items, DeleteMode::Trash).review();
        let rx = spawn_cleaning_worker(plan, preview, Arc::default());
        let messages: Vec<_> = rx.into_iter().collect();
        assert!(matches!(messages.as_slice(), [
            CleanProgress::Started { label },
            CleanProgress::ItemDone { result: CleanResult { status: CleanStatus::Skipped(_), .. } },
            CleanProgress::Finished { .. },
        ] if std::path::Path::new(label) == std::path::Path::new("0/target")));
    }

    #[test]
    fn toggle_invalidates_review() {
        let (_root, items) = project_items(&[100]);
        let mut app = TuiApp::new(items, DeleteMode::Permanent);
        app.toggle_dry_run();
        app.toggle_dry_run();
        assert_eq!(app.mode, DeleteMode::Trash);
        app.handle_key(KeyCode::Enter);
        app.handle_key(KeyCode::Char('t'));
        assert_eq!(app.screen, TuiScreen::Checklist);
    }
    #[test]
    fn tui_state_transitions_navigation_selection_and_modes() {
        let (_root, mut items) = project_items(&[1000, 2000]);
        // Scanner returns largest first (2000, 1000), matching default SortMode::SizeDesc.
        items[1].selected = false;
        let mut app = TuiApp::new(items, DeleteMode::Permanent);
        assert_eq!(app.selected_bytes(), 2000);

        app.handle_key(KeyCode::Down);
        app.handle_key(KeyCode::Char(' '));
        assert_eq!(app.selected_bytes(), 3000);

        app.handle_key(KeyCode::Char('a')); // deselect all when all selected
        assert_eq!(app.selected_bytes(), 0);
        app.handle_key(KeyCode::Char('a')); // select all
        assert_eq!(app.selected_bytes(), 3000);

        app.handle_key(KeyCode::Char('t'));
        assert_eq!(app.mode, DeleteMode::Trash);

        app.handle_key(KeyCode::Char('d'));
        assert_eq!(app.mode, DeleteMode::DryRun);
        app.handle_key(KeyCode::Char('d'));
        assert_eq!(app.mode, DeleteMode::Trash);

        // Enter opens confirmation modal, never executes directly
        assert_eq!(app.handle_key(KeyCode::Enter), TuiAction::None);
        assert_eq!(app.screen, TuiScreen::ConfirmModal);

        // Esc cancels back to checklist
        app.handle_key(KeyCode::Esc);
        assert_eq!(app.screen, TuiScreen::Checklist);
    }

    #[test]
    fn tui_confirm_modal_and_summary_transitions() {
        let (_root, items) = project_items(&[512]);
        let mut app = TuiApp::new(items, DeleteMode::DryRun);
        assert_eq!(app.mode, DeleteMode::DryRun);

        // Confirming with 0 selected items stays on checklist
        app.toggle_select_all();
        assert_eq!(app.selected_count(), 0);
        assert_eq!(app.handle_key(KeyCode::Enter), TuiAction::None);
        assert_eq!(app.screen, TuiScreen::Checklist);

        // Select again, open modal, confirm with 'y'
        app.toggle_select_all();
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.screen, TuiScreen::ConfirmModal);
        assert_eq!(app.handle_key(KeyCode::Char('y')), TuiAction::StartCleaning);
        assert_eq!(app.screen, TuiScreen::Cleaning);

        // Keys during Cleaning do not quit
        assert_eq!(app.handle_key(KeyCode::Char('q')), TuiAction::None);

        // Summary screen quits on Enter or q
        app.screen = TuiScreen::Summary;
        assert_eq!(app.handle_key(KeyCode::Enter), TuiAction::Quit);
        assert_eq!(app.handle_key(KeyCode::Char('q')), TuiAction::Quit);
    }

    #[test]
    fn tui_empty_items_and_quit_on_checklist() {
        let mut app = TuiApp::new(Vec::new(), DeleteMode::Trash);
        assert_eq!(app.selected_count(), 0);
        assert_eq!(app.selected_bytes(), 0);

        app.move_up();
        app.move_down();
        app.toggle_current();
        app.toggle_select_all();
        assert_eq!(app.handle_key(KeyCode::Enter), TuiAction::None);
        assert_eq!(app.screen, TuiScreen::Checklist);
        assert_eq!(app.handle_key(KeyCode::Char('q')), TuiAction::Quit);
    }

    #[test]
    fn tui_ctrl_c_quits_except_during_cleaning() {
        let (_root, items) = project_items(&[128]);
        let mut app = TuiApp::new(items, DeleteMode::DryRun);

        assert_eq!(
            app.handle_key_event(KeyCode::Char('c'), KeyModifiers::CONTROL),
            TuiAction::Quit
        );

        app.screen = TuiScreen::ConfirmModal;
        assert_eq!(
            app.handle_key_event(KeyCode::Char('c'), KeyModifiers::CONTROL),
            TuiAction::Quit
        );

        app.screen = TuiScreen::Summary;
        assert_eq!(
            app.handle_key_event(KeyCode::Char('c'), KeyModifiers::CONTROL),
            TuiAction::Quit
        );

        app.screen = TuiScreen::Cleaning;
        assert_eq!(
            app.handle_key_event(KeyCode::Char('c'), KeyModifiers::CONTROL),
            TuiAction::None
        );
    }

    #[test]
    fn tui_worker_disconnect_transitions_to_summary_with_error() {
        let mut app = TuiApp::new(Vec::new(), DeleteMode::Permanent);
        app.screen = TuiScreen::Cleaning;

        let (tx, rx) = mpsc::channel::<CleanProgress>();
        drop(tx);

        assert!(app.poll_progress(&rx));
        assert_eq!(app.screen, TuiScreen::Summary);
        assert_eq!(app.results.len(), 1);
        assert!(matches!(app.results[0].status, CleanStatus::Error(_)));
    }

    #[test]
    fn tui_summary_scrolling() {
        let mut app = TuiApp::new(Vec::new(), DeleteMode::DryRun);
        app.screen = TuiScreen::Summary;
        app.results = (0..5)
            .map(|i| CleanResult {
                target: format!("target-{i}"),
                category: CleanCategory::Project,
                bytes: 100,
                status: CleanStatus::DryRun,
            })
            .collect();

        assert_eq!(app.summary_scroll, 0);
        app.handle_key(KeyCode::Up);
        assert_eq!(app.summary_scroll, 0);

        app.handle_key(KeyCode::Down);
        app.handle_key(KeyCode::Char('j'));
        assert_eq!(app.summary_scroll, 2);

        app.handle_key(KeyCode::Char('k'));
        assert_eq!(app.summary_scroll, 1);

        for _ in 0..20 {
            app.handle_key(KeyCode::Down);
        }
        assert_eq!(app.summary_scroll, 6);
    }

    fn named_project_items(specs: &[(&str, usize)]) -> (tempfile::TempDir, Vec<TuiItem>) {
        let root = tempfile::tempdir().unwrap();
        for (name, size) in specs {
            let project = root.path().join(name);
            std::fs::create_dir_all(project.join("target/debug")).unwrap();
            std::fs::write(project.join("Cargo.toml"), "[package]").unwrap();
            std::fs::write(project.join("target/debug/blob.rlib"), vec![0; *size]).unwrap();
        }
        let config = ScanConfig {
            root: root.path().to_owned(),
            aggressive: false,
            older_than_days: None,
            excludes: Vec::new(),
        };
        let items = Plan::scan(Caches::default(), Some(&config))
            .targets
            .into_iter()
            .map(TuiItem::new)
            .collect();
        (root, items)
    }

    #[test]
    fn tui_filter_mode_captures_letters_and_scopes_select_all_to_visible() {
        let (_root, mut items) = named_project_items(&[("rust-app", 1000), ("go-app", 2000)]);
        for item in &mut items {
            item.selected = false;
        }
        let rust_idx = items
            .iter()
            .position(|i| i.target.label().contains("rust-app"))
            .unwrap();
        let go_idx = items
            .iter()
            .position(|i| i.target.label().contains("go-app"))
            .unwrap();

        let mut app = TuiApp::new(items, DeleteMode::Permanent);
        assert_eq!(app.handle_key(KeyCode::Char('/')), TuiAction::None);
        assert!(app.filter_active);

        // Typing 'q', 'a', 's', 'o', etc. while filtering must NOT trigger global bindings.
        assert_eq!(app.handle_key(KeyCode::Char('q')), TuiAction::None);
        assert_eq!(app.filter_query, "q");
        assert_eq!(app.handle_key(KeyCode::Backspace), TuiAction::None);
        assert_eq!(app.filter_query, "");

        assert_eq!(app.handle_key(KeyCode::Char('r')), TuiAction::None);
        assert_eq!(app.handle_key(KeyCode::Char('u')), TuiAction::None);
        assert_eq!(app.visible_indices(), vec![rust_idx]);

        // Enter confirms filter and exits typing mode while keeping filter active.
        assert_eq!(app.handle_key(KeyCode::Enter), TuiAction::None);
        assert!(!app.filter_active);
        assert_eq!(app.filter_query, "ru");

        // 'a' selects ONLY visible items, never hidden items.
        assert_eq!(app.handle_key(KeyCode::Char('a')), TuiAction::None);
        assert!(app.items[rust_idx].selected);
        assert!(!app.items[go_idx].selected);
    }

    #[test]
    fn tui_sort_cycles_size_name_and_category() {
        let project_root = tempfile::tempdir().unwrap();
        for (name, size) in [("alpha", 100usize), ("zeta", 500)] {
            let project = project_root.path().join(name);
            std::fs::create_dir_all(project.join("target/debug")).unwrap();
            std::fs::write(project.join("Cargo.toml"), "[package]").unwrap();
            std::fs::write(project.join("target/debug/blob.rlib"), vec![0u8; size]).unwrap();
        }
        let home = dirs::home_dir().expect("home directory required for custom cache test");
        let custom_root = tempfile::Builder::new()
            .prefix(".dust-sort-test-")
            .tempdir_in(&home)
            .unwrap();
        let custom_dir = custom_root.path().join("cache");
        std::fs::create_dir_all(&custom_dir).unwrap();
        std::fs::write(custom_dir.join("blob"), vec![0u8; 50]).unwrap();

        let custom_caches = vec![dust::CustomCacheConfig {
            name: "mid-custom".to_string(),
            path: custom_dir,
        }];
        let project_configs = vec![ScanConfig {
            root: project_root.path().to_owned(),
            aggressive: false,
            older_than_days: None,
            excludes: Vec::new(),
        }];
        let items: Vec<TuiItem> =
            Plan::scan_with_config(Caches::default(), &custom_caches, &project_configs)
                .targets
                .into_iter()
                .map(TuiItem::new)
                .collect();

        let custom_idx = items
            .iter()
            .position(|i| i.target.category() == CleanCategory::Custom)
            .unwrap();
        let alpha_idx = items
            .iter()
            .position(|i| i.target.label().contains("alpha"))
            .unwrap();
        let zeta_idx = items
            .iter()
            .position(|i| i.target.label().contains("zeta"))
            .unwrap();

        let mut app = TuiApp::new(items, DeleteMode::Permanent);
        assert_eq!(app.sort_mode, SortMode::SizeDesc);
        assert_eq!(app.visible_indices(), vec![zeta_idx, alpha_idx, custom_idx]);

        app.handle_key(KeyCode::Char('s'));
        assert_eq!(app.sort_mode, SortMode::NameAsc);
        assert_eq!(app.visible_indices(), vec![alpha_idx, custom_idx, zeta_idx]);

        app.handle_key(KeyCode::Char('s'));
        assert_eq!(app.sort_mode, SortMode::Category);
        // Global/Custom caches group before Project artifacts regardless of size.
        assert_eq!(app.visible_indices(), vec![custom_idx, zeta_idx, alpha_idx]);

        app.handle_key(KeyCode::Char('s'));
        assert_eq!(app.sort_mode, SortMode::SizeDesc);
    }

    #[test]
    fn tui_filter_esc_clears_query_and_clamps_cursor() {
        let (_root, items) = named_project_items(&[("alpha", 100), ("zeta", 500)]);
        let mut app = TuiApp::new(items, DeleteMode::Permanent);
        app.handle_key(KeyCode::Down);
        assert_eq!(app.cursor, 1);

        // Filtering down to 1 item clamps cursor to 0.
        app.handle_key(KeyCode::Char('/'));
        app.handle_key(KeyCode::Char('a'));
        assert_eq!(app.visible_indices().len(), 2); // both alpha and zeta contain 'a'
        app.handle_key(KeyCode::Char('l'));
        assert_eq!(app.visible_indices().len(), 1);
        assert_eq!(app.cursor, 0);

        // Esc in filter typing mode clears query and exits filter_active.
        assert_eq!(app.handle_key(KeyCode::Esc), TuiAction::None);
        assert!(!app.filter_active);
        assert!(app.filter_query.is_empty());
        assert_eq!(app.visible_indices().len(), 2);

        // Esc after Enter-applied filter clears filter first, then second Esc quits.
        app.handle_key(KeyCode::Char('/'));
        app.handle_key(KeyCode::Char('z'));
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.filter_query, "z");
        assert_eq!(app.handle_key(KeyCode::Esc), TuiAction::None);
        assert!(app.filter_query.is_empty());
        assert_eq!(app.handle_key(KeyCode::Esc), TuiAction::Quit);
    }

    #[test]
    fn tui_reveal_key_emits_reveal_action_for_highlighted_target() {
        let (root, items) = named_project_items(&[("alpha", 100), ("zeta", 500)]);
        let mut app = TuiApp::new(items, DeleteMode::Permanent);

        // Highlighted item is zeta (SizeDesc).
        let expected = root.path().join("zeta").join("target");
        assert_eq!(
            app.handle_key(KeyCode::Char('o')),
            TuiAction::Reveal(expected)
        );

        // Filter to empty list -> 'o' emits TuiAction::None.
        app.handle_key(KeyCode::Char('/'));
        app.handle_key(KeyCode::Char('x'));
        app.handle_key(KeyCode::Char('y'));
        app.handle_key(KeyCode::Char('z'));
        app.handle_key(KeyCode::Enter);
        assert!(app.visible_indices().is_empty());
        assert_eq!(app.handle_key(KeyCode::Char('o')), TuiAction::None);
    }

    #[test]
    fn tui_filter_ignores_control_and_alt_modified_chars() {
        let (_root, items) = named_project_items(&[("rust-app", 1000), ("go-app", 2000)]);
        let mut app = TuiApp::new(items, DeleteMode::Permanent);
        app.handle_key(KeyCode::Char('/'));
        assert!(app.filter_active);

        assert_eq!(
            app.handle_key_event(KeyCode::Char('a'), KeyModifiers::CONTROL),
            TuiAction::None
        );
        assert_eq!(
            app.handle_key_event(KeyCode::Char('x'), KeyModifiers::ALT),
            TuiAction::None
        );
        assert!(app.filter_query.is_empty());

        // Shift+Char and unmodified Char should still append normally.
        assert_eq!(
            app.handle_key_event(KeyCode::Char('R'), KeyModifiers::SHIFT),
            TuiAction::None
        );
        assert_eq!(
            app.handle_key_event(KeyCode::Char('u'), KeyModifiers::NONE),
            TuiAction::None
        );
        assert_eq!(app.filter_query, "Ru");
    }
}
