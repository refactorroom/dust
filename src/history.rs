use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Error, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{CleanResult, CleanStatus, DeleteMode};

const THIRTY_DAYS_SECS: u64 = 30 * 24 * 60 * 60;

pub fn format_unix_utc(timestamp_unix: u64) -> String {
    let days_since_epoch = (timestamp_unix / 86_400) as i64;
    let secs_of_day = timestamp_unix % 86_400;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;

    // Howard Hinnant's civil_from_days algorithm.
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// A single recorded cleanup run stored in the append-only JSONL history log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Unix timestamp in seconds when the cleanup completed.
    pub timestamp_unix: u64,
    /// Deletion mode or worktree action.
    pub mode: String,
    /// Total bytes reclaimed across all freed targets in this run.
    pub reclaimed_bytes: u64,
    /// Number of targets cleaned with `CleanStatus::Freed`.
    pub items_cleaned: usize,
    /// Environment name for a Windows/WSL review or checkout path for a worktree action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Confirmed progress only, independent of host space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_bytes: Option<u64>,
    /// Includes scan failures and actions that never reached dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_complete: Option<bool>,
}

/// Aggregated lifetime and rolling 30-day savings across recorded cleanup runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HistorySummary {
    /// Total bytes reclaimed across all recorded runs.
    pub total_bytes: u64,
    /// Bytes reclaimed in runs within the last 30 days of `now_unix`.
    pub last_30_days_bytes: u64,
    /// Total number of recorded cleanup runs.
    pub run_count: usize,
}

/// Returns the default OS-native path for Dust's append-only cleanup history log,
/// honoring `DUST_HISTORY_FILE` when set and non-empty.
pub fn default_history_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DUST_HISTORY_FILE") {
        if !path.is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    dirs::data_local_dir().map(|d| d.join("dust").join("history.jsonl"))
}

/// Builds a `HistoryEntry` from cleanup results, returning `None` for dry runs
/// or runs where no items were actually freed.
pub fn build_history_entry(
    mode: DeleteMode,
    results: &[CleanResult],
    timestamp_unix: u64,
) -> Option<HistoryEntry> {
    let mode_label = match mode {
        DeleteMode::DryRun => return None,
        DeleteMode::Trash => "trash",
        DeleteMode::Permanent => "permanent",
    };

    let mut reclaimed_bytes = 0u64;
    let mut items_cleaned = 0usize;
    for result in results {
        if matches!(
            result.status,
            CleanStatus::Freed | CleanStatus::Deleted | CleanStatus::Moved(_)
        ) {
            reclaimed_bytes = reclaimed_bytes.saturating_add(result.bytes);
            items_cleaned += 1;
        }
    }

    if items_cleaned == 0 {
        return None;
    }

    Some(HistoryEntry {
        timestamp_unix,
        mode: mode_label.to_string(),
        reclaimed_bytes,
        items_cleaned,
        environment: None,
        status: None,
        logical_bytes: None,
        run_complete: None,
    })
}

/// Appends a single `HistoryEntry` as a JSON line to `path`, creating parent directories as needed.
pub fn append_history(path: &Path, entry: &HistoryEntry) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut line =
        serde_json::to_string(entry).map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
    line.push('\n');
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(line.as_bytes())
}

/// Reads all valid `HistoryEntry` records from `path`, skipping missing files and corrupt lines.
pub fn read_history(path: &Path) -> Vec<HistoryEntry> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let reader = BufReader::new(file);
    let mut entries = Vec::new();
    for line in reader.lines() {
        let Ok(line) = line else {
            continue;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(entry) = serde_json::from_str::<HistoryEntry>(trimmed) {
            entries.push(entry);
        }
    }
    entries
}

/// Summarizes lifetime and 30-day rolling reclaimed bytes from `entries`.
pub fn summarize_history(entries: &[HistoryEntry], now_unix: u64) -> HistorySummary {
    let cutoff = now_unix.saturating_sub(THIRTY_DAYS_SECS);
    let mut total_bytes = 0u64;
    let mut last_30_days_bytes = 0u64;

    for entry in entries {
        total_bytes = total_bytes.saturating_add(entry.reclaimed_bytes);
        if entry.timestamp_unix >= cutoff {
            last_30_days_bytes = last_30_days_bytes.saturating_add(entry.reclaimed_bytes);
        }
    }

    HistorySummary {
        total_bytes,
        last_30_days_bytes,
        run_count: entries.len(),
    }
}

/// Records a completed non-dry-run cleanup to the default history log, ignoring write failures.
pub fn record_cleanup_history(mode: DeleteMode, results: &[CleanResult]) {
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let Some(entry) = build_history_entry(mode, results, now_unix) else {
        return;
    };
    if let Some(path) = default_history_path() {
        let _ = append_history(&path, &entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CleanCategory, CleanStatus};

    #[test]
    fn append_and_read_history_skips_corrupt_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let log_path = tmp.path().join("nested").join("history.jsonl");

        let e1 = HistoryEntry {
            timestamp_unix: 1_700_000_000,
            mode: "trash".to_string(),
            reclaimed_bytes: 1024,
            items_cleaned: 2,
            environment: None,
            status: None,
            logical_bytes: None,
            run_complete: None,
        };
        let e2 = HistoryEntry {
            timestamp_unix: 1_700_100_000,
            mode: "permanent".to_string(),
            reclaimed_bytes: 4096,
            items_cleaned: 1,
            environment: None,
            status: None,
            logical_bytes: None,
            run_complete: None,
        };

        append_history(&log_path, &e1).unwrap();
        // Inject corrupt JSON and blank lines between valid entries.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&log_path)
            .and_then(|mut f| {
                writeln!(f, "not valid json {{{{")?;
                writeln!(f)?;
                writeln!(f, "{{\"incomplete\": true}}")
            })
            .unwrap();
        append_history(&log_path, &e2).unwrap();

        let entries = read_history(&log_path);
        assert_eq!(entries, vec![e1, e2]);
    }

    #[test]
    fn read_history_returns_empty_for_missing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("does-not-exist.jsonl");
        assert!(read_history(&missing).is_empty());
    }

    #[test]
    fn summarize_history_computes_total_and_30_day_window() {
        let now = 2_000_000_000;
        let thirty_days = 30 * 24 * 60 * 60;
        let entries = vec![
            // Older than 30 days: counted in total, excluded from last 30 days.
            HistoryEntry {
                timestamp_unix: now - thirty_days - 1,
                mode: "permanent".to_string(),
                reclaimed_bytes: 10_000,
                items_cleaned: 3,
                environment: None,
                status: None,
                logical_bytes: None,
                run_complete: None,
            },
            // Exactly 30 days ago: included in last 30 days.
            HistoryEntry {
                timestamp_unix: now - thirty_days,
                mode: "trash".to_string(),
                reclaimed_bytes: 2_000,
                items_cleaned: 1,
                environment: None,
                status: None,
                logical_bytes: None,
                run_complete: None,
            },
            // Recent run: included in both.
            HistoryEntry {
                timestamp_unix: now - 3600,
                mode: "trash".to_string(),
                reclaimed_bytes: 3_000,
                items_cleaned: 2,
                environment: None,
                status: None,
                logical_bytes: None,
                run_complete: None,
            },
        ];

        let summary = summarize_history(&entries, now);
        assert_eq!(summary.total_bytes, 15_000);
        assert_eq!(summary.last_30_days_bytes, 5_000);
        assert_eq!(summary.run_count, 3);
    }

    #[test]
    fn build_history_entry_excludes_dry_run_and_counts_only_freed_items() {
        let results = vec![
            CleanResult {
                target: "a".into(),
                category: CleanCategory::Project,
                bytes: 1000,
                status: CleanStatus::Freed,
            },
            CleanResult {
                target: "b".into(),
                category: CleanCategory::Rust,
                bytes: 500,
                status: CleanStatus::DryRun,
            },
            CleanResult {
                target: "c".into(),
                category: CleanCategory::Go,
                bytes: 0,
                status: CleanStatus::Skipped("unavailable".into()),
            },
            CleanResult {
                target: "d".into(),
                category: CleanCategory::Node,
                bytes: 2000,
                status: CleanStatus::Error("denied".into()),
            },
        ];

        // DryRun mode must never produce a history entry.
        assert!(build_history_entry(DeleteMode::DryRun, &results, 123).is_none());

        // Trash mode records only CleanStatus::Freed items and bytes.
        let entry = build_history_entry(DeleteMode::Trash, &results, 123).unwrap();
        assert_eq!(entry.timestamp_unix, 123);
        assert_eq!(entry.mode, "trash");
        assert_eq!(entry.reclaimed_bytes, 1000);
        assert_eq!(entry.items_cleaned, 1);

        // No freed items -> no entry.
        let skipped_only = vec![CleanResult {
            target: "c".into(),
            category: CleanCategory::Go,
            bytes: 0,
            status: CleanStatus::Skipped("unavailable".into()),
        }];
        assert!(build_history_entry(DeleteMode::Permanent, &skipped_only, 456).is_none());
    }
}
