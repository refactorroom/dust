//! An explicit, session-only scope, independent of the Project Explorer's saved roots.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};

use dust::worktrees::{self, Outcome, Report, Review, Summary, Worktree};
use eframe::egui;

use crate::app::{display, format_bytes};

#[derive(Default)]
pub(crate) struct Worktrees {
    roots: Vec<PathBuf>,
    input: String,
    minimum_days: u64,
    bases: HashMap<String, String>,
    report: Option<Report>,
    worker: Option<Worker>,
    review: Option<Box<Review>>,
    consent: Consent,
    message: Option<String>,
    outcomes: Vec<Outcome>,
}

#[derive(Clone, Copy, PartialEq)]
enum Job {
    Scan,
    Preview,
    Execute,
}

enum Reply {
    Inventory(Report),
    Preview(Box<Review>),
    Results(Vec<Outcome>),
}

struct Worker {
    job: Job,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<Reply, String>>,
}

#[derive(Default)]
struct Consent {
    idle: bool,
    unmerged: bool,
    focus_cancel: bool,
}

impl Consent {
    fn allows(&self, summary: &Summary) -> bool {
        match summary.action.as_str() {
            "remove" => {
                self.idle
                    && (!summary.unmerged || self.unmerged)
                    && summary.branch.is_some()
                    && summary.base.is_some()
                    && summary.base_head.is_some()
                    && summary.branch != summary.base
            }
            "build" | "dependency" => !summary.unmerged && summary.targets.len() == 1,
            _ => false,
        }
    }
}

struct Selection {
    path: PathBuf,
    action: String,
    targets: Vec<PathBuf>,
    base: Option<String>,
}

impl Worktrees {
    pub(crate) fn busy(&self) -> bool {
        self.review.is_some() || self.worker.is_some()
    }

    fn reset_scope(&mut self) {
        self.report = None;
        self.minimum_days = 0;
        self.bases.clear();
        self.message = None;
    }

    fn add_roots(&mut self, folders: Vec<PathBuf>) {
        for folder in folders {
            if !self.roots.contains(&folder) {
                self.roots.push(folder);
                self.reset_scope();
            }
        }
    }

    // There is only one outstanding request. A worker owns the one-use Review
    // during execution so repeated keyboard or pointer events cannot reuse it.
    fn start(
        &mut self,
        ctx: &egui::Context,
        job: Job,
        run: impl FnOnce(&AtomicBool) -> Result<Reply, String> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        let ctx = ctx.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        self.worker = Some(Worker {
            job,
            cancel: Arc::clone(&cancel),
            rx,
        });
        self.message = None;
        ctx.request_repaint();
        std::thread::spawn(move || {
            let _ = tx.send(run(&cancel));
            ctx.request_repaint();
        });
    }

    fn scan(&mut self, ctx: &egui::Context) {
        if self.busy() || self.roots.is_empty() {
            return;
        }
        self.reset_scope();
        let roots = self.roots.clone();
        self.start(ctx, Job::Scan, move |cancel| {
            worktrees::scan(&roots, None, cancel).map(Reply::Inventory)
        });
    }

    fn preview(&mut self, ctx: &egui::Context, selection: Selection) {
        self.start(ctx, Job::Preview, move |_| {
            worktrees::preview(
                &selection.path,
                &selection.action,
                &selection.targets,
                selection.base.as_deref(),
                None,
            )
            .map(Box::new)
            .map(Reply::Preview)
        });
    }

    fn confirm(&mut self, ctx: &egui::Context) {
        let Some(review) = self.review.take() else {
            return;
        };
        let consent = std::mem::take(&mut self.consent);
        if !consent.allows(review.summary()) {
            self.message = Some("Review the action again before continuing.".into());
            return;
        }
        self.reset_scope();
        self.start(ctx, Job::Execute, move |cancel| {
            review
                .confirm(consent.unmerged, consent.idle, cancel)
                .map(Reply::Results)
        });
    }

    fn poll(&mut self) {
        let Some(worker) = &self.worker else { return };
        let response = match worker.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Worker stopped. Result unknown. Rescan before trying again.".into())
            }
        };
        let cancelled = worker.job != Job::Execute && worker.cancel.load(Ordering::Acquire);
        self.worker = None;
        if cancelled {
            self.message = Some("Cancelled. Nothing was changed.".into());
            return;
        }
        match response {
            Ok(Reply::Inventory(mut report)) => {
                report
                    .worktrees
                    .sort_by(|a, b| a.repository.cmp(&b.repository).then(b.bytes.cmp(&a.bytes)));
                self.report = Some(report);
            }
            Ok(Reply::Preview(review)) => {
                self.consent = Consent {
                    focus_cancel: true,
                    ..Default::default()
                };
                self.review = Some(review);
            }
            Ok(Reply::Results(outcomes)) => {
                self.outcomes.extend(outcomes);
                self.message = Some("Scan again to refresh worktree sizes and eligibility.".into());
            }
            Err(error) => self.message = Some(error),
        }
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context) {
        self.poll();
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if let Some(review) = &self.review {
            let mut confirm = false;
            let mut cancel = escape;
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("review")
                    .show(ui, |ui| {
                        review_ui(
                            ui,
                            review.summary(),
                            &mut self.consent,
                            &mut cancel,
                            &mut confirm,
                        );
                    });
            });
            if cancel {
                self.review = None;
                self.consent = Consent::default();
            } else if confirm {
                self.confirm(ctx);
            }
            return;
        }

        if let Some(worker) = &self.worker {
            let closing = ctx.input(|i| i.viewport().close_requested());
            if closing && worker.job == Job::Execute {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.spinner();
                    ui.heading(match worker.job {
                        Job::Scan => "Inspecting local worktrees…",
                        Job::Preview => "Verifying the selected path…",
                        Job::Execute => "Applying the reviewed action…",
                    });
                    if worker.cancel.load(Ordering::Acquire) {
                        ui.label("Waiting for the current operation to finish…");
                    } else if closing || escape || ui.button("Cancel (Esc)").clicked() {
                        worker.cancel.store(true, Ordering::Release);
                    }
                });
            });
            return;
        }

        if ctx.input(|i| (i.modifiers.command || i.modifiers.ctrl) && i.key_pressed(egui::Key::R)) {
            self.scan(ctx);
            return;
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().id_salt("worktrees").show(ui, |ui| {
                ui.add_space(8.0);
                ui.heading("Git worktrees");
                ui.label("Clean generated files or remove a single inactive checkout. Branches stay in Git.");
                ui.add_space(6.0);
                self.scope_ui(ui);
                ui.separator();
                self.feedback_ui(ui);
                if let Some(report) = &self.report {
                    if let Some(selection) = inventory_ui(ui, report, &mut self.bases, &mut self.minimum_days) {
                        self.preview(ctx, selection);
                    }
                } else if self.roots.is_empty() {
                    ui.label("Choose a local repository, linked checkout or worktree folder.");
                    ui.weak("These folders apply only to this session. A scan never changes files.");
                }
            });
        });
    }

    fn scope_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Choose folders…").clicked() {
                if let Some(roots) = rfd::FileDialog::new().pick_folders() {
                    self.add_roots(roots);
                }
            }
            if ui
                .button("Add Codex folder")
                .on_hover_text("Add ~/.codex/worktrees for this session")
                .clicked()
            {
                let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
                match std::env::var_os(variable)
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                {
                    Some(home) => self.add_roots(vec![home.join(".codex").join("worktrees")]),
                    None => {
                        self.message = Some("Choose the Codex worktrees folder manually.".into())
                    }
                }
            }
            let path = ui.add(
                egui::TextEdit::singleline(&mut self.input)
                    .hint_text("Full path, including hidden folders")
                    .desired_width(236.0),
            );
            let valid = Path::new(&self.input).is_absolute();
            if ui.add_enabled(valid, egui::Button::new("Add")).clicked()
                || (valid && path.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                let root = std::mem::take(&mut self.input);
                self.add_roots(vec![root.into()]);
            }
            if ui
                .add_enabled(!self.roots.is_empty(), egui::Button::new("Scan (Ctrl+R)"))
                .clicked()
            {
                self.scan(ui.ctx());
            }
        });
        let mut remove = None;
        for (i, root) in self.roots.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("Exclude from scan").clicked() {
                    remove = Some(i);
                }
                ui.label(display(&root.to_string_lossy()));
            });
        }
        if let Some(i) = remove {
            self.roots.remove(i);
            self.reset_scope();
        }
    }

    fn feedback_ui(&mut self, ui: &mut egui::Ui) {
        if let Some(message) = &self.message {
            ui.strong(display(message));
        }
        if !self.outcomes.is_empty() {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.strong("Action results");
                    if ui.small_button("Dismiss").clicked() {
                        self.outcomes.clear();
                    }
                });
                for result in self.outcomes.iter().rev() {
                    ui.label(format!(
                        "{} · {} · {}",
                        display(&result.status),
                        format_bytes(result.bytes),
                        display(&result.path)
                    ));
                    ui.small(display(&result.message));
                }
            });
        }
    }
}

fn inventory_ui(
    ui: &mut egui::Ui,
    report: &Report,
    bases: &mut HashMap<String, String>,
    minimum_days: &mut u64,
) -> Option<Selection> {
    for warning in &report.warnings {
        ui.label(format!("Warning · {}", display(warning)));
    }
    if report.worktrees.is_empty() {
        ui.label("No linked worktrees found in the selected folders.");
        return None;
    }
    let mut request = None;
    let mut last_repo = None;
    ui.horizontal_wrapped(|ui| {
        ui.strong(match report.worktrees.len() {
            1 => "1 checkout".into(),
            count => format!("{count} checkouts"),
        });
        ui.separator();
        ui.label(format!(
            "{} detected in artifacts",
            format_bytes(report.detected_bytes)
        ));
        ui.label(format!("{} eligible", format_bytes(report.eligible_bytes)));
        if report.worktrees.iter().any(|tree| !tree.complete) {
            ui.strong("Partial sizes");
        }
    });
    ui.weak("Logical sizes include shared data once per total. Moving files to Trash may free no space.");
    ui.horizontal_wrapped(|ui| {
        ui.label("Inactivity");
        ui.selectable_value(minimum_days, 0, "Any");
        for days in [30, 60, 90] {
            ui.selectable_value(minimum_days, days, format!("{days}+ days"));
        }
    });
    for tree in &report.worktrees {
        if tree.age_days.unwrap_or_default() < *minimum_days {
            continue;
        }
        if last_repo != Some(&tree.repository) {
            ui.add_space(10.0);
            ui.strong(display(&tree.repository));
            last_repo = Some(&tree.repository);
        }
        ui.push_id(&tree.path, |ui| {
            ui.group(|ui| {
                ui.set_width(ui.available_width());
                checkout_ui(ui, tree, bases, &mut request);
            });
        });
    }
    if last_repo.is_none() {
        ui.label("No worktrees match this inactivity filter.");
    }
    request
}

fn checkout_ui(
    ui: &mut egui::Ui,
    tree: &Worktree,
    bases: &mut HashMap<String, String>,
    request: &mut Option<Selection>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.strong(display(tree.branch.as_deref().unwrap_or("Detached HEAD")));
        ui.label(format!(
            "{}{}",
            format_bytes(tree.bytes),
            if tree.complete { "" } else { " (partial)" }
        ));
        ui.label(
            tree.age_days
                .map(|d| format!("{d} days inactive"))
                .unwrap_or_else(|| "Activity unknown".into()),
        );
        if tree.pinned {
            ui.strong("Pinned");
        }
        if tree.locked {
            ui.strong("Locked");
        }
    });
    ui.label(display(&tree.path));
    ui.small(format!(
        "HEAD {} · {}",
        display(&tree.head),
        display(&tree.activity)
    ));
    if !tree.artifacts.is_empty() {
        ui.add_space(4.0);
        ui.strong(format!(
            "Artifacts · {} detected · {} eligible",
            format_bytes(tree.detected_bytes),
            format_bytes(tree.eligible_bytes)
        ));
        for artifact in &tree.artifacts {
            ui.separator();
            let kind = match artifact.kind.as_str() {
                "build" => "Clean build…",
                "dependency" => "Clean dependencies…",
                _ => "Inspect only",
            };
            ui.horizontal_wrapped(|ui| {
                let enabled = matches!(artifact.kind.as_str(), "build" | "dependency")
                    && artifact.blocked.is_none()
                    && !tree.locked;
                if ui.add_enabled(enabled, egui::Button::new(kind)).clicked() {
                    *request = Some(Selection {
                        path: tree.path.clone().into(),
                        action: artifact.kind.clone(),
                        targets: vec![artifact.path.clone().into()],
                        base: None,
                    });
                }
                ui.strong(format_bytes(artifact.bytes));
                if artifact.expensive {
                    ui.weak("Expensive to restore");
                }
                ui.label(display(&artifact.path));
            });
            ui.small(display(&artifact.evidence));
            if let Some(reason) = &artifact.blocked {
                ui.label(format!("Protected · {}", display(reason)));
            }
        }
    }
    ui.separator();
    if let Some(reason) = &tree.blocked {
        ui.label(format!("Removal blocked · {}", display(reason)));
        return;
    }
    let choices = tree
        .bases
        .iter()
        .filter(|b| Some(*b) != tree.branch.as_ref())
        .map(String::as_str)
        .collect::<Vec<_>>();
    if choices.is_empty()
        || tree.branch.is_none()
        || tree.locked
        || tree.pinned
        || !matches!(tree.age_days, Some(30..))
    {
        ui.label("Removal needs a named branch, a distinct local base and at least 30 days of verified inactivity.");
        return;
    }

    ui.horizontal_wrapped(|ui| {
        let base = bases.entry(tree.path.clone()).or_default();
        egui::ComboBox::from_id_salt("base")
            .selected_text(if base.is_empty() {
                "Choose local base".into()
            } else {
                display(base)
            })
            .show_ui(ui, |ui| {
                for &name in &choices {
                    ui.selectable_value(base, name.to_owned(), display(name));
                }
            });
        if ui
            .add_enabled(
                choices.contains(&base.as_str()),
                egui::Button::new("Review removal…"),
            )
            .clicked()
        {
            *request = Some(Selection {
                path: tree.path.clone().into(),
                action: "remove".into(),
                targets: Vec::new(),
                base: Some(base.clone()),
            });
        }
    });
}

fn review_ui(
    ui: &mut egui::Ui,
    summary: &Summary,
    consent: &mut Consent,
    cancel: &mut bool,
    confirm: &mut bool,
) {
    let removing = summary.action == "remove";
    ui.add_space(8.0);
    ui.heading(match summary.action.as_str() {
        "remove" => "Remove this worktree?",
        "build" => "Clean this build?",
        _ => "Clean these dependencies?",
    });
    ui.add_space(8.0);
    ui.group(|ui| {
        ui.set_width(ui.available_width());
        ui.strong(display(&summary.path));
        ui.label(format!("Repository · {}", display(&summary.repository)));
        ui.label(format!(
            "Branch · {}",
            display(summary.branch.as_deref().unwrap_or("Detached HEAD"))
        ));
        ui.label(format!("HEAD · {}", display(&summary.head)));
        if let (Some(base), Some(commit)) = (&summary.base, &summary.base_head) {
            ui.label(format!(
                "Local base · {} · {}",
                display(base),
                display(commit)
            ));
        }
        ui.label(display(&summary.activity));
        ui.separator();
        for target in &summary.targets {
            ui.label(display(target));
        }
        ui.strong(format!("{} selected", format_bytes(summary.bytes)));
    });
    ui.add_space(6.0);
    if removing {
        ui.strong(display(&summary.impact));
        if summary.unmerged {
            ui.add_space(6.0);
            ui.strong("Unmerged work may exist only on this computer.");
            ui.checkbox(
                &mut consent.unmerged,
                "I understand that these commits are outside the selected base.",
            );
        }
        ui.checkbox(
            &mut consent.idle,
            "I have closed all tools and processes using this checkout.",
        );
    } else {
        ui.label(display(&summary.impact));
    }
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        let back = ui.button("Cancel (Esc)");
        if std::mem::take(&mut consent.focus_cancel) {
            back.request_focus();
        }
        *cancel |= back.clicked();
        let label = if removing {
            "Remove worktree"
        } else if cfg!(windows) {
            "Move to Recycle Bin"
        } else {
            "Move to Trash"
        };
        *confirm = ui
            .add_enabled(consent.allows(summary), egui::Button::new(label))
            .clicked();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn removal_needs_independent_idle_and_unmerged_checks() {
        let mut summary = Summary {
            action: "remove".into(),
            path: "Feature".into(),
            repository: "repo".into(),
            branch: Some("work".into()),
            head: "abc".into(),
            base: Some("main".into()),
            base_head: Some("def".into()),
            unmerged: true,
            bytes: 19,
            targets: Vec::new(),
            impact: "Keeps local branch".into(),
            activity: "35 days inactive".into(),
        };
        let mut consent = Consent::default();
        assert!(!consent.allows(&summary));
        consent.idle = true;
        assert!(!consent.allows(&summary));
        consent.unmerged = true;
        assert!(consent.allows(&summary));
        consent.idle = false;
        assert!(!consent.allows(&summary));
        summary.unmerged = false;
        consent.idle = true;
        consent.unmerged = false;
        assert!(consent.allows(&summary));
        summary.branch = None;
        assert!(!consent.allows(&summary));
    }

    #[test]
    fn scope_change_invalidates_report_and_base_choices() {
        let mut tab = Worktrees::default();
        let root = PathBuf::from("folder with spaces");
        tab.add_roots(vec![root.clone(), root.clone()]);
        assert_eq!(tab.roots, vec![root.clone()]);
        tab.report = Some(Report::default());
        tab.bases.insert("tree".into(), "main".into());
        let nested = root.join(".worktrees");
        tab.add_roots(vec![nested.clone()]);
        assert_eq!(tab.roots, vec![root, nested]);
        assert!(tab.report.is_none() && tab.bases.is_empty());
        assert_eq!(display("ไทย\nReview\u{202e}"), r"ไทย\nReview\u{202e}");
    }

    #[test]
    fn cancel_discards_a_pending_scan_but_retains_a_finished_move() {
        let mut tab = Worktrees::default();
        for job in [Job::Scan, Job::Execute] {
            let (tx, rx) = mpsc::channel();
            tab.worker = Some(Worker {
                job,
                rx,
                cancel: Arc::new(AtomicBool::new(true)),
            });
            let response = if job == Job::Scan {
                Reply::Inventory(Report::default())
            } else {
                Reply::Results(vec![Outcome {
                    path: "tree/target".into(),
                    status: "moved".into(),
                    bytes: 42,
                    message: "Trash".into(),
                }])
            };
            tx.send(Ok(response)).unwrap();
            tab.poll();
            assert!(!tab.busy() && tab.report.is_none());
        }
        assert_eq!(tab.outcomes[0].bytes, 42);
    }

    #[test]
    fn review_of_detached_checkout_can_be_cancelled_by_keyboard() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        #[cfg(unix)]
        let home = home.canonicalize().unwrap();
        let git = |args: &[&str]| {
            let result = Command::new("git")
                .current_dir(&home)
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.org",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=disabled-hooks",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        git(&["init", "source"]);
        fs::write(home.join("source/.gitignore"), "/target/\n").unwrap();
        fs::write(
            home.join("source/Cargo.toml"),
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        git(&["-C", "source", "add", "."]);
        git(&["-C", "source", "commit", "-m", "fixture"]);
        git(&[
            "-C",
            "source",
            "worktree",
            "add",
            "--detach",
            "../feature ไทย",
        ]);
        let tree = home.join("feature ไทย");
        let target = tree.join("target");
        fs::create_dir_all(target.join("debug")).unwrap();
        fs::write(
            target.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        fs::write(target.join("debug/.cargo-lock"), "").unwrap();
        fs::write(target.join("debug/libsample.rlib"), "fixture").unwrap();
        let config = home.join("config.toml");
        fs::write(&config, "").unwrap();
        let ctx = egui::Context::default();
        let report = worktrees::scan(
            std::slice::from_ref(&tree),
            Some(&config),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(report.worktrees.len(), 1, "{:?}", report.warnings);
        assert!(report.eligible_bytes > 0, "{report:?}");
        let mut inventory = Worktrees {
            report: Some(report),
            roots: vec![tree.clone()],
            ..Default::default()
        };
        let frame = ctx.run(Default::default(), |ctx| inventory.show(ctx));
        let visible = |needle: &str| {
            frame.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains(needle))
        })
        };
        assert!(visible("Clean build") && visible("Detached HEAD"));
        assert!(visible("Removal blocked") && !visible("Review removal"));
        assert!(!inventory.busy());
        for key in [egui::Key::Escape, egui::Key::Enter] {
            let review = worktrees::preview(
                &tree,
                "build",
                std::slice::from_ref(&target),
                None,
                Some(&config),
            )
            .unwrap();
            let mut tab = Worktrees {
                review: Some(Box::new(review)),
                consent: Consent {
                    focus_cancel: true,
                    ..Default::default()
                },
                ..Default::default()
            };
            let _ = ctx.run(Default::default(), |ctx| tab.show(ctx));
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| tab.show(ctx));
            assert!(!tab.busy(), "Cancel should leave no live confirmation");
            assert_eq!(
                fs::read_to_string(target.join("debug/libsample.rlib")).unwrap(),
                "fixture"
            );
        }
    }
}
