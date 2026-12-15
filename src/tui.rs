use std::io::{self, Stdout};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Gauge, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};

use crate::cleaners::{
    all_cleaners, clean_project_path, CleanCategory, CleanResult, CleanStatus, Cleaner,
};
use crate::cli::{Cli, DeleteMode};
use crate::scanner::{scan_projects, ScanConfig};
use crate::ui::{create_spinner, format_bytes};

/// Origin of a selectable item in the interactive TUI checklist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemSource {
    CleanerIndex(usize),
    ProjectArtifact(PathBuf),
}

/// A single cleanable target displayed in the TUI checklist.
#[derive(Debug, Clone)]
pub struct TuiItem {
    pub label: String,
    pub category: CleanCategory,
    pub size: u64,
    pub selected: bool,
    pub source: ItemSource,
}

/// Active screen state of the TUI state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiScreen {
    Checklist,
    ConfirmModal,
    Cleaning,
    Summary,
}

/// Action emitted by `TuiApp::handle_key` for the event loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiAction {
    None,
    StartCleaning,
    Quit,
}

/// Progress messages sent from the background cleaning worker to the UI thread.
enum CleanProgress {
    Started { label: String },
    ItemDone { result: CleanResult },
    Finished { elapsed: Duration },
}

/// RAII guard that manages raw mode, alternate screen, and panic restoration.
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn new() -> anyhow::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(err.into());
        }

        let original_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic_info| {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
            original_hook(panic_info);
        }));

        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;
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
pub struct TuiApp {
    pub items: Vec<TuiItem>,
    pub cursor: usize,
    pub mode: DeleteMode,
    pub prefer_trash: bool,
    pub screen: TuiScreen,
    pub progress_done: usize,
    pub progress_total: usize,
    pub current_label: String,
    pub results: Vec<CleanResult>,
    pub elapsed: Duration,
}

impl TuiApp {
    /// Creates a new `TuiApp` initialized with scanned items and CLI delete mode.
    pub fn new(items: Vec<TuiItem>, initial_mode: DeleteMode) -> Self {
        Self {
            items,
            cursor: 0,
            mode: initial_mode,
            prefer_trash: initial_mode == DeleteMode::Trash,
            screen: TuiScreen::Checklist,
            progress_done: 0,
            progress_total: 0,
            current_label: String::new(),
            results: Vec::new(),
            elapsed: Duration::ZERO,
        }
    }

    /// Moves the active cursor up by one item, clamping at the top.
    pub fn move_up(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
        }
    }

    /// Moves the active cursor down by one item, clamping at the bottom.
    pub fn move_down(&mut self) {
        if !self.items.is_empty() && self.cursor + 1 < self.items.len() {
            self.cursor += 1;
        }
    }

    /// Toggles selection of the currently highlighted item.
    pub fn toggle_current(&mut self) {
        if let Some(item) = self.items.get_mut(self.cursor) {
            item.selected = !item.selected;
        }
    }

    /// Selects all items, or deselects all if every item is already selected.
    pub fn toggle_select_all(&mut self) {
        if self.items.is_empty() {
            return;
        }
        let all_selected = self.items.iter().all(|item| item.selected);
        for item in &mut self.items {
            item.selected = !all_selected;
        }
    }

    /// Toggles between `Trash` and `Permanent` deletion modes.
    pub fn toggle_trash(&mut self) {
        self.prefer_trash = !self.prefer_trash;
        self.mode = if self.prefer_trash {
            DeleteMode::Trash
        } else {
            DeleteMode::Permanent
        };
    }

    /// Toggles `DryRun` on or off, restoring the preferred `Trash` or `Permanent` mode.
    pub fn toggle_dry_run(&mut self) {
        if self.mode == DeleteMode::DryRun {
            self.mode = if self.prefer_trash {
                DeleteMode::Trash
            } else {
                DeleteMode::Permanent
            };
        } else {
            self.mode = DeleteMode::DryRun;
        }
    }

    /// Returns the total byte size of all currently selected items.
    pub fn selected_bytes(&self) -> u64 {
        self.items
            .iter()
            .filter(|item| item.selected)
            .map(|item| item.size)
            .fold(0u64, u64::saturating_add)
    }

    /// Returns the number of currently selected items.
    pub fn selected_count(&self) -> usize {
        self.items.iter().filter(|item| item.selected).count()
    }

    /// Processes a key press and returns the resulting `TuiAction`.
    pub fn handle_key(&mut self, code: KeyCode) -> TuiAction {
        match self.screen {
            TuiScreen::Checklist => self.handle_checklist_key(code),
            TuiScreen::ConfirmModal => self.handle_confirm_key(code),
            TuiScreen::Cleaning => TuiAction::None,
            TuiScreen::Summary => match code {
                KeyCode::Enter | KeyCode::Char('q') | KeyCode::Esc => TuiAction::Quit,
                _ => TuiAction::None,
            },
        }
    }

    fn handle_checklist_key(&mut self, code: KeyCode) -> TuiAction {
        match code {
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
                    self.screen = TuiScreen::ConfirmModal;
                }
                TuiAction::None
            }
            KeyCode::Char('q') | KeyCode::Esc => TuiAction::Quit,
            _ => TuiAction::None,
        }
    }

    fn handle_confirm_key(&mut self, code: KeyCode) -> TuiAction {
        match code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                self.screen = TuiScreen::Cleaning;
                TuiAction::StartCleaning
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
                self.screen = TuiScreen::Checklist;
                TuiAction::None
            }
            _ => TuiAction::None,
        }
    }
}

/// Scans global caches and optional `--projects` directory, then runs the interactive TUI.
pub fn run_tui(cli: &Cli) -> anyhow::Result<()> {
    let spinner = create_spinner("Scanning caches and project artifacts...");
    let cleaners = Arc::new(all_cleaners());
    let mut items = Vec::new();

    for (idx, cleaner) in cleaners.iter().enumerate() {
        if cleaner.detect() {
            items.push(TuiItem {
                label: cleaner.name().to_string(),
                category: cleaner.category(),
                size: cleaner.estimate_size(),
                selected: true,
                source: ItemSource::CleanerIndex(idx),
            });
        }
    }

    if let Some(root) = &cli.projects {
        let artifacts = scan_projects(&ScanConfig {
            root: root.clone(),
            aggressive: cli.aggressive,
            older_than_days: cli.older_than,
        });
        for artifact in artifacts {
            let label = artifact
                .path
                .strip_prefix(root)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| artifact.path.display().to_string());
            items.push(TuiItem {
                label,
                category: CleanCategory::Project,
                size: artifact.size,
                selected: true,
                source: ItemSource::ProjectArtifact(artifact.path),
            });
        }
    }

    spinner.finish_and_clear();

    let mut guard = TerminalGuard::new()?;
    let mut app = TuiApp::new(items, cli.delete_mode());
    let mut progress_rx: Option<mpsc::Receiver<CleanProgress>> = None;

    loop {
        if let Some(rx) = &progress_rx {
            let mut finished = false;
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    CleanProgress::Started { label } => {
                        app.current_label = label;
                    }
                    CleanProgress::ItemDone { result } => {
                        app.progress_done += 1;
                        app.results.push(result);
                    }
                    CleanProgress::Finished { elapsed } => {
                        app.elapsed = elapsed;
                        app.screen = TuiScreen::Summary;
                        finished = true;
                    }
                }
            }
            if finished {
                progress_rx = None;
            }
        }

        guard.terminal.draw(|frame| draw_ui(frame, &app))?;

        if event::poll(Duration::from_millis(50))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match app.handle_key(key.code) {
                    TuiAction::Quit => break,
                    TuiAction::StartCleaning => {
                        let selected: Vec<TuiItem> =
                            app.items.iter().filter(|i| i.selected).cloned().collect();
                        app.progress_done = 0;
                        app.progress_total = selected.len();
                        app.current_label.clear();
                        app.results.clear();
                        progress_rx = Some(spawn_cleaning_worker(
                            Arc::clone(&cleaners),
                            selected,
                            app.mode,
                        ));
                    }
                    TuiAction::None => {}
                }
            }
        }
    }

    Ok(())
}

fn spawn_cleaning_worker(
    cleaners: Arc<Vec<Box<dyn Cleaner>>>,
    selected: Vec<TuiItem>,
    mode: DeleteMode,
) -> mpsc::Receiver<CleanProgress> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let start = Instant::now();
        for item in selected {
            let _ = tx.send(CleanProgress::Started {
                label: item.label.clone(),
            });
            let result = match item.source {
                ItemSource::CleanerIndex(idx) => cleaners[idx].clean(mode),
                ItemSource::ProjectArtifact(path) => clean_project_path(&path, mode),
            };
            let _ = tx.send(CleanProgress::ItemDone { result });
        }
        let _ = tx.send(CleanProgress::Finished {
            elapsed: start.elapsed(),
        });
    });
    rx
}

fn mode_badge(mode: DeleteMode) -> (&'static str, Color) {
    match mode {
        DeleteMode::DryRun => ("Dry Run", Color::Cyan),
        DeleteMode::Permanent => ("Delete", Color::Red),
        DeleteMode::Trash => ("Move to Trash", Color::Yellow),
    }
}

fn draw_ui(frame: &mut Frame, app: &TuiApp) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(3),
        ])
        .split(frame.area());

    draw_top_bar(frame, chunks[0], app);
    match app.screen {
        TuiScreen::Checklist | TuiScreen::ConfirmModal => draw_checklist(frame, chunks[1], app),
        TuiScreen::Cleaning => draw_cleaning(frame, chunks[1], app),
        TuiScreen::Summary => draw_summary(frame, chunks[1], app),
    }
    draw_bottom_bar(frame, chunks[2], app.screen);

    if app.screen == TuiScreen::ConfirmModal {
        draw_confirm_modal(frame, app);
    }
}

fn draw_top_bar(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let (mode_label, mode_color) = mode_badge(app.mode);
    let line = Line::from(vec![
        Span::styled(
            " dust ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" | Selected: "),
        Span::styled(
            format_bytes(app.selected_bytes()),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw(" ("),
        Span::raw(app.selected_count().to_string()),
        Span::raw(" items) | Mode: "),
        Span::styled(
            format!(" {mode_label} "),
            Style::default()
                .fg(Color::Black)
                .bg(mode_color)
                .add_modifier(Modifier::BOLD),
        ),
    ]);

    let bar = Paragraph::new(line).block(Block::default().borders(Borders::ALL));
    frame.render_widget(bar, area);
}

fn draw_checklist(frame: &mut Frame, area: Rect, app: &TuiApp) {
    if app.items.is_empty() {
        let empty = Paragraph::new("No cleanable caches or project artifacts detected.")
            .block(Block::default().title(" Targets ").borders(Borders::ALL))
            .wrap(Wrap { trim: true });
        frame.render_widget(empty, area);
        return;
    }

    let mut list_items = Vec::new();
    let mut active_visual_idx = None;
    let mut has_global_header = false;
    let mut has_project_header = false;

    for (idx, item) in app.items.iter().enumerate() {
        let is_project = item.category == CleanCategory::Project;
        if !is_project && !has_global_header {
            has_global_header = true;
            list_items.push(ListItem::new(Line::from(Span::styled(
                "── Global Caches ──",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ))));
        } else if is_project && !has_project_header {
            has_project_header = true;
            list_items.push(ListItem::new(Line::from(Span::styled(
                "── Project Artifacts ──",
                Style::default()
                    .fg(Color::Magenta)
                    .add_modifier(Modifier::BOLD),
            ))));
        }

        if idx == app.cursor {
            active_visual_idx = Some(list_items.len());
        }

        let checkbox = if item.selected { "[x]" } else { "[ ]" };
        let line = Line::from(vec![
            Span::styled(
                format!(" {checkbox} "),
                Style::default().fg(if item.selected {
                    Color::Green
                } else {
                    Color::DarkGray
                }),
            ),
            Span::raw(format!("{:<40} ", item.label)),
            Span::styled(
                format!("{:>10}", format_bytes(item.size)),
                Style::default().fg(Color::Yellow),
            ),
        ]);
        list_items.push(ListItem::new(line));
    }

    let list = List::new(list_items)
        .block(Block::default().title(" Targets ").borders(Borders::ALL))
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );

    let mut state = ListState::default();
    state.select(active_visual_idx);
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_bottom_bar(frame: &mut Frame, area: Rect, screen: TuiScreen) {
    let text = match screen {
        TuiScreen::Checklist => {
            "↑/↓ navigate | Space toggle | a select all | t trash/delete | d dry-run | Enter execute | q quit"
        }
        TuiScreen::ConfirmModal => "Enter/y confirm | Esc/n cancel",
        TuiScreen::Cleaning => "Cleaning in progress...",
        TuiScreen::Summary => "Enter or q to exit",
    };

    let bar = Paragraph::new(text)
        .style(Style::default().fg(Color::Gray))
        .block(Block::default().borders(Borders::ALL));
    frame.render_widget(bar, area);
}

fn draw_confirm_modal(frame: &mut Frame, app: &TuiApp) {
    let popup_area = centered_rect(60, 40, frame.area());
    frame.render_widget(Clear, popup_area);

    let (mode_label, mode_color) = mode_badge(app.mode);
    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("Items selected: "),
            Span::styled(
                app.selected_count().to_string(),
                Style::default().add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::raw("Total space:    "),
            Span::styled(
                format_bytes(app.selected_bytes()),
                Style::default().add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::raw("Mode:           "),
            Span::styled(
                mode_label,
                Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Proceed? [Enter/y] Confirm  [Esc/n] Cancel",
            Style::default().add_modifier(Modifier::BOLD),
        )),
    ];

    let modal = Paragraph::new(lines)
        .block(
            Block::default()
                .title(" Confirm Execution ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(modal, popup_area);
}

fn draw_cleaning(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let block = Block::default().title(" Cleaning ").borders(Borders::ALL);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(1)])
        .split(inner);

    let ratio = if app.progress_total == 0 {
        1.0
    } else {
        (app.progress_done as f64 / app.progress_total as f64).clamp(0.0, 1.0)
    };
    let label = format!("{}/{} completed", app.progress_done, app.progress_total);
    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(Color::Cyan))
        .ratio(ratio)
        .label(label);
    frame.render_widget(gauge, chunks[0]);

    let current = Paragraph::new(format!("Current: {}", app.current_label)).wrap(Wrap { trim: true });
    frame.render_widget(current, chunks[1]);
}

fn draw_summary(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let total_bytes: u64 = app
        .results
        .iter()
        .filter(|r| matches!(r.status, CleanStatus::Freed | CleanStatus::DryRun))
        .map(|r| r.bytes)
        .sum();

    let mut lines = vec![
        Line::from(Span::styled(
            format!(
                "Reclaimed: {} in {:.1}s{}",
                format_bytes(total_bytes),
                app.elapsed.as_secs_f64(),
                if app.mode == DeleteMode::DryRun {
                    " (dry-run)"
                } else {
                    ""
                }
            ),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];

    for result in &app.results {
        let (status_text, status_color) = match &result.status {
            CleanStatus::Freed => ("Freed".to_string(), Color::Green),
            CleanStatus::DryRun => ("Dry-Run".to_string(), Color::Cyan),
            CleanStatus::Skipped(reason) => (format!("Skipped ({reason})"), Color::DarkGray),
            CleanStatus::Error(err) => (format!("Error ({err})"), Color::Red),
        };
        lines.push(Line::from(vec![
            Span::styled(format!("[{status_text}] "), Style::default().fg(status_color)),
            Span::raw(format!("{} — {}", result.target, format_bytes(result.bytes))),
        ]));
    }

    let summary = Paragraph::new(lines)
        .block(Block::default().title(" Summary ").borders(Borders::ALL))
        .wrap(Wrap { trim: true });
    frame.render_widget(summary, area);
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crossterm::event::KeyCode;

    use super::*;
    use crate::cleaners::CleanCategory;
    use crate::cli::DeleteMode;

    #[test]
    fn tui_state_transitions_navigation_selection_and_modes() {
        let items = vec![
            TuiItem {
                label: "Rust Cargo Cache".into(),
                category: CleanCategory::Rust,
                size: 1000,
                selected: true,
                source: ItemSource::CleanerIndex(0),
            },
            TuiItem {
                label: "demo/target".into(),
                category: CleanCategory::Project,
                size: 2000,
                selected: false,
                source: ItemSource::ProjectArtifact(PathBuf::from("/tmp/demo/target")),
            },
        ];
        let mut app = TuiApp::new(items, DeleteMode::Permanent);
        assert_eq!(app.selected_bytes(), 1000);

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
        let items = vec![TuiItem {
            label: "Go Cache".into(),
            category: CleanCategory::Go,
            size: 512,
            selected: true,
            source: ItemSource::CleanerIndex(0),
        }];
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
}
