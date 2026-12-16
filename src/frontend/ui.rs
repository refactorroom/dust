use std::io::{BufRead, Write};
use std::time::Duration;

use colored::Colorize;
use comfy_table::modifiers::UTF8_ROUND_CORNERS;
use comfy_table::presets::UTF8_FULL;
use comfy_table::{Cell, CellAlignment, Table};
use indicatif::{ProgressBar, ProgressStyle};
use serde::Serialize;

use dust::DeleteMode;
use dust::{CleanResult, CleanStatus};

/// Formats a byte count using binary IEC units (KiB, MiB, GiB).
pub fn format_bytes(bytes: u64) -> String {
    humansize::format_size(bytes, humansize::BINARY)
}

/// Creates and starts an indicatif spinner with cyan styling and an 80ms tick interval.
pub fn create_spinner(message: &str) -> ProgressBar {
    let spinner = ProgressBar::new_spinner();
    spinner.set_style(
        ProgressStyle::with_template("{spinner:.cyan} {msg}")
            .unwrap_or_else(|_| ProgressStyle::default_spinner()),
    );
    spinner.set_message(message.to_string());
    spinner.enable_steady_tick(Duration::from_millis(80));
    spinner
}

/// Prints a dimmed skip notice for an unavailable or missing cleaner target.
pub fn print_skip(target: &str, reason: &str) {
    println!("{}", format!("[SKIP] {target}: {reason}").dimmed());
}

/// Renders a UTF-8 rounded summary table with `Target`, `Category`, `Size`, and `Status` columns.
pub fn render_summary_table(results: &[CleanResult]) -> String {
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .apply_modifier(UTF8_ROUND_CORNERS);
    table.set_header(["Target", "Category", "Size", "Status"]);

    for result in results {
        let status = match &result.status {
            CleanStatus::Freed => "Freed".green().to_string(),
            CleanStatus::DryRun => "Dry-Run".cyan().to_string(),
            CleanStatus::Skipped(reason) => format!("Skipped ({reason})").dimmed().to_string(),
            CleanStatus::Error(err) => format!("Error ({err})").red().to_string(),
        };

        table.add_row(vec![
            Cell::new(&result.target),
            Cell::new(result.category.to_string()),
            Cell::new(format_bytes(result.bytes)).set_alignment(CellAlignment::Right),
            Cell::new(status),
        ]);
    }

    table.to_string()
}

/// Formats the bold summary footer showing total reclaimed bytes and elapsed seconds.
pub fn format_footer(total_bytes: u64, elapsed: Duration, dry_run: bool) -> String {
    let size = format_bytes(total_bytes);
    let secs = elapsed.as_secs_f64();
    let suffix = if dry_run { " (dry-run)" } else { "" };
    format!("Total space reclaimed: {size} in {secs:.1}s{suffix}")
        .bold()
        .to_string()
}

/// Machine-readable JSON summary emitted when `--json` is requested.
#[derive(Debug, Serialize)]
pub struct JsonReport {
    /// Execution mode (`"dry-run"`, `"trash"`, or `"permanent"`).
    pub mode: String,
    /// Whether no disk modifications were performed.
    pub dry_run: bool,
    /// Total bytes measured (in dry-run) or reclaimed.
    pub total_reclaimed_bytes: u64,
    /// Wall-clock duration in seconds.
    pub elapsed_secs: f64,
    /// Per-target results, including skipped or failed targets.
    pub results: Vec<CleanResult>,
}

/// Serializes cleanup results as a pretty-printed JSON report without ANSI styling.
pub fn render_json_report(
    results: &[CleanResult],
    total_bytes: u64,
    elapsed: Duration,
    mode: DeleteMode,
) -> anyhow::Result<String> {
    let mode_label = match mode {
        DeleteMode::DryRun => "dry-run",
        DeleteMode::Trash => "trash",
        DeleteMode::Permanent => "permanent",
    };
    let report = JsonReport {
        mode: mode_label.to_string(),
        dry_run: mode == DeleteMode::DryRun,
        total_reclaimed_bytes: total_bytes,
        elapsed_secs: elapsed.as_secs_f64(),
        results: results.to_vec(),
    };
    Ok(serde_json::to_string_pretty(&report)?)
}

/// Prompts the user on stdin to confirm cleaning; returns `true` only for `y` or `yes`.
pub fn confirm_execution(
    total_bytes: u64,
    item_count: usize,
    mode: DeleteMode,
) -> anyhow::Result<bool> {
    let stdin = std::io::stdin();
    confirm_execution_with_reader(total_bytes, item_count, mode, stdin.lock())
}

fn confirm_execution_with_reader<R: BufRead>(
    total_bytes: u64,
    item_count: usize,
    mode: DeleteMode,
    mut reader: R,
) -> anyhow::Result<bool> {
    let mode_label = match mode {
        DeleteMode::Trash => "Move to Trash",
        DeleteMode::Permanent => "Permanent Delete",
        DeleteMode::DryRun => "Dry Run",
    };
    let size = format_bytes(total_bytes);
    let noun = if item_count == 1 { "target" } else { "targets" };
    print!("Clean {item_count} {noun} ({size}) via {mode_label}? [y/N]: ");
    std::io::stdout().flush()?;

    let mut input = String::new();
    reader.read_line(&mut input)?;
    let normalized = input.trim().to_ascii_lowercase();
    Ok(matches!(normalized.as_str(), "y" | "yes"))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::time::Duration;

    use super::*;
    use dust::DeleteMode;
    use dust::{CleanCategory, CleanResult, CleanStatus};

    #[test]
    fn summary_table_contains_required_columns_and_statuses() {
        let results = vec![
            CleanResult {
                target: "Rust Cargo Cache".into(),
                category: CleanCategory::Rust,
                bytes: 1024 * 1024,
                status: CleanStatus::Freed,
            },
            CleanResult {
                target: "Go Cache".into(),
                category: CleanCategory::Go,
                bytes: 0,
                status: CleanStatus::Skipped("not installed".into()),
            },
            CleanResult {
                target: "npm Cache".into(),
                category: CleanCategory::Node,
                bytes: 2048,
                status: CleanStatus::DryRun,
            },
            CleanResult {
                target: "Broken Cache".into(),
                category: CleanCategory::System,
                bytes: 0,
                status: CleanStatus::Error("permission denied".into()),
            },
        ];
        let table = render_summary_table(&results);
        assert!(table.contains("Target"));
        assert!(table.contains("Category"));
        assert!(table.contains("Size"));
        assert!(table.contains("Status"));
        assert!(table.contains("Freed"));
        assert!(table.contains("Skipped"));
        assert!(table.contains("Dry-Run"));
        assert!(table.contains("Error"));
    }

    #[test]
    fn footer_formats_reclaimed_total_and_elapsed() {
        let footer = format_footer(1_500_000_000, Duration::from_secs_f64(1.25), false);
        assert!(footer.contains("Total space reclaimed:"));
        assert!(footer.contains("in 1.2s") || footer.contains("in 1.3s"));
        assert!(!footer.contains("(dry-run)"));

        let dry_footer = format_footer(1_500_000_000, Duration::from_secs_f64(1.25), true);
        assert!(dry_footer.contains("Total space reclaimed:"));
        assert!(dry_footer.contains("(dry-run)"));
    }

    #[test]
    fn format_bytes_uses_binary_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1024), "1 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1 MiB");
    }

    #[test]
    fn confirm_execution_accepts_only_y_or_yes_case_insensitive() {
        assert!(
            confirm_execution_with_reader(1024, 2, DeleteMode::Trash, Cursor::new("y\n")).unwrap()
        );
        assert!(confirm_execution_with_reader(
            1024,
            2,
            DeleteMode::Permanent,
            Cursor::new("YES\n")
        )
        .unwrap());
        assert!(
            confirm_execution_with_reader(1024, 2, DeleteMode::Trash, Cursor::new("  Yes \n"))
                .unwrap()
        );
        assert!(
            !confirm_execution_with_reader(1024, 2, DeleteMode::Trash, Cursor::new("n\n")).unwrap()
        );
        assert!(
            !confirm_execution_with_reader(1024, 2, DeleteMode::Trash, Cursor::new("\n")).unwrap()
        );
        assert!(
            !confirm_execution_with_reader(1024, 2, DeleteMode::Trash, Cursor::new("")).unwrap()
        );
    }

    #[test]
    fn json_report_serializes_fields_and_statuses_cleanly() {
        let results = vec![
            CleanResult {
                target: "Rust Cargo Cache".into(),
                category: CleanCategory::Rust,
                bytes: 4096,
                status: CleanStatus::DryRun,
            },
            CleanResult {
                target: "Go Cache".into(),
                category: CleanCategory::Go,
                bytes: 0,
                status: CleanStatus::Skipped("tool or cache unavailable".into()),
            },
        ];

        let json = render_json_report(
            &results,
            4096,
            Duration::from_millis(1250),
            DeleteMode::DryRun,
        )
        .unwrap();
        assert!(!json.contains("\x1b["));

        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["mode"], "dry-run");
        assert_eq!(parsed["dry_run"], true);
        assert_eq!(parsed["total_reclaimed_bytes"], 4096);
        assert!((parsed["elapsed_secs"].as_f64().unwrap() - 1.25).abs() < 1e-6);
        assert_eq!(parsed["results"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["results"][0]["status"], "DryRun");
        assert_eq!(
            parsed["results"][1]["status"]["Skipped"],
            "tool or cache unavailable"
        );

        let trash_json =
            render_json_report(&[], 0, Duration::from_secs(0), DeleteMode::Trash).unwrap();
        let trash_parsed: serde_json::Value = serde_json::from_str(&trash_json).unwrap();
        assert_eq!(trash_parsed["mode"], "trash");
        assert_eq!(trash_parsed["dry_run"], false);

        let perm_json =
            render_json_report(&[], 0, Duration::from_secs(0), DeleteMode::Permanent).unwrap();
        let perm_parsed: serde_json::Value = serde_json::from_str(&perm_json).unwrap();
        assert_eq!(perm_parsed["mode"], "permanent");
        assert_eq!(perm_parsed["dry_run"], false);
    }
}
