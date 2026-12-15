# Track 3: Config File & Smart Safety (`config.toml`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a cross-platform `config.toml` configuration system so `dust` remembers default project workspace roots, `--older-than` / `--trash` defaults, pinned exclude paths (never touched), and user-defined custom cache targets.

**Architecture:** Introduce `src/config.rs` backed by `serde` + `toml`, loading from the OS-native config path (`dirs::config_dir()/dust/config.toml` or `--config <PATH>`), with CLI flags always taking precedence over config defaults. Extend `ScanConfig` (`src/scanner.rs`) with `excludes: Vec<PathBuf>`, add `CustomCacheCleaner` (`src/cleaners/custom.rs`) strictly gated by the `$HOME` safety blocklist, and auto-populate TUI project scans from configured `project_roots` when `dust` is launched with no arguments.

**Tech Stack:** Rust (2021 edition), `serde` (`features = ["derive"]`), `toml`, existing `dust` crate dependencies.

**Spec:** Track 3 of the approved 4-track roadmap in this conversation. Assumes Track 1 (`src/platform.rs`) is merged.

## Global Constraints

- Zero TODOs, stubs, or placeholders; `cargo clippy --all-targets -- -D warnings` must pass on macOS, Linux, and Windows.
- Missing `config.toml` is NOT an error — `dust` uses sensible built-in defaults silently.
- Malformed `config.toml` MUST fail fast with a clear, actionable error message (never silently fall back to defaults and risk ignoring a user's `exclude` list!).
- CLI flags always override `config.toml` defaults (`--older-than`, `--trash`, `--projects`).
- User-defined `[[custom_caches]]` entries MUST still pass `is_safe_to_delete` (never able to bypass the hardcoded safety blocklist or escape `$HOME`).

## Review Focus

1. **Silent config parse failure bypassing `exclude` list**: If `config.toml` has a syntax error and `dust` silently fell back to default config, pinned repositories in `exclude` could be deleted! Parsing errors must abort execution immediately. (Pinned in Task 1.)
2. **Tilde (`~`) expansion in `config.toml` paths**: Users naturally write `"~/Workspaces"` or `"~/Workspaces/critical-repo"` in TOML; `src/config.rs` must expand leading `~/` against `dirs::home_dir()` on all OSes. (Pinned in Task 1.)
3. **Exclude matching via canonical/prefix paths**: Excluding `/Users/dev/Workspaces/prod-app` must prevent scanning or deleting `prod-app/target` and `prod-app/node_modules`, even if `--projects` is passed via a relative path or symlink. (Pinned in Task 2.)
4. **Custom cache targets attempting blocklist bypass**: A user mistakenly writing `path = "/"` or `path = "/etc"` or `path = "~"` in `[[custom_caches]]` must be rejected by `is_safe_to_delete_within` with `CleanStatus::Error`, never deleted. (Pinned in Task 3.)
5. **Running `dust` with no args when `project_roots` are configured**: TUI startup must scan all configured `project_roots` (deduplicated) alongside global caches, without crashing if one configured root no longer exists. (Pinned in Task 3.)

---

## File Structure

- Modify: `Cargo.toml` — Add `serde = { version = "1.0", features = ["derive"] }` and `toml = "0.8"`.
- Create: `src/config.rs` — `DustConfig`, `DefaultsConfig`, `CustomCacheConfig`, `load_config`, `expand_tilde`, `default_config_path`, `init_default_config`.
- Create: `src/cleaners/custom.rs` — `CustomCacheCleaner` implementing `Cleaner` (`CleanCategory::Custom`).
- Modify: `src/scanner.rs` — Add `excludes: Vec<PathBuf>` to `ScanConfig` and skip excluded subtrees during `collect_candidates`.
- Modify: `src/cleaners/mod.rs` — Add `CleanCategory::Custom`, register `CustomCacheCleaner` instances from config.
- Modify: `src/cli.rs`, `src/main.rs`, `src/tui.rs` — Add `--config <PATH>` and `--init-config` flags; merge config defaults with CLI overrides; support multiple project roots in CLI & TUI.
- Modify: `README.md` — Document `config.toml` schema and examples.

---

### Task 1: Config Schema, Loader, Tilde Expansion & `--init-config` (`src/config.rs`)

**Files:**
- Modify: `Cargo.toml`
- Create: `src/config.rs`
- Modify: `src/main.rs` (declare `mod config;`)

**Interfaces:**
- Produces in `src/config.rs`:
  - `#[derive(Debug, Clone, Default, Deserialize, Serialize)] pub struct DustConfig`:
    - `pub defaults: DefaultsConfig` (`trash: bool`, `older_than: Option<u64>`, `aggressive: bool`)
    - `pub project_roots: Vec<PathBuf>`
    - `pub exclude: Vec<PathBuf>`
    - `pub custom_caches: Vec<CustomCacheConfig>` (`name: String`, `path: PathBuf`)
  - `pub fn default_config_path() -> Option<PathBuf>`
  - `pub fn expand_tilde(path: &Path, home: Option<&Path>) -> PathBuf`
  - `pub fn load_config_from(path: &Path) -> anyhow::Result<DustConfig>` (returns `Ok(Default)` if file does not exist; returns `Err` on parse error!)
  - `pub fn default_config_template() -> &'static str`

- [ ] **Step 1: Add `serde` and `toml` to `Cargo.toml` and write failing unit tests in `src/config.rs`**

```rust
#[test]
fn missing_config_returns_default_and_invalid_toml_returns_err() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("config.toml");
    let cfg = load_config_from(&missing).unwrap();
    assert!(cfg.project_roots.is_empty());

    std::fs::write(&missing, "not valid = [toml").unwrap();
    assert!(load_config_from(&missing).is_err());
}

#[test]
fn parses_valid_config_and_expands_tilde_paths() {
    let home = Path::new("/Users/tester");
    assert_eq!(expand_tilde(Path::new("~/Workspaces"), Some(home)), PathBuf::from("/Users/tester/Workspaces"));
    assert_eq!(expand_tilde(Path::new("/abs/path"), Some(home)), PathBuf::from("/abs/path"));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test config::tests`
Expected: FAIL to compile.

- [ ] **Step 3: Implement `src/config.rs`**

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml src/config.rs src/main.rs
git commit -m "feat(config): add TOML config schema, loader, and tilde expansion"
```

---

### Task 2: Exclude/Pin List Enforcement in Scanner (`src/scanner.rs`)

**Files:**
- Modify: `src/scanner.rs`
- Modify: `src/main.rs`, `src/tui.rs` (pass `excludes` in `ScanConfig`)

**Interfaces:**
- Consumes: `DustConfig::exclude`
- Produces: `ScanConfig { root: PathBuf, aggressive: bool, older_than_days: Option<u64>, excludes: Vec<PathBuf> }`

- [ ] **Step 1: Write failing unit test in `src/scanner.rs`**

```rust
#[test]
fn excluded_project_paths_are_never_scanned_or_matched() {
    let root = tempfile::tempdir().unwrap();
    let keep = root.path().join("critical-app");
    let clean = root.path().join("old-app");
    for p in [&keep, &clean] {
        std::fs::create_dir_all(p.join("target")).unwrap();
        std::fs::write(p.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(p.join("target/bin"), vec![0u8; 500]).unwrap();
    }
    let results = scan_projects(&ScanConfig {
        root: root.path().to_path_buf(),
        aggressive: false,
        older_than_days: None,
        excludes: vec![keep.clone()],
    });
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].project_root, clean);
}
```

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test scanner::tests`
Expected: FAIL (`excludes` field missing).

- [ ] **Step 3: Implement exclude canonicalization & prefix pruning in `src/scanner.rs`**

Canonicalize each exclude path once before traversal (keeping raw fallback if nonexistent); in `collect_candidates`, skip any directory matching or starting with an excluded path before checking candidates or recursing.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/scanner.rs src/main.rs src/tui.rs
git commit -m "feat(scanner): enforce config exclude/pin list during project scanning"
```

---

### Task 3: Custom User Cache Targets (`src/cleaners/custom.rs`) & Config Wiring in CLI/TUI

**Files:**
- Create: `src/cleaners/custom.rs`
- Modify: `src/cleaners/mod.rs`
- Modify: `src/cli.rs`, `src/main.rs`, `src/tui.rs`
- Modify: `tests/cli.rs`, `README.md`

**Interfaces:**
- Produces:
  - `CleanCategory::Custom`
  - `CustomCacheCleaner::new(name: String, path: PathBuf, allowed_root: PathBuf)`
  - CLI flags: `--config <PATH>`, `--init-config`
  - Effective settings merge: CLI flags override `config.defaults`; TUI scans `cli.projects` if given, otherwise `config.project_roots`.

- [ ] **Step 1: Write failing unit tests in `src/cleaners/custom.rs` and integration test in `tests/cli.rs`**

- Verify `CustomCacheCleaner` rejects blocklisted/outside-home paths (`CleanStatus::Error`), preserves files on `DryRun`, and cleans contents on `Permanent`.
- Verify `dust --config <temp_config.toml> --dry-run` in `tests/cli.rs` respects `exclude` and `custom_caches`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test`
Expected: FAIL.

- [ ] **Step 3: Implement `src/cleaners/custom.rs`, wire config loading & `--init-config` into `src/cli.rs`/`src/main.rs`/`src/tui.rs`, and update `README.md`**

- [ ] **Step 4: Run full verification**

Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo build --release`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add src/cleaners/custom.rs src/cleaners/mod.rs src/cli.rs src/main.rs src/tui.rs tests/cli.rs README.md
git commit -m "feat: add custom cache targets and wire config.toml into CLI and TUI"
```
