//! One-shot coordinator. No live backend until Windows validation.
#![allow(dead_code)]
use super::{
    disk::Binding,
    maintenance::{Action, Event, Lease, Phase, VerificationIssue},
    reclaim::{change, offline_sample, prepare_with, Decision, Host, Permit, Prompts},
    storage::{difference, Delta, Sample},
};
use anyhow::{ensure, Context, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Denied,
    Running,
    Failed,
    Completed,
    Unknown,
}

/// Terminal replies certify termination and handle release. Observe waits
/// for a status update and authenticates the original operation by ID.
/// Missing status or a disconnected monitor is never proof of termination.
pub(super) trait Backend {
    fn submit(&mut self, event: &Event, target: &Binding) -> Result<State>;
    fn observe(&mut self, id: &str) -> Result<State>;
    fn canceled(&self) -> bool {
        super::transport::CANCELLED.load(std::sync::atomic::Ordering::Relaxed)
    }
}

pub(super) struct Outcome {
    pub state: State,
    pub verified: bool,
    pub issue: Option<VerificationIssue>,
    pub session: Option<Delta>,
    pub offline: Option<Delta>,
}

impl Outcome {
    pub fn report(&self) -> Result<()> {
        println!("Compaction: {:?}", self.state);
        for (label, delta) in [
            ("Whole session", &self.session),
            ("Offline compaction", &self.offline),
        ] {
            if let Some(d) = delta {
                let disk = change(d.disk_reduction_bytes, "decreased", "increased");
                let free = change(d.volume_free_change_bytes, "increased", "decreased");
                println!("{label}: VHDX allocation {disk}. Windows free space {free}. Other activity can affect free space.");
            }
        }
        if let Some(issue) = self.issue.filter(|i| i.blocks_maintenance()) {
            anyhow::bail!("Compaction {:?}. {}", self.state, recovery_guidance(issue))
        }
        match self.state {
            State::Completed if self.verified => Ok(()),
            State::Completed => anyhow::bail!(
                "Compaction completed with incomplete measurements."
            ),
            State::Denied => anyhow::bail!("Compaction permission denied"),
            State::Failed => anyhow::bail!(
                "Compaction failed. If damage is suspected, stop maintenance and recover from a verified backup."
            ),
            _ => anyhow::bail!("Compaction status unknown. Do not retry until reconciled."),
        }
    }
}

fn recovery_guidance(issue: VerificationIssue) -> String {
    let reason = match issue {
        VerificationIssue::DiskUnavailable => "Cannot reopen or verify the WSL disk",
        VerificationIssue::IdentityChanged => "WSL disk identity changed",
        VerificationIssue::DiskStateUnknown => "Cannot verify offline disk state",
        VerificationIssue::IncompleteMeasurements => "Incomplete measurements",
    };
    format!(
        "{reason}. Maintenance blocked. If damage is suspected, recover from a verified backup."
    )
}

// Recovery consumes the entire invocation, even if the operation ended.
pub(super) fn coordinate(
    name: &str,
    ui: &mut impl Prompts,
    host: &mut impl Host,
    acquire: impl FnOnce(&Binding) -> Result<Lease>,
    backend: &mut impl Backend,
) -> Result<Option<Outcome>> {
    let binding = host
        .observe(name)?
        .binding
        .context("Cannot identify WSL disk")?;
    ensure!(binding.name == name, "Wrong distribution");
    let mut lease = acquire(&binding)?;
    let pending = lease.unresolved()?;
    if let Some(event) = pending.first() {
        ensure!(
            pending.len() == 1
                && event.registration_id == binding.registration_id
                && event.name == binding.name
                && event.volume_id == binding.volume_id
                && event.file_id == binding.file_id,
            "Unresolved operation on changed disk"
        );
        if let Some(issue) = event.issue.filter(|i| i.blocks_maintenance()) {
            anyhow::bail!("{}", recovery_guidance(issue));
        }
        let state = backend.observe(&event.operation_id);
        return monitor(state, backend, host, &mut lease, event, &binding).map(Some);
    }
    ensure!(!backend.canceled(), "Reclaim canceled");
    match prepare_with(name, ui, host, |b| {
        ensure!(b == &binding, "Disk changed before review");
        Ok(lease)
    })? {
        Decision::Approved(p) => run(p, backend, host).map(Some),
        Decision::Canceled => anyhow::bail!("Canceled. Earlier TRIM or workload stops persist."),
        Decision::Finished => Ok(None),
    }
}

pub(super) fn run(
    permit: Permit,
    backend: &mut impl Backend,
    host: &mut impl Host,
) -> Result<Outcome> {
    let mut p = permit.into_parts();
    ensure!(
        matches!(
            p.authorized_stages.as_slice(),
            [Action::Compact] | [Action::ManualTrim, Action::Compact]
        ),
        "Approval changed"
    );
    ensure!(host.workloads()? == p.workloads, "Workloads changed");
    offline_sample(&host.recheck(&p.binding)?, &p.binding)?;
    let mut event = Event::new(&p.binding, p.operation_id, Action::Compact);
    event.initial = Some(p.initial);
    event.sampled_at = Some(p.offline.sampled_at);
    event.authorized_stages = p.authorized_stages;
    event.allocated_bytes = p.offline.allocated_bytes;
    event.volume_free_bytes = p.offline.volume_free_bytes;
    ensure!(
        !backend.canceled(),
        "Canceled. Earlier TRIM or workload stops persist."
    );
    p.lease.pending(&event)?;
    if backend.canceled() {
        p.lease.finish(&event.terminal(Phase::Denied))?;
        anyhow::bail!("Canceled before dispatch. Earlier TRIM or workload stops persist.")
    }
    let state = backend.submit(&event, &p.binding);
    monitor(state, backend, host, &mut p.lease, &event, &p.binding)
}

fn final_sample(host: &mut impl Host, binding: &Binding) -> Result<Sample, VerificationIssue> {
    use VerificationIssue::*;
    let row = host.observe(&binding.name).map_err(|_| DiskUnavailable)?;
    if row.binding.is_none() || row.blockers.iter().any(|s| s == "inaccessible_disk") {
        return Err(DiskUnavailable);
    }
    if row.name != binding.name || row.binding.as_ref() != Some(binding) {
        return Err(IdentityChanged);
    }
    if row.state != "stopped" || !row.blockers.is_empty() {
        return Err(DiskStateUnknown);
    }
    let sample = row.sample.ok_or(IncompleteMeasurements)?;
    if sample.file_id != binding.file_id || sample.volume_id != binding.volume_id {
        return Err(IdentityChanged);
    }
    if sample.sampled_at.is_empty() || row.volume.is_empty() {
        return Err(IncompleteMeasurements);
    }
    Ok(sample)
}

fn monitor(
    reply: Result<State>,
    backend: &mut impl Backend,
    host: &mut impl Host,
    lease: &mut Lease,
    event: &Event,
    binding: &Binding,
) -> Result<Outcome> {
    let mut state = reply.unwrap_or(State::Unknown);
    // Cancellation may stop dispatch but cannot interrupt a disk operation.
    while state == State::Running {
        state = backend
            .observe(&event.operation_id)
            .unwrap_or(State::Unknown);
    }
    let mut outcome = Outcome {
        state,
        verified: false,
        issue: None,
        session: None,
        offline: None,
    };
    let phase = match state {
        State::Completed => Phase::Completed,
        State::Denied => Phase::Denied,
        State::Failed => Phase::Failed,
        _ => return Ok(outcome),
    };
    let mut end = event.terminal(phase);
    end.sampled_at = None;
    end.allocated_bytes = None;
    end.volume_free_bytes = None;
    match final_sample(host, binding) {
        Ok(after) => {
            end.sampled_at = Some(after.sampled_at.clone());
            end.allocated_bytes = after.allocated_bytes;
            end.volume_free_bytes = after.volume_free_bytes;
            let before = Sample {
                allocated_bytes: event.allocated_bytes,
                volume_free_bytes: event.volume_free_bytes,
                file_id: event.file_id,
                volume_id: event.volume_id.clone(),
                sampled_at: event.sampled_at.clone().unwrap_or_default(),
            };
            let offline = difference(&before, &after);
            outcome.session = event.initial.as_ref().map(|s| difference(s, &after));
            outcome.verified = offline.warnings.is_empty()
                && outcome
                    .session
                    .as_ref()
                    .is_none_or(|d| d.warnings.is_empty());
            outcome.offline = Some(offline);
            if !outcome.verified {
                outcome.issue = Some(VerificationIssue::IncompleteMeasurements);
            }
        }
        Err(issue) => outcome.issue = Some(issue),
    }
    end.issue = outcome.issue;
    lease.finish(&end).with_context(|| {
        format!("Compaction {state:?}, journal update failed. Reconcile before retrying.")
    })?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wsl::{disk::Observation, maintenance::acquire_at, reclaim::tests::row};
    use std::{collections::VecDeque, path::PathBuf};

    struct Script(Observation, VecDeque<String>, VecDeque<Observation>);
    impl Host for Script {
        fn observe(&mut self, _: &str) -> Result<Observation> {
            Ok(self.2.pop_front().unwrap_or_else(|| self.0.clone()))
        }
        fn workloads(&mut self) -> Result<Vec<String>> {
            Ok(vec![])
        }
    }
    impl Prompts for VecDeque<String> {
        fn ask(&mut self, _: &str) -> Result<String> {
            Ok(self.pop_front().unwrap())
        }
    }
    #[derive(Default)]
    struct Fake {
        submissions: usize,
        observations_after_restart: usize,
        submissions_after_restart: usize,
        id: String,
        replies: VecDeque<State>,
        restarted: bool,
        break_append: Option<PathBuf>,
        canceled: bool,
    }
    impl Backend for Fake {
        fn submit(&mut self, event: &Event, _: &Binding) -> Result<State> {
            self.submissions += 1;
            self.canceled = true; // cancellation while in flight must not stop monitoring
            self.submissions_after_restart += usize::from(self.restarted);
            self.id = event.operation_id.clone();
            if let Some(root) = &self.break_append {
                std::fs::remove_file(root.join("journal.lock")).unwrap();
                std::fs::create_dir(root.join("journal.lock")).unwrap();
            }
            self.replies.pop_front().context("lost reply")
        }
        fn observe(&mut self, id: &str) -> Result<State> {
            assert_eq!(id, self.id);
            self.observations_after_restart += usize::from(self.restarted);
            self.replies.pop_front().context("monitor lost")
        }
        fn canceled(&self) -> bool {
            self.canceled
        }
    }
    fn journal() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let path = root.path().canonicalize().unwrap();
        #[cfg(windows)]
        let path = root.path().to_owned();
        (root, path.join("journal"))
    }
    fn script() -> Script {
        Script(
            row(false),
            ["RECHECK".into(), "COMPACT Ubuntu".into()].into(),
            VecDeque::new(),
        )
    }
    #[test]
    fn reclaim_lost_reply() {
        let (_root, path) = journal();
        let mut fake = Fake::default();
        let mut host = script();
        let mut ui = std::mem::take(&mut host.1);
        let acquire = |b: &Binding| acquire_at(&path, b);
        let lost = coordinate("Ubuntu", &mut ui, &mut host, acquire, &mut fake)
            .unwrap()
            .unwrap();
        assert_eq!(fake.submissions, 1);
        assert_eq!(lost.state, State::Unknown);
        let lease = acquire(host.0.binding.as_ref().unwrap()).unwrap();
        assert_eq!(lease.unresolved().unwrap().len(), 1);
        drop(lease);
        fake.restarted = true;
        fake.replies.push_back(State::Completed);
        let recovered = coordinate("Ubuntu", &mut ui, &mut host, acquire, &mut fake)
            .unwrap()
            .unwrap();
        assert_eq!(recovered.state, State::Completed);
        assert_eq!(fake.observations_after_restart, 1);
        assert_eq!(fake.submissions_after_restart, 0);
        assert!(acquire(host.0.binding.as_ref().unwrap())
            .unwrap()
            .unresolved()
            .unwrap()
            .is_empty());
    }
    #[test]
    fn reclaim_terminal_outcomes() {
        for (reply, expected) in [
            (vec![State::Denied], State::Denied),
            (vec![State::Failed], State::Failed),
            (vec![State::Running], State::Unknown),
            (
                vec![State::Running, State::Running, State::Completed],
                State::Completed,
            ),
        ] {
            let (_root, path) = journal();
            let mut fake = Fake {
                replies: reply.into(),
                ..Default::default()
            };
            let mut host = script();
            let mut ui = std::mem::take(&mut host.1);
            let result = coordinate(
                "Ubuntu",
                &mut ui,
                &mut host,
                |b| acquire_at(&path, b),
                &mut fake,
            )
            .unwrap()
            .unwrap();
            assert_eq!(fake.submissions, 1);
            assert_eq!(result.state, expected);
            assert_eq!(result.report().is_ok(), expected == State::Completed);
            if expected == State::Completed {
                assert_eq!(result.offline.unwrap().disk_reduction_bytes, Some(0));
            }
            let lease = acquire_at(&path, host.0.binding.as_ref().unwrap()).unwrap();
            assert_eq!(
                lease.unresolved().unwrap().is_empty(),
                expected != State::Unknown
            );
        }
    }
    #[test]
    fn reclaim_append_failure() {
        let (_root, path) = journal();
        let mut fake = Fake {
            replies: [State::Completed].into(),
            break_append: Some(path.clone()),
            ..Default::default()
        };
        let mut host = script();
        let mut ui = std::mem::take(&mut host.1);
        assert!(coordinate(
            "Ubuntu",
            &mut ui,
            &mut host,
            |b| acquire_at(&path, b),
            &mut fake
        )
        .is_err());
        assert_eq!(fake.submissions, 1);
        std::fs::remove_dir(path.join("journal.lock")).unwrap();
        let lease = acquire_at(&path, host.0.binding.as_ref().unwrap()).unwrap();
        assert_eq!(lease.unresolved().unwrap().len(), 1);
    }
    #[test]
    fn reclaim_verification() {
        for mode in ["reattached", "missing", "measured"] {
            let (_root, path) = journal();
            let mut host = script();
            let mut ui = std::mem::take(&mut host.1);
            let mut initial = row(false);
            initial.sample.as_mut().unwrap().allocated_bytes = Some(4096);
            host.2.extend([row(false), initial]);
            let Decision::Approved(p) =
                prepare_with("Ubuntu", &mut ui, &mut host, |b| acquire_at(&path, b)).unwrap()
            else {
                panic!()
            };
            let mut fake = Fake {
                replies: [State::Completed].into(),
                ..Default::default()
            };
            if mode == "reattached" {
                host.0.blockers.push("disk_attached".into());
                assert!(run(p, &mut fake, &mut host).is_err());
                assert_eq!(fake.submissions, 0);
                continue;
            }
            host.2.push_back(row(false));
            if mode == "missing" {
                host.0.sample = None;
            }
            let outcome = run(p, &mut fake, &mut host).unwrap();
            assert_eq!(outcome.state, State::Completed);
            assert_eq!(outcome.report().is_ok(), mode == "measured");
            if mode == "measured" {
                assert_eq!(outcome.session.unwrap().disk_reduction_bytes, Some(2048));
                assert_eq!(outcome.offline.unwrap().disk_reduction_bytes, Some(0));
            } else {
                assert!(outcome.offline.is_none());
            }
            assert!(std::fs::read_to_string(path.join("events.jsonl"))
                .unwrap()
                .contains("Completed"));
        }
    }

    #[test]
    fn reclaim_recovery_blocker() {
        for mode in ["inaccessible", "replacement", "partial"] {
            let (_root, path) = journal();
            let mut host = script();
            let mut ui = std::mem::take(&mut host.1);
            let acquire = |b: &Binding| acquire_at(&path, b);
            let Decision::Approved(p) =
                prepare_with("Ubuntu", &mut ui, &mut host, acquire).unwrap()
            else {
                panic!()
            };
            let mut fake = Fake {
                replies: [State::Completed].into(),
                ..Default::default()
            };
            let mut after = row(false);
            match mode {
                "inaccessible" => {
                    after.binding = None;
                    after.blockers.push("inaccessible_disk".into());
                    after.warnings.push("private path".into());
                }
                "replacement" => after.sample.as_mut().unwrap().file_id += 1,
                _ => after.sample.as_mut().unwrap().volume_free_bytes = None,
            }
            host.2.extend([row(false), after]);
            let outcome = run(p, &mut fake, &mut host).unwrap();
            assert_eq!(outcome.state, State::Completed);
            let error = outcome.report().unwrap_err().to_string();
            let pending = acquire(host.0.binding.as_ref().unwrap())
                .unwrap()
                .unresolved()
                .unwrap();
            let journal = std::fs::read_to_string(path.join("events.jsonl")).unwrap();
            assert!(!journal.contains("private path"));
            if mode == "partial" {
                assert!(pending.is_empty());
                assert_eq!(outcome.offline.unwrap().disk_reduction_bytes, Some(0));
                assert_eq!(outcome.session.unwrap().volume_free_change_bytes, None);
                assert!(!error.contains("backup"));
            } else {
                assert!(error.contains("backup"));
                assert_eq!(pending.len(), 1);
                assert!(journal.contains(if mode == "replacement" {
                    "IdentityChanged"
                } else {
                    "DiskUnavailable"
                }));
                fake.restarted = true;
                fake.canceled = false;
                assert!(coordinate("Ubuntu", &mut ui, &mut host, acquire, &mut fake).is_err());
                assert_eq!(fake.submissions_after_restart, 0);
                assert_eq!(fake.observations_after_restart, 0);
            }
        }
    }

    #[test]
    fn reclaim_dry_run_no_journal() {
        use crate::wsl::maintenance::ACQUISITIONS;
        let before = ACQUISITIONS.get();
        let _preview = crate::wsl::storage::report(&[row(false)], true);
        assert_eq!(ACQUISITIONS.get(), before);
    }
}
