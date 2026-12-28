use super::execute::Outcome;
use dust::{DeleteMode, HistoryEntry};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub(super) struct Summary<'a> {
    logical_bytes: u64,
    host_change: Option<i64>,
    environments: BTreeMap<&'a str, Vec<&'a Outcome>>,
}

impl Summary<'_> {
    fn host_label(&self) -> String {
        self.host_change
            .map_or_else(|| "Unknown".into(), |b| format!("{b:+} bytes"))
    }

    fn write(&self, mut out: impl io::Write) -> io::Result<()> {
        for (environment, rows) in &self.environments {
            writeln!(out, "{environment}")?;
            for item in rows {
                let action = if item.mode == DeleteMode::Trash {
                    "moved"
                } else {
                    "deleted"
                };
                writeln!(
                    out,
                    "  {} | {} | {} | {} logical bytes {action}",
                    item.provider, item.path, item.status, item.logical_bytes
                )?;
                if !item.reason.is_empty() {
                    if item.status == "completed" && item.mode == DeleteMode::Trash {
                        writeln!(out, "    Restore in {environment}: {}", item.reason)?;
                    } else {
                        writeln!(out, "    {}", item.reason)?;
                    }
                }
                if item.status == "indeterminate" {
                    writeln!(
                        out,
                        "    Outcome unknown. Inspect this environment before retrying."
                    )?;
                }
            }
        }
        writeln!(
            out,
            "Confirmed logical bytes: {}\nWindows free space change: {}",
            self.logical_bytes,
            self.host_label()
        )
    }
}

// Each executor deduplicates identities within its own snapshot. Equal paths
// and inode numbers in separate distributions are independent.
pub(super) fn summarize(items: &[Outcome]) -> Summary<'_> {
    let mut summary = Summary::default();
    for item in items {
        summary.logical_bytes = summary.logical_bytes.saturating_add(item.logical_bytes);
        summary
            .environments
            .entry(&item.environment)
            .or_default()
            .push(item);
    }
    summary
}

pub(super) fn record(items: &[Outcome], path: &Path) -> io::Result<()> {
    let timestamp_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    for item in items.iter().filter(|item| item.attempted) {
        let mode = match item.mode {
            DeleteMode::DryRun => continue,
            DeleteMode::Trash => "trash",
            DeleteMode::Permanent => "permanent",
        };
        let completed = item.status == "completed";
        dust::append_history(
            path,
            &HistoryEntry {
                timestamp_unix,
                mode: mode.into(),
                environment: Some(item.environment.clone()),
                status: Some(item.status.into()),
                logical_bytes: Some(item.logical_bytes),
                run_complete: Some(item.run_complete),
                reclaimed_bytes: if item.environment == "Windows"
                    && completed
                    && item.mode == DeleteMode::Permanent
                {
                    item.logical_bytes
                } else {
                    0
                },
                items_cleaned: usize::from(completed),
            },
        )?;
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn finish(items: &[Outcome]) -> anyhow::Result<()> {
    use anyhow::Context;
    let save = if items.iter().any(|i| i.attempted) {
        dust::default_history_path()
            .context("No Windows history path available")
            .and_then(|path| record(items, &path).context("Failed to write cleanup history"))
    } else {
        Ok(())
    };
    summarize(items).write(io::stdout().lock())?;
    save?;
    anyhow::ensure!(
        items.iter().all(|i| i.status == "completed"),
        "Cleanup incomplete"
    );
    Ok(())
}

// The native history viewer tolerates damaged lines. An audit must report
// them, since a missing record could hide an incomplete action.
fn read_attempts(path: &Path) -> anyhow::Result<Vec<HistoryEntry>> {
    use anyhow::Context;
    use std::io::BufRead;
    let file = match std::fs::File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut attempts = Vec::new();
    for (index, line) in io::BufReader::new(file).lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let entry: HistoryEntry = serde_json::from_str(&line)
            .with_context(|| format!("Invalid history record at line {}", index + 1))?;
        if entry.environment.is_some() && !entry.mode.starts_with("worktree-") {
            attempts.push(entry);
        }
    }
    Ok(attempts)
}

fn history_complete(entries: &[HistoryEntry]) -> bool {
    entries
        .iter()
        .all(|e| e.status.as_deref() == Some("completed") && e.run_complete != Some(false))
}

#[cfg(windows)]
pub(super) fn history(json: bool) -> anyhow::Result<()> {
    use anyhow::Context;
    let path = dust::default_history_path().context("No Windows history path available")?;
    let entries = match read_attempts(&path) {
        Ok(entries) => entries,
        Err(error) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"complete":false,"error":error.to_string(),"host_change":null})
                );
            }
            return Err(error.context("Could not read Windows history"));
        }
    };
    let complete = history_complete(&entries);
    if json {
        println!(
            "{}",
            serde_json::json!({"complete":complete,"entries":entries,"host_change":null})
        );
    } else {
        for e in entries {
            use super::wire::display_text;
            println!(
                "{} | {} | {} | {} | {} confirmed logical bytes",
                e.timestamp_unix,
                display_text(e.environment.as_deref().unwrap_or_default()),
                display_text(&e.mode),
                display_text(e.status.as_deref().unwrap_or("unknown")),
                e.logical_bytes.unwrap_or_default()
            );
        }
        println!("Windows free space change: Unknown");
    }
    anyhow::ensure!(complete, "History includes incomplete runs");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wsl_history_read_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("log");
        assert!(read_attempts(&path).unwrap().is_empty());
        assert!(read_attempts(tmp.path()).is_err());
        let valid = r#"{"timestamp_unix":1,"mode":"trash","reclaimed_bytes":0,"items_cleaned":1,"environment":"WSL Ubuntu","status":"completed","logical_bytes":10}"#;
        std::fs::write(&path, format!("{valid}\n")).unwrap();
        assert_eq!(read_attempts(&path).unwrap().len(), 1);
        std::fs::write(&path, format!("{valid}\n{{\"timestamp_unix\":")).unwrap();
        assert!(read_attempts(&path).is_err());
    }

    #[test]
    fn wsl_logical_moved() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("log");
        let mut item = Outcome {
            environment: "WSL Ubuntu".into(),
            id: 1,
            provider: "cargo".into(),
            path: "/cache".into(),
            mode: DeleteMode::Trash,
            status: "completed",
            logical_bytes: 2_u64 << 30,
            attempted: true,
            run_complete: true,
            reason: "receipt".into(),
        };
        let summary = summarize(std::slice::from_ref(&item));
        assert_eq!(summary.logical_bytes, 2_u64 << 30);
        assert_eq!(summary.host_change, None);
        assert_eq!(summary.host_label(), "Unknown");
        let mut output = Vec::new();
        summary.write(&mut output).unwrap();
        assert!(String::from_utf8(output)
            .unwrap()
            .contains("Restore in WSL Ubuntu: receipt"));
        record(&[], &path).unwrap();
        assert!(!path.exists());
        std::fs::write(
            &path,
            concat!(
                r#"{"timestamp_unix":1,"mode":"trash","reclaimed_bytes":0,"items_cleaned":1}"#,
                "\n"
            ),
        )
        .unwrap();
        record(std::slice::from_ref(&item), &path).unwrap();
        assert!(record(std::slice::from_ref(&item), tmp.path()).is_err());
        item.run_complete = false;
        record(std::slice::from_ref(&item), &path).unwrap();
        assert!(!history_complete(&dust::read_history(&path)[1..]));
        item.status = "indeterminate";
        item.logical_bytes = 0;
        record(std::slice::from_ref(&item), &path).unwrap();
        item.mode = DeleteMode::Permanent;
        item.status = "failed";
        item.logical_bytes = 12;
        record(&[item], &path).unwrap();
        let entries = dust::read_history(&path);
        let legacy = &entries[0];
        assert_eq!(legacy.reclaimed_bytes, 0);
        assert_eq!(legacy.environment, None);
        assert_eq!(entries[1].logical_bytes, Some(2_u64 << 30));
        assert_eq!(entries[3].status.as_deref(), Some("indeterminate"));
        assert_eq!(entries[4].logical_bytes, Some(12));
        assert_eq!(dust::summarize_history(&entries, 2).total_bytes, 0);
    }
}
