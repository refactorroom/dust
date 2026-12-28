//! A receipt-only view. The UI sends Dust selected IDs, never filesystem paths.
use std::{collections::HashSet, path::Path, sync::mpsc};

use dust::trash_review::{self, Inventory, Item, Report, Review};
use eframe::egui;

use crate::app::{display, format_bytes};

const CONFIRM: &str = "DELETE SELECTED";

#[derive(Default)]
pub(crate) struct Trash {
    inventory: Option<Inventory>,
    selected: HashSet<String>,
    review: Option<Review>,
    consent: Consent,
    worker: Option<Worker>,
    result: Option<Report>,
    error: Option<String>,
}

#[derive(Default)]
struct Consent {
    phrase: String,
    focus_cancel: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Job {
    List,
    Preview,
    Delete,
}

enum Reply {
    Inventory(Inventory),
    Preview(Review),
    Deleted(Report),
}

struct Worker {
    job: Job,
    rx: mpsc::Receiver<Result<Reply, String>>,
}

impl Trash {
    pub(crate) fn busy(&self) -> bool {
        self.worker.is_some() || self.review.is_some()
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        job: Job,
        task: impl FnOnce() -> Result<Reply, String> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        self.error = None;
        let (tx, rx) = mpsc::channel();
        self.worker = Some(Worker { job, rx });
        let ctx = ctx.clone();
        ctx.request_repaint();
        std::thread::spawn(move || {
            let _ = tx.send(task());
            ctx.request_repaint();
        });
    }

    pub(crate) fn refresh(&mut self, ctx: &egui::Context) {
        if !self.busy() {
            self.inventory = None;
            self.selected.clear();
            self.start(ctx, Job::List, || {
                trash_review::list().map(Reply::Inventory)
            });
        }
    }

    fn selection(&self) -> impl Iterator<Item = &Item> {
        self.inventory
            .iter()
            .flat_map(|inventory| &inventory.items)
            .filter(|item| self.selected.contains(&item.id))
    }

    // A changed path, time or size requires a new selection even when the
    // receipt ID still exists. Dust returns the items in the requested order.
    fn matches_selection(&self, items: &[Item]) -> bool {
        !items.is_empty() && items.len() == self.selected.len() && self.selection().eq(items)
    }

    fn preview(&mut self, ctx: &egui::Context) {
        if self.selected.is_empty() || self.busy() {
            return;
        }
        let ids: Vec<_> = self.selection().map(|item| item.id.clone()).collect();
        if ids.len() != self.selected.len() {
            self.error = Some("The selection has changed. Refresh Trash and select again.".into());
            return;
        }
        self.start(ctx, Job::Preview, move || {
            trash_review::preview(&ids).map(Reply::Preview)
        });
    }

    fn confirm(&mut self, ctx: &egui::Context) {
        let consent = std::mem::take(&mut self.consent);
        let Some(review) = self.review.take() else {
            return;
        };
        if consent.phrase != CONFIRM || !self.matches_selection(review.items()) {
            self.error = Some("Selection changed. Review the items again.".into());
            return;
        }
        self.selected.clear();
        self.inventory = None;
        self.result = None;
        // This worker owns the only review. It cannot be reused by a second click.
        self.start(ctx, Job::Delete, move || {
            review.confirm().map(Reply::Deleted)
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(worker) = &self.worker else { return };
        let response = match worker.rx.try_recv() {
            Ok(response) => response,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Worker stopped. Refresh Trash to check the current state.".into())
            }
        };
        self.worker = None;
        match response {
            Ok(Reply::Inventory(inventory)) => self.inventory = Some(inventory),
            Ok(Reply::Preview(review)) if self.matches_selection(review.items()) => {
                self.consent = Consent {
                    focus_cancel: true,
                    ..Consent::default()
                };
                self.review = Some(review);
            }
            Ok(Reply::Preview(_)) => {
                self.error =
                    Some("The selection has changed. Refresh Trash and select again.".into());
            }
            Ok(Reply::Deleted(report)) => {
                self.result = Some(report);
                self.refresh(ctx);
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context) {
        self.poll(ctx);
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if let Some(job) = self.worker.as_ref().map(|worker| worker.job) {
            let deleting = job == Job::Delete;
            if deleting && ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
            let mut cancel = false;
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.spinner();
                    ui.heading(match job {
                        Job::List => "Checking Dust receipts…",
                        Job::Preview => "Verifying selected items…",
                        Job::Delete => "Deleting selected items and measuring free space…",
                    });
                    if !deleting {
                        cancel = escape || ui.button("Cancel (Esc)").clicked();
                    }
                });
                // A large receipt inventory can take time. Show the measurement
                // immediately while the remaining items are being rechecked.
                if job == Job::List {
                    egui::ScrollArea::vertical()
                        .id_salt("trash_pending")
                        .show(ui, |ui| {
                            self.show_result(ui);
                        });
                }
            });
            if cancel {
                // Dropping the receiver discards any pending read-only response.
                self.worker = None;
            }
            return;
        }

        if let Some(review) = &self.review {
            let action = review_ui(ctx, review.items(), &mut self.consent);
            if action == Decision::Cancel {
                self.consent = Consent::default();
                self.review = None;
            } else if action == Decision::Delete {
                self.confirm(ctx);
            }
            return;
        }

        let mut refresh =
            ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(egui::Key::R));
        let mut preview = false;
        egui::TopBottomPanel::bottom("trash_actions").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let count = self.selected.len();
                ui.strong(format!("{count} selected"));
                if count > 0 {
                    ui.label(logical_size(self.selection()));
                }
                if count > 0 && ui.button("Clear selection").clicked() {
                    self.selected.clear();
                }
                preview = ui
                    .add_enabled(
                        !self.selected.is_empty(),
                        egui::Button::new("Review permanent deletion…"),
                    )
                    .clicked();
            });
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.heading(if cfg!(windows) {
                    "Recycle Bin"
                } else {
                    "Trash"
                });
                refresh |= ui.button("Refresh (Ctrl+R)").clicked();
            });
            ui.label("Only items moved by Dust with a verified receipt appear here.");
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .id_salt("trash_items")
                .show(ui, |ui| {
                    self.show_result(ui);
                    if let Some(message) = &self.error {
                        ui.strong(display(message));
                    }
                    if let Some(inventory) = &self.inventory {
                        for warning in &inventory.warnings {
                            ui.label(display(warning));
                        }
                        if inventory.items.is_empty() {
                            ui.add_space(16.0);
                            ui.label("No verified Dust items are available.");
                        }
                        for item in &inventory.items {
                            let was_selected = self.selected.contains(&item.id);
                            let mut checked = was_selected;
                            item_ui(ui, item, Some(&mut checked));
                            if checked && !was_selected {
                                self.selected.insert(item.id.clone());
                            } else if !checked && was_selected {
                                self.selected.remove(&item.id);
                            }
                        }
                    }
                });
        });
        if refresh {
            self.refresh(ctx);
        } else if preview {
            self.preview(ctx);
        }
    }

    fn show_result(&mut self, ui: &mut egui::Ui) {
        if let Some(report) = &self.result {
            if result_ui(ui, report) {
                self.result = None;
            }
            ui.add_space(8.0);
        }
    }
}

fn logical_size<'a>(items: impl Iterator<Item = &'a Item>) -> String {
    let size = items.map(|item| item.bytes).fold(0u64, u64::saturating_add);
    format!("{} logical size", format_bytes(size))
}

fn item_ui(ui: &mut egui::Ui, item: &Item, checked: Option<&mut bool>) {
    ui.push_id(&item.id, |ui| {
        ui.group(|ui| {
            ui.set_width(ui.available_width());
            let name = Path::new(&item.source)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&item.source);
            ui.horizontal_wrapped(|ui| {
                if let Some(checked) = checked {
                    ui.checkbox(checked, egui::RichText::new(display(name)).strong());
                } else {
                    ui.strong(display(name));
                }
                ui.label(format!("{} logical", format_bytes(item.bytes)));
                ui.weak(dust::format_unix_utc(item.timestamp_unix));
            });
            ui.label(format!("Original · {}", display(&item.source)));
            ui.small(format!("Moved to · {}", display(&item.trashed)));
            ui.small(format!("Receipt · {}", display(&item.id)));
        });
    });
}

#[derive(PartialEq, Debug)]
enum Decision {
    Wait,
    Cancel,
    Delete,
}

fn review_ui(ctx: &egui::Context, items: &[Item], consent: &mut Consent) -> Decision {
    let mut cancel = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let mut delete = false;
    egui::CentralPanel::default().show(ctx, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("trash_review")
            .show(ui, |ui| {
                ui.add_space(8.0);
                ui.heading("Permanently delete the selected items?");
                ui.strong("This erases the listed copies from Trash. They cannot be restored.");
                ui.label("Dust will measure available disk space before and after deletion.");
                ui.add_space(8.0);
                ui.strong(format!(
                    "{} selected · {}",
                    items.len(),
                    logical_size(items.iter())
                ));
                for item in items {
                    item_ui(ui, item, None);
                }
                ui.add_space(8.0);
                ui.label(format!("Type {CONFIRM} to enable permanent deletion."));
                ui.text_edit_singleline(&mut consent.phrase);
                ui.horizontal_wrapped(|ui| {
                    let back = ui.button("Cancel (Esc)");
                    if std::mem::take(&mut consent.focus_cancel) {
                        back.request_focus();
                    }
                    cancel |= back.clicked();
                    let warning = ui.visuals().error_fg_color;
                    delete = ui
                        .add_enabled(
                            !items.is_empty() && consent.phrase == CONFIRM,
                            egui::Button::new(
                                egui::RichText::new("Permanently delete").color(warning),
                            ),
                        )
                        .clicked();
                });
            });
    });
    if cancel {
        Decision::Cancel
    } else if delete {
        Decision::Delete
    } else {
        Decision::Wait
    }
}

fn change(before: Option<u64>, after: Option<u64>) -> String {
    match (before, after) {
        (Some(b), Some(a)) if a > b => format!("+{}", format_bytes(a - b)),
        (Some(b), Some(a)) if a < b => format!("-{}", format_bytes(b - a)),
        (Some(_), Some(_)) => "0 B".into(),
        _ => "Unknown".into(),
    }
}

fn result_ui(ui: &mut egui::Ui, report: &Report) -> bool {
    let mut dismiss = false;
    ui.group(|ui| {
        ui.set_width(ui.available_width());
        let count = report
            .outcomes
            .iter()
            .filter(|o| o.status == "deleted")
            .count();
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!(
                "Last deletion · {count} of {} deleted",
                report.outcomes.len()
            ));
            dismiss = ui.small_button("Dismiss").clicked();
        });
        let amount = |b: Option<u64>| b.map(format_bytes).unwrap_or_else(|| "Unknown".into());
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!(
                "Free space change · {}",
                change(report.before, report.after)
            ));
            ui.label(format!("Before · {}", amount(report.before)));
            ui.label(format!("After · {}", amount(report.after)));
        });
        ui.weak("Other disk activity and delays in freeing space can affect this measurement.");
        for outcome in &report.outcomes {
            ui.separator();
            ui.label(format!(
                "{} · {}",
                display(&outcome.status),
                display(&outcome.source)
            ));
            ui.small(format!("Receipt · {}", display(&outcome.id)));
            if !outcome.message.is_empty() {
                ui.small(display(&outcome.message));
            }
        }
    });
    dismiss
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> Item {
        Item {
            id: id.into(),
            source: "/work/ไทย/target".into(),
            trashed: format!("/trash/{id}"),
            timestamp_unix: 1_700_000_000,
            bytes: 2048,
        }
    }

    #[test]
    fn preview_must_match_a_nonempty_set_of_distinct_receipts() {
        let tab = Trash {
            inventory: Some(Inventory {
                items: vec![item("a"), item("b"), item("c")],
                warnings: vec![],
            }),
            selected: HashSet::from(["a".to_owned(), "b".to_owned()]),
            ..Trash::default()
        };
        assert!(tab.matches_selection(&[item("a"), item("b")]));
        assert!(!Trash::default().matches_selection(&[]));
        assert!(!tab.matches_selection(&[item("a")]));
        assert!(!tab.matches_selection(&[item("b"), item("b")]));
        assert!(!tab.matches_selection(&[item("a"), item("c")]));
        let mut changed = item("b");
        changed.bytes += 1;
        assert!(!tab.matches_selection(&[item("a"), changed]));
    }

    #[test]
    fn measured_change_is_signed_and_missing_samples_stay_unknown() {
        assert_eq!(change(Some(12), Some(1024 + 12)), "+1.0 KiB");
        assert_eq!(change(Some(512), Some(420)), "-92 B");
        assert_eq!(change(Some(55), Some(55)), "0 B");
        assert_eq!(change(None, Some(56)), "Unknown");
        assert_eq!(change(Some(36), None), "Unknown");
    }

    #[test]
    fn review_starts_on_cancel_and_enter_never_submits_the_phrase() {
        for key in [egui::Key::Enter, egui::Key::Escape] {
            let ctx = egui::Context::default();
            let mut consent = Consent {
                focus_cancel: true,
                ..Consent::default()
            };
            let mut decision = Decision::Wait;
            let items = [item("unique")];
            let _ = ctx.run(Default::default(), |ctx| {
                decision = review_ui(ctx, &items, &mut consent);
            });
            assert_eq!(decision, Decision::Wait);
            assert!(consent.phrase.is_empty());
            let raw = egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                decision = review_ui(ctx, &items, &mut consent);
            });
            assert_eq!(decision, Decision::Cancel);
        }
    }

    #[test]
    fn deletion_button_accepts_only_the_exact_phrase() {
        for phrase in ["", "yes", "DELETE SELECTED ", "DELETE SELECTED"] {
            let ctx = egui::Context::default();
            let mut consent = Consent {
                phrase: phrase.into(),
                focus_cancel: true,
            };
            let items = [item("receipt")];
            let mut decision = Decision::Wait;
            let mut draw = |ctx: &egui::Context| {
                decision = review_ui(ctx, &items, &mut consent);
            };
            let frame = ctx.run(Default::default(), &mut draw);
            let pos = frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "Permanently delete" => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .unwrap();
            for pressed in [true, false] {
                let input = egui::RawInput {
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            pressed,
                            button: egui::PointerButton::Primary,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                };
                let _ = ctx.run(input, &mut draw);
            }
            assert_eq!(
                decision == Decision::Delete,
                phrase == CONFIRM,
                "{phrase:?}"
            );
        }
    }

    #[test]
    fn inventory_starts_unchecked_and_shows_only_received_items() {
        let ctx = egui::Context::default();
        let mut tab = Trash {
            inventory: Some(Inventory {
                items: vec![item("unique")],
                warnings: vec!["Stale receipt".into()],
            }),
            ..Trash::default()
        };
        let frame = ctx.run(Default::default(), |ctx| tab.show(ctx));
        let visible = |needle: &str| {
            frame.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains(needle))
            })
        };
        assert!(visible("0 selected") && visible("/work/ไทย/target"));
        assert!(visible("/trash/unique") && visible("Stale receipt"));
        tab.preview(&ctx);
        assert!(tab.selected.is_empty() && !tab.busy());
    }
}
