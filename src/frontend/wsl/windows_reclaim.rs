//! Test-only model. All observations and credentials here are synthetic.
use super::{
    disk::Binding,
    maintenance::{Action, Event, Phase},
    reclaim::Platform,
};
use anyhow::{ensure, Result};

#[derive(Clone)]
struct Approval {
    event: Event,
    bound: Binding,
    nonce: u64,
    workloads: Vec<String>,
}

#[derive(Clone)]
struct Handle {
    binding: Binding,
    exclusive: bool,
}

const FIXTURE: Platform<'static> = Platform {
    build: Some(123),
    wsl: Some("2.0"),
    architecture: Some("x64"),
    filesystem: Some("NTFS"),
    layout: Some("dynamic"),
};

#[derive(Clone)]
struct DispatchEvidence {
    platform: Platform<'static>,
    caller_sid: String,
    trusted_image: bool,
    approval: Option<Approval>,
    nonce: u64,
    current: Binding,
    workloads: Option<Vec<String>>,
    detached: Option<bool>,
    handle: Handle,
}

fn validate_dispatch(request: &Event, bound: &Binding, evidence: &DispatchEvidence) -> Result<()> {
    ensure!(
        evidence.platform.supported_by(&[FIXTURE]),
        "Unsupported worker platform"
    );
    let approval = evidence
        .approval
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Missing or spent approval"))?;
    ensure!(
        evidence.trusted_image && !bound.sid.is_empty() && evidence.caller_sid == bound.sid,
        "Untrusted caller or image"
    );
    ensure!(
        approval.nonce == evidence.nonce && approval.event == *request && approval.bound == *bound,
        "Stale approval"
    );
    ensure!(
        !request.operation_id.is_empty()
            && request.phase == Phase::Pending
            && request.issue.is_none()
            && request.action == Action::Compact
            && matches!(
                request.authorized_stages.as_slice(),
                [Action::Compact] | [Action::ManualTrim, Action::Compact]
            ),
        "Unauthorized compaction"
    );
    ensure!(
        request.name == bound.name
            && request.registration_id == bound.registration_id
            && request.volume_id == bound.volume_id
            && request.file_id == bound.file_id
            && bound.disk_type == "dynamic_vhdx"
            && evidence.current == *bound,
        "Target changed"
    );
    ensure!(
        evidence.workloads.as_ref() == Some(&approval.workloads)
            && !approval.workloads.contains(&bound.name)
            && evidence.detached == Some(true),
        "Workloads changed or detachment unverified"
    );
    ensure!(
        evidence.handle.exclusive && evidence.handle.binding == *bound,
        "Exclusive handle unavailable"
    );
    Ok(())
}

#[derive(Default)]
struct Recorder {
    compact_calls: usize,
    handle: Option<*const Handle>,
}

impl Recorder {
    fn compact(&mut self, handle: &Handle) {
        self.compact_calls += 1;
        self.handle = Some(std::ptr::from_ref(handle));
    }
}

impl DispatchEvidence {
    // Model one endpoint-owned approval. Even a rejected attempt spends it.
    fn submit(&mut self, request: &Event, bound: &Binding, recorder: &mut Recorder) -> Result<()> {
        let result = validate_dispatch(request, bound, self);
        self.approval = None;
        result?;
        recorder.compact(&self.handle);
        Ok(())
    }
}

#[test]
fn reclaim_dispatch_guard() {
    let bound = Binding {
        name: "Ubuntu".into(),
        registration_id: "reg".into(),
        path: r"D:\Ubuntu\ext4.vhdx".into(),
        sid: "S-1-5-21-1".into(),
        volume_id: "vol".into(),
        file_id: 42,
        disk_type: "dynamic_vhdx".into(),
    };
    let event = Event::new(&bound, "op".into(), Action::Compact);
    let valid = DispatchEvidence {
        platform: FIXTURE,
        caller_sid: bound.sid.clone(),
        trusted_image: true,
        approval: Some(Approval {
            event: event.clone(),
            bound: bound.clone(),
            nonce: 17,
            workloads: vec![],
        }),
        nonce: 17,
        current: bound.clone(),
        workloads: Some(vec![]),
        detached: Some(true),
        handle: Handle {
            binding: bound.clone(),
            exclusive: true,
        },
    };
    let mut recorder = Recorder::default();
    let mut foreign_sid = valid.clone();
    foreign_sid.caller_sid.push('2');
    let mut replayed = valid.clone();
    replayed.approval = None;
    let mut swapped_image = valid.clone();
    swapped_image.trusted_image = false;
    let mut busy = valid.clone();
    busy.handle.exclusive = false;
    let mut changed_file = valid.clone();
    changed_file.handle.binding.file_id += 1;
    let mut unsupported = valid.clone();
    unsupported.platform = Platform::default();
    let mut active = valid.clone();
    active.workloads = Some(vec![bound.name.clone()]);
    active
        .approval
        .as_mut()
        .unwrap()
        .workloads
        .push(bound.name.clone());
    let mut restarted = valid.clone();
    restarted.workloads = Some(vec!["Ubuntu".into()]);
    assert!(validate_dispatch(&event, &bound, &valid).is_ok());
    for mut invalid in [
        foreign_sid,
        replayed,
        swapped_image,
        busy,
        changed_file,
        restarted,
        active,
        unsupported,
    ] {
        assert!(validate_dispatch(&event, &bound, &invalid).is_err());
        assert!(invalid.submit(&event, &bound, &mut recorder).is_err());
    }
    assert_eq!(recorder.compact_calls, 0);

    let mut stale = event.clone();
    stale.operation_id.push('2');
    let mut unauthorized = event.clone();
    unauthorized.authorized_stages.clear();
    assert!(valid.clone().submit(&stale, &bound, &mut recorder).is_err());
    // Even a matching approval cannot authorize a malformed pending event.
    let mut wrong_target = event.clone();
    wrong_target.file_id += 1;
    for request in [wrong_target, unauthorized, event.terminal(Phase::Completed)] {
        let mut invalid = valid.clone();
        invalid.approval.as_mut().unwrap().event = request.clone();
        assert!(invalid.submit(&request, &bound, &mut recorder).is_err());
    }
    let mut wrong_nonce = valid.clone();
    wrong_nonce.nonce += 1;
    let mut unknown = valid.clone();
    unknown.detached = None;
    let mut swapped = valid.clone();
    swapped.current.registration_id.push('2');
    for mut invalid in [wrong_nonce, unknown, swapped] {
        assert!(invalid.submit(&event, &bound, &mut recorder).is_err());
    }

    // A competing opener wins after the coordinator's last observation.
    let mut raced = valid.clone();
    assert!(validate_dispatch(&event, &bound, &raced).is_ok());
    raced.handle.exclusive = false;
    assert!(raced.submit(&event, &bound, &mut recorder).is_err());
    raced.handle.exclusive = true;
    assert!(raced.submit(&event, &bound, &mut recorder).is_err());
    assert_eq!(recorder.compact_calls, 0);

    let mut endpoint = valid;
    endpoint.submit(&event, &bound, &mut recorder).unwrap();
    assert_eq!(recorder.handle, Some(std::ptr::from_ref(&endpoint.handle)));
    assert!(endpoint.submit(&event, &bound, &mut recorder).is_err());
    assert_eq!(recorder.compact_calls, 1);
}
