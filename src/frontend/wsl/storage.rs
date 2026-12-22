use super::{disk::Observation, wire::display_text};
use anyhow::{ensure, Result};
use serde::Serialize;
use std::io::Write;

#[derive(Serialize)]
pub(super) struct Report {
    schema_version: u8,
    operation: &'static str,
    complete: bool,
    distributions: Vec<Row>,
}

#[derive(Serialize)]
struct Row {
    name: String,
    state: String,
    host: Host,
    guest: Option<()>,
    eligibility: &'static str,
    blockers: Vec<String>,
    warnings: Vec<String>,
}

#[derive(Serialize)]
struct Host {
    sampled_at: Option<String>,
    volume: Option<String>,
    allocated_bytes: Option<u64>,
    volume_free_bytes: Option<u64>,
    #[serde(skip)]
    volume_id: Option<String>,
}

pub(super) fn report(rows: &[Observation], preview: bool) -> Report {
    let mut complete = true;
    let distributions = rows
        .iter()
        .map(|row| {
            let sample = row.sample.as_ref();
            let host = Host {
                sampled_at: sample.map(|s| s.sampled_at.clone()),
                volume: (!row.volume.is_empty()).then(|| row.volume.clone()),
                allocated_bytes: sample.and_then(|s| s.allocated_bytes),
                volume_free_bytes: sample.and_then(|s| s.volume_free_bytes),
                volume_id: sample.map(|s| s.volume_id.clone()),
            };
            let known_blocker = |s: &String| {
                matches!(
                    s.as_str(),
                    "disk_attached" | "shared_disk" | "unsupported_disk_type"
                )
            };
            let eligibility = if row.state == "running" || row.blockers.iter().any(known_blocker) {
                "blocked"
            } else if row.state == "stopped" && row.binding.is_some() && row.blockers.is_empty() {
                "eligible"
            } else {
                "unknown"
            };
            complete &= host.allocated_bytes.is_some()
                && host.volume_free_bytes.is_some()
                && host.volume.is_some()
                && row.state != "unknown"
                && eligibility != "unknown"
                && row.blockers.iter().all(known_blocker);
            let mut warnings = row.warnings.clone();
            warnings.push("guest_not_requested".into());
            Row {
                name: row.name.clone(),
                state: row.state.clone(),
                host,
                guest: None,
                eligibility,
                blockers: row.blockers.clone(),
                warnings,
            }
        })
        .collect();
    Report {
        schema_version: 1,
        operation: if preview {
            "reclaim_preview"
        } else {
            "storage"
        },
        complete,
        distributions,
    }
}

fn render(report: &Report, mut out: impl Write) -> Result<()> {
    let mut volumes = std::collections::HashSet::new();
    let bytes = |n: Option<u64>| {
        n.map(crate::ui::format_bytes)
            .unwrap_or_else(|| "unknown".into())
    };
    if report.distributions.is_empty() {
        writeln!(out, "No eligible WSL 2 distributions found.")?;
    }
    for row in &report.distributions {
        let host = &row.host;
        writeln!(
            out,
            "{} ({})  Volume {}  VHDX allocated {}  Sampled {}",
            display_text(&row.name),
            display_text(&row.state),
            display_text(host.volume.as_deref().unwrap_or("unknown")),
            bytes(host.allocated_bytes),
            display_text(host.sampled_at.as_deref().unwrap_or("unknown"))
        )?;
        if host.volume_free_bytes.is_none() || volumes.insert(&host.volume_id) {
            writeln!(out, "Volume free space {}", bytes(host.volume_free_bytes))?;
        }
        writeln!(out, "Offline readiness {}", row.eligibility)?;
        for blocker in &row.blockers {
            writeln!(out, "Blocker {}", display_text(blocker))?;
        }
        for warning in &row.warnings {
            writeln!(out, "Warning {}", display_text(warning))?;
        }
    }
    if report.operation == "reclaim_preview" {
        writeln!(
            out,
            "Preview only. Live reclaim is unavailable. Verify a backup and save work first."
        )?;
        writeln!(
            out,
            "Manual TRIM can make deleted data unrecoverable. Stopping WSL interrupts workloads."
        )?;
        writeln!(
            out,
            "Offline compaction requires separate approval and may recover no space."
        )?;
    }
    Ok(())
}

pub(super) fn emit(report: &Report, json: bool, mut out: impl Write) -> Result<()> {
    if json {
        serde_json::to_writer(&mut out, report)?;
        writeln!(out)?;
    } else {
        render(report, &mut out)?;
    }
    out.flush()?;
    ensure!(report.complete, "Incomplete WSL storage observation");
    if report.operation == "reclaim_preview" {
        ensure!(
            matches!(report.distributions.as_slice(), [row] if row.eligibility == "eligible"),
            "Distribution is not ready for offline reclaim"
        );
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn run(name: Option<&str>, preview: bool, json: bool) -> Result<()> {
    use anyhow::Context;
    match super::disk::inspect(name) {
        Ok(rows) => emit(&report(&rows, preview), json, std::io::stdout().lock()),
        Err(error) => {
            if json {
                let mut failed = report(&[], preview);
                failed.complete = false;
                return emit(&failed, true, std::io::stdout().lock())
                    .context(display_text(&format!("{error:#}")));
            }
            anyhow::bail!("{}", display_text(&format!("{error:#}")))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Sample {
    pub volume_id: String,
    pub file_id: u128,
    pub sampled_at: String,
    pub allocated_bytes: Option<u64>,
    pub volume_free_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Delta {
    pub disk_reduction_bytes: Option<i64>,
    pub volume_free_change_bytes: Option<i64>,
    pub warnings: Vec<String>,
}

pub(super) fn difference(before: &Sample, after: &Sample) -> Delta {
    if before.volume_id != after.volume_id || before.file_id != after.file_id {
        return Delta {
            disk_reduction_bytes: None,
            volume_free_change_bytes: None,
            warnings: vec!["disk_identity_mismatch".into()],
        };
    }

    let mut warnings = Vec::new();
    let mut subtract = |left: Option<u64>, right: Option<u64>, metric: &str| {
        let (Some(left), Some(right)) = (left, right) else {
            warnings.push(format!("{metric}_unavailable"));
            return None;
        };
        i64::try_from(i128::from(left) - i128::from(right))
            .inspect_err(|_| warnings.push(format!("{metric}_overflow")))
            .ok()
    };

    Delta {
        disk_reduction_bytes: subtract(
            before.allocated_bytes,
            after.allocated_bytes,
            "disk_reduction",
        ),
        volume_free_change_bytes: subtract(
            after.volume_free_bytes,
            before.volume_free_bytes,
            "volume_free_change",
        ),
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Sample {
        Sample {
            volume_id: "volume-D".into(),
            file_id: 42,
            sampled_at: "2026-12-21T08:00:00Z".into(),
            allocated_bytes: Some(80 << 30),
            volume_free_bytes: Some(20 << 30),
        }
    }

    #[test]
    fn reclaim_deltas() {
        let before = sample();
        let after = Sample {
            sampled_at: "2026-12-21T08:10:00Z".into(),
            allocated_bytes: Some(68 << 30),
            volume_free_bytes: Some(29 << 30),
            ..before.clone()
        };
        let replaced = Sample {
            file_id: 43,
            ..after.clone()
        };

        let d = difference(&before, &after);
        assert_eq!(d.disk_reduction_bytes, Some(12_i64 << 30));
        assert_eq!(d.volume_free_change_bytes, Some(9_i64 << 30));
        assert!(d.warnings.is_empty());
        assert_eq!(
            difference(&after, &before).volume_free_change_bytes,
            Some(-(9_i64 << 30))
        );
        assert_eq!(
            difference(&after, &before).disk_reduction_bytes,
            Some(-(12_i64 << 30))
        );
        assert_eq!(difference(&before, &replaced).disk_reduction_bytes, None);

        let moved = Sample {
            volume_id: "volume-E".into(),
            ..after
        };
        for other in [replaced, moved] {
            let d = difference(&before, &other);
            assert_eq!(d.disk_reduction_bytes, None);
            assert_eq!(d.volume_free_change_bytes, None);
            assert_eq!(d.warnings, ["disk_identity_mismatch"]);
        }
    }

    #[test]
    fn reclaim_deltas_preserve_independent_observations() {
        let before = sample();
        let d = difference(&before, &before);
        assert_eq!(d.disk_reduction_bytes, Some(0));
        assert_eq!(d.volume_free_change_bytes, Some(0));
        assert!(d.warnings.is_empty());

        let partial = Sample {
            allocated_bytes: None,
            ..sample()
        };
        let d = difference(&before, &partial);
        assert_eq!(d.disk_reduction_bytes, None);
        assert_eq!(d.volume_free_change_bytes, Some(0));
        assert_eq!(d.warnings, ["disk_reduction_unavailable"]);

        let overflow = Sample {
            volume_free_bytes: Some(u64::MAX),
            ..sample()
        };
        let d = difference(&before, &overflow);
        assert_eq!(d.disk_reduction_bytes, Some(0));
        assert_eq!(d.volume_free_change_bytes, None);
        assert_eq!(d.warnings, ["volume_free_change_overflow"]);
    }
    #[test]
    fn reclaim_report() {
        let running = Observation {
            name: "Ubuntu".into(),
            state: "running".into(),
            volume: "D:".into(),
            sample: Some(sample()),
            binding: None,
            blockers: vec!["disk_attached".into()],
            warnings: vec![],
        };
        let mut out = vec![];
        let preview = report(std::slice::from_ref(&running), true);
        assert!(emit(&preview, true, &mut out).is_err());
        let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "schema_version": 1, "operation":"reclaim_preview", "complete":true,
                "distributions":[{"name":"Ubuntu","state":"running",
                    "host":{"sampled_at":"2026-12-21T08:00:00Z","volume":"D:",
                        "allocated_bytes":85899345920u64,"volume_free_bytes":21474836480u64},
                    "guest":null,"eligibility":"blocked","blockers":["disk_attached"],
                    "warnings":["guest_not_requested"]}]
            })
        );
        assert!(emit(&report(&[], false), true, vec![]).is_ok());
        let mut other = running.clone();
        other.name = "Other\x1b".into();
        out.clear();
        emit(
            &report(&[running.clone(), other.clone()], false),
            false,
            &mut out,
        )
        .unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(!text.contains('\x1b'));
        assert_eq!(text.matches("20 GiB").count(), 1);
        other.state = "unknown".into();
        other.sample = None;
        other.volume.clear();
        other.blockers.clear();
        assert!(emit(&report(std::slice::from_ref(&other), true), true, vec![]).is_err());
        out.clear();
        assert!(emit(&report(&[running, other], false), true, &mut out).is_err());
        let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(json["complete"], false);
        assert_eq!(json["distributions"][0]["host"]["volume"], "D:");
        assert!(json["distributions"][1]["host"]["allocated_bytes"].is_null());
        assert_eq!(json["distributions"][1]["eligibility"], "unknown");
    }
}
