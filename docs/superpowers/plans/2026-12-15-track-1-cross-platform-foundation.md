# Track 1: Cross-Platform Foundation (Linux, Windows, macOS) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make `dust` compile, test, and run natively across macOS, Linux, and Windows with OS-appropriate safety blocklists, cache fallback paths, OS-native `--system` cleaners (`--macos` kept as alias), and a GitHub Actions cross-platform CI/release workflow.

**Architecture:** Introduce a dedicated `src/platform.rs` module that centralizes all OS-conditional behavior (`#[cfg(target_os = ...)]`)—safety blocklists, UNC verbatim prefix normalization on Windows, `PATHEXT` executable lookup, symlink/junction deletion, and OS-native cache/config directories. Generalize `--macos` into `--system` (aliasing `--macos` for backward compatibility) and split OS-native cleaners into `src/cleaners/macos.rs`, `src/cleaners/linux.rs`, and `src/cleaners/windows.rs` behind a unified `CleanCategory::System` (or OS-labeled display) registered according to `cfg!(target_os)`.

**Tech Stack:** Rust (2021 edition), existing `dust` crate dependencies (`clap`, `dirs`, `trash`, `rayon`, `walkdir`, `ratatui`, `crossterm`), GitHub Actions (`actions/checkout`, `dtolnay/rust-toolchain`).

**Spec:** Track 1 of the approved 4-track roadmap in this conversation.

## Global Constraints

- Preserve existing hidden `--desktop` and `--cache` CLI flags in `src/cli.rs` and macOS `.app` Makefile targets untouched.
- Zero TODOs, stubs, or placeholders; must compile with zero warnings under `cargo clippy --all-targets -- -D warnings` on macOS, Linux, and Windows.
- Backward compatibility: `--macos` remains a valid CLI alias for `--system`.
- Hardcoded safety blocklists must remain fail-closed on every OS:
  - macOS: `/`, `$HOME`, `/System`, `/Applications`, `/usr`
  - Linux: `/`, `$HOME`, `/usr`, `/etc`, `/var`, `/boot`, `/bin`, `/sbin`, `/lib`, `/proc`, `/sys`
  - Windows: drive roots (`C:\`, etc.), `%USERPROFILE%`, `C:\Windows`, `C:\Program Files`, `C:\Program Files (x86)`, `C:\ProgramData` (case-insensitive comparison, stripping `\\?\` verbatim prefix before matching)
- `--dry-run` (`-n`) must never invoke destructive commands or modify disk on any OS.

## Review Focus

1. **Windows `\\?\` verbatim canonicalization prefix**: `std::fs::canonicalize` on Windows returns `\\?\C:\...`, which breaks naive `starts_with("C:\\Windows")` checks unless normalized. (Pinned in Task 1.)
2. **Windows directory symlinks & junctions**: `std::fs::remove_file` fails on Windows directory symlinks/junctions (`remove_dir` is required on Windows, `remove_file` on Unix); deleting a junction must never recurse into its target. (Pinned in Task 1.)
3. **Windows `PATHEXT` executable discovery**: Tools like `npm`, `pnpm`, and `yarn` are `.cmd` / `.exe` shims on Windows; `command_exists("npm")` must check `PATHEXT` extensions rather than Unix executable mode bits. (Pinned in Task 1.)
4. **Cross-platform `tests/cli.rs` home override**: Setting only `HOME` does not override `dirs::home_dir()` on Windows (`USERPROFILE` is used); integration tests must set both `HOME` and `USERPROFILE`. (Pinned in Task 2.)
5. **Non-macOS compilation of `macos.rs`, `linux.rs`, `windows.rs`**: Cleaner structs and their hermetic `with_*` unit tests must compile on all 3 OSes (or gate only OS-specific `new()` registrations) so `cargo test` exercises all cleaner logic on every CI runner. (Pinned in Task 3.)

---

## File Structure

- Create: `src/platform.rs` — OS-specific blocklists, path normalization, `is_executable`, `strip_trailing_separators`, `remove_symlink`, and default cache path helpers (`go_cache_fallback`, `npm_cache_fallback`, `pnpm_store_fallback`, `yarn_cache_fallback`).
- Modify: `src/utils.rs` — Replace `std::os::unix::*` imports with `crate::platform::*` calls; make unit tests cross-platform.
- Modify: `src/scanner.rs` — Make symlink unit tests cross-platform (`#[cfg(unix)]` / `#[cfg(windows)]`).
- Modify: `src/cleaners/go.rs`, `src/cleaners/node.rs` — Use `crate::platform::*` OS-native fallback cache paths.
- Create: `src/cleaners/linux.rs` — `LinuxbrewCleaner`, `FlatpakCleaner`, `XdgDevCacheCleaner`.
- Create: `src/cleaners/windows.rs` — `NuGetCleaner`, `ScoopCleaner`, `ChocolateyCleaner`, `WingetCacheCleaner`.
- Modify: `src/cleaners/macos.rs` — Add optional `XcodeSimulatorsCleaner` / `XcodeArchivesCleaner` or keep existing 3 cleaners cleanly grouped under `CleanCategory::System`.
- Modify: `src/cleaners/mod.rs`, `src/cli.rs`, `src/main.rs` — Add `--system` flag with `#[arg(long, alias = "macos")]`, register OS-native cleaners via `cfg!(target_os)`.
- Modify: `tests/cli.rs` — Set both `HOME` and `USERPROFILE` for cross-platform integration tests.
- Create: `.github/workflows/ci.yml` — Cross-platform test/clippy/build matrix (`macos-latest`, `ubuntu-latest`, `windows-latest`) and release packaging job.

---

### Task 1: Platform Abstraction Layer (`src/platform.rs`) & Cross-Platform `src/utils.rs` / `src/scanner.rs`

**Files:**
- Create: `src/platform.rs`
- Modify: `src/utils.rs`
- Modify: `src/scanner.rs`
- Modify: `src/main.rs` (declare `mod platform;`)

**Interfaces:**
- Consumes: `std::path::{Path, PathBuf}`, `dirs`
- Produces in `src/platform.rs`:
  - `pub fn normalize_for_comparison(path: &Path) -> PathBuf` (strips Windows `\\?\` prefix)
  - `pub fn is_blocked_path(canonical: &Path) -> bool` (OS-specific blocklists + root/drive-root checks)
  - `pub fn strip_trailing_separators(path: &Path) -> PathBuf` (cross-platform, no `OsStrExt`)
  - `pub fn is_executable_file(path: &Path) -> bool` (Unix mode bits; Windows `PATHEXT` / `.exe`/`.cmd`/`.bat`)
  - `pub fn find_command_in_path(cmd: &str) -> bool`
  - `pub fn remove_symlink_path(link_path: &Path) -> std::io::Result<()>` (handles Unix `remove_file` and Windows file vs dir symlink/junction)
  - `pub fn go_cache_fallback(home: &Path) -> PathBuf`
  - `pub fn npm_cache_fallback(home: &Path) -> PathBuf`
  - `pub fn pnpm_store_fallback(home: &Path) -> PathBuf`
  - `pub fn yarn_cache_fallback(home: &Path) -> PathBuf`

- [ ] **Step 1: Write failing unit tests in `src/platform.rs`**

```rust
#[test]
fn strip_trailing_separators_preserves_root_and_strips_suffixes() {
    assert_eq!(strip_trailing_separators(Path::new("/")), PathBuf::from("/"));
    assert_eq!(strip_trailing_separators(Path::new("/tmp/foo///")), PathBuf::from("/tmp/foo"));
}

#[test]
fn windows_blocklist_and_verbatim_prefix_logic() {
    assert!(is_blocked_windows_str(r"\\?\C:\Windows\System32"));
    assert!(is_blocked_windows_str(r"C:\Program Files\App"));
    assert!(is_blocked_windows_str(r"c:\"));
    assert!(!is_blocked_windows_str(r"C:\Users\dev\AppData\Local\npm-cache"));
}

#[test]
fn linux_blocklist_rejects_system_dirs() {
    assert!(is_blocked_linux_path(Path::new("/etc")));
    assert!(is_blocked_linux_path(Path::new("/usr/local")));
    assert!(is_blocked_linux_path(Path::new("/var/log")));
    assert!(!is_blocked_linux_path(Path::new("/home/dev/.cache")));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test platform::tests`
Expected: FAIL to compile (`platform` module missing).

- [ ] **Step 3: Implement `src/platform.rs` and refactor `src/utils.rs` & `src/scanner.rs`**

- Implement all `src/platform.rs` functions using `#[cfg(unix)]` / `#[cfg(windows)]` cleanly, keeping pure helper functions (`is_blocked_windows_str`, `is_blocked_linux_path`, `is_blocked_macos_path`) compiled on all platforms so unit tests verify all 3 OS blocklists on every host.
- Replace `std::os::unix::*` in `src/utils.rs` with `crate::platform::*` calls.
- Update symlink test helpers in `src/utils.rs` and `src/scanner.rs` to use a tiny `#[cfg(unix)]` / `#[cfg(windows)]` test helper (`create_dir_symlink`, `create_file_symlink`).

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add src/platform.rs src/utils.rs src/scanner.rs src/main.rs
git commit -m "feat(platform): add cross-platform safety blocklists, PATHEXT lookup, and symlink helpers"
```

---

### Task 2: Cross-Platform Fallback Paths in Go & Node Cleaners + Integration Tests

**Files:**
- Modify: `src/cleaners/go.rs`
- Modify: `src/cleaners/node.rs`
- Modify: `tests/cli.rs`

**Interfaces:**
- Consumes: `crate::platform::{go_cache_fallback, npm_cache_fallback, pnpm_store_fallback, yarn_cache_fallback}`
- Produces: OS-native cache fallback resolution in `GoCleaner`, `NpmCleaner`, `PnpmCleaner`, `YarnCleaner`.

- [ ] **Step 1: Write failing unit tests in `src/cleaners/go.rs` and `src/cleaners/node.rs`**

Assert that `parse_go_env_paths` and `parse_cache_dir_output` fall back to `crate::platform::*_fallback(home)` when command output is empty.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test cleaners::go cleaners::node`
Expected: FAIL on fallback mismatch (or compile failure until updated).

- [ ] **Step 3: Update `src/cleaners/go.rs`, `src/cleaners/node.rs`, and `tests/cli.rs`**

- Replace hardcoded `"Library/Caches/go-build"`, `"Library/pnpm/store"`, `"Library/Caches/Yarn"`, `".npm"` fallbacks with `crate::platform::*` functions (which check `XDG_CACHE_HOME`/`XDG_DATA_HOME` on Linux and `LOCALAPPDATA` on Windows).
- Update `tests/cli.rs` to set both `.env("HOME", tmp.path())` and `.env("USERPROFILE", tmp.path())`.

- [ ] **Step 4: Run full test suite**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/cleaners/go.rs src/cleaners/node.rs tests/cli.rs
git commit -m "feat(cleaners): use OS-native XDG/LocalAppData cache fallbacks and cross-platform CLI tests"
```

---

### Task 3: Linux & Windows Native Cleaners and Generalized `--system` Flag (`--macos` Alias)

**Files:**
- Create: `src/cleaners/linux.rs`
- Create: `src/cleaners/windows.rs`
- Modify: `src/cleaners/mod.rs`
- Modify: `src/cli.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `crate::cleaners::{CleanCategory, CleanResult, Cleaner, clean_dirs_with_mode, clean_with_command_or_trash}`
- Produces:
  - `src/cli.rs`: `#[arg(long, alias = "macos")] pub system: bool`
  - `src/cleaners/mod.rs`: `CleanCategory::System` (displaying `"macOS"` / `"Linux"` / `"Windows"` or `"System"`), `build_cleaners(go, rust, node, system)` registering:
    - `#[cfg(target_os = "macos")]`: `XcodeDerivedDataCleaner`, `HomebrewCleaner`, `CocoaPodsCleaner`
    - `#[cfg(target_os = "linux")]`: `LinuxbrewCleaner`, `FlatpakCleaner`, `XdgDevCacheCleaner`
    - `#[cfg(target_os = "windows")]`: `NuGetCleaner`, `ScoopCleaner`, `ChocolateyCleaner`, `WingetCacheCleaner`
  - `src/cleaners/linux.rs`: `LinuxbrewCleaner`, `FlatpakCleaner` (`flatpak uninstall --unused -y` on permanent, skip/dry-run safe), `XdgDevCacheCleaner` (`~/.cache/thumbnails` / dev cache subdirs).
  - `src/cleaners/windows.rs`: `NuGetCleaner` (`~/.nuget/packages` or `dotnet nuget locals all --clear`), `ScoopCleaner` (`~/scoop/cache` or `scoop cache rm *`), `ChocolateyCleaner`, `WingetCacheCleaner` (`%LocalAppData%\Temp\WinGet`).

- [ ] **Step 1: Write failing unit tests in `src/cleaners/linux.rs`, `src/cleaners/windows.rs`, and `src/cli.rs`**

- Test `--system` and `--macos` alias both set `cli.system == true` in `src/cli.rs`.
- Test hermetic `with_*` constructors for `LinuxbrewCleaner`, `FlatpakCleaner`, `NuGetCleaner`, `ScoopCleaner`, `WingetCacheCleaner` (detect, `estimate_size`, `DryRun` non-destruction, `Skipped` when absent, `allowed_root` safety rejection).

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test`
Expected: FAIL to compile (`linux`/`windows` modules and `cli.system` missing).

- [ ] **Step 3: Implement `src/cleaners/linux.rs`, `src/cleaners/windows.rs`, and wire `--system` in `src/cli.rs`, `src/cleaners/mod.rs`, `src/main.rs`**

Ensure all 3 cleaner modules compile unconditionally so unit tests run on every OS, while `build_cleaners` selects the active OS cleaners via `#[cfg(target_os = ...)]`.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/cleaners/linux.rs src/cleaners/windows.rs src/cleaners/mod.rs src/cli.rs src/main.rs
git commit -m "feat: add Linux/Windows native cleaners and generalize --macos into --system"
```

---

### Task 4: Cross-Platform GitHub Actions CI & Release Workflow + README Update

**Files:**
- Create: `.github/workflows/ci.yml`
- Modify: `README.md`

**Interfaces:**
- Consumes: `Cargo.toml`, `Makefile`, `src/`
- Produces:
  - `.github/workflows/ci.yml`:
    - `test` matrix across `ubuntu-latest`, `macos-latest`, `windows-latest` running `cargo test` and `cargo clippy --all-targets -- -D warnings`
    - `release` job (on `v*` tags) building macOS universal (`aarch64-apple-darwin` + `x86_64-apple-darwin` via `lipo`), Linux (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`), and Windows (`x86_64-pc-windows-msvc`) binaries.
  - `README.md`: Updated supported platforms (macOS, Linux, Windows), `--system` (`--macos` alias), and installation instructions per OS.

- [ ] **Step 1: Write `.github/workflows/ci.yml` and update `README.md`**

- [ ] **Step 2: Verify locally**

Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo build --release`
Expected: All tests pass, zero clippy warnings, release binary builds cleanly.

- [ ] **Step 3: Commit**

```bash
git add .github/workflows/ci.yml README.md
git commit -m "ci: add cross-platform Linux/Windows/macOS workflow and update README"
```
