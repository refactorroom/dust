use super::{
    transport::{Group, CANCELLED},
    wire::{Mode, Reply, Request, Selection, PROTOCOL, VERSION},
};
use anyhow::{ensure, Context, Result};
use dust::{CleanupPlan, DeleteMode, Preview};
use std::{
    collections::BTreeMap,
    sync::{atomic::Ordering, Arc},
};

pub(crate) type Key = (usize, u64);

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Selected {
    individual: bool,
    pub(super) bytes: u64,
}

pub(crate) struct Review {
    pub(super) native: CleanupPlan,
    pub(crate) groups: Vec<Group>,
    selected: BTreeMap<Key, Selected>,
    mode: DeleteMode,
    revision: Arc<()>,
    seq: u64,
    consumed: bool,
}

pub(crate) struct Ticket {
    revision: Arc<()>,
    pub(super) native: Preview,
    pub(super) selected: BTreeMap<Key, Selected>,
    // The preview sequence is also the helper's single-use revision.
    pub(super) seq: u64,
    bytes: Vec<u64>,
}

impl Ticket {
    pub(crate) fn bytes(&self, index: usize) -> u64 {
        self.bytes[index]
    }
    pub(crate) fn count(&self) -> usize {
        self.selected.len()
    }
    pub(crate) fn mode(&self) -> DeleteMode {
        self.native.mode()
    }
}

impl Review {
    pub(crate) fn new(mut native: CleanupPlan, groups: Vec<Group>) -> Self {
        // Native-only defaults must never silently join a distribution cleanup.
        for i in 0..native.items().len() {
            native.select(i, false, false).expect("existing native row");
        }
        let selected = BTreeMap::new();
        Self {
            native,
            groups,
            selected,
            mode: DeleteMode::Trash,
            revision: Arc::new(()),
            seq: 1,
            consumed: false,
        }
    }
    pub(crate) fn cancelled(&self) -> bool {
        CANCELLED.load(Ordering::Relaxed)
    }
    pub(crate) fn selected(&self, key: Key) -> bool {
        self.selected.contains_key(&key)
    }
    pub(crate) fn set_mode(&mut self, mode: DeleteMode) {
        if self.mode == mode {
            return;
        }
        self.revision = Arc::new(());
        self.native.set_mode(mode);
        self.mode = mode;
        for (i, g) in self.groups.iter().enumerate() {
            for row in &g.rows {
                if row.individual {
                    self.selected.remove(&(i, row.id));
                }
            }
        }
    }
    pub(crate) fn toggle(&mut self, key: Key) {
        self.select(key, !self.selected(key), true)
    }
    pub(crate) fn bulk(&mut self, keys: &[Key], value: bool) {
        for &key in keys {
            self.select(key, value, false);
        }
    }
    fn select(&mut self, key: Key, value: bool, individual: bool) {
        let (i, id) = key;
        let Some(row) = self.groups[i].rows.iter().find(|r| r.id == id) else {
            return;
        };
        if self.selected(key) == value
            || (value && (!row.eligible || (row.individual && !individual)))
        {
            return;
        }
        if i == 0
            && self
                .native
                .select(id as usize - 1, value, individual)
                .is_err()
        {
            return;
        }
        self.revision = Arc::new(());
        if value {
            let Some(bytes) = row.logical_bytes else {
                return;
            };
            self.selected.insert(key, Selected { individual, bytes });
        } else {
            self.selected.remove(&key);
        }
    }

    pub(crate) fn preview(&mut self) -> Result<Ticket> {
        ensure!(!self.consumed, "Review already consumed");
        self.seq += 1;
        let seq = self.seq;
        let native = self.native.preview();
        let mut bytes = vec![0; self.groups.len()];
        bytes[0] = native.bytes();
        for (i, g) in self.groups.iter_mut().enumerate().skip(1) {
            let mut selected = Vec::new();
            let mut expected = 0u64;
            for (&(_, id), row) in self.selected.range((i, 0)..=(i, u64::MAX)) {
                expected = expected
                    .checked_add(row.bytes)
                    .context("WSL selection size overflow")?;
                selected.push(Selection {
                    id,
                    individual: row.individual,
                });
            }
            if selected.is_empty() {
                continue;
            }
            let mode = match self.mode {
                DeleteMode::Trash => Mode::Trash,
                DeleteMode::Permanent => Mode::Permanent,
                DeleteMode::DryRun => Mode::DryRun,
            };
            let session = g.session.as_mut().context("Missing reviewed WSL session")?;
            let reply = session
                .exchange(Request::Preview {
                    protocol: PROTOCOL,
                    version: VERSION.into(),
                    seq,
                    mode,
                    selected,
                })
                .with_context(|| format!("Preview failed for {}", g.environment))?;
            match reply {
                Reply::Preview { bytes: total, .. } => {
                    ensure!(
                        total == expected,
                        "Mismatched preview size for {}",
                        g.environment
                    );
                    bytes[i] = total;
                }
                Reply::Error { message, .. } => anyhow::bail!("{}: {message}", g.environment),
                _ => anyhow::bail!("Unexpected preview reply from {}", g.environment),
            }
        }
        ensure!(!self.cancelled(), "Review canceled");
        Ok(Ticket {
            revision: self.revision.clone(),
            seq,
            native,
            selected: self.selected.clone(),
            bytes,
        })
    }
    pub(super) fn consume(&mut self, ticket: &Ticket) -> bool {
        if !self.current(ticket) || ticket.mode() == DeleteMode::DryRun {
            return false;
        }
        self.consumed = true;
        true
    }
    pub(crate) fn current(&self, t: &Ticket) -> bool {
        !self.consumed
            && Arc::ptr_eq(&self.revision, &t.revision)
            && self.seq == t.seq
            && self.mode == t.mode()
            && self.selected == t.selected
    }
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::wsl::wire::Row;
    use dust::Plan;

    pub(crate) fn fixture() -> Review {
        let mut groups = vec![Group::new("Windows")];
        for name in ["Ubuntu", "Debian"] {
            let mut g = Group::new(name);
            for id in 1..=3 {
                let (provider, recovery) = match id {
                    1 => ("cargo", dust::Recovery::Downloadable),
                    2 => ("playwright", dust::Recovery::Expensive),
                    _ => ("pip", dust::Recovery::Unknown),
                };
                g.rows.push(Row {
                    id,
                    path: format!("/home/cache/{id}"),
                    provider: provider.into(),
                    logical_bytes: Some(id * 10),
                    complete: true,
                    eligible: id != 3,
                    individual: id == 2,
                    impact: recovery.impact().into(),
                });
            }
            groups.push(g);
        }
        Review::new(Plan::default().review(DeleteMode::Trash), groups)
    }

    #[cfg(unix)]
    pub(crate) fn with_session(log: &std::path::Path) -> Review {
        with_preview(log, 10)
    }

    #[cfg(unix)]
    pub(crate) fn with_preview(log: &std::path::Path, bytes: u64) -> Review {
        let mut review = fixture();
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args([
                "-c",
                r#"while read -r request; do
          printf '%s\n' "$request" >> "$LOG"
          echo "$REPLY"
        done"#,
            ])
            .env("LOG", log)
            .env(
                "REPLY",
                serde_json::to_string(&Reply::Preview {
                    protocol: PROTOCOL,
                    version: VERSION.into(),
                    seq: 2,
                    revision: 2,
                    bytes,
                })
                .unwrap(),
            );
        review.groups[1].session = Some(crate::wsl::transport::Session::spawn(command).unwrap());
        review
    }

    #[cfg(unix)]
    #[test]
    fn wsl_preview_rejects_inconsistent_bytes() {
        let log = tempfile::NamedTempFile::new().unwrap();
        let mut review = with_session(log.path());
        review.groups[1].rows[0].logical_bytes = Some(9);
        review.toggle((1, 1));
        assert!(review.preview().is_err());
    }

    #[test]
    fn wsl_review_revision() {
        let mut review = fixture();
        let selected_wsl = review.selected.len();
        assert_eq!(selected_wsl, 0);
        let old_ticket = review.preview().unwrap();
        review.set_mode(DeleteMode::Permanent);
        review.set_mode(DeleteMode::Trash);
        assert!(!review.current(&old_ticket));
        let old_ticket = review.preview().unwrap();
        let expensive = (1, 2);
        let blocked = (1, 3);
        review.bulk(&[(1, 1), expensive, blocked], true);
        let bulk: Vec<_> = review.selected.keys().copied().collect();
        assert!(!bulk.contains(&expensive));
        assert!(!bulk.contains(&blocked));
        assert_eq!(bulk, [(1, 1)]);
        review.toggle((1, 1));
        assert!(!review.current(&old_ticket));
        review.toggle(expensive);
        assert!(review.selected[&expensive].individual);
        review.set_mode(DeleteMode::Permanent);
        assert!(review.selected.is_empty());
    }
}
