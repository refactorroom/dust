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
    draw_bottom_bar(frame, chunks[2], app);

    if app.screen == TuiScreen::ConfirmModal {
        draw_confirm_modal(frame, app);
    }
}

fn draw_top_bar(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let (mode_label, mode_color) = mode_badge(app.mode);
    let inner_width = usize::from(area.width.saturating_sub(2));

    let prefix_spans = vec![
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
        Span::raw(" items)"),
    ];

    let mode_spans = vec![
        Span::raw(" | Mode: "),
        Span::styled(
            format!(" {mode_label} "),
            Style::default()
                .fg(Color::Black)
                .bg(mode_color)
                .add_modifier(Modifier::BOLD),
        ),
    ];

    let sort_spans = vec![
        Span::raw(" | Sort: "),
        Span::styled(
            app.sort_mode.label(),
            Style::default().add_modifier(Modifier::BOLD),
        ),
    ];

    let free_spans = app.disk_free_bytes.map(|free| {
        vec![
            Span::raw(" | Free: "),
            Span::styled(
                format_bytes(free),
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
        ]
    });

    let spans_width = |s: &[Span<'_>]| -> usize { s.iter().map(Span::width).sum() };

    let mut used_width = spans_width(&prefix_spans) + spans_width(&mode_spans);
    let sort_width = spans_width(&sort_spans);
    let include_sort = inner_width >= 88 && used_width + sort_width <= inner_width;
    if include_sort {
        used_width += sort_width;
    }

    let include_free = free_spans
        .as_ref()
        .is_some_and(|free| inner_width >= 105 && used_width + spans_width(free) <= inner_width);

    let mut spans = prefix_spans;
    if include_free {
        if let Some(free) = free_spans {
            spans.extend(free);
        }
    }
    if include_sort {
        spans.extend(sort_spans);
    }
    spans.extend(mode_spans);

    let bar = Paragraph::new(Line::from(spans)).block(Block::default().borders(Borders::ALL));
    frame.render_widget(bar, area);
}

fn draw_checklist(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let title = if app.filter_active {
        format!(" Targets [Filter: {}_] ", app.filter_query)
    } else if !app.filter_query.is_empty() {
        format!(" Targets [Filter: {}] ", app.filter_query)
    } else {
        " Targets ".to_string()
    };

    if app.items.is_empty() {
        let empty = Paragraph::new("No cleanable caches or project artifacts detected.")
            .block(Block::default().title(title).borders(Borders::ALL))
            .wrap(Wrap { trim: true });
        frame.render_widget(empty, area);
        return;
    }

    let visible = app.visible_indices();
    if visible.is_empty() {
        let empty = Paragraph::new("No targets match the current filter.")
            .block(Block::default().title(title).borders(Borders::ALL))
            .wrap(Wrap { trim: true });
        frame.render_widget(empty, area);
        return;
    }

    let mut list_items = Vec::new();
    let mut active_visual_idx = None;
    let mut last_is_project: Option<bool> = None;

    for (visual_pos, &item_idx) in visible.iter().enumerate() {
        let item = &app.items[item_idx];
        let is_project = item.target.category() == CleanCategory::Project;
        if last_is_project != Some(is_project) && app.sort_mode == super::SortMode::Category {
            last_is_project = Some(is_project);
            let (header, color) = if is_project {
                ("── Project Artifacts ──", Color::Magenta)
            } else {
                ("── Global Caches ──", Color::Cyan)
            };
            list_items.push(ListItem::new(Line::from(Span::styled(
                header,
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ))));
        }

        if visual_pos == app.cursor {
            active_visual_idx = Some(list_items.len());
        }

        let checkbox = if !item.target.selectable() {
            "[-]"
        } else if item.selected {
            "[x]"
        } else {
            "[ ]"
        };
        let category_tag = format!("[{}]", item.target.category());
        let label_width = (area.width as usize).saturating_sub(30).clamp(8, 60);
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
            Span::styled(
                format!("{category_tag:<10} "),
                Style::default().fg(if is_project {
                    Color::Magenta
                } else {
                    Color::Cyan
                }),
            ),
            Span::raw(format!("{display_label:<width$} ", width = label_width)),
            Span::styled(
                format!("{:>10}", format_bytes(item.target.size())),
                Style::default().fg(Color::Yellow),
            ),
        ]);
        list_items.push(ListItem::new(vec![
            line,
            Line::from(format!(
                "     {:?} • {} • {}",
                item.target.recovery(),
                item.target.evidence(),
                item.target.recovery().impact()
            )),
        ]));
    }

    let list = List::new(list_items)
        .block(Block::default().title(title).borders(Borders::ALL))
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );

    let mut state = ListState::default();
    state.select(active_visual_idx);
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_bottom_bar(frame: &mut Frame, area: Rect, app: &TuiApp) {
    let text = match app.screen {
        TuiScreen::Checklist if app.filter_active => {
            "Filter: type to search | Backspace delete | Enter apply | Esc clear"
        }
        TuiScreen::Checklist => {
            "↑/↓ nav | Space toggle | a all | / filter | s sort | o reveal | t trash | d dry-run | Enter run | q quit"
        }
        TuiScreen::ConfirmModal => "↑/↓ review | Enter/y confirm | Esc/n cancel",
        TuiScreen::Cleaning => "Cleaning in progress...",
        TuiScreen::Summary => "↑/↓ scroll | Enter or q to exit",
    };

    let bar = Paragraph::new(text)
        .style(Style::default().fg(Color::Gray))
        .block(Block::default().borders(Borders::ALL));
    frame.render_widget(bar, area);
}

fn draw_confirm_modal(frame: &mut Frame, app: &TuiApp) {
    let popup_area = centered_rect(90, 85, frame.area());
    frame.render_widget(Clear, popup_area);

    let (mode_label, mode_color) = mode_badge(app.mode);
    let mut lines = vec![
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

    if let Some((_, preview)) = &app.pending {
        for item in preview.items() {
            lines.push(Line::from(format!(
                "{:?} • {}",
                item.path().unwrap(),
                item.recovery().impact()
            )))
        }
    }
    let modal = Paragraph::new(lines)
        .scroll((app.summary_scroll, 0))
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
        .filter(|r| !matches!(r.status, CleanStatus::Skipped(_)))
        .map(|r| r.bytes)
        .sum();

    let mut lines = vec![
        Line::from(Span::styled(
            format!(
                "Logical bytes: {} in {:.1}s{}",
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
            other => (format!("{other:?}"), Color::Yellow),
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
        let modal = centered_rect(90, 85, short_area);
        assert!(modal.height >= 10);
        assert!(modal.width >= 46);
    }

    #[test]
    fn tui_top_bar_renders_disk_free_preview_and_sort_mode() {
        let mut app = TuiApp::new(Vec::new(), DeleteMode::Permanent);
        app.disk_free_bytes = Some(1024 * 1024 * 1024); // 1 GiB

        let backend = ratatui::backend::TestBackend::new(120, 15);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw_ui(frame, &app)).unwrap();

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            rendered.contains("Free: 1 GiB"),
            "expected disk-free preview in top bar, got: {rendered}"
        );
        assert!(
            rendered.contains("Sort: Size"),
            "expected sort mode in top bar, got: {rendered}"
        );
    }

    #[test]
    fn tui_top_bar_keeps_mode_badge_visible_at_80_columns() {
        for (mode, expected_label) in [
            (DeleteMode::Trash, "Move to Trash"),
            (DeleteMode::DryRun, "Dry Run"),
            (DeleteMode::Permanent, "Delete"),
        ] {
            let mut app = TuiApp::new(Vec::new(), mode);
            app.disk_free_bytes = Some(500 * 1024 * 1024 * 1024); // 500 GiB

            let backend = ratatui::backend::TestBackend::new(80, 15);
            let mut terminal = ratatui::Terminal::new(backend).unwrap();
            terminal.draw(|frame| draw_ui(frame, &app)).unwrap();

            let rendered: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect();
            assert!(
                rendered.contains("Mode:"),
                "expected Mode: in 80-col top bar for {mode:?}, got: {rendered}"
            );
            assert!(
                rendered.contains(expected_label),
                "expected full mode label `{expected_label}` in 80-col top bar, got: {rendered}"
            );
        }
    }
}
