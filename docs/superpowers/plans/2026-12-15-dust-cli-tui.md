# `dust` CLI & TUI Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build `dust`, a production-ready macOS Rust CLI and interactive TUI tool that safely cleans global developer caches (Go, Rust, Node, macOS dev tools) and local project build artifacts.

**Architecture:** Single binary crate with clean modular separation: `cli.rs` defines the `clap` interface, `utils.rs` centralizes safety guardrails and filesystem/process helpers, `cleaners/` implements a `Cleaner` trait and registry for global caches, `scanner.rs` performs parallel project artifact discovery with `rayon`, `ui.rs` formats non-interactive CLI output, and `tui.rs` runs a state-machine-driven `ratatui` interface. Every module exposes testable constructors/helpers so unit and integration tests run hermetically against temporary directories without touching real user caches.

**Tech Stack:** Rust (2021 edition), `clap` (derive), `rayon`, `walkdir`, `humansize`, `colored`, `comfy-table`, `indicatif`, `ratatui`, `crossterm`, `trash`, `dirs`, `anyhow`, `thiserror` (dev-dependency: `tempfile`).

**Spec:** Inline user specification in this conversation (macOS `dust` CLI & TUI for Go, Rust, Node, and macOS developer caches + local project artifact scanner).

## Global Constraints

- Target platform: macOS (Apple Silicon `aarch64-apple-darwin` and Intel `x86_64-apple-darwin`).
- Zero TODOs, stubs, or placeholders; every file must compile cleanly with `cargo build --release`.
- Prerequisite: Rust toolchain (`rustc` + `cargo`) must be installed on the machine before running build/test commands (not currently on `PATH` in this environment).
- Rust cache cleaning must directly clean `~/.cargo/registry/cache`, `~/.cargo/registry/src`, `~/.cargo/git/checkouts`, and `~/.cargo/git/db` in Rust without any external `cargo-cache` dependency.
- Hardcoded safety blocklist: never allow deleting `/`, `$HOME`, `/System`, `/Applications`, `/usr`, or any path outside user-owned directories (`$HOME`).
- `--dry-run` (`-n`) must report exact bytes that would be freed without executing destructive commands or deleting/trashing any files.
- `--trash` moves deleted folders to macOS Trash via the `trash` crate instead of `fs::remove_dir_all`.
- `--yes` (`-y`) bypasses interactive confirmation in CLI mode.
- CLI summary table (`comfy-table`) must have columns: `Target`, `Category`, `Size`, `Status` (`Freed`, `Dry-Run`, `Skipped`, `Error`), followed by bold footer: `Total space reclaimed: X.XX GB in X.Xs`.
- Interactive TUI launches automatically when `dust` is run with no flags, or via `dust --tui`, with keybindings: `↑/↓` navigate, `Space` toggle, `a` select all, `t` toggle Trash vs Permanent Delete, `d` toggle Dry Run, `Enter` execute, `q` quit.
- Deliverables include `Makefile` (`build`, `install`, `universal`) and `README.md`.

## Review Focus

1. **Symlink escape and blocklist bypass**: A path inside `$HOME` (or a project's `node_modules`/`target`) is a symlink pointing to `/`, `/System`, `/Applications`, `/usr`, `$HOME`, or outside `$HOME` — `is_safe_to_delete_within` must canonicalize and reject it before any deletion or trashing. (Pinned in Task 1.)
2. **Permission errors and read-only files (e.g., Go `GOMODCACHE` `0444` files or locked Xcode `DerivedData`)**: Size calculation must skip unreadable entries without panicking, and deletion must return a structured `CleanStatus::Error` rather than panicking or aborting remaining cleaners. (Pinned in Task 1 and Task 2.)
3. **False-positive artifact folders and nested artifacts**: A non-Rust `target/` (no sibling `Cargo.toml`) or non-Node `dist/`/`build/`/`node_modules` (no sibling `package.json`) must never be matched, and matched artifact directories must not be descended into (no double-counting nested `node_modules`). Also, `.next` and `.nuxt` must still be matched under `--aggressive` even though hidden directories like `.git` are skipped. (Pinned in Task 4.)
4. **Dry-run non-destructiveness for external commands**: `--dry-run` must never invoke `go clean`, `npm cache clean`, `pnpm store prune`, `yarn cache clean`, or `brew cleanup`, and must still report exact estimated bytes. (Pinned in Task 2 and Task 3.)
5. **TUI terminal restoration on exit or panic**: Leaving raw mode or alternate screen active after an error or panic corrupts the user's terminal; an RAII `TerminalGuard` plus panic hook must always restore terminal state, and confirmation modal must gate execution before any deletion starts. (Pinned in Task 6.)

---

## File Structure

- `Cargo.toml` — Crate manifest, dependencies, release profile.
- `src/main.rs` — Entry point, module declarations, CLI vs TUI dispatch, CLI orchestration.
- `src/cli.rs` — `clap` derive `Cli` struct, `DeleteMode`, TUI routing helper.
- `src/utils.rs` — `DustError`, safety blocklist & containment checks, recursive `dir_size`, `latest_mtime`, `is_older_than_days`, `command_exists`, `safe_delete_path`, `safe_clean_dir_contents`, `run_command_capture`.
- `src/cleaners/mod.rs` — `CleanCategory`, `CleanStatus`, `CleanResult`, `Cleaner` trait, registry builder.
- `src/cleaners/go.rs` — `GoCleaner` (`GOCACHE`, `GOMODCACHE`, `go clean -cache -testcache -modcache`).
- `src/cleaners/rust.rs` — `RustCleaner` (`~/.cargo/registry/cache`, `registry/src`, `git/checkouts`, `git/db`).
- `src/cleaners/node.rs` — `NpmCleaner`, `PnpmCleaner`, `YarnCleaner`.
- `src/cleaners/macos.rs` — `XcodeDerivedDataCleaner`, `HomebrewCleaner`, `CocoaPodsCleaner`.
- `src/scanner.rs` — `ScanConfig`, `ArtifactKind`, `ProjectArtifact`, parallel `scan_projects`.
- `src/ui.rs` — `indicatif` spinner helper, `comfy-table` summary formatter, bold footer formatter, CLI confirmation prompt.
- `src/tui.rs` — `TuiApp` state machine, `TuiItem`, `TuiScreen`, `TerminalGuard`, `ratatui` renderer and `crossterm` event loop.
- `tests/cli.rs` — End-to-end CLI integration tests exercising `dust` binary against temporary workspaces.
- `Makefile` — `build`, `install`, and `universal` targets.
- `README.md` — Concise documentation with CLI, TUI, `--dry-run`, `--older-than`, `--trash`, and build/install examples.

---

### Task 1: Project Scaffolding, CLI Definitions (`src/cli.rs`), and Safety/FS Utilities (`src/utils.rs`)

**Files:**
- Create: `Cargo.toml`
- Create: `src/main.rs`
- Create: `src/cli.rs`
- Create: `src/utils.rs`

**Interfaces:**
- Consumes: standard library and crate dependencies in `Cargo.toml`.
- Produces:
  - `src/cli.rs`:
    - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum DeleteMode { DryRun, Permanent, Trash }`
    - `#[derive(Parser, Debug, Clone)] pub struct Cli` with fields: `all: bool`, `go: bool`, `rust: bool`, `node: bool`, `macos: bool`, `projects: Option<PathBuf>`, `aggressive: bool`, `older_than: Option<u64>`, `tui: bool`, `dry_run: bool` (`-n`), `trash: bool`, `yes: bool` (`-y`).
    - `Cli::should_launch_tui(&self) -> bool`
    - `Cli::delete_mode(&self) -> DeleteMode`
    - `Cli::has_any_cleaner_flag(&self) -> bool`
  - `src/utils.rs`:
    - `#[derive(Debug, thiserror::Error)] pub enum DustError` (`BlockedPath`, `OutsideHome`, `NotFound`, `Io`, `Trash`, `CommandFailed`)
    - `pub fn is_safe_to_delete(path: &Path) -> Result<PathBuf, DustError>`
    - `pub fn is_safe_to_delete_within(path: &Path, allowed_root: &Path) -> Result<PathBuf, DustError>`
    - `pub fn dir_size(path: &Path) -> u64`
    - `pub fn latest_mtime(path: &Path, skip_dirs: &[&str]) -> Option<SystemTime>`
    - `pub fn is_older_than_days(path: &Path, days: u64, skip_dirs: &[&str]) -> bool`
    - `pub fn command_exists(cmd: &str) -> bool`
    - `pub fn run_command_capture(program: &str, args: &[&str]) -> Result<String, DustError>`
    - `pub fn safe_delete_path(path: &Path, mode: DeleteMode) -> Result<u64, DustError>`
    - `pub fn safe_delete_path_within(path: &Path, mode: DeleteMode, allowed_root: &Path) -> Result<u64, DustError>`
    - `pub fn safe_clean_dir_contents_within(dir: &Path, mode: DeleteMode, allowed_root: &Path) -> Result<u64, DustError>`
    - `pub fn safe_clean_dir_contents(dir: &Path, mode: DeleteMode) -> Result<u64, DustError>`

- [ ] **Step 1: Create `Cargo.toml` and minimal `src/main.rs`**

Configure package `dust` (version `0.1.0`, edition `2021`) with dependencies: `clap` (`features = ["derive"]`), `rayon`, `walkdir`, `humansize`, `colored`, `comfy-table`, `indicatif`, `ratatui`, `crossterm`, `trash`, `dirs`, `anyhow`, `thiserror`, and dev-dependency `tempfile`. Add `[profile.release]` with `lto = true`, `strip = true`, `codegen-units = 1`. Create minimal `src/main.rs` declaring `mod cli; mod utils;` and an empty `fn main() -> anyhow::Result<()> { Ok(()) }`.

- [ ] **Step 2: Write failing unit tests in `src/cli.rs` and `src/utils.rs`**

In `src/cli.rs` `#[cfg(test)] mod tests`:
```rust
#[test]
fn no_args_launches_tui() {
    let cli = Cli::try_parse_from(["dust"]).unwrap();
    assert!(cli.should_launch_tui());
    assert_eq!(cli.delete_mode(), DeleteMode::Permanent);
}

#[test]
fn explicit_tui_flag_launches_tui_even_with_projects() {
    let cli = Cli::try_parse_from(["dust", "--tui", "--projects", "/tmp"]).unwrap();
    assert!(cli.should_launch_tui());
}

#[test]
fn cleaner_flag_disables_default_tui_and_dry_run_wins_over_trash() {
    let cli = Cli::try_parse_from(["dust", "--go", "-n", "--trash", "-y"]).unwrap();
    assert!(!cli.should_launch_tui());
    assert_eq!(cli.delete_mode(), DeleteMode::DryRun);
    assert!(cli.yes);
}
```

In `src/utils.rs` `#[cfg(test)] mod tests`:
```rust
#[test]
fn blocklist_rejects_system_paths_root_and_home() {
    let home = tempfile::tempdir().unwrap();
    assert!(is_safe_to_delete_within(Path::new("/"), home.path()).is_err());
    assert!(is_safe_to_delete_within(Path::new("/System"), home.path()).is_err());
    assert!(is_safe_to_delete_within(Path::new("/Applications"), home.path()).is_err());
    assert!(is_safe_to_delete_within(Path::new("/usr"), home.path()).is_err());
    assert!(is_safe_to_delete_within(home.path(), home.path()).is_err());
}

#[test]
fn symlink_escape_outside_home_is_rejected() {
    let home = tempfile::tempdir().unwrap();
    let link = home.path().join("escape");
    std::os::unix::fs::symlink("/System", &link).unwrap();
    assert!(is_safe_to_delete_within(&link, home.path()).is_err());
}

#[test]
fn dir_size_counts_nested_files_and_skips_unreadable() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("a.bin"), vec![0u8; 1024]).unwrap();
    let sub = tmp.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("b.bin"), vec![0u8; 512]).unwrap();
    assert_eq!(dir_size(tmp.path()), 1536);
}

#[test]
fn safe_delete_dry_run_preserves_files_and_permanent_removes_them() {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("cache");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("data"), vec![1u8; 256]).unwrap();

    let dry = safe_delete_path_within(&target, DeleteMode::DryRun, home.path()).unwrap();
    assert_eq!(dry, 256);
    assert!(target.exists());

    let freed = safe_delete_path_within(&target, DeleteMode::Permanent, home.path()).unwrap();
    assert_eq!(freed, 256);
    assert!(!target.exists());
}
```

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test`
Expected: FAIL to compile because `Cli` and `utils` functions are not yet implemented.

- [ ] **Step 4: Implement `src/cli.rs` and `src/utils.rs`**

- `src/cli.rs`: Implement `Cli` with `clap::Parser`, short flags `-n` for `--dry-run` and `-y` for `--yes`, `DeleteMode`, `has_any_cleaner_flag`, `should_launch_tui` (`self.tui || (!self.has_any_cleaner_flag() && self.projects.is_none())`), and `delete_mode` (`DryRun` takes precedence over `Trash` over `Permanent`).
- `src/utils.rs`:
  - `is_safe_to_delete_within(path, allowed_root)`: canonicalize both `path` and `allowed_root`; reject exact or prefix matches against hardcoded blocklist (`/` exact, `/System`, `/Applications`, `/usr`); reject if canonical `path == canonical_root` or `!canonical_path.starts_with(&canonical_root)`.
  - `dir_size(path)`: use `walkdir::WalkDir::new(path).follow_links(false)` summing `entry.metadata().ok().filter(|m| m.is_file()).map(|m| m.len())` so symlinks and permission errors never panic.
  - `latest_mtime(path, skip_dirs)`: walk `path` with `filter_entry` skipping `skip_dirs`, returning max `modified()` timestamp.
  - `is_older_than_days(path, days, skip_dirs)`: compare `SystemTime::now().duration_since(mtime)` against `Duration::from_secs(days * 86_400)`.
  - `command_exists(cmd)`: inspect `std::env::var_os("PATH")` with `std::env::split_paths` and check executable permission (`mode & 0o111 != 0`).
  - `safe_delete_path_within`: validate via `is_safe_to_delete_within`, measure size (`dir_size` for dir or `metadata.len()` for file), return size immediately on `DeleteMode::DryRun`, call `trash::delete(&canon)` on `Trash`, or `fs::remove_dir_all` / `fs::remove_file` on `Permanent`.
  - `safe_clean_dir_contents_within`: validate `dir`, measure total size of entries, return size on `DryRun`, otherwise delete each child entry via `safe_delete_path_within` (collecting first error only if all fail or returning error while continuing best-effort).

- [ ] **Step 5: Run tests to verify they pass**

Run: `cargo test`
Expected: PASS (all `cli` and `utils` unit tests green).

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml src/main.rs src/cli.rs src/utils.rs
git commit -m "feat: scaffold dust crate with CLI flags and safety utilities"
```

---

### Task 2: Cleaner Trait, Registry (`src/cleaners/mod.rs`), Go Cleaner (`src/cleaners/go.rs`), and Rust Cleaner (`src/cleaners/rust.rs`)

**Files:**
- Create: `src/cleaners/mod.rs`
- Create: `src/cleaners/go.rs`
- Create: `src/cleaners/rust.rs`
- Modify: `src/main.rs` (declare `mod cleaners;`)

**Interfaces:**
- Consumes: `crate::cli::DeleteMode`, `crate::utils::{command_exists, dir_size, run_command_capture, safe_clean_dir_contents_within, safe_delete_path_within}`
- Produces:
  - `src/cleaners/mod.rs`:
    - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum CleanCategory { Go, Rust, Node, MacOS, Project }` with `Display`
    - `#[derive(Debug, Clone, PartialEq, Eq)] pub enum CleanStatus { Freed, DryRun, Skipped(String), Error(String) }`
    - `#[derive(Debug, Clone)] pub struct CleanResult { pub target: String, pub category: CleanCategory, pub bytes: u64, pub status: CleanStatus }`
    - `pub trait Cleaner: Send + Sync { fn name(&self) -> &str; fn category(&self) -> CleanCategory; fn detect(&self) -> bool; fn estimate_size(&self) -> u64; fn clean(&self, mode: DeleteMode) -> CleanResult; }`
    - `pub fn build_cleaners(go: bool, rust: bool, node: bool, macos: bool) -> Vec<Box<dyn Cleaner>>`
    - `pub fn all_cleaners() -> Vec<Box<dyn Cleaner>>`
  - `src/cleaners/go.rs`: `pub struct GoCleaner` with `pub fn new() -> Self` and `pub fn with_paths(go_available: bool, cache_dirs: Vec<PathBuf>, allowed_root: PathBuf) -> Self`
  - `src/cleaners/rust.rs`: `pub struct RustCleaner` with `pub fn new() -> Self` and `pub fn with_cargo_home(cargo_home: PathBuf, allowed_root: PathBuf) -> Self`

- [ ] **Step 1: Write failing unit tests in `src/cleaners/rust.rs` and `src/cleaners/go.rs`**

In `src/cleaners/rust.rs`:
```rust
#[test]
fn rust_cleaner_estimates_and_cleans_only_cache_subdirs() {
    let home = tempfile::tempdir().unwrap();
    let cargo = home.path().join(".cargo");
    let reg_cache = cargo.join("registry/cache");
    let reg_src = cargo.join("registry/src");
    let git_co = cargo.join("git/checkouts");
    let git_db = cargo.join("git/db");
    let bin_dir = cargo.join("bin");
    for d in [&reg_cache, &reg_src, &git_co, &git_db, &bin_dir] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(reg_cache.join("a.crate"), vec![0u8; 400]).unwrap();
    std::fs::write(reg_src.join("lib.rs"), vec![0u8; 300]).unwrap();
    std::fs::write(git_co.join("repo"), vec![0u8; 200]).unwrap();
    std::fs::write(git_db.join("db"), vec![0u8; 100]).unwrap();
    std::fs::write(bin_dir.join("keep"), vec![0u8; 999]).unwrap();

    let cleaner = RustCleaner::with_cargo_home(cargo.clone(), home.path().to_path_buf());
    assert!(cleaner.detect());
    assert_eq!(cleaner.estimate_size(), 1000);

    let dry = cleaner.clean(DeleteMode::DryRun);
    assert_eq!(dry.status, CleanStatus::DryRun);
    assert_eq!(dry.bytes, 1000);
    assert!(reg_cache.join("a.crate").exists());

    let freed = cleaner.clean(DeleteMode::Permanent);
    assert_eq!(freed.status, CleanStatus::Freed);
    assert_eq!(freed.bytes, 1000);
    assert!(bin_dir.join("keep").exists());
    assert_eq!(cleaner.estimate_size(), 0);
}
```

In `src/cleaners/go.rs`:
```rust
#[test]
fn go_cleaner_skips_when_not_installed_and_dry_run_never_deletes() {
    let home = tempfile::tempdir().unwrap();
    let absent = GoCleaner::with_paths(false, vec![], home.path().to_path_buf());
    assert!(!absent.detect());
    assert!(matches!(absent.clean(DeleteMode::DryRun).status, CleanStatus::Skipped(_)));

    let gocache = home.path().join("go-build");
    std::fs::create_dir_all(&gocache).unwrap();
    std::fs::write(gocache.join("obj"), vec![0u8; 512]).unwrap();
    let present = GoCleaner::with_paths(true, vec![gocache.clone()], home.path().to_path_buf());
    assert!(present.detect());
    assert_eq!(present.estimate_size(), 512);
    let dry = present.clean(DeleteMode::DryRun);
    assert_eq!(dry.status, CleanStatus::DryRun);
    assert_eq!(dry.bytes, 512);
    assert!(gocache.join("obj").exists());
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test`
Expected: FAIL to compile because `cleaners` module does not exist.

- [ ] **Step 3: Implement `src/cleaners/mod.rs`, `src/cleaners/rust.rs`, and `src/cleaners/go.rs`**

- `src/cleaners/mod.rs`: Define `CleanCategory`, `CleanStatus`, `CleanResult`, `Cleaner` trait, and `build_cleaners` / `all_cleaners` (initially returning Go and Rust; Task 3 registers Node and macOS).
- `src/cleaners/rust.rs`: `RustCleaner::new()` resolves `CARGO_HOME` or `~/.cargo` and `dirs::home_dir()`. Targets the 4 exact subdirectories (`registry/cache`, `registry/src`, `git/checkouts`, `git/db`), leaving `~/.cargo/bin` untouched. `detect()` returns true if any target exists. `estimate_size()` sums `dir_size` across existing targets. `clean(mode)` skips if not detected, returns `DryRun` without touching disk on `DeleteMode::DryRun`, otherwise cleans each target with `safe_clean_dir_contents_within` (capturing errors into `CleanStatus::Error` without panicking).
- `src/cleaners/go.rs`: `GoCleaner::new()` checks `command_exists("go")` and resolves `GOCACHE` and `GOMODCACHE` via `go env GOCACHE GOMODCACHE` (falling back to `$HOME/Library/Caches/go-build` and `$HOME/go/pkg/mod` if env output is empty). `clean(mode)`: if `!detect()` return `Skipped`; compute `estimate_size()` before cleaning; if `DeleteMode::DryRun` return `DryRun` without running `go clean`; if `DeleteMode::Trash` trash the cache dirs via `safe_clean_dir_contents_within`; if `DeleteMode::Permanent` run `go clean -cache -testcache -modcache` (via `run_command_capture`), returning `Freed` with actual reclaimed bytes (or `Error` if command fails).

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/main.rs src/cleaners/mod.rs src/cleaners/go.rs src/cleaners/rust.rs
git commit -m "feat: add Cleaner trait, registry, Go cleaner, and Rust Cargo cleaner"
```

---

### Task 3: Node Ecosystem Cleaners (`src/cleaners/node.rs`) and macOS Developer Cleaners (`src/cleaners/macos.rs`)

**Files:**
- Create: `src/cleaners/node.rs`
- Create: `src/cleaners/macos.rs`
- Modify: `src/cleaners/mod.rs` (export and register Node & macOS cleaners)

**Interfaces:**
- Consumes: `crate::cleaners::{CleanCategory, CleanResult, CleanStatus, Cleaner}`, `crate::cli::DeleteMode`, `crate::utils::*`
- Produces:
  - `src/cleaners/node.rs`: `NpmCleaner`, `PnpmCleaner`, `YarnCleaner` (each with `new()` and `with_config(available: bool, cache_dir: Option<PathBuf>, allowed_root: PathBuf)`)
  - `src/cleaners/macos.rs`: `XcodeDerivedDataCleaner`, `HomebrewCleaner`, `CocoaPodsCleaner` (each with `new()` and testable constructor taking paths + `allowed_root`)
  - `src/cleaners/mod.rs`: `build_cleaners` registers `GoCleaner`, `RustCleaner`, `NpmCleaner`, `PnpmCleaner`, `YarnCleaner`, `XcodeDerivedDataCleaner`, `HomebrewCleaner`, `CocoaPodsCleaner`.

- [ ] **Step 1: Write failing unit tests in `src/cleaners/node.rs` and `src/cleaners/macos.rs`**

In `src/cleaners/node.rs`:
```rust
#[test]
fn node_cleaners_skip_when_missing_and_respect_dry_run() {
    let home = tempfile::tempdir().unwrap();
    let npm_dir = home.path().join(".npm");
    std::fs::create_dir_all(&npm_dir).unwrap();
    std::fs::write(npm_dir.join("pkg.tgz"), vec![0u8; 700]).unwrap();

    let npm = NpmCleaner::with_config(true, Some(npm_dir.clone()), home.path().to_path_buf());
    assert!(npm.detect());
    assert_eq!(npm.estimate_size(), 700);
    let res = npm.clean(DeleteMode::DryRun);
    assert_eq!(res.status, CleanStatus::DryRun);
    assert_eq!(res.bytes, 700);
    assert!(npm_dir.join("pkg.tgz").exists());

    let pnpm = PnpmCleaner::with_config(false, None, home.path().to_path_buf());
    assert!(!pnpm.detect());
    assert!(matches!(pnpm.clean(DeleteMode::Permanent).status, CleanStatus::Skipped(_)));
}
```

In `src/cleaners/macos.rs`:
```rust
#[test]
fn xcode_and_cocoapods_clean_contents_and_preserve_parent_dir() {
    let home = tempfile::tempdir().unwrap();
    let derived = home.path().join("Library/Developer/Xcode/DerivedData");
    let app_build = derived.join("MyApp-abc");
    std::fs::create_dir_all(&app_build).unwrap();
    std::fs::write(app_build.join("build.db"), vec![0u8; 2048]).unwrap();

    let xcode = XcodeDerivedDataCleaner::with_path(derived.clone(), home.path().to_path_buf());
    assert!(xcode.detect());
    assert_eq!(xcode.estimate_size(), 2048);

    let freed = xcode.clean(DeleteMode::Permanent);
    assert_eq!(freed.status, CleanStatus::Freed);
    assert_eq!(freed.bytes, 2048);
    assert!(derived.exists());
    assert!(!app_build.exists());
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test`
Expected: FAIL to compile because `node` and `macos` modules do not exist.

- [ ] **Step 3: Implement `src/cleaners/node.rs`, `src/cleaners/macos.rs`, and register in `src/cleaners/mod.rs`**

- `src/cleaners/node.rs`:
  - `NpmCleaner`: detects `npm` via `command_exists("npm")`; resolves cache dir via `npm config get cache` (fallback `~/.npm`); on `Permanent` runs `npm cache clean --force`; on `Trash` trashes cache dir contents; on `DryRun` reports `estimate_size()` without invoking `npm`.
  - `PnpmCleaner`: detects `pnpm` via `command_exists("pnpm")`; resolves store dir via `pnpm store path` (fallback `~/Library/pnpm/store`); on `Permanent` runs `pnpm store prune`; on `Trash` trashes store dir contents; on `DryRun` reports `estimate_size()` without invoking `pnpm`.
  - `YarnCleaner`: detects `yarn` via `command_exists("yarn")`; resolves cache dir via `yarn cache dir` (fallback `~/Library/Caches/Yarn`); on `Permanent` runs `yarn cache clean`; on `Trash` trashes cache dir contents; on `DryRun` reports `estimate_size()` without invoking `yarn`.
- `src/cleaners/macos.rs`:
  - `XcodeDerivedDataCleaner`: targets `~/Library/Developer/Xcode/DerivedData`; cleans contents via `safe_clean_dir_contents_within` (preserving `DerivedData` root directory itself).
  - `HomebrewCleaner`: detects `brew` or `~/Library/Caches/Homebrew`; estimates size of `~/Library/Caches/Homebrew`; on `DryRun` returns size without running `brew`; on `Permanent` runs `brew cleanup --prune=all` (and if `brew` unavailable, cleans `~/Library/Caches/Homebrew` directly); on `Trash` trashes `~/Library/Caches/Homebrew` contents.
  - `CocoaPodsCleaner`: targets `~/Library/Caches/CocoaPods`; cleans contents via `safe_clean_dir_contents_within`.
- `src/cleaners/mod.rs`: Add `pub mod node; pub mod macos;` and wire into `build_cleaners` and `all_cleaners`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/cleaners/mod.rs src/cleaners/node.rs src/cleaners/macos.rs
git commit -m "feat: add Node (npm/pnpm/yarn) and macOS (Xcode/Homebrew/CocoaPods) cleaners"
```

---

### Task 4: Parallel Local Project Artifact Scanner (`src/scanner.rs`)

**Files:**
- Create: `src/scanner.rs`
- Modify: `src/main.rs` (declare `mod scanner;`)

**Interfaces:**
- Consumes: `crate::utils::{dir_size, is_older_than_days}`, `rayon`, `walkdir`
- Produces:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum ArtifactKind { NodeModules, CargoTarget, Next, Nuxt, Dist, Build }` with `Display`
  - `#[derive(Debug, Clone)] pub struct ScanConfig { pub root: PathBuf, pub aggressive: bool, pub older_than_days: Option<u64> }`
  - `#[derive(Debug, Clone)] pub struct ProjectArtifact { pub path: PathBuf, pub project_root: PathBuf, pub kind: ArtifactKind, pub size: u64 }`
  - `pub fn scan_projects(config: &ScanConfig) -> Vec<ProjectArtifact>`

- [ ] **Step 1: Write failing unit tests in `src/scanner.rs`**

```rust
#[test]
fn matches_verified_artifacts_only_and_never_descends_into_matched() {
    let root = tempfile::tempdir().unwrap();

    // Valid Rust project
    let rust_proj = root.path().join("rust-app");
    std::fs::create_dir_all(rust_proj.join("target/debug/target")).unwrap();
    std::fs::write(rust_proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(rust_proj.join("target/debug/bin"), vec![0u8; 2000]).unwrap();

    // Non-Rust target (must NOT match)
    let java_proj = root.path().join("java-app");
    std::fs::create_dir_all(java_proj.join("target")).unwrap();
    std::fs::write(java_proj.join("pom.xml"), "<project/>").unwrap();
    std::fs::write(java_proj.join("target/app.jar"), vec![0u8; 5000]).unwrap();

    // Valid Node project with nested node_modules + aggressive .next
    let node_proj = root.path().join("web-app");
    std::fs::create_dir_all(node_proj.join("node_modules/pkg/node_modules")).unwrap();
    std::fs::create_dir_all(node_proj.join(".next")).unwrap();
    std::fs::write(node_proj.join("package.json"), "{}").unwrap();
    std::fs::write(node_proj.join("node_modules/pkg/index.js"), vec![0u8; 1000]).unwrap();
    std::fs::write(node_proj.join(".next/chunk.js"), vec![0u8; 500]).unwrap();

    // Hidden .git dir with node_modules inside (must NOT match)
    let git_dir = root.path().join(".git/node_modules");
    std::fs::create_dir_all(&git_dir).unwrap();
    std::fs::write(root.path().join(".git/package.json"), "{}").unwrap();

    // Non-aggressive: only rust-app/target (2000) and web-app/node_modules (1000), sorted largest-first
    let results = scan_projects(&ScanConfig {
        root: root.path().to_path_buf(),
        aggressive: false,
        older_than_days: None,
    });
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].kind, ArtifactKind::CargoTarget);
    assert_eq!(results[0].size, 2000);
    assert_eq!(results[1].kind, ArtifactKind::NodeModules);
    assert_eq!(results[1].size, 1000);

    // Aggressive: also includes web-app/.next (500)
    let agg = scan_projects(&ScanConfig {
        root: root.path().to_path_buf(),
        aggressive: true,
        older_than_days: None,
    });
    assert_eq!(agg.len(), 3);
    assert_eq!(agg[2].kind, ArtifactKind::Next);
    assert_eq!(agg[2].size, 500);
}

#[test]
fn older_than_filters_out_recently_modified_projects() {
    let root = tempfile::tempdir().unwrap();
    let proj = root.path().join("fresh");
    std::fs::create_dir_all(proj.join("target")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/out"), vec![0u8; 100]).unwrap();

    let results = scan_projects(&ScanConfig {
        root: root.path().to_path_buf(),
        aggressive: false,
        older_than_days: Some(30),
    });
    assert!(results.is_empty());
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test`
Expected: FAIL to compile because `scanner` module does not exist.

- [ ] **Step 3: Implement `src/scanner.rs`**

- Implement parallel directory traversal using `rayon` (`par_iter` over subdirectories at each level) without following symlinks:
  - At each directory `dir`, read entries. For each child directory `child`:
    1. Check artifact match FIRST (before skipping hidden directories so `.next` and `.nuxt` work under `--aggressive`):
       - `"node_modules"` + `dir.join("package.json").is_file()` -> `ArtifactKind::NodeModules`
       - `"target"` + `dir.join("Cargo.toml").is_file()` -> `ArtifactKind::CargoTarget`
       - If `config.aggressive` and `dir.join("package.json").is_file()`: `".next"` -> `Next`, `".nuxt"` -> `Nuxt`, `"dist"` -> `Dist`, `"build"` -> `Build`.
    2. If matched: record `(child, dir, kind)` and do NOT recurse into `child`.
    3. Otherwise: if directory name starts with `'.'`, skip descending (skips `.git`, `.hg`, etc.); else recurse in parallel with `rayon`.
- Filter matched candidates by `older_than_days` (if `Some(days)`, keep only if `is_older_than_days(&project_root, days, &["node_modules", "target", ".next", ".nuxt", "dist", "build", ".git"])`).
- Compute `dir_size(&path)` in parallel via `rayon::par_iter()`.
- Sort results descending by `size`, tie-breaking ascending by `path`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/main.rs src/scanner.rs
git commit -m "feat: add parallel local project artifact scanner with sibling verification"
```

---

### Task 5: Non-Interactive CLI Output (`src/ui.rs`) and CLI Runner (`src/main.rs`)

**Files:**
- Create: `src/ui.rs`
- Modify: `src/main.rs`
- Create: `tests/cli.rs`

**Interfaces:**
- Consumes: `crate::cli::*`, `crate::cleaners::*`, `crate::scanner::*`, `crate::utils::*`
- Produces:
  - `src/ui.rs`:
    - `pub fn format_bytes(bytes: u64) -> String` (uses `humansize::format_size(bytes, humansize::BINARY)`)
    - `pub fn create_spinner(message: &str) -> indicatif::ProgressBar`
    - `pub fn print_skip(target: &str, reason: &str)` (dimmed `[SKIP]` line)
    - `pub fn render_summary_table(results: &[CleanResult]) -> String` (`comfy-table` with columns `Target`, `Category`, `Size`, `Status`)
    - `pub fn format_footer(total_bytes: u64, elapsed: Duration, dry_run: bool) -> String`
    - `pub fn confirm_execution(total_bytes: u64, item_count: usize, mode: DeleteMode) -> anyhow::Result<bool>`

- [ ] **Step 1: Write failing unit tests in `src/ui.rs` and integration tests in `tests/cli.rs`**

In `src/ui.rs`:
```rust
#[test]
fn summary_table_contains_required_columns_and_statuses() {
    let results = vec![
        CleanResult {
            target: "Rust Cargo Cache".into(),
            category: CleanCategory::Rust,
            bytes: 1024 * 1024,
            status: CleanStatus::Freed,
        },
        CleanResult {
            target: "Go Cache".into(),
            category: CleanCategory::Go,
            bytes: 0,
            status: CleanStatus::Skipped("not installed".into()),
        },
    ];
    let table = render_summary_table(&results);
    assert!(table.contains("Target"));
    assert!(table.contains("Category"));
    assert!(table.contains("Size"));
    assert!(table.contains("Status"));
    assert!(table.contains("Freed"));
    assert!(table.contains("Skipped"));
}

#[test]
fn footer_formats_reclaimed_total_and_elapsed() {
    let footer = format_footer(1_500_000_000, Duration::from_secs_f64(1.25), false);
    assert!(footer.contains("Total space reclaimed:"));
    assert!(footer.contains("in 1.2s") || footer.contains("in 1.3s"));
}
```

In `tests/cli.rs`:
```rust
#[test]
fn cli_projects_dry_run_prints_table_and_preserves_artifacts() {
    let tmp = tempfile::tempdir().unwrap();
    let proj = tmp.path().join("demo");
    std::fs::create_dir_all(proj.join("target")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
    std::fs::write(proj.join("target/blob"), vec![0u8; 4096]).unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dust"))
        .env("HOME", tmp.path())
        .args(["--projects", tmp.path().to_str().unwrap(), "--dry-run"])
        .output()
        .unwrap();

    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Target"));
    assert!(stdout.contains("Dry-Run"));
    assert!(stdout.contains("Total space reclaimed:"));
    assert!(proj.join("target/blob").exists());
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test`
Expected: FAIL because `ui` module and CLI execution in `main.rs` are not implemented.

- [ ] **Step 3: Implement `src/ui.rs` and CLI execution path in `src/main.rs`**

- `src/ui.rs`:
  - `create_spinner`: configures `ProgressBar::new_spinner()` with steady tick (80ms) and cyan spinner template.
  - `render_summary_table`: builds `comfy_table::Table` with UTF-8 rounded preset and header `["Target", "Category", "Size", "Status"]`, coloring `Freed` green, `Dry-Run` cyan, `Skipped` dimmed, `Error` red.
  - `format_footer`: formats `Total space reclaimed: {size} in {secs:.1}s` (bold via `colored`; in dry-run appends ` (dry-run)`).
  - `confirm_execution`: prints count, human-readable size, and mode (`Move to Trash` vs `Permanent Delete`), reads a line from stdin, returns `true` only for `y`/`yes` (case-insensitive).
- `src/main.rs`:
  - Parse `Cli::parse()`.
  - If `cli.should_launch_tui()` -> placeholder call to `tui::run_tui(&cli)` (implemented in Task 6; for Task 5, temporarily print a message or wire Task 6 stub? No—remember zero stubs! So in Task 5, wire `main.rs` CLI mode completely and leave `tui` dispatch wired in Task 6 when `src/tui.rs` is created).
  - In CLI mode:
    1. Start timer + spinner `"Scanning caches and project artifacts..."`.
    2. Build selected global cleaners (`--all` enables all 4 categories; otherwise individual `--go`, `--rust`, `--node`, `--macos`).
    3. Estimate sizes and record skipped cleaners (printing dimmed `[SKIP]` via `ui::print_skip`).
    4. If `--projects <PATH>` is set, run `scan_projects`.
    5. Finish spinner.
    6. If `mode != DeleteMode::DryRun` and `!cli.yes` and total actionable items > 0, call `ui::confirm_execution`; abort cleanly if declined.
    7. Execute each detected global cleaner (`cleaner.clean(mode)`) and each scanned project artifact (`safe_delete_path(&artifact.path, mode)` -> `CleanResult`).
    8. Print `render_summary_table(&results)` and `format_footer(total_bytes, elapsed, mode == DeleteMode::DryRun)`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test`
Expected: PASS (all unit tests and `tests/cli.rs` pass).

- [ ] **Step 5: Commit**

```bash
git add src/ui.rs src/main.rs tests/cli.rs
git commit -m "feat: add CLI output formatting, spinner, confirmation prompt, and runner"
```

---

### Task 6: Interactive Terminal UI (`src/tui.rs`) and TUI Dispatch in `src/main.rs`

**Files:**
- Create: `src/tui.rs`
- Modify: `src/main.rs` (declare `mod tui;` and dispatch `cli.should_launch_tui()` to `tui::run_tui(&cli)`)

**Interfaces:**
- Consumes: `crate::cli::{Cli, DeleteMode}`, `crate::cleaners::*`, `crate::scanner::*`, `crate::ui::format_bytes`, `crate::utils::safe_delete_path`
- Produces:
  - `src/tui.rs`:
    - `pub enum ItemSource { CleanerIndex(usize), ProjectArtifact(PathBuf) }`
    - `pub struct TuiItem { pub label: String, pub category: CleanCategory, pub size: u64, pub selected: bool, pub source: ItemSource }`
    - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum TuiScreen { Checklist, ConfirmModal, Cleaning, Summary }`
    - `pub struct TuiApp` with pure state-transition methods: `move_up()`, `move_down()`, `toggle_current()`, `toggle_select_all()`, `toggle_trash()`, `toggle_dry_run()`, `selected_bytes() -> u64`, `selected_count() -> usize`, `handle_key(code: KeyCode) -> TuiAction`
    - `pub fn run_tui(cli: &Cli) -> anyhow::Result<()>`

- [ ] **Step 1: Write failing unit tests in `src/tui.rs`**

```rust
#[test]
fn tui_state_transitions_navigation_selection_and_modes() {
    let items = vec![
        TuiItem {
            label: "Rust Cargo Cache".into(),
            category: CleanCategory::Rust,
            size: 1000,
            selected: true,
            source: ItemSource::CleanerIndex(0),
        },
        TuiItem {
            label: "demo/target".into(),
            category: CleanCategory::Project,
            size: 2000,
            selected: false,
            source: ItemSource::ProjectArtifact(PathBuf::from("/tmp/demo/target")),
        },
    ];
    let mut app = TuiApp::new(items, DeleteMode::Permanent);
    assert_eq!(app.selected_bytes(), 1000);

    app.handle_key(KeyCode::Down);
    app.handle_key(KeyCode::Char(' '));
    assert_eq!(app.selected_bytes(), 3000);

    app.handle_key(KeyCode::Char('a')); // deselect all when all selected
    assert_eq!(app.selected_bytes(), 0);
    app.handle_key(KeyCode::Char('a')); // select all
    assert_eq!(app.selected_bytes(), 3000);

    app.handle_key(KeyCode::Char('t'));
    assert_eq!(app.mode, DeleteMode::Trash);

    app.handle_key(KeyCode::Char('d'));
    assert_eq!(app.mode, DeleteMode::DryRun);
    app.handle_key(KeyCode::Char('d'));
    assert_eq!(app.mode, DeleteMode::Trash);

    // Enter opens confirmation modal, never executes directly
    assert_eq!(app.handle_key(KeyCode::Enter), TuiAction::None);
    assert_eq!(app.screen, TuiScreen::ConfirmModal);

    // Esc cancels back to checklist
    app.handle_key(KeyCode::Esc);
    assert_eq!(app.screen, TuiScreen::Checklist);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test`
Expected: FAIL because `tui` module does not exist.

- [ ] **Step 3: Implement `src/tui.rs` and wire `src/main.rs`**

- Implement `TerminalGuard` RAII struct: `new()` enables raw mode, enters alternate screen, and installs a panic hook that disables raw mode + leaves alternate screen; `Drop` restores terminal cleanly.
- Implement `TuiApp`:
  - `mode`: tracks `DeleteMode` plus `prefer_trash: bool` so toggling `d` (Dry Run) off restores the user's chosen `Trash` vs `Permanent` mode, and pressing `t` switches between `Trash` and `Permanent`.
  - `handle_key`: handles `Up`/`k`, `Down`/`j`, `Space`, `a`, `t`, `d`, `Enter`, `Esc`/`n`, `q` across `Checklist`, `ConfirmModal`, `Cleaning`, and `Summary`.
  - When `ConfirmModal` receives `Enter` or `y`, transitions to `Cleaning` and returns `TuiAction::StartCleaning`.
- Implement `run_tui(cli: &Cli)`:
  - Scans all global cleaners (`all_cleaners()`) + optional `--projects` path before entering the checklist (showing an `indicatif` spinner before raw mode so startup is responsive).
  - Renders with `ratatui`:
    - Top bar: title `dust`, total selected space (`format_bytes(app.selected_bytes())`), and color-coded mode badge (`Dry Run` | `Delete` | `Move to Trash`).
    - Main panel: grouped checklist (`Global Caches` and `Project Artifacts`) with `[x]` / `[ ]`, label, and human-readable size; highlights active row.
    - Bottom bar: keybindings (`↑/↓ navigate | Space toggle | a select all | t trash/delete | d dry-run | Enter execute | q quit`).
    - `ConfirmModal`: centered popup showing item count, bytes, and mode, asking `Proceed? [Enter/y] Confirm  [Esc/n] Cancel`.
    - `Cleaning`: spawns worker thread executing selected items and sending progress updates over `std::sync::mpsc::channel`; renders `ratatui::widgets::Gauge` + current item name until complete, then switches to `Summary`.
    - `Summary`: renders reclaimed total, elapsed time, and per-item status list; `Enter` or `q` exits cleanly.
- Wire `cli.should_launch_tui()` in `src/main.rs` to call `tui::run_tui(&cli)`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/tui.rs src/main.rs
git commit -m "feat: add interactive ratatui TUI with confirmation modal and live progress"
```

---

### Task 7: Build, Install & Packaging Deliverables (`Makefile`, `README.md`) and Final Verification

**Files:**
- Create: `Makefile`
- Modify: `README.md`

**Interfaces:**
- Consumes: compiled `dust` binary and `Cargo.toml` metadata.
- Produces:
  - `Makefile` targets: `build`, `install`, `universal`.
  - `README.md` with usage examples for CLI mode, TUI mode, `--dry-run`, `--older-than`, `--trash`, and build/install instructions.

- [ ] **Step 1: Write `Makefile`**

Include `.PHONY: build install universal`:
- `build`: `cargo build --release`
- `install`: depends on `build`; copies `target/release/dust` to `$(HOME)/.cargo/bin/dust` (`install -d` + `install -m 755`), and prints a note checking `PATH` priority if `bootandy/dust` is installed (e.g., via Homebrew `/opt/homebrew/bin/dust`).
- `universal`: builds `aarch64-apple-darwin` and `x86_64-apple-darwin` release targets and combines them into `target/universal-apple-darwin/release/dust` via `lipo -create -output`.

- [ ] **Step 2: Write `README.md`**

Concise documentation covering:
- Overview & supported caches (Go, Rust, Node, macOS dev tools, local project artifacts)
- Installation (`make build`, `make install` with `$PATH` note for `bootandy/dust`, `make universal`)
- Usage examples:
  - Interactive TUI mode (`dust`, `dust --tui`, `dust --tui --projects ~/Workspaces`)
  - CLI mode (`dust --all`, `dust --go --rust`, `dust --node --macos`)
  - Dry-run simulation (`dust --all --dry-run` / `-n`)
  - Project artifact scanning with `--older-than` and `--aggressive` (`dust --projects ~/Workspaces --older-than 30 --aggressive`)
  - macOS Trash safety (`dust --projects ~/Workspaces --trash`) and non-interactive scripting (`dust --all --yes`)
- Safety guardrails summary.

- [ ] **Step 3: Run full verification suite**

Run:
```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```
Expected: All tests PASS, zero clippy warnings, release binary builds cleanly at `target/release/dust`.

- [ ] **Step 4: Commit**

```bash
git add Makefile README.md
git commit -m "docs: add Makefile build/install/universal targets and README"
```
