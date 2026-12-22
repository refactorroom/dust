//! No guest session is opened or retained here. Quiescence is always external.
#![allow(dead_code)] // Gated until native validation.
use super::{
    disk::{Binding, Observation},
    maintenance::{self, Action, Event, Lease, Phase},
    storage::{difference, Sample},
    wire::display_text,
};
use crate::ui::format_bytes;
use anyhow::{ensure, Context, Result};

// Unknown until independent native probes and a reviewed adapter exist.
// No CLI or environment input supplies these values.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Platform<'a> {
    pub build: Option<u32>,
    pub wsl: Option<&'a str>,
    pub architecture: Option<&'a str>,
    pub filesystem: Option<&'a str>,
    pub layout: Option<&'a str>,
}

impl Platform<'_> {
    pub(super) fn supported_by(&self, matrix: &[Self]) -> bool {
        self.build.is_some_and(|n| n > 0)
            && [self.wsl, self.architecture, self.filesystem, self.layout]
                .into_iter()
                .all(|s| s.is_some_and(|v| !v.is_empty()))
            && matrix.contains(self)
    }
}

pub(super) fn live_supported(platform: &Platform<'_>) -> bool {
    const VALIDATED: &[Platform<'static>] = &[];
    platform.supported_by(VALIDATED)
}

pub(super) fn require_live(platform: &Platform<'_>) -> Result<()> {
    ensure!(live_supported(platform),
        "Live reclaim is disabled. No Windows configuration has been validated. Use --dry-run to check offline readiness or dust wsl storage to inspect allocation.");
    Ok(())
}

pub(super) trait Prompts {
    fn ask(&mut self, text: &str) -> Result<String>;
}

pub(super) trait Host {
    fn observe(&mut self, name: &str) -> Result<Observation>;
    fn workloads(&mut self) -> Result<Vec<String>>;
    fn recheck(&mut self, bound: &Binding) -> Result<Observation> {
        self.observe(&bound.name)
    }
}

#[cfg(windows)]
struct Windows;

#[cfg(windows)]
impl Host for Windows {
    fn observe(&mut self, name: &str) -> Result<Observation> {
        super::disk::inspect(Some(name))?
            .pop()
            .context("Missing distribution")
    }
    fn recheck(&mut self, bound: &Binding) -> Result<Observation> {
        super::disk::recheck(bound)
    }
    fn workloads(&mut self) -> Result<Vec<String>> {
        super::inventory::workloads()
    }
}

pub(super) enum Decision {
    Canceled,
    Finished,
    Approved(Permit),
}

pub(super) struct Permit(Box<Parts>);
impl Permit {
    pub(super) fn into_parts(self) -> Parts {
        *self.0
    }
}
pub(super) struct Parts {
    pub lease: Lease,
    pub operation_id: String,
    pub binding: Binding,
    pub workloads: Vec<String>,
    pub authorized_stages: Vec<Action>,
    pub initial: Sample,
    pub offline: Sample,
}

fn operation_id() -> Result<String> {
    use std::time::{SystemTime, UNIX_EPOCH};
    Ok(format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ))
}

fn sample(row: &Observation, b: &Binding) -> Result<Sample> {
    ensure!(
        row.name == b.name && row.binding.as_ref() == Some(b),
        "WSL disk identity changed"
    );
    let s = row.sample.as_ref().context("Missing host sample")?;
    ensure!(
        s.volume_id == b.volume_id
            && s.file_id == b.file_id
            && !s.sampled_at.is_empty()
            && !row.volume.is_empty(),
        "Host sample does not match disk"
    );
    ensure!(
        s.allocated_bytes.is_some() && s.volume_free_bytes.is_some(),
        "Incomplete host measurements"
    );
    Ok(s.clone())
}

pub(super) fn offline_sample(row: &Observation, b: &Binding) -> Result<Sample> {
    ensure!(
        row.state == "stopped" && row.blockers.is_empty(),
        "Cannot verify a stopped distribution and detached disk"
    );
    sample(row, b)
}

fn describe(row: &Observation, s: &Sample, b: &Binding) -> String {
    let bytes = |n: Option<u64>| n.map(format_bytes).unwrap_or_else(|| "unknown".into());
    format!("{} ({}) · {} · {} · {}\nVHDX allocated {} · Windows free {}\nVerify your backup. Compaction can interrupt work and may save nothing. Discarding blocks can make deleted files unrecoverable. Dust neither deletes nor restores files.\n",
        display_text(&b.name),display_text(&row.state),display_text(&b.path),display_text(&row.volume),display_text(&s.sampled_at),bytes(s.allocated_bytes),bytes(s.volume_free_bytes))
}

pub(super) fn change(n: Option<i64>, positive: &str, negative: &str) -> String {
    match n {
        Some(0) => "unchanged".into(),
        Some(n) => format!(
            "{} by {}",
            if n > 0 { positive } else { negative },
            format_bytes(n.unsigned_abs())
        ),
        None => "unknown (unavailable or overflow)".into(),
    }
}

pub(super) fn prepare(name: &str, ui: &mut impl Prompts, host: &mut impl Host) -> Result<Decision> {
    use std::io::{self, IsTerminal};
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal(),
        "Reclaim requires an interactive terminal"
    );
    require_live(&Platform::default())?;
    prepare_with(name, ui, host, maintenance::acquire)
}

pub(super) fn prepare_with(
    name: &str,
    ui: &mut impl Prompts,
    host: &mut impl Host,
    acquire: impl FnOnce(&Binding) -> Result<Lease>,
) -> Result<Decision> {
    let first = host.observe(name)?;
    let binding = first.binding.context("Cannot verify WSL disk ownership")?;
    ensure!(
        binding.name == name && first.name == name,
        "Wrong distribution"
    );
    let mut lease = acquire(&binding)?;
    ensure!(
        lease.unresolved()?.is_empty(),
        "Reconcile previous WSL maintenance before continuing"
    );
    let row = host.recheck(&binding)?;
    let initial = sample(&row, &binding)?;
    ensure!(
        matches!(row.state.as_str(), "running" | "stopped")
            && row.blockers.iter().all(|s| s == "disk_attached"),
        "Cannot verify WSL disk state"
    );
    let mut preview = describe(&row, &initial, &binding);
    let mut authorized_stages = vec![];
    let operation_id = operation_id()?;
    let display = display_text(name);
    if row.state == "running" {
        let offer = format!(
            "{preview}Enter TRIM for manual discard instructions or SKIP to review without TRIM. Otherwise cancel."
        );
        match ui.ask(&offer)?.as_str() {
            "TRIM" => {
                let current = host.recheck(&binding)?;
                sample(&current, &binding)?;
                ensure!(
                    current.state == "running"
                        && current.blockers.iter().all(|s| s == "disk_attached"),
                    "Selected distribution is no longer verified running"
                );
                let instructions = format!(
                    "Only in the running {display} distribution, run sudo fstrim -v / yourself. \
                     Never enter credentials here. Effects persist after cancellation. \
                     Enter DONE, FAILED or UNSUPPORTED. Otherwise cancel."
                );
                match ui.ask(&instructions)?.as_str() {
                    "DONE" => {
                        authorized_stages.push(Action::ManualTrim);
                        let mut event = Event::new(
                            &binding,
                            format!("{operation_id}-trim"),
                            Action::ManualTrim,
                        );
                        event.sampled_at = Some(initial.sampled_at.clone());
                        event.allocated_bytes = initial.allocated_bytes;
                        event.volume_free_bytes = initial.volume_free_bytes;
                        lease.finish(&event.terminal(Phase::UserReported))?;
                    }
                    "FAILED" | "UNSUPPORTED" => (),
                    _ => return Ok(Decision::Canceled),
                }
            }
            "SKIP" => (),
            _ => return Ok(Decision::Canceled),
        }
        let now = host.recheck(&binding)?;
        let fresh = sample(&now, &binding)?;
        let delta = difference(&initial, &fresh);
        let status = if authorized_stages.is_empty() {
            "TRIM completion unconfirmed"
        } else {
            "TRIM completion user-reported"
        };
        let summary = format!(
            "{status}. VHDX allocation {}. Windows free space {}. Other activity can affect free space.\n\
             Enter FINISH (compaction skipped) or CONTINUE for offline review. Otherwise cancel.",
            change(delta.disk_reduction_bytes, "decreased", "increased"),
            change(delta.volume_free_change_bytes, "increased", "decreased")
        );
        match ui.ask(&summary)?.as_str() {
            "FINISH" => {
                ensure!(
                    delta.warnings.is_empty(),
                    "Compaction skipped with incomplete observations"
                );
                return Ok(Decision::Finished);
            }
            "CONTINUE" => (),
            _ => return Ok(Decision::Canceled),
        }
        preview.clear();
    }
    let active = host.workloads()?;
    let names = if active.is_empty() {
        "none reported".into()
    } else {
        active
            .iter()
            .map(|n| display_text(n))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let docker = if active
        .iter()
        .any(|n| matches!(n.as_str(), "docker-desktop" | "docker-desktop-data"))
    {
        "A Docker distribution is running."
    } else {
        "Docker status unknown."
    };
    let quiesce = format!(
        "{preview}Active distributions: {names}. {docker} Other workload status unknown. \
         A global WSL shutdown interrupts all distributions and can interrupt Docker. \
         Save work and stop affected workloads yourself. Cancellation will not restart workloads. \
         Enter RECHECK only to inspect the host again. Otherwise cancel."
    );
    if ui.ask(&quiesce)? != "RECHECK" {
        return Ok(Decision::Canceled);
    }
    let workloads = host.workloads()?;
    ensure!(
        !workloads.iter().any(|n| n == name),
        "Distribution still running"
    );
    let detached = host.recheck(&binding)?;
    let offline = offline_sample(&detached, &binding)?;
    let confirm = format!("COMPACT {display}");
    if ui.ask(&format!(
        "{}Enter {confirm} to authorize one offline compaction. Otherwise cancel.",
        describe(&detached, &offline, &binding)
    ))? != confirm
    {
        return Ok(Decision::Canceled);
    }
    ensure!(host.workloads()? == workloads, "Workloads changed");
    offline_sample(&host.recheck(&binding)?, &binding)?;
    authorized_stages.push(Action::Compact);
    Ok(Decision::Approved(Permit(Box::new(Parts {
        lease,
        operation_id,
        binding,
        workloads,
        authorized_stages,
        initial,
        offline,
    }))))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct Script {
        answers: VecDeque<String>,
        prompts: String,
    }
    impl Prompts for Script {
        fn ask(&mut self, text: &str) -> Result<String> {
            self.prompts.push_str(text);
            Ok(self.answers.pop_front().unwrap_or_default())
        }
    }
    struct Fake {
        calls: Vec<&'static str>,
        rows: VecDeque<Observation>,
        workloads: VecDeque<Vec<String>>,
    }
    impl Host for Fake {
        fn observe(&mut self, name: &str) -> Result<Observation> {
            self.calls.push("observe");
            assert_eq!(name, "Ubuntu");
            Ok(self.rows.pop_front().expect("unexpected recheck"))
        }
        fn workloads(&mut self) -> Result<Vec<String>> {
            self.calls.push("workloads");
            Ok(self.workloads.pop_front().unwrap())
        }
    }
    pub(in crate::wsl) fn row(running: bool) -> Observation {
        Observation {
            name: "Ubuntu".into(),
            state: if running { "running" } else { "stopped" }.into(),
            volume: "D:".into(),
            warnings: vec![],
            blockers: if running {
                vec!["disk_attached".into()]
            } else {
                vec![]
            },
            binding: Some(Binding {
                name: "Ubuntu".into(),
                registration_id: "reg".into(),
                path: "D:\\disk.vhdx".into(),
                sid: "user".into(),
                volume_id: "volume".into(),
                file_id: 1,
                disk_type: "dynamic_vhdx".into(),
            }),
            sample: Some(Sample {
                volume_id: "volume".into(),
                file_id: 1,
                sampled_at: "2026-12-21T08:00:00Z".into(),
                allocated_bytes: Some(2048),
                volume_free_bytes: Some(1024),
            }),
        }
    }

    #[derive(Default)]
    struct Trace {
        submissions: usize,
        elevations: usize,
        compactions: usize,
        calls: Vec<&'static str>,
        prompts: String,
        journal: String,
        canceled: bool,
        finished: bool,
        blocked: bool,
    }

    impl Trace {
        // Simulate a caller consuming every permit, including elevation and
        // compaction. Neither capability exists on the review host itself.
        fn submit(&mut self, permit: Permit) {
            self.submissions += 1;
            let parts = permit.into_parts();
            assert_eq!(parts.binding.name, "Ubuntu");
            assert!(parts.lease.unresolved().unwrap().is_empty());
            self.elevations += 1;
            for stage in parts.authorized_stages {
                if stage == Action::Compact {
                    self.compactions += 1;
                }
            }
        }
    }

    fn run(running: bool, answers: &[&str], change: impl FnOnce(&mut Fake)) -> Trace {
        let root = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let journal = root.path().canonicalize().unwrap().join("journal");
        #[cfg(windows)]
        let journal = root.path().join("journal");
        let mut ui = Script {
            answers: answers.iter().map(|s| s.to_string()).collect(),
            prompts: String::new(),
        };
        let mut host = Fake {
            calls: vec![],
            rows: VecDeque::from([row(running), row(running), row(false), row(false)]),
            workloads: VecDeque::from([vec!["Other\n".into()], vec![], vec![]]),
        };
        if running {
            let mut fresh = row(true);
            fresh.sample.as_mut().unwrap().allocated_bytes = Some(1024);
            host.rows.insert(2, fresh);
            if answers.first() == Some(&"TRIM") {
                host.rows.insert(2, row(true));
            }
        }
        change(&mut host);
        let decision = prepare_with("Ubuntu", &mut ui, &mut host, |b| {
            maintenance::acquire_at(&journal, b)
        });
        let mut trace = Trace {
            calls: host.calls,
            prompts: ui.prompts,
            journal: std::fs::read_to_string(root.path().join("journal/events.jsonl")).unwrap(),
            ..Trace::default()
        };
        match decision {
            Ok(Decision::Approved(permit)) => trace.submit(permit),
            Ok(Decision::Finished) => trace.finished = true,
            Ok(Decision::Canceled) => trace.canceled = true,
            Err(_) => trace.blocked = true,
        }
        trace
    }

    #[test]
    fn reclaim_consent_trim_recheck() {
        for replacement in [true, false] {
            let result = run(true, &["TRIM"], |h| {
                if replacement {
                    h.rows[2].binding.as_mut().unwrap().registration_id = "other".into();
                } else {
                    h.rows[2] = row(false);
                }
            });
            assert!(result.blocked);
            assert!(!result.prompts.contains("sudo fstrim"));
            assert!(result.journal.is_empty());
        }
    }

    #[test]
    fn reclaim_consent_workloads() {
        for name in ["docker-desktop", "Legacy"] {
            let result = run(false, &["RECHECK", "COMPACT Ubuntu"], |h| {
                h.workloads[0].push(name.into());
                h.workloads[1].push(name.into());
            });
            assert!(result.prompts.contains(name));
            if name == "docker-desktop" {
                assert!(result.prompts.contains("A Docker distribution is running"));
            }
            assert!(result.blocked);
            assert_eq!(result.submissions, 0);
        }
    }

    #[test]
    fn reclaim_consent() {
        let yes = ["RECHECK", "COMPACT Ubuntu"];
        let replaced = run(false, &yes, |h| {
            h.rows[3].binding.as_mut().unwrap().registration_id = "replacement".into()
        });
        assert_eq!(replaced.submissions, 0);
        assert!(replaced.blocked);
        let declined = run(false, &["RECHECK", "COMPACT Ubuntu "], |_| {});
        assert_eq!(declined.elevations, 0);
        assert!(declined.journal.is_empty());
        let stopped = run(false, &yes, |_| {});
        assert_eq!(
            stopped.calls,
            [
                "observe",
                "observe",
                "workloads",
                "workloads",
                "observe",
                "workloads",
                "observe"
            ]
        );
        assert!(!stopped.prompts.contains("sudo fstrim"));
        assert_eq!(stopped.submissions, 1);
        assert!(stopped.prompts.contains("Other\\u{a}"));
        let finished = run(true, &["TRIM", "DONE", "FINISH"], |_| {});
        assert_eq!(finished.compactions, 0);
        assert!(finished.finished);
        assert!(finished.prompts.contains("decreased by 1 KiB"));
        assert!(finished.journal.contains("UserReported"));
        assert!(!finished.journal.contains("Compact"));
        assert_eq!(finished.journal.lines().count(), 1);
        for response in ["UNSUPPORTED", "FAILED"] {
            let result = run(
                true,
                &["TRIM", response, "CONTINUE", yes[0], yes[1]],
                |_| {},
            );
            assert_eq!(result.submissions, 1);
            assert!(result.journal.is_empty());
        }
        let skip = run(true, &["SKIP", "CONTINUE", yes[0], yes[1]], |_| {});
        assert_eq!(&skip.calls[3..], &stopped.calls[2..]);
        assert!(!skip.prompts.contains("sudo fstrim"));
        assert_eq!(skip.submissions, 1);
        let full = ["TRIM", "DONE", "CONTINUE", yes[0], yes[1]];
        for n in 0..full.len() {
            let cancel = run(true, &full[..n], |_| {});
            assert!(cancel.canceled);
            assert_eq!(cancel.journal.is_empty(), n < 2);
        }
        for index in [2, 3] {
            for reason in ["attachment_unknown", "disk_attached"] {
                assert!(run(false, &yes, |h| h.rows[index].blockers.push(reason.into())).blocked);
            }
        }
        assert!(run(false, &yes, |h| h.workloads[2].push("new".into())).blocked);
    }

    #[test]
    fn reclaim_release_gate() {
        let known = Platform {
            build: Some(123),
            wsl: Some("2.0"),
            architecture: Some("x64"),
            filesystem: Some("NTFS"),
            layout: Some("dynamic"),
        };
        let unknown_build = Platform {
            build: None,
            ..known
        };
        let unverified_layout = Platform {
            layout: Some("other"),
            ..known
        };
        assert!(!live_supported(&unknown_build));
        assert!(!live_supported(&unverified_layout));
        assert!(!live_supported(&known));
        assert!(!unknown_build.supported_by(&[unknown_build]));
        assert!(!unverified_layout.supported_by(&[known]));
        assert!(known.supported_by(&[known]));
        let dispatch = || run(false, &["RECHECK", "COMPACT Ubuntu"], |_| {});
        let unsupported = require_live(&known)
            .map(|()| dispatch())
            .unwrap_or_default();
        assert_eq!(unsupported.elevations, 0);
        assert_eq!(unsupported.submissions, 0);
        let supported = known.supported_by(&[known]).then(dispatch).unwrap();
        assert_eq!(supported.elevations, 1);
        assert_eq!(supported.submissions, 1);
    }
}
