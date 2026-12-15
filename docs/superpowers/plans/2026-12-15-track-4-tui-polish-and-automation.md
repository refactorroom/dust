# Track 4: TUI Polish & Automation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Upgrade the interactive TUI with live search/filtering (`/`), sorting (`s`), free-disk preview (`Free: X → Y`), and reveal-in-file-manager (`o`), and add CLI automation features: `--json` output, a local cleanup history/savings log (`dust history`), and OS schedule generation (`dust schedule`).

**Architecture:** Extend `TuiApp` (`src/tui.rs`) with pure, unit-testable filter/sort state (`filter_query`, `sort_mode`, `visible_indices()`) and disk-space metadata via `sysinfo` (or lightweight `fs2` / `statvfs` helper). Add `src/history.rs` (append-only JSONL log under `dirs::data_local_dir()/dust/history.jsonl`), `src/schedule.rs` (prints or installs dry-run/cleanup templates for macOS `launchd`, Linux `systemd --user`, and Windows Task Scheduler), and `--json` structured serialization in `src/ui.rs`.

**Tech Stack:** Rust (2021 edition), `serde` + `serde_json`, `chrono` (or `time` / Unix epoch timestamps via `std::time::SystemTime` to keep deps minimal), `fs2` (or `sysinfo` for cross-platform available disk space), existing `dust` crate dependencies.

**Spec:** Track 4 of the approved 4-track roadmap in this conversation. Assumes Tracks 1 and 3 (`serde` + `src/platform.rs`) are merged.

## Global Constraints

- Zero TODOs, stubs, or placeholders; `cargo clippy --all-targets -- -D warnings` must pass on macOS, Linux, and Windows.
- `--json` mode MUST emit valid, parseable JSON to stdout with ZERO ANSI color codes, ZERO spinners, and ZERO `[SKIP]` plain-text lines contaminating stdout (stderr may be used only for fatal errors).
- `o` (open in file manager) in TUI must use OS-native commands (`open -R` on macOS, `xdg-open` on Linux, `explorer` on Windows) without blocking or corrupting raw-mode terminal output (redirect stdout/stderr to `Stdio::null()`).
- History logging must NEVER record `--dry-run` runs as actual reclaimed space, and a history write failure must never abort or fail a completed cleanup.
- Schedule generation must default to printing the schedule template (dry-run safe) unless the user explicitly passes `--install`.

## Review Focus

1. **`--json` stdout contamination**: Spinners (`indicatif`) or `[SKIP]` messages printed to stdout break `dust --all --dry-run --json | jq`. In JSON mode, suppress spinners/skip lines on stdout completely. (Pinned in Task 2.)
2. **TUI filter mode vs global keybindings**: While typing a search query after pressing `/`, pressing `q`, `a`, `d`, `t`, or `s` must append to `filter_query`, NOT quit or toggle Trash/Dry-Run! Pressing `Esc` clears/exits filter input; `Enter` confirms the filter and returns to checklist navigation. (Pinned in Task 1.)
3. **Filtered `a` (select all) semantics**: Pressing `a` while a filter is active should toggle selection only for the *visible* filtered items (not silently select hidden items the user can't see!). (Pinned in Task 1.)
4. **Spawning Finder/Explorer/xdg-open from raw-mode TUI**: Child process stderr/stdout must be redirected to `Stdio::null()` so GTK/DBus warnings on Linux never garble the `ratatui` screen. (Pinned in Task 1.)
5. **Corrupt or missing `history.jsonl` lines**: `dust history` must skip malformed lines gracefully and still report accurate lifetime/30-day totals. (Pinned in Task 3.)

---

## File Structure

- Modify: `Cargo.toml` — Add `serde_json = "1.0"` and `fs2 = "0.4"` (for cross-platform `available_space`).
- Modify: `src/tui.rs` — Add `SortMode` (`SizeDesc`, `NameAsc`, `Category`), `filter_query`, `filter_active`, `visible_indices()`, `available_disk_bytes` preview (`Free: X → Y`), and `o` reveal-in-file-manager helper.
- Modify: `src/ui.rs`, `src/cli.rs`, `src/main.rs` — Add `--json` flag, `Serialize` on `CleanResult`/`CleanCategory`/`CleanStatus`, `render_json_summary`, and suppress spinner/text noise in JSON mode.
- Create: `src/history.rs` — `HistoryEntry`, `append_history`, `read_history`, `summarize_history` (total & last-30-days reclaimed bytes), CLI subcommand/flag `dust --history`.
- Create: `src/schedule.rs` — Cross-platform schedule template generators (`launchd` plist for macOS, `systemd` service+timer for Linux, PowerShell `Register-ScheduledTask` script for Windows), CLI flag `dust --print-schedule <DAILY|WEEKLY>`.
- Modify: `tests/cli.rs`, `README.md` — Add `--json` integration test and document new TUI shortcuts & automation features.

---

### Task 1: TUI Search (`/`), Sort (`s`), Disk-Free Preview, and Reveal in File Manager (`o`)

**Files:**
- Modify: `Cargo.toml` (add `fs2 = "0.4"`)
- Modify: `src/tui.rs`
- Modify: `src/platform.rs` (add `pub fn reveal_in_file_manager(path: &Path) -> std::io::Result<()>`)

**Interfaces:**
- Produces in `src/tui.rs`:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum SortMode { SizeDesc, NameAsc, Category }`
  - `TuiApp` additions: `filter_query: String`, `filter_active: bool`, `sort_mode: SortMode`, `disk_free_bytes: Option<u64>`, `visible_indices(&self) -> Vec<usize>`, `cycle_sort(&mut self)`
- Produces in `src/platform.rs`:
  - `pub fn reveal_in_file_manager(path: &Path) -> std::io::Result<()>` (spawns `open -R` / `xdg-open` / `explorer` with `Stdio::null()`)

- [ ] **Step 1: Write failing unit tests in `src/tui.rs`**

```rust
#[test]
fn tui_filter_mode_captures_letters_and_scopes_select_all_to_visible() {
    let items = vec![
        TuiItem { label: "Rust Cargo Cache".into(), category: CleanCategory::Rust, size: 1000, selected: false, source: ItemSource::CleanerIndex(0) },
        TuiItem { label: "Go Cache".into(), category: CleanCategory::Go, size: 2000, selected: false, source: ItemSource::CleanerIndex(1) },
    ];
    let mut app = TuiApp::new(items, DeleteMode::Permanent);
    app.handle_key(KeyCode::Char('/'));
    assert!(app.filter_active);
    // Typing 'q' while filtering must NOT quit!
    assert_eq!(app.handle_key(KeyCode::Char('r')), TuiAction::None);
    assert_eq!(app.handle_key(KeyCode::Char('u')), TuiAction::None);
    assert_eq!(app.visible_indices(), vec![0]);
    app.handle_key(KeyCode::Enter); // exit filter typing, keep filter active
    assert!(!app.filter_active);
    app.handle_key(KeyCode::Char('a')); // select all visible only
    assert!(app.items[0].selected);
    assert!(!app.items[1].selected);
}

#[test]
fn tui_sort_cycles_size_name_and_category() {
    let items = vec![
        TuiItem { label: "zeta".into(), category: CleanCategory::Rust, size: 100, selected: false, source: ItemSource::CleanerIndex(0) },
        TuiItem { label: "alpha".into(), category: CleanCategory::Go, size: 500, selected: false, source: ItemSource::CleanerIndex(1) },
    ];
    let mut app = TuiApp::new(items, DeleteMode::Permanent);
    assert_eq!(app.visible_indices(), vec![1, 0]); // SizeDesc
    app.handle_key(KeyCode::Char('s'));
    assert_eq!(app.visible_indices(), vec![1, 0]); // NameAsc ("alpha" < "zeta")
}
```

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test tui::tests`
Expected: FAIL.

- [ ] **Step 3: Implement filter, sort, disk-free header (`Free: X → Y`), and `reveal_in_file_manager` (`o`)**

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml src/tui.rs src/platform.rs
git commit -m "feat(tui): add live search, sort toggle, disk-free preview, and reveal in file manager"
```

---

### Task 2: Structured `--json` Output Mode (`src/ui.rs`, `src/cli.rs`, `src/main.rs`, `tests/cli.rs`)

**Files:**
- Modify: `Cargo.toml` (add `serde_json = "1.0"`)
- Modify: `src/cleaners/mod.rs` (derive `Serialize` on `CleanCategory`, `CleanStatus`, `CleanResult`)
- Modify: `src/ui.rs` (add `JsonReport` + `render_json_report`)
- Modify: `src/cli.rs`, `src/main.rs` (add `--json` flag; suppress spinner & skip stdout lines in JSON mode)
- Modify: `tests/cli.rs` (add `--json` parse test)

**Interfaces:**
- Produces in `src/ui.rs`:
  - `#[derive(Serialize)] pub struct JsonReport { pub mode: String, pub dry_run: bool, pub total_reclaimed_bytes: u64, pub elapsed_secs: f64, pub results: Vec<CleanResult> }`
  - `pub fn render_json_report(results: &[CleanResult], total_bytes: u64, elapsed: Duration, mode: DeleteMode) -> anyhow::Result<String>`

- [ ] **Step 1: Write failing integration test in `tests/cli.rs`**

Run `dust --projects <tmp> --dry-run --json`, assert exit 0 and `serde_json::from_slice::<serde_json::Value>(&output.stdout)` succeeds with `dry_run == true` and `total_reclaimed_bytes == 4096`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --test cli`
Expected: FAIL (`--json` flag unknown).

- [ ] **Step 3: Implement `--json` mode cleanly (no stdout noise)**

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml src/cleaners/mod.rs src/ui.rs src/cli.rs src/main.rs tests/cli.rs
git commit -m "feat(cli): add clean --json output mode for scripting and automation"
```

---

### Task 3: Cleanup History Log (`src/history.rs`) & OS Schedule Templates (`src/schedule.rs`)

**Files:**
- Create: `src/history.rs`
- Create: `src/schedule.rs`
- Modify: `src/cli.rs`, `src/main.rs`, `src/tui.rs` (append history on real cleanups; expose `--history` and `--print-schedule`)
- Modify: `README.md`

**Interfaces:**
- Produces in `src/history.rs`:
  - `#[derive(Debug, Clone, Serialize, Deserialize)] pub struct HistoryEntry { pub timestamp_unix: u64, pub mode: String, pub reclaimed_bytes: u64, pub items_cleaned: usize }`
  - `pub fn append_history(path: &Path, entry: &HistoryEntry) -> anyhow::Result<()>`
  - `pub fn read_history(path: &Path) -> Vec<HistoryEntry>` (skips corrupt lines gracefully)
  - `pub fn summarize_history(entries: &[HistoryEntry], now_unix: u64) -> HistorySummary` (`total_bytes`, `last_30_days_bytes`, `run_count`)
- Produces in `src/schedule.rs`:
  - `#[derive(Debug, Clone, Copy, ValueEnum)] pub enum ScheduleCadence { Daily, Weekly }`
  - `pub fn render_macos_launchd(cadence: ScheduleCadence, bin_path: &str) -> String`
  - `pub fn render_linux_systemd(cadence: ScheduleCadence, bin_path: &str) -> String`
  - `pub fn render_windows_task_scheduler(cadence: ScheduleCadence, bin_path: &str) -> String`
  - `pub fn render_current_os_schedule(cadence: ScheduleCadence, bin_path: &str) -> String`

- [ ] **Step 1: Write failing unit tests in `src/history.rs` and `src/schedule.rs`**

- Test `append_history` + `read_history` skipping corrupt JSON lines + `summarize_history` 30-day window calculation.
- Test `render_macos_launchd`, `render_linux_systemd`, and `render_windows_task_scheduler` emit valid dry-run commands containing `--dry-run` and expected schedule tags.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test history::tests schedule::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `src/history.rs`, `src/schedule.rs`, wire `--history` / `--print-schedule` into CLI, record real cleanups in `main.rs`/`tui.rs`, and update `README.md`**

- [ ] **Step 4: Run full verification**

Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo build --release`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add src/history.rs src/schedule.rs src/cli.rs src/main.rs src/tui.rs README.md
git commit -m "feat: add cleanup savings history log and cross-platform schedule templates"
```
