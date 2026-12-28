use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::SystemTime;

use dust::{
    can_reveal_in_file_manager, default_config_path, explore_projects, filter_and_sort_projects,
    load_config_from, pin_path, plan_from_project_artifacts, record_cleanup_history,
    reveal_in_file_manager, save_config_to, unpin_path, Activity, ArtifactEntry, CleanResult,
    CleanStatus, CleanupPlan, DeleteMode, DustConfig, ProjectEntry, ProjectExplorerReport,
    ProjectScanOptions, ProjectSort, ProjectStack, Recovery,
};
use eframe::egui;

use crate::{trash::Trash, worktrees::Worktrees};

#[derive(Debug, Clone)]
pub struct ReviewItem {
    pub path: PathBuf,
    pub label: String,
    pub bytes: u64,
    pub recovery: Recovery,
    pub impact: &'static str,
    pub evidence: String,
}

pub struct ReviewModalState {
    pub plan: CleanupPlan,
    pub items: Vec<ReviewItem>,
    pub total_bytes: u64,
    pub return_focus_to: Option<PathBuf>,
}

pub struct AppState {
    config_path: Option<PathBuf>,
    config: DustConfig,
    roots: Vec<PathBuf>,
    search_query: String,
    stack_filter: Option<ProjectStack>,
    sort: ProjectSort,
    aggressive: bool,
    older_than_days_input: String,
    report: Option<ProjectExplorerReport>,
    expanded_projects: HashSet<PathBuf>,
    selected_artifacts: HashSet<String>,
    focused_row: Option<PathBuf>,
    focus_restore_pending: bool,
    pending_post_trash_focus: Option<(PathBuf, usize)>,
    review_modal: Option<ReviewModalState>,
    last_outcome: Option<Vec<CleanResult>>,
    status_message: Option<String>,
    reveal_available: bool,
    scanning: bool,
    scan_cancel: Option<Arc<AtomicBool>>,
    scan_rx: Option<mpsc::Receiver<Result<ProjectExplorerReport, String>>>,
}

impl AppState {
    pub fn new_live() -> Self {
        let config_path = default_config_path();
        let config = config_path
            .as_deref()
            .and_then(|p| load_config_from(p).ok())
            .unwrap_or_default();
        let roots = config.project_roots.clone();
        Self {
            config_path,
            config,
            roots,
            search_query: String::new(),
            stack_filter: None,
            sort: ProjectSort::SizeDesc,
            aggressive: false,
            older_than_days_input: String::new(),
            report: None,
            expanded_projects: HashSet::new(),
            selected_artifacts: HashSet::new(),
            focused_row: None,
            focus_restore_pending: false,
            pending_post_trash_focus: None,
            review_modal: None,
            last_outcome: None,
            status_message: None,
            reveal_available: can_reveal_in_file_manager(),
            scanning: false,
            scan_cancel: None,
            scan_rx: None,
        }
    }

    #[cfg(test)]
    pub fn new_for_test(config_path: PathBuf, reveal_available: bool) -> Self {
        let config = load_config_from(&config_path).unwrap_or_default();
        let roots = config.project_roots.clone();
        Self {
            config_path: Some(config_path),
            config,
            roots,
            search_query: String::new(),
            stack_filter: None,
            sort: ProjectSort::SizeDesc,
            aggressive: false,
            older_than_days_input: String::new(),
            report: None,
            expanded_projects: HashSet::new(),
            selected_artifacts: HashSet::new(),
            focused_row: None,
            focus_restore_pending: false,
            pending_post_trash_focus: None,
            review_modal: None,
            last_outcome: None,
            status_message: None,
            reveal_available,
            scanning: false,
            scan_cancel: None,
            scan_rx: None,
        }
    }

    pub fn reveal_enabled(&self) -> bool {
        self.reveal_available
    }

    #[cfg(test)]
    pub fn focused_row(&self) -> Option<&PathBuf> {
        self.focused_row.as_ref()
    }

    #[cfg(test)]
    pub fn review_modal(&self) -> Option<&ReviewModalState> {
        self.review_modal.as_ref()
    }

    pub fn add_roots(&mut self, new_roots: Vec<PathBuf>) {
        for root in new_roots {
            if !self.roots.iter().any(|existing| existing == &root) {
                self.roots.push(root);
            }
        }
        self.persist_roots();
    }

    pub fn remove_root(&mut self, index: usize) {
        if index < self.roots.len() {
            self.roots.remove(index);
            self.persist_roots();
        }
    }

    fn persist_roots(&mut self) {
        self.config.project_roots = self.roots.clone();
        if let Some(path) = &self.config_path {
            if let Err(err) = save_config_to(path, &self.config) {
                self.status_message = Some(format!("Failed to save config: {err}"));
            }
        }
    }

    pub fn scan_options(&self) -> ProjectScanOptions {
        let older_than_days = self
            .older_than_days_input
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|d| *d > 0);
        ProjectScanOptions {
            roots: self.roots.clone(),
            aggressive: self.aggressive,
            older_than_days,
            pins: self.config.pins.clone(),
            excludes: self.config.exclude.clone(),
            now: SystemTime::now(),
        }
    }

    pub fn run_scan_sync(&mut self) {
        if self.roots.is_empty() {
            self.report = None;
            self.focused_row = None;
            return;
        }
        let cancel = AtomicBool::new(false);
        match explore_projects(&self.scan_options(), &cancel) {
            Ok(report) => self.apply_report(report),
            Err(err) => self.status_message = Some(format!("Scan failed: {err}")),
        }
    }

    pub fn start_background_scan(&mut self, ctx: Option<egui::Context>) {
        if self.roots.is_empty() {
            self.status_message = Some("Add at least one workspace folder first.".to_string());
            return;
        }
        self.cancel_scan();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let options = self.scan_options();
        let (tx, rx) = mpsc::channel();
        self.scanning = true;
        self.scan_cancel = Some(cancel);
        self.scan_rx = Some(rx);
        self.status_message = None;

        std::thread::spawn(move || {
            let result = explore_projects(&options, &cancel_worker);
            let _ = tx.send(result);
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    pub fn cancel_scan(&mut self) {
        if let Some(cancel) = self.scan_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.scan_rx = None;
        self.scanning = false;
    }

    pub fn poll_scan(&mut self) {
        let Some(rx) = &self.scan_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(report)) => {
                self.scanning = false;
                self.scan_cancel = None;
                self.scan_rx = None;
                let was_cancelled = report.cancelled;
                self.apply_report(report);
                if was_cancelled {
                    self.status_message = Some("Scan cancelled (partial results shown).".into());
                }
            }
            Ok(Err(err)) => {
                self.scanning = false;
                self.scan_cancel = None;
                self.scan_rx = None;
                self.status_message = Some(format!("Scan failed: {err}"));
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.scanning = false;
                self.scan_cancel = None;
                self.scan_rx = None;
            }
        }
    }

    fn apply_report(&mut self, report: ProjectExplorerReport) {
        let previous_focus = self.focused_row.clone();
        let valid_ids: HashSet<String> = report
            .projects
            .iter()
            .flat_map(|p| p.artifacts.iter().map(|a| a.id.clone()))
            .collect();
        self.selected_artifacts.retain(|id| valid_ids.contains(id));
        self.report = Some(report);

        let post_trash_focus = self.pending_post_trash_focus.take();
        let visible = self.visible_projects();
        if let Some((prev_root, previous_index)) = post_trash_focus {
            if visible.is_empty() {
                self.focused_row = None;
            } else if visible.iter().any(|p| p.root == prev_root) {
                self.focused_row = Some(prev_root);
            } else {
                let nearest = previous_index.min(visible.len() - 1);
                self.focused_row = Some(visible[nearest].root.clone());
            }
            self.focus_restore_pending = true;
            return;
        }
        if let Some(prev) = previous_focus {
            if visible.iter().any(|p| p.root == prev) {
                self.focused_row = Some(prev);
                return;
            }
        }
        self.focused_row = visible.first().map(|p| p.root.clone());
    }

    pub fn visible_projects(&self) -> Vec<&ProjectEntry> {
        let Some(report) = &self.report else {
            return Vec::new();
        };
        filter_and_sort_projects(
            &report.projects,
            &self.search_query,
            self.stack_filter,
            self.sort,
        )
    }

    #[cfg(test)]
    pub fn select_row(&mut self, index: usize) {
        let visible = self.visible_projects();
        if let Some(project) = visible.get(index) {
            self.focused_row = Some(project.root.clone());
        }
    }

    pub fn move_focus(&mut self, delta: isize) {
        let visible = self.visible_projects();
        if visible.is_empty() {
            self.focused_row = None;
            return;
        }
        let current_idx = self
            .focused_row
            .as_ref()
            .and_then(|root| visible.iter().position(|p| &p.root == root));
        let next_idx = match current_idx {
            Some(idx) => (idx as isize + delta).clamp(0, visible.len() as isize - 1) as usize,
            None => 0,
        };
        self.focused_row = Some(visible[next_idx].root.clone());
    }

    pub fn toggle_expand_selected(&mut self) {
        if let Some(root) = self.focused_row.clone() {
            self.toggle_expand(&root);
        }
    }

    pub fn toggle_expand(&mut self, root: &Path) {
        if !self.expanded_projects.remove(root) {
            self.expanded_projects.insert(root.to_path_buf());
        }
    }

    #[cfg(test)]
    pub fn toggle_pin_selected(&mut self) {
        if let Some(root) = self.focused_row.clone() {
            self.toggle_pin(&root, None);
        }
    }

    pub fn toggle_pin(&mut self, project_root: &Path, ctx: Option<egui::Context>) {
        let is_pinned = self
            .report
            .as_ref()
            .and_then(|r| r.projects.iter().find(|p| p.root == project_root))
            .is_some_and(|p| p.pinned);

        if is_pinned {
            unpin_path(&mut self.config, project_root);
        } else {
            pin_path(&mut self.config, project_root.to_path_buf());
        }
        if let Some(path) = &self.config_path {
            if let Err(err) = save_config_to(path, &self.config) {
                self.status_message = Some(format!("Failed to save pins: {err}"));
            }
        }
        if let Some(ctx) = ctx {
            self.start_background_scan(Some(ctx));
        } else {
            self.run_scan_sync();
        }
    }

    pub fn open_review_for_selected_project(&mut self) -> bool {
        let Some(root) = self.focused_row.clone() else {
            return false;
        };
        self.open_review_for_project(&root)
    }

    pub fn open_review_for_project(&mut self, project_root: &Path) -> bool {
        let Some(report) = &self.report else {
            return false;
        };
        let Some(project) = report.projects.iter().find(|p| p.root == project_root) else {
            return false;
        };
        if project.pinned {
            self.status_message = Some("Project is pinned; unpin before cleaning.".into());
            return false;
        }
        let artifact_ids: Vec<String> = project
            .artifacts
            .iter()
            .filter(|a| a.eligible && a.recovery != Recovery::Expensive)
            .map(|a| a.id.clone())
            .collect();
        if artifact_ids.is_empty() {
            if project
                .artifacts
                .iter()
                .any(|a| a.eligible && a.recovery == Recovery::Expensive)
            {
                self.status_message = Some(
                    "Expensive artifacts require individual per-artifact review; expand project and check one artifact at a time."
                        .into(),
                );
            } else {
                self.status_message =
                    Some("No eligible bulk artifacts selected for Trash review.".into());
            }
            return false;
        }
        self.open_review_for_ids(&artifact_ids, Some(project_root.to_path_buf()))
    }

    pub fn open_review_for_checked_artifacts(&mut self) -> bool {
        let ids: Vec<String> = self.selected_artifacts.iter().cloned().collect();
        self.open_review_for_ids(&ids, self.focused_row.clone())
    }

    fn open_review_for_ids(
        &mut self,
        artifact_ids: &[String],
        return_focus_to: Option<PathBuf>,
    ) -> bool {
        let Some(report) = &self.report else {
            return false;
        };
        if artifact_ids.is_empty() {
            self.status_message = Some("No eligible artifacts selected for Trash review.".into());
            return false;
        }
        let options = self.scan_options();
        let plan = plan_from_project_artifacts(report, artifact_ids, &options);
        if plan.targets.is_empty() {
            self.status_message = Some("No verified artifacts available to review.".into());
            return false;
        }
        let mut review = plan.review(DeleteMode::Trash);
        let target_count = review.items().len();
        let individual = artifact_ids.len() == 1 && target_count == 1;
        for idx in 0..target_count {
            if let Err(err) = review.select(idx, true, individual) {
                self.status_message = Some(format!(
                    "{err}. Expand a project and review one Expensive artifact at a time."
                ));
                return false;
            }
        }
        let preview = review.preview();
        if preview.count() == 0 {
            let reason = review
                .items()
                .first()
                .map(|t| t.evidence().to_owned())
                .unwrap_or_else(|| "Selected artifacts are blocked or pinned.".into());
            self.status_message = Some(reason);
            return false;
        }
        let items: Vec<ReviewItem> = preview
            .items()
            .map(|t| {
                let recovery = t.recovery();
                ReviewItem {
                    path: t.path().map(Path::to_path_buf).unwrap_or_default(),
                    label: t.label().to_owned(),
                    bytes: t.size(),
                    recovery,
                    impact: recovery.impact(),
                    evidence: t.evidence().to_owned(),
                }
            })
            .collect();
        let total_bytes = preview.bytes();
        self.review_modal = Some(ReviewModalState {
            plan: review,
            items,
            total_bytes,
            return_focus_to,
        });
        true
    }

    pub fn cancel_review(&mut self) {
        if let Some(modal) = self.review_modal.take() {
            if let Some(root) = modal.return_focus_to {
                self.focused_row = Some(root);
            }
            self.focus_restore_pending = true;
        }
    }

    pub fn confirm_trash(&mut self, ctx: Option<egui::Context>) -> Vec<CleanResult> {
        self.confirm_trash_with(ctx, |confirmed, pins, _items| {
            let results = confirmed.execute_with_pins(&AtomicBool::new(false), pins);
            record_cleanup_history(DeleteMode::Trash, &results);
            results
        })
    }

    fn confirm_trash_with<F>(&mut self, ctx: Option<egui::Context>, execute: F) -> Vec<CleanResult>
    where
        F: FnOnce(dust::ConfirmedPlan, &[PathBuf], &[ReviewItem]) -> Vec<CleanResult>,
    {
        let Some(mut modal) = self.review_modal.take() else {
            return Vec::new();
        };
        let previous_visible_roots: Vec<PathBuf> = self
            .visible_projects()
            .into_iter()
            .map(|p| p.root.clone())
            .collect();
        let previous_index = modal
            .return_focus_to
            .as_ref()
            .and_then(|root| previous_visible_roots.iter().position(|r| r == root))
            .unwrap_or(0);

        let fresh_pins = match &self.config_path {
            Some(path) => match load_config_from(path) {
                Ok(cfg) => {
                    self.config.pins = cfg.pins;
                    self.config.pins.clone()
                }
                Err(err) => {
                    self.status_message =
                        Some(format!("Cannot verify pins from {}: {err}", path.display()));
                    self.focused_row = modal.return_focus_to;
                    self.focus_restore_pending = true;
                    return Vec::new();
                }
            },
            None => self.config.pins.clone(),
        };

        let preview = modal.plan.preview();
        let results = match modal.plan.confirm(&preview) {
            Ok(confirmed) => execute(confirmed, &fresh_pins, &modal.items),
            Err(err) => {
                self.status_message = Some(format!("Trash confirmation rejected: {err}"));
                self.focused_row = modal.return_focus_to;
                self.focus_restore_pending = true;
                return Vec::new();
            }
        };

        let mut moved = 0usize;
        let mut skipped = 0usize;
        let mut errors = 0usize;
        for res in &results {
            match res.status {
                CleanStatus::Moved(_) => moved += 1,
                CleanStatus::Skipped(_) | CleanStatus::Cancelled => skipped += 1,
                CleanStatus::Error(_) => errors += 1,
                _ => {}
            }
        }
        let summary_msg =
            format!("Trash complete: {moved} moved, {skipped} skipped, {errors} errors.");
        self.last_outcome = Some(results.clone());
        self.pending_post_trash_focus = modal.return_focus_to.map(|root| (root, previous_index));

        if let Some(ctx) = ctx {
            self.start_background_scan(Some(ctx));
        } else {
            self.run_scan_sync();
        }
        self.status_message = Some(summary_msg);
        results
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Projects,
    Worktrees,
    Trash,
}

pub struct DesktopApp {
    state: AppState,
    worktrees: Worktrees,
    trash: Trash,
    tab: Tab,
}

impl DesktopApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_fallback_fonts(&cc.egui_ctx);
        Self::with_state(AppState::new_live())
    }

    fn with_state(state: AppState) -> Self {
        Self {
            state,
            worktrees: Worktrees::default(),
            trash: Trash::default(),
            tab: Tab::Projects,
        }
    }

    fn navigation(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("navigation").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.strong("Dust");
                ui.separator();
                let can_switch = self.state.review_modal.is_none()
                    && !self.worktrees.busy()
                    && !self.trash.busy();
                ui.add_enabled_ui(can_switch, |ui| {
                    ui.selectable_value(&mut self.tab, Tab::Projects, "Projects");
                    ui.selectable_value(&mut self.tab, Tab::Worktrees, "Worktrees");
                    if ui
                        .selectable_value(&mut self.tab, Tab::Trash, "Trash")
                        .changed()
                    {
                        self.trash.refresh(ctx);
                    }
                });
            });
            ui.add_space(4.0);
        });
    }

    fn handle_keyboard(&mut self, ctx: &egui::Context) {
        let text_editing = ctx.wants_keyboard_input();

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && self.state.review_modal.is_some() {
            self.state.cancel_review();
            return;
        }

        if self.state.review_modal.is_none()
            && ctx
                .input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(egui::Key::R))
        {
            self.state.start_background_scan(Some(ctx.clone()));
            return;
        }

        if self.state.review_modal.is_some() || text_editing {
            return;
        }

        if ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
            self.state.move_focus(-1);
        } else if ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
            self.state.move_focus(1);
        } else if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            self.state.toggle_expand_selected();
        } else if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
            self.state.open_review_for_selected_project();
        }
    }
}

impl eframe::App for DesktopApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.state.poll_scan();
        self.navigation(ctx);
        match self.tab {
            Tab::Worktrees => return self.worktrees.show(ctx),
            Tab::Trash => return self.trash.show(ctx),
            Tab::Projects => {}
        }
        self.handle_keyboard(ctx);

        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Add Folder...").clicked() {
                    if let Some(folders) = rfd::FileDialog::new().pick_folders() {
                        self.state.add_roots(folders);
                        self.state.start_background_scan(Some(ctx.clone()));
                    }
                }

                if self.state.scanning {
                    if ui.button("Cancel Scan").clicked() {
                        self.state.cancel_scan();
                    }
                    ui.spinner();
                    ui.label("Scanning...");
                } else if ui
                    .add_enabled(
                        !self.state.roots.is_empty(),
                        egui::Button::new("Scan (Ctrl+R)"),
                    )
                    .clicked()
                {
                    self.state.start_background_scan(Some(ctx.clone()));
                }

                ui.separator();
                ui.label("Search:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.state.search_query)
                        .hint_text("project or path...")
                        .desired_width(160.0),
                );

                egui::ComboBox::from_label("Stack")
                    .selected_text(stack_label(self.state.stack_filter))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.state.stack_filter, None, "All");
                        ui.selectable_value(
                            &mut self.state.stack_filter,
                            Some(ProjectStack::Rust),
                            "Rust",
                        );
                        ui.selectable_value(
                            &mut self.state.stack_filter,
                            Some(ProjectStack::Node),
                            "Node",
                        );
                        ui.selectable_value(
                            &mut self.state.stack_filter,
                            Some(ProjectStack::Python),
                            "Python",
                        );
                        ui.selectable_value(
                            &mut self.state.stack_filter,
                            Some(ProjectStack::Mixed),
                            "Mixed",
                        );
                    });

                egui::ComboBox::from_label("Sort")
                    .selected_text(sort_label(self.state.sort))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.state.sort, ProjectSort::SizeDesc, "Size ↓");
                        ui.selectable_value(
                            &mut self.state.sort,
                            ProjectSort::ActivityOldest,
                            "Oldest",
                        );
                        ui.selectable_value(
                            &mut self.state.sort,
                            ProjectSort::ActivityNewest,
                            "Newest",
                        );
                        ui.selectable_value(&mut self.state.sort, ProjectSort::NameAsc, "Name A–Z");
                    });

                ui.checkbox(&mut self.state.aggressive, "Aggressive");
                ui.label("Older than (days):");
                ui.add(
                    egui::TextEdit::singleline(&mut self.state.older_than_days_input)
                        .desired_width(48.0),
                );
            });

            if !self.state.roots.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Roots:");
                    let mut remove_idx = None;
                    for (idx, root) in self.state.roots.iter().enumerate() {
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(root.display().to_string());
                                if ui.small_button("×").clicked() {
                                    remove_idx = Some(idx);
                                }
                            });
                        });
                    }
                    if let Some(idx) = remove_idx {
                        self.state.remove_root(idx);
                    }
                });
            }
        });

        egui::TopBottomPanel::bottom("action_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let checked_count = self.state.selected_artifacts.len();
                ui.label(format!("{checked_count} artifact(s) checked"));
                if ui
                    .add_enabled(
                        checked_count > 0 && !self.state.scanning,
                        egui::Button::new("Review Selected for Trash"),
                    )
                    .clicked()
                {
                    self.state.open_review_for_checked_artifacts();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak("Keys: ↑/↓ Navigate • Space Expand • Enter Review • Esc Cancel • Ctrl+R Rescan");
                });
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(msg) = self.state.status_message.clone() {
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(&msg);
                        if ui.small_button("Dismiss").clicked() {
                            self.state.status_message = None;
                            self.state.last_outcome = None;
                        }
                    });
                    if let Some(outcomes) = &self.state.last_outcome {
                        for res in outcomes {
                            let status_text = match &res.status {
                                CleanStatus::Moved(dest) => format!("Moved -> {dest}"),
                                CleanStatus::Skipped(reason) => format!("Skipped: {reason}"),
                                CleanStatus::Error(err) => format!("Error: {err}"),
                                other => format!("{other:?}"),
                            };
                            ui.small(format!(
                                "  {} ({}) — {}",
                                res.target,
                                format_bytes(res.bytes),
                                status_text
                            ));
                        }
                    }
                });
                ui.add_space(4.0);
            }

            if let Some(report) = &self.state.report {
                if !report.warnings.is_empty() {
                    egui::CollapsingHeader::new(format!("Warnings ({})", report.warnings.len()))
                        .show(ui, |ui| {
                            for w in &report.warnings {
                                ui.small(w);
                            }
                        });
                }
            }

            if self.state.roots.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label("Select one or more workspace folders with 'Add Folder...' to explore build artifacts.");
                });
                return;
            }

            if self.state.report.is_none() {
                ui.centered_and_justified(|ui| {
                    ui.label("Click 'Scan (Ctrl+R)' to inspect the selected workspace folders.");
                });
                return;
            }

            let visible: Vec<ProjectEntry> =
                self.state.visible_projects().into_iter().cloned().collect();
            if visible.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label("No matching projects found.");
                });
                return;
            }

            let mut toggle_expand_root: Option<PathBuf> = None;
            let mut toggle_pin_root: Option<PathBuf> = None;
            let mut review_root: Option<PathBuf> = None;
            let mut select_focus_root: Option<PathBuf> = None;
            let reveal_enabled = self.state.reveal_enabled();

            egui::ScrollArea::vertical().show(ui, |ui| {
                for project in &visible {
                    let is_focused = self.state.focused_row.as_ref() == Some(&project.root);
                    let is_expanded = self.state.expanded_projects.contains(&project.root);
                    let frame = if is_focused {
                        egui::Frame::group(ui.style())
                            .fill(ui.visuals().selection.bg_fill.gamma_multiply(0.25))
                    } else {
                        egui::Frame::group(ui.style())
                    };

                    frame.show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let arrow = if is_expanded { "▼" } else { "▶" };
                            if ui.small_button(arrow).clicked() {
                                toggle_expand_root = Some(project.root.clone());
                            }

                            let row_resp = ui.selectable_label(
                                is_focused,
                                format!("{}  [{}]", project.name, project_stack_name(project.stack)),
                            );
                            if self.state.focus_restore_pending && is_focused {
                                row_resp.request_focus();
                                self.state.focus_restore_pending = false;
                            }
                            if row_resp.clicked() {
                                select_focus_root = Some(project.root.clone());
                            }

                            ui.label(format_bytes(project.total_bytes));
                            ui.weak(format_activity(&project.activity));
                            if project.shared_workspace {
                                ui.colored_label(egui::Color32::YELLOW, "Shared workspace");
                            }
                            if project.pinned {
                                ui.colored_label(egui::Color32::LIGHT_BLUE, "Pinned");
                            }

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let has_bulk_eligible = !project.pinned
                                        && project
                                            .artifacts
                                            .iter()
                                            .any(|a| a.eligible && a.recovery != Recovery::Expensive);
                                    let trash_btn = ui.add_enabled(
                                        has_bulk_eligible && !self.state.scanning,
                                        egui::Button::new("Trash..."),
                                    );
                                    if trash_btn.clicked() {
                                        select_focus_root = Some(project.root.clone());
                                        review_root = Some(project.root.clone());
                                    } else if !has_bulk_eligible
                                        && !project.pinned
                                        && project.artifacts.iter().any(|a| a.eligible)
                                    {
                                        trash_btn.on_disabled_hover_text(
                                            "Expand project to select and review Expensive artifacts individually",
                                        );
                                    }

                                    let reveal_btn = ui.add_enabled(
                                        reveal_enabled,
                                        egui::Button::new("Reveal"),
                                    );
                                    if !reveal_enabled {
                                        reveal_btn.on_disabled_hover_text(
                                            "No desktop file manager available",
                                        );
                                    } else if reveal_btn.clicked() {
                                        if let Err(err) = reveal_in_file_manager(&project.root) {
                                            self.state.status_message =
                                                Some(format!("Reveal failed: {err}"));
                                        }
                                    }

                                    let pin_label = if project.pinned { "Unpin" } else { "Pin" };
                                    if ui
                                        .add_enabled(!self.state.scanning, egui::Button::new(pin_label))
                                        .clicked()
                                    {
                                        toggle_pin_root = Some(project.root.clone());
                                    }
                                },
                            );
                        });

                        ui.small(project.root.display().to_string());

                        if is_expanded {
                            ui.indent(&project.root, |ui| {
                                for artifact in &project.artifacts {
                                    render_artifact_row(
                                        ui,
                                        artifact,
                                        &mut self.state.selected_artifacts,
                                    );
                                }
                            });
                        }
                    });
                }
            });

            if let Some(root) = select_focus_root {
                self.state.focused_row = Some(root);
            }
            if let Some(root) = toggle_expand_root {
                self.state.toggle_expand(&root);
            }
            if let Some(root) = toggle_pin_root {
                self.state.toggle_pin(&root, Some(ctx.clone()));
            }
            if let Some(root) = review_root {
                self.state.open_review_for_project(&root);
            }
        });

        self.render_review_modal(ctx);
    }
}

impl DesktopApp {
    fn render_review_modal(&mut self, ctx: &egui::Context) {
        let Some(modal) = &self.state.review_modal else {
            return;
        };
        let mut cancel_clicked = false;
        let mut confirm_clicked = false;

        egui::Window::new("Confirm Move to Trash")
            .collapsible(false)
            .resizable(true)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!(
                    "{} target(s) • Total {}",
                    modal.items.len(),
                    format_bytes(modal.total_bytes)
                ));
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(280.0)
                    .show(ui, |ui| {
                        for item in &modal.items {
                            ui.group(|ui| {
                                ui.horizontal(|ui| {
                                    ui.strong(&item.label);
                                    ui.label(format_bytes(item.bytes));
                                    ui.weak(format!("{:?}", item.recovery));
                                });
                                ui.small(item.path.display().to_string());
                                ui.small(format!("Recovery: {}", item.impact));
                                if !item.evidence.is_empty() {
                                    ui.small(format!("Evidence: {}", item.evidence));
                                }
                            });
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Cancel (Esc)").clicked() {
                        cancel_clicked = true;
                    }
                    if ui.button("Move to Trash").clicked() {
                        confirm_clicked = true;
                    }
                });
            });

        if cancel_clicked {
            self.state.cancel_review();
        } else if confirm_clicked {
            self.state.confirm_trash(Some(ctx.clone()));
        }
    }
}

fn render_artifact_row(
    ui: &mut egui::Ui,
    artifact: &ArtifactEntry,
    selected_artifacts: &mut HashSet<String>,
) {
    ui.horizontal(|ui| {
        let mut checked = selected_artifacts.contains(&artifact.id);
        let cb = ui.add_enabled(artifact.eligible, egui::Checkbox::new(&mut checked, ""));
        if cb.changed() {
            if checked {
                selected_artifacts.insert(artifact.id.clone());
            } else {
                selected_artifacts.remove(&artifact.id);
            }
        }
        ui.label(artifact.path.display().to_string());
        ui.label(format_bytes(artifact.bytes));
        ui.weak(format!("{:?}", artifact.recovery));
        if let Some(shared) = &artifact.shared {
            ui.colored_label(
                egui::Color32::YELLOW,
                format!("Shared ({})", shared.evidence),
            );
        }
        if let Some(reason) = &artifact.blocked_reason {
            ui.colored_label(egui::Color32::LIGHT_RED, reason);
        }
    });
}

fn stack_label(stack: Option<ProjectStack>) -> &'static str {
    match stack {
        None => "All",
        Some(ProjectStack::Rust) => "Rust",
        Some(ProjectStack::Node) => "Node",
        Some(ProjectStack::Python) => "Python",
        Some(ProjectStack::Mixed) => "Mixed",
    }
}

fn project_stack_name(stack: ProjectStack) -> &'static str {
    match stack {
        ProjectStack::Rust => "Rust",
        ProjectStack::Node => "Node",
        ProjectStack::Python => "Python",
        ProjectStack::Mixed => "Mixed",
    }
}

fn sort_label(sort: ProjectSort) -> &'static str {
    match sort {
        ProjectSort::SizeDesc => "Size ↓",
        ProjectSort::ActivityOldest => "Oldest",
        ProjectSort::ActivityNewest => "Newest",
        ProjectSort::NameAsc => "Name A–Z",
    }
}

fn format_activity(activity: &Activity) -> String {
    match activity {
        Activity::Known { age_days, .. } => format!("{age_days}d ago"),
        Activity::Unknown { reason } => format!("unknown ({reason})"),
    }
}

// Escape controls in visible text, preserving the original identifiers for Dust.
pub(crate) fn display(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    for c in value.chars() {
        if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            text.extend(c.escape_default());
        } else {
            text.push(c);
        }
    }
    text
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn configure_fallback_fonts(ctx: &egui::Context) {
    #[cfg(windows)]
    let candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\tahoma.ttf",
        r"C:\Windows\Fonts\leelawui.ttf",
    ];
    #[cfg(target_os = "linux")]
    let candidates = [
        "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansThai-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ];
    #[cfg(target_os = "macos")]
    let candidates = [
        "/System/Library/Fonts/Supplemental/Thonburi.ttc",
        "/System/Library/Fonts/Supplemental/Tahoma.ttf",
    ];
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    let candidates: [&str; 0] = [];

    let mut fonts = egui::FontDefinitions::default();
    let mut loaded_names = Vec::new();
    for (idx, path) in candidates.iter().enumerate() {
        if let Ok(bytes) = std::fs::read(path) {
            let name = format!("system_fallback_{idx}");
            fonts
                .font_data
                .insert(name.clone(), Arc::new(egui::FontData::from_owned(bytes)));
            loaded_names.push(name);
        }
    }
    if !loaded_names.is_empty() {
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            if let Some(list) = fonts.families.get_mut(&family) {
                list.extend(loaded_names.clone());
            }
        }
        ctx.set_fonts(fonts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dust::{is_pinned_or_excluded, CleanCategory};
    use std::fs;

    fn make_rust_project(dir: &Path, payload_bytes: usize) {
        fs::create_dir_all(dir.join("target").join("debug")).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("target").join("debug").join("libsample.rlib"),
            vec![1u8; payload_bytes],
        )
        .unwrap();
    }

    fn make_node_project(dir: &Path, with_dist: bool) {
        fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        fs::write(dir.join("package.json"), r#"{"name":"sample"}"#).unwrap();
        fs::write(
            dir.join("node_modules/pkg/package.json"),
            r#"{"name":"pkg"}"#,
        )
        .unwrap();
        fs::write(dir.join("node_modules/pkg/index.js"), "console.log(1)").unwrap();
        if with_dist {
            fs::create_dir_all(dir.join("dist")).unwrap();
            fs::write(dir.join("dist/bundle.js"), "console.log(2)").unwrap();
            let status = std::process::Command::new("git")
                .args(["-C", dir.to_str().unwrap(), "init"])
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    fn execute_into_temp_trash(
        trash_dir: &Path,
        _confirmed: dust::ConfirmedPlan,
        pins: &[PathBuf],
        items: &[ReviewItem],
    ) -> Vec<CleanResult> {
        fs::create_dir_all(trash_dir).unwrap();
        items
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                if is_pinned_or_excluded(&item.path, pins, &[]) {
                    return CleanResult {
                        target: item.path.display().to_string(),
                        category: CleanCategory::Project,
                        bytes: 0,
                        status: CleanStatus::Skipped("pinned path".into()),
                    };
                }
                let dest = trash_dir.join(format!("item-{idx}"));
                match fs::rename(&item.path, &dest) {
                    Ok(()) => CleanResult {
                        target: item.path.display().to_string(),
                        category: CleanCategory::Project,
                        bytes: item.bytes,
                        status: CleanStatus::Moved(dest.display().to_string()),
                    },
                    Err(err) => CleanResult {
                        target: item.path.display().to_string(),
                        category: CleanCategory::Project,
                        bytes: 0,
                        status: CleanStatus::Error(err.to_string()),
                    },
                }
            })
            .collect()
    }

    #[test]
    fn vertical_flow_scan_review_trash_and_focus_restoration() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        let fake_trash = tmp.path().join("fake-trash");
        make_rust_project(&ws.join("alpha"), 4096);
        make_rust_project(&ws.join("beta"), 2048);

        let config_path = tmp.path().join("config.toml");
        let mut state = AppState::new_for_test(config_path.clone(), false);
        assert!(!state.reveal_enabled());

        state.add_roots(vec![ws]);
        state.run_scan_sync();
        assert_eq!(state.visible_projects().len(), 2);

        let row_1_id = state.visible_projects()[1].root.clone();
        state.select_row(1);
        assert_eq!(state.focused_row(), Some(&row_1_id));

        // Open review and cancel with Esc -> focus restored to row_1_id.
        assert!(
            state.open_review_for_selected_project(),
            "open_review failed: {:?}",
            state.status_message
        );
        assert!(state.review_modal().is_some());
        state.cancel_review();
        assert!(state.review_modal().is_none());
        assert_eq!(state.focused_row(), Some(&row_1_id));

        // Pin toggle persists to isolated config_path.
        state.toggle_pin_selected();
        assert!(state.visible_projects()[1].pinned);
        let loaded = load_config_from(&config_path).unwrap();
        assert!(loaded.pins.contains(&row_1_id));

        // Unpin, open review, then write a post-preview pin to config_path before confirming -> skipped!
        state.toggle_pin_selected();
        assert!(!state.visible_projects()[1].pinned);
        assert!(state.open_review_for_selected_project());
        let mut external_cfg = load_config_from(&config_path).unwrap();
        assert!(pin_path(&mut external_cfg, row_1_id.clone()));
        save_config_to(&config_path, &external_cfg).unwrap();

        let post_pin_results = state.confirm_trash_with(None, |confirmed, pins, items| {
            execute_into_temp_trash(&fake_trash, confirmed, pins, items)
        });
        assert_eq!(post_pin_results.len(), 1);
        assert!(matches!(
            post_pin_results[0].status,
            CleanStatus::Skipped(ref r) if r == "pinned path"
        ));
        assert!(row_1_id.join("target/debug/libsample.rlib").exists());

        // Unpin again and confirm Trash -> moves into isolated fake_trash without touching OS Trash.
        state.toggle_pin(&row_1_id, None);
        assert!(
            state.open_review_for_selected_project(),
            "open_review failed: {:?}",
            state.status_message
        );
        let results = state.confirm_trash_with(None, |confirmed, pins, items| {
            execute_into_temp_trash(&fake_trash, confirmed, pins, items)
        });
        assert!(state.review_modal().is_none());
        assert!(
            results
                .iter()
                .any(|r| matches!(r.status, CleanStatus::Moved(_))),
            "expected Moved result, got {results:?}"
        );
        assert!(fake_trash.join("item-0").exists());
        // Focus restored to nearest surviving row (alpha).
        assert!(state.focused_row().is_some());
        assert_ne!(state.focused_row(), Some(&row_1_id));
    }

    #[test]
    fn multi_expensive_artifacts_require_single_item_review() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        let app = ws.join("web");
        make_node_project(&app, true);

        let config_path = tmp.path().join("config.toml");
        let mut state = AppState::new_for_test(config_path, false);
        state.aggressive = true;
        state.add_roots(vec![ws]);
        state.run_scan_sync();
        assert_eq!(state.visible_projects().len(), 1);

        let project = state.visible_projects()[0].clone();
        assert_eq!(project.artifacts.len(), 2);
        assert!(project
            .artifacts
            .iter()
            .all(|a| a.eligible && a.recovery == Recovery::Expensive));

        // Project-level bulk review refuses when only Expensive artifacts exist.
        assert!(!state.open_review_for_project(&project.root));
        assert!(state.review_modal().is_none());

        // Multi-selection of Expensive artifacts is rejected by CleanupPlan::select.
        state.selected_artifacts = project.artifacts.iter().map(|a| a.id.clone()).collect();
        assert!(!state.open_review_for_checked_artifacts());
        assert!(state.review_modal().is_none());

        // Single Expensive selection succeeds.
        state.selected_artifacts.clear();
        state
            .selected_artifacts
            .insert(project.artifacts[0].id.clone());
        assert!(state.open_review_for_checked_artifacts());
        assert!(state.review_modal().is_some());
        assert_eq!(state.review_modal().unwrap().items.len(), 1);
    }

    #[test]
    fn ctrl_r_is_ignored_while_review_modal_is_open() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        make_rust_project(&ws.join("alpha"), 1024);

        let config_path = tmp.path().join("config.toml");
        let mut state = AppState::new_for_test(config_path, false);
        state.add_roots(vec![ws]);
        state.run_scan_sync();
        assert!(state.open_review_for_selected_project());

        let mut app = DesktopApp::with_state(state);
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            modifiers: egui::Modifiers::CTRL,
            events: vec![egui::Event::Key {
                key: egui::Key::R,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            }],
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| {
            app.handle_keyboard(ctx);
        });
        assert!(
            !app.state.scanning,
            "Ctrl+R must not start a scan while review modal is open"
        );
    }

    #[test]
    fn keyboard_navigation_and_thai_path_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace-ไทย");
        make_rust_project(&ws.join("โปรเจกต์-ก"), 2048);
        make_rust_project(&ws.join("โปรเจกต์-ข"), 1024);

        let config_path = tmp.path().join("config.toml");
        let mut state = AppState::new_for_test(config_path, true);
        assert!(state.reveal_enabled());

        state.add_roots(vec![ws]);
        state.run_scan_sync();
        assert_eq!(state.visible_projects().len(), 2);

        let first = state.visible_projects()[0].root.clone();
        let second = state.visible_projects()[1].root.clone();
        assert_eq!(state.focused_row(), Some(&first));

        state.move_focus(1);
        assert_eq!(state.focused_row(), Some(&second));
        state.move_focus(-1);
        assert_eq!(state.focused_row(), Some(&first));

        state.toggle_expand_selected();
        assert!(state.expanded_projects.contains(&first));
        state.toggle_expand_selected();
        assert!(!state.expanded_projects.contains(&first));
    }
}
