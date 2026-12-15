//! Terminal layout and rendering for the interactive checklist.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Gauge, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use super::{TuiApp, TuiScreen};
use crate::ui::format_bytes;
use dust::{CleanCategory, CleanStatus, DeleteMode};

fn mode_badge(mode: DeleteMode) -> (&'static str, Color) {
    match mode {
        DeleteMode::DryRun => ("Dry Run", Color::Cyan),
        DeleteMode::Permanent => ("Delete", Color::Red),
        DeleteMode::Trash => ("Move to Trash", Color::Yellow),
    }
}

pub(super) fn draw_ui(frame: &mut Frame, app: &TuiApp) {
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
        let is_project = item.target.category() == CleanCategory::Project;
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
        let label_width = (area.width as usize).saturating_sub(18).clamp(8, 60);
        let display_label = truncate_label(item.target.label(), label_width);
        let line = Line::from(vec![
            Span::styled(
                format!(" {checkbox} "),
                Style::default().fg(if item.selected {
                    Color::Green
                } else {
                    Color::DarkGray
                }),
            ),
            Span::raw(format!("{display_label:<width$} ", width = label_width)),
            Span::styled(
                format!("{:>10}", format_bytes(item.target.size())),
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
        TuiScreen::Summary => "↑/↓ scroll | Enter or q to exit",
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

    let current =
        Paragraph::new(format!("Current: {}", app.current_label)).wrap(Wrap { trim: true });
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
            Span::styled(
                format!("[{status_text}] "),
                Style::default().fg(status_color),
            ),
            Span::raw(format!(
                "{} — {}",
                result.target,
                format_bytes(result.bytes)
            )),
        ]));
    }

    let summary = Paragraph::new(lines)
        .block(Block::default().title(" Summary ").borders(Borders::ALL))
        .wrap(Wrap { trim: true })
        .scroll((app.summary_scroll, 0));
    frame.render_widget(summary, area);
}

fn truncate_label(label: &str, max_chars: usize) -> String {
    if label.chars().count() <= max_chars {
        return label.to_string();
    }
    if max_chars <= 3 {
        return label.chars().take(max_chars).collect();
    }
    let mut truncated: String = label.chars().take(max_chars - 3).collect();
    truncated.push_str("...");
    truncated
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let target_height = (area.height * percent_y / 100).max(10).min(area.height);
    let target_width = (area.width * percent_x / 100).max(46).min(area.width);

    let y = area.y + area.height.saturating_sub(target_height) / 2;
    let x = area.x + area.width.saturating_sub(target_width) / 2;
    Rect::new(x, y, target_width, target_height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_truncate_label_and_centered_rect_short_terminal() {
        assert_eq!(truncate_label("short", 10), "short");
        assert_eq!(
            truncate_label("very/long/project/target", 12),
            "very/long..."
        );

        let short_area = Rect::new(0, 0, 80, 14);
        let modal = centered_rect(60, 40, short_area);
        assert!(modal.height >= 10);
        assert!(modal.width >= 46);
    }
}
