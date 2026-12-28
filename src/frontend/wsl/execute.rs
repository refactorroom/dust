use super::{
    review::{Review, Ticket},
    transport::{Group, Session},
    wire::{display_text, Reply, Request, Status, PROTOCOL, VERSION},
};
use anyhow::{ensure, Context, Result};
use dust::DeleteMode;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Debug)]
pub(super) struct Outcome {
    pub environment: String,
    pub id: u64,
    pub provider: String,
    pub path: String,
    pub mode: DeleteMode,
    pub status: &'static str,
    pub logical_bytes: u64,
    pub reason: String,
    pub attempted: bool,
    pub run_complete: bool,
}

impl Outcome {
    fn acknowledge(&mut self, status: Status, logical_bytes: u64, reason: String) {
        self.status = match status {
            Status::Completed => "completed",
            Status::Skipped => "skipped",
            Status::Failed => "failed",
            Status::Canceled => "canceled",
        };
        self.logical_bytes = logical_bytes;
        self.reason = reason;
        self.attempted = matches!(status, Status::Completed | Status::Failed) || logical_bytes > 0;
    }
}

// Session::drop kills and waits for the helper, even on a lost reply.
// Move the session into a scope nested inside the lease lifetime.
fn with_session_lease<S>(
    session: S,
    _lease: impl Sized,
    dispatch: impl FnOnce(&mut S) -> Result<()>,
) -> Result<()> {
    let mut session = session;
    dispatch(&mut session)
}

pub(super) fn execute(review: &mut Review, ticket: Ticket, cancel: &AtomicBool) -> Vec<Outcome> {
    let mut dispatch = review.consume(&ticket);
    let mut results = Vec::with_capacity(ticket.count());
    for (index, group) in review.groups.iter_mut().enumerate() {
        let mut items = pending(group, index, &ticket);
        if items.is_empty() {
            continue;
        }
        if dispatch && !cancel.load(Ordering::Relaxed) {
            let result = if index == 0 {
                review
                    .native
                    .confirm(&ticket.native)
                    .map_err(anyhow::Error::msg)
                    .map(|confirmed| {
                        let mut rows = items.iter_mut();
                        confirmed.execute_observed(cancel, |result, bytes| {
                            let (status, reason) = Status::from_result(result);
                            rows.next()
                                .expect("confirmed native row")
                                .acknowledge(status, bytes, reason);
                        })
                    })
            } else {
                // Consume the very same session that retained the preview.
                group
                    .session
                    .take()
                    .context("Missing reviewed WSL session")
                    .and_then(|session| {
                        #[cfg(windows)]
                        let lease =
                            super::maintenance::cleanup(&session.registration, &group.environment)?;
                        #[cfg(not(windows))]
                        let lease = ();
                        with_session_lease(session, lease, |session| {
                            session.verify(&group.environment)?;
                            remote(session, &ticket, index, &mut items, cancel)
                        })
                    })
            };
            if let Err(error) = result {
                dispatch = false;
                let submitted = items.iter().any(|item| item.status == "indeterminate");
                for item in &mut items {
                    if !submitted {
                        item.status = "skipped";
                    }
                    if !submitted || item.status == "indeterminate" {
                        item.reason = display_text(&error.to_string());
                    }
                }
            }
        }
        results.extend(items);
    }
    let complete = review.groups.iter().all(Group::complete)
        && results.iter().all(|item| item.status == "completed");
    for item in &mut results {
        item.run_complete = complete;
    }
    results
}

fn pending(group: &Group, index: usize, ticket: &Ticket) -> Vec<Outcome> {
    let environment = if index == 0 {
        "Windows".into()
    } else {
        format!("WSL {}", group.environment)
    };
    let mut items: Vec<_> = group
        .rows
        .iter()
        .filter(|row| ticket.selected.contains_key(&(index, row.id)))
        .map(|row| Outcome {
            environment: environment.clone(),
            id: row.id,
            provider: row.provider.clone(),
            path: row.path.clone(),
            mode: ticket.mode(),
            status: "canceled",
            logical_bytes: 0,
            attempted: false,
            run_complete: false,
            reason: "Review expired or execution stopped before dispatch".into(),
        })
        .collect();
    items.sort_by_key(|item| item.id);
    items
}

fn remote(
    session: &Session,
    ticket: &Ticket,
    index: usize,
    items: &mut [Outcome],
    cancel: &AtomicBool,
) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    let seq = ticket.seq + 1;
    session.send(Request::Execute {
        protocol: PROTOCOL,
        version: VERSION.into(),
        seq,
        revision: ticket.seq,
    })?;
    // Once submitted, every row in this request may have run. Only replace
    // this status with a matching, individually acknowledged outcome.
    for item in items.iter_mut() {
        item.status = "indeterminate";
        item.attempted = true;
    }
    let mut canceled = None;
    for pos in 0..items.len() {
        let reply = session.receive(seq, || {
            if let Some(start) = canceled {
                ensure!(
                    Instant::now().duration_since(start) < Duration::from_secs(10),
                    "No reply after cancellation"
                );
            } else if cancel.load(Ordering::Relaxed) {
                session.send(Request::Cancel {
                    protocol: PROTOCOL,
                    version: VERSION.into(),
                    seq: seq + 1,
                })?;
                canceled = Some(Instant::now());
            }
            Ok(())
        })?;
        match reply {
            Reply::Outcome {
                id,
                status,
                logical_bytes,
                reason,
                ..
            } => {
                let expected = ticket.selected[&(index, items[pos].id)].bytes;
                let valid_bytes = match status {
                    Status::Completed => logical_bytes == expected,
                    Status::Failed | Status::Canceled if ticket.mode() == DeleteMode::Permanent => {
                        logical_bytes <= expected
                    }
                    _ => logical_bytes == 0,
                };
                ensure!(
                    id == items[pos].id && valid_bytes,
                    "Unexpected WSL acknowledgement"
                );
                items[pos].acknowledge(status, logical_bytes, reason);
            }
            Reply::Error { message, .. } if pos == 0 => {
                for item in items {
                    item.acknowledge(Status::Skipped, 0, message.clone());
                }
                return Ok(());
            }
            _ => anyhow::bail!("Unexpected WSL execution reply"),
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::wsl::{
        review::tests::fixture,
        transport::{Group, Session},
    };
    use std::{fs, path::Path, process::Command};

    #[test]
    fn reclaim_journal_session_teardown_on_error() {
        use std::cell::RefCell;
        struct Probe<'a>(&'static str, &'a RefCell<Vec<&'static str>>);
        impl Drop for Probe<'_> {
            fn drop(&mut self) {
                self.1.borrow_mut().push(self.0);
            }
        }
        let order = RefCell::new(Vec::new());
        let result = with_session_lease(Probe("session", &order), Probe("lease", &order), |_| {
            anyhow::bail!("disconnected")
        });
        assert!(result.is_err());
        assert_eq!(*order.borrow(), ["session", "lease"]);
    }

    fn fake(log: &Path, ack: bool, replacement: &Path) -> Session {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", r#"
            echo launch >> "$LOG"
            read -r request
            echo "$PREVIEW"
            read -r request || exit 0
            echo "$request" >> "$LOG"
            if [ "$ACK" = yes ]; then
                echo "$OUTCOME"
            else
                echo recreated > "$FILE"
            fi
        "#])
        .env("LOG", log)
        .env("ACK", if ack { "yes" } else { "no" })
        .env("FILE", replacement)
        .env("PREVIEW", serde_json::json!({"kind":"preview","protocol":1,"version":env!("CARGO_PKG_VERSION"),"seq":2,"revision":2,"bytes":10}).to_string())
        .env("OUTCOME", serde_json::json!({"kind":"outcome","protocol":1,"version":env!("CARGO_PKG_VERSION"),"seq":3,"id":1,"status":"completed","logical_bytes":10,"reason":"moved"}).to_string());
        Session::spawn(command).unwrap()
    }

    #[test]
    fn wsl_lost_ack() {
        let mut review = fixture();
        let mut last = Group::new("Fedora");
        last.rows = review.groups[1].rows.clone();
        review.groups.push(last);
        let tmp = tempfile::tempdir().unwrap();
        let replacement = tmp.path().join("replacement");
        for index in 1..=3 {
            review.groups[index].session = Some(fake(
                &tmp.path().join(index.to_string()),
                index == 1,
                &replacement,
            ));
            review.toggle((index, 1));
        }
        let ticket = review.preview().unwrap();
        let items = execute(&mut review, ticket, &false.into());
        let statuses: Vec<_> = items.iter().map(|o| o.status).collect();
        let debian = fs::read_to_string(tmp.path().join("2")).unwrap();
        let debian_execute_count = debian.matches("execute").count();
        let relaunches = debian.matches("launch").count() - 1;
        assert_eq!(statuses, ["completed", "indeterminate", "canceled"]);
        assert_eq!(debian_execute_count, 1);
        assert_eq!(relaunches, 0);
        assert!(replacement.exists());
        assert!(!fs::read_to_string(tmp.path().join("3"))
            .unwrap()
            .contains("execute"));
        assert!(review.preview().is_err());
    }

    #[test]
    fn wsl_execute_rechecks_ticket_and_session() {
        let tmp = tempfile::tempdir().unwrap();
        for case in ["stale", "stopped", "canceled"] {
            let log = tmp.path().join(case);
            let mut review = crate::wsl::review::tests::with_session(&log);
            review.toggle((1, 1));
            let ticket = review.preview().unwrap();
            if case == "stale" {
                review.toggle((1, 1));
            }
            if case == "stopped" {
                review.groups[1].session.take();
            }
            let items = execute(&mut review, ticket, &AtomicBool::new(case == "canceled"));
            assert_eq!(
                items[0].status,
                if case == "stopped" {
                    "skipped"
                } else {
                    "canceled"
                }
            );
            assert!(!items[0].attempted);
            assert!(!fs::read_to_string(log).unwrap().contains("execute"));
        }
    }

    #[test]
    fn wsl_execute_checks_bytes_per_row() {
        for (status, bytes, expected) in [
            ("completed", 19, "indeterminate"),
            ("failed", 7, "failed"),
            ("completed", 20, "completed"),
        ] {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", r#"read -r preview
                echo "$PREVIEW"
                read -r execute
                echo "$FIRST"
                echo "$SECOND""#])
                .env("PREVIEW", serde_json::json!({"kind":"preview","protocol":1,"version":VERSION,"seq":2,"revision":2,"bytes":30}).to_string());
            for (name, id, status, bytes) in
                [("FIRST", 1, "completed", 10), ("SECOND", 2, status, bytes)]
            {
                command.env(name, serde_json::json!({"kind":"outcome","protocol":1,"version":VERSION,"seq":3,"id":id,"status":status,"logical_bytes":bytes,"reason":""}).to_string());
            }
            let mut review = fixture();
            review.set_mode(DeleteMode::Permanent);
            review.groups[1].session = Some(Session::spawn(command).unwrap());
            review.toggle((1, 1));
            review.toggle((1, 2));
            let ticket = review.preview().unwrap();
            let items = execute(&mut review, ticket, &false.into());
            assert_eq!(items[0].status, "completed");
            assert_eq!(items[1].status, expected);
            if expected == "failed" {
                assert_eq!(items[1].logical_bytes, bytes);
            }
        }
    }

    #[test]
    fn wsl_execute_cancel_during_stream() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("dispatched");
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                r#"
            read -r preview
            echo "$PREVIEW"
            read -r execute
            echo "$FIRST"
            echo started > "$MARKER"
            read -r cancel
            case "$cancel" in *cancel*) echo "$SECOND";; esac
        "#,
            ])
            .env("MARKER", &marker)
            .env(
                "PREVIEW",
                serde_json::to_string(&Reply::Preview {
                    protocol: PROTOCOL,
                    version: VERSION.into(),
                    seq: 2,
                    revision: 2,
                    bytes: 30,
                })
                .unwrap(),
            );
        for (key, id, status, logical_bytes) in [
            ("FIRST", 1, Status::Completed, 10),
            ("SECOND", 2, Status::Canceled, 0),
        ] {
            command.env(
                key,
                serde_json::to_string(&Reply::Outcome {
                    protocol: PROTOCOL,
                    version: VERSION.into(),
                    seq: 3,
                    id,
                    status,
                    logical_bytes,
                    reason: String::new(),
                })
                .unwrap(),
            );
        }
        let mut review = fixture();
        review.groups[1].session = Some(Session::spawn(command).unwrap());
        review.toggle((1, 1));
        review.toggle((1, 2));
        let ticket = review.preview().unwrap();
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let start = Instant::now();
                while !marker.exists() && start.elapsed() < Duration::from_secs(5) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                cancel.store(true, Ordering::Relaxed);
            });
            let items = execute(&mut review, ticket, &cancel);
            assert_eq!((items[0].status, items[0].logical_bytes), ("completed", 10));
            assert_eq!(items[1].status, "canceled");
        });
    }
}
