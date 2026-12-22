use super::{
    disk::{Binding, Observation},
    wire::{display_text, Reply, Request, PROTOCOL, VERSION},
};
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

fn inspect_guest(
    approved: bool,
    request: impl FnOnce(Request) -> Result<Reply>,
) -> Result<dust::WslUsage> {
    ensure!(approved, "Linux inspection declined");
    match request(Request::Storage {
        protocol: PROTOCOL,
        version: VERSION.into(),
        seq: 1,
    })? {
        Reply::Storage { usage, .. } => Ok(usage),
        Reply::Error { message, .. } => anyhow::bail!("{message}"),
        _ => anyhow::bail!("Unexpected storage reply"),
    }
}

// The distribution may still be starting. A validated reply establishes
// readiness without requiring an immediate running-state inventory sample.
fn storage_exchange(
    registration: &str,
    current: impl Fn() -> Result<String>,
    exchange: impl FnOnce() -> Result<Reply>,
) -> Result<Reply> {
    ensure!(
        !registration.is_empty() && registration == current()?,
        "WSL registration changed"
    );
    let reply = exchange()?;
    ensure!(registration == current()?, "WSL registration changed");
    Ok(reply)
}

fn bound_inspection<T>(
    bound: &Binding,
    current: impl Fn() -> Result<Option<Binding>>,
    inspect: impl FnOnce(&Binding) -> Result<T>,
) -> Result<T> {
    ensure!(
        current()?.as_ref() == Some(bound),
        "WSL disk identity changed"
    );
    let result = inspect(bound)?;
    ensure!(
        current()?.as_ref() == Some(bound),
        "WSL disk identity changed"
    );
    Ok(result)
}

fn show_guest(result: Result<dust::WslUsage>, mut out: impl Write) -> Result<()> {
    let usage = match result {
        Ok(usage) => usage,
        Err(error) => {
            writeln!(
                out,
                "Linux root, Trash and caches unknown. Warning {}",
                display_text(&format!("{error:#}"))
            )?;
            return Err(anyhow::anyhow!("Incomplete Linux inspection"));
        }
    };
    for (label, value) in [
        ("Linux root used", usage.root_used_bytes),
        ("Trash", usage.trash_bytes),
        ("Developer caches", usage.cache_bytes),
    ] {
        writeln!(
            out,
            "{label} {}",
            value
                .map(crate::ui::format_bytes)
                .unwrap_or_else(|| "unknown".into())
        )?;
    }
    for (name, n) in usage.trash {
        writeln!(
            out,
            "Trash item {}  {}",
            display_text(&name),
            crate::ui::format_bytes(n)
        )?;
    }
    for warning in usage.warnings {
        writeln!(out, "Warning {}", display_text(&warning))?;
    }
    writeln!(out,"These figures may overlap. Manage Trash separately. Discarding free blocks can make deleted data unrecoverable.")?;
    ensure!(
        usage.root_used_bytes.is_some()
            && usage.trash_bytes.is_some()
            && usage.cache_bytes.is_some(),
        "Incomplete Linux inspection"
    );
    Ok(())
}

#[cfg(windows)]
fn offer(row: &Observation) -> Result<()> {
    use super::inventory;
    use std::io::{stdin, stdout};
    let mut out = stdout().lock();
    writeln!(
        out,
        "Inspect Linux storage? This may start {}. [y/N]",
        display_text(&row.name)
    )?;
    out.flush()?;
    let mut answer = String::new();
    stdin().read_line(&mut answer)?;
    if !answer.trim().eq_ignore_ascii_case("y") {
        writeln!(out, "Linux storage unknown. Inspection declined.")?;
        return Ok(());
    }
    let inspect = || {
        let binding = row
            .binding
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Unverified host registration"))?;
        inspect_guest(true, |request| {
            bound_inspection(
                binding,
                || Ok(super::disk::inspect(Some(&binding.name))?.remove(0).binding),
                |bound| {
                    let mut session = super::transport::Session::open_storage(bound)?;
                    storage_exchange(
                        &bound.registration_id,
                        || inventory::registration(&bound.name),
                        || session.exchange(request),
                    )
                },
            )
        })
    };
    writeln!(out, "Review caches with dust wsl review --distro <name>")?;
    show_guest(inspect(), out)
}

#[cfg(windows)]
pub(super) fn run(name: Option<&str>, preview: bool, json: bool) -> Result<()> {
    use anyhow::Context;
    match super::disk::inspect(name) {
        Ok(rows) => {
            use std::io::{self, IsTerminal};
            let mut report = report(&rows, preview);
            if let [row] = rows.as_slice() {
                if name.is_some()
                    && !preview
                    && !json
                    && io::stdin().is_terminal()
                    && io::stdout().is_terminal()
                    && io::stderr().is_terminal()
                {
                    report.distributions[0]
                        .warnings
                        .retain(|w| w != "guest_not_requested");
                    render(&report, io::stdout().lock())?;
                    offer(row)?;
                    ensure!(report.complete, "Incomplete WSL storage observation");
                    return Ok(());
                }
            }
            emit(&report, json, io::stdout().lock())
        }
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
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

    #[test]
    fn reclaim_guest_replacement() {
        let bound = Binding {
            name: "Ubuntu".into(),
            registration_id: "id".into(),
            path: "disk".into(),
            sid: "sid".into(),
            volume_id: "volume".into(),
            file_id: 42,
            disk_type: "dynamic".into(),
        };
        let replaced = Binding {
            file_id: 43,
            ..bound.clone()
        };
        assert!(bound_inspection::<()>(
            &bound,
            || Ok(Some(replaced.clone())),
            |_| panic!("must not launch a changed target")
        )
        .is_err());
        let launched = std::cell::Cell::new(false);
        assert!(bound_inspection(
            &bound,
            || Ok(Some(if launched.get() {
                replaced.clone()
            } else {
                bound.clone()
            })),
            |_| {
                launched.set(true);
                Ok(())
            }
        )
        .is_err());
        assert!(launched.get());
    }

    #[test]
    fn reclaim_guest_delayed_start() {
        let running = std::cell::Cell::new(false);
        let reply = storage_exchange(
            "id",
            || Ok("id".into()),
            || {
                assert!(!running.replace(true));
                Ok(Reply::Storage {
                    protocol: PROTOCOL,
                    version: VERSION.into(),
                    seq: 1,
                    uid: 1000,
                    username: "tester".into(),
                    usage: Default::default(),
                })
            },
        )
        .unwrap();
        assert!(running.get() && matches!(reply, Reply::Storage { .. }));
        assert!(storage_exchange(
            "id",
            || Ok("changed".into()),
            || panic!("stale registration")
        )
        .is_err());
    }

    #[test]
    fn reclaim_guest() {
        #[derive(Default)]
        struct Fake {
            launches: usize,
            execute_count: usize,
        }
        let mut declined = Fake::default();
        assert!(inspect_guest(false, |_| {
            declined.launches += 1;
            unreachable!()
        })
        .is_err());
        assert_eq!(declined.launches, 0);
        let mut session = Fake::default();
        let usage = inspect_guest(true, |request| {
            session.launches += 1;
            if matches!(request, Request::Execute { .. }) {
                session.execute_count += 1;
            }
            assert!(matches!(request, Request::Storage { seq: 1, .. }));
            Ok(Reply::Storage {
                protocol: 1,
                version: VERSION.into(),
                seq: 1,
                uid: 1000,
                username: "tester".into(),
                usage: dust::WslUsage {
                    root_used_bytes: Some(4096),
                    warnings: vec!["trash_unknown".into()],
                    ..Default::default()
                },
            })
        })
        .unwrap();
        assert_eq!(usage.root_used_bytes, Some(4096));
        assert_eq!(usage.trash_bytes, None);
        assert_eq!(session.execute_count, 0);
        for reason in [
            "Missing helper",
            "WSL registration changed",
            "Invalid reply",
        ] {
            let mut out = vec![];
            assert!(
                show_guest(inspect_guest(true, |_| anyhow::bail!("{reason}")), &mut out).is_err()
            );
            let text = String::from_utf8(out).unwrap();
            assert!(text.contains("unknown") && text.contains(reason));
        }
    }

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
    fn reclaim_eligible_preview() {
        let stopped = super::super::reclaim::tests::row(false);
        let preview = report(&[stopped], true);
        for json in [false, true] {
            emit(&preview, json, Vec::new()).unwrap();
        }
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
