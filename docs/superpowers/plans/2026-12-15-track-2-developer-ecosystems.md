# Track 2: More Developer Ecosystems (Cross-Platform) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Expand `dust` with cross-platform cleaners and project artifact detectors for Python (`pip`, `uv`, `poetry`, `.venv`, `__pycache__`), Docker (build cache & dangling images), JVM/Mobile (`Gradle`, `Maven`, `Flutter`/Dart), and modern JS/TS (`Bun`, `Deno`, `.turbo`, `.parcel-cache`).

**Architecture:** Build directly on the `Cleaner` trait (`src/cleaners/mod.rs`) and `ScanConfig` / `ArtifactKind` (`src/scanner.rs`) established in Track 1. Add four new cleaner modules (`python.rs`, `docker.rs`, `jvm.rs`, `js_extra.rs`), wire corresponding CLI category flags (`--python`, `--docker`, `--jvm`, `--bun`/`--deno` or folded into `--node`), and extend `scanner.rs` with manifest-verified Python and modern JS/TS artifact rules.

**Tech Stack:** Rust (2021 edition), existing `dust` crate dependencies (no new external crates required).

**Spec:** Track 2 of the approved 4-track roadmap in this conversation. Assumes Track 1 (`src/platform.rs`) is merged.

## Global Constraints

- Zero TODOs, stubs, or placeholders; `cargo clippy --all-targets -- -D warnings` must pass on macOS, Linux, and Windows.
- `--dry-run` (`-n`) must NEVER invoke `pip cache purge`, `uv cache clean`, `poetry cache clear`, `docker builder prune`, `docker image prune`, `bun pm cache rm`, or delete any files.
- Docker cleaner must gracefully skip when the `docker` binary is absent OR when the Docker daemon is not running (never hang or panic).
- Project scanner must verify sibling manifests before matching new artifact folders:
  - Python: `__pycache__` (safe anywhere inside a Python project or with `.py` siblings), `.venv` / `venv` (only under `--aggressive` and with sibling `pyproject.toml`, `requirements.txt`, `setup.py`, or `Pipfile`)
  - Modern JS/TS: `.turbo`, `.parcel-cache`, `.cache` (only under `--aggressive` and with sibling `package.json`)
- Preserve existing `--all` behavior (now includes all newly registered ecosystems).

## Review Focus

1. **Docker daemon unreachable or hung**: `docker system df` fails or exits non-zero when Docker Desktop / `dockerd` is stopped — `DockerCleaner::detect()` must return `false` (producing `Skipped`) instead of crashing or returning a noisy error during `dust --all`. (Pinned in Task 2.)
2. **Active Python `.venv` accidental deletion**: Deleting `.venv` / `venv` breaks active Python environments; it must be gated behind `--aggressive` AND sibling Python project manifest verification, never deleted in default `--projects` mode. (Pinned in Task 4.)
3. **Maven/Gradle active wrapper or settings preservation**: Only clean `~/.gradle/caches` and `~/.m2/repository`—never delete `~/.gradle/gradle.properties` or `~/.m2/settings.xml` (which hold credentials). (Pinned in Task 3.)
4. **Docker `--trash` semantics**: Docker build cache and dangling images live inside the Docker VM/daemon, not as user-deletable directories; under `DeleteMode::Trash`, `DockerCleaner` should either skip with a clear explanation (`"Docker caches cannot be moved to Trash; re-run without --trash"`) or clearly document behavior rather than silently permanently deleting when the user asked for `--trash`! (Pinned in Task 2.)
5. **Cross-platform cache path resolution for `pip`, `uv`, `poetry`, `bun`, `deno`, `pub-cache`**: Each tool has distinct macOS (`~/Library/Caches`), Linux (`~/.cache`), and Windows (`%LocalAppData%`) default paths plus env overrides (`PIP_CACHE_DIR`, `UV_CACHE_DIR`, `GRADLE_USER_HOME`, `PUB_CACHE`, `DENO_DIR`, `BUN_INSTALL_CACHE_DIR`). (Pinned in Tasks 1, 3, 4.)

---

## File Structure

- Create: `src/cleaners/python.rs` — `PipCleaner`, `UvCleaner`, `PoetryCleaner`.
- Create: `src/cleaners/docker.rs` — `DockerBuildCacheCleaner`, `DockerDanglingImagesCleaner` (parsing `docker system df --format`).
- Create: `src/cleaners/jvm.rs` — `GradleCleaner`, `MavenCleaner`, `FlutterPubCacheCleaner`.
- Modify: `src/cleaners/node.rs` — Add `BunCleaner` and `DenoCleaner`.
- Modify: `src/cleaners/mod.rs` — Add `CleanCategory::{Python, Docker, Jvm}`, update `build_cleaners` and `all_cleaners`.
- Modify: `src/cli.rs`, `src/main.rs` — Add `--python`, `--docker`, `--jvm` flags (with `Bun`/`Deno` included in `--node`).
- Modify: `src/scanner.rs` — Add `ArtifactKind::{PyCache, PythonVenv, Turbo, ParcelCache}` with sibling manifest verification.
- Modify: `README.md` — Document new ecosystem flags and project artifact types.

---

### Task 1: Python Global Cache Cleaners (`src/cleaners/python.rs`)

**Files:**
- Create: `src/cleaners/python.rs`
- Modify: `src/cleaners/mod.rs`
- Modify: `src/cli.rs`, `src/main.rs` (add `--python` flag)

**Interfaces:**
- Consumes: `crate::cleaners::{CleanCategory, CleanResult, Cleaner, clean_with_command_or_trash}`, `crate::platform::*`
- Produces:
  - `CleanCategory::Python`
  - `PipCleaner` (`pip cache dir` / `PIP_CACHE_DIR` / OS fallback; cleans via `pip cache purge` on Permanent or trashes dir contents on Trash)
  - `UvCleaner` (`uv cache dir` / `UV_CACHE_DIR` / OS fallback; cleans via `uv cache clean` on Permanent or trashes dir contents on Trash)
  - `PoetryCleaner` (`poetry config cache-dir` / OS fallback; cleans via `poetry cache clear --all --no-interaction .` or directory contents)

- [ ] **Step 1: Write failing unit tests in `src/cleaners/python.rs`**

Test `PipCleaner::with_config`, `UvCleaner::with_config`, `PoetryCleaner::with_config` for `detect`, `estimate_size`, `DryRun` preservation, `Skipped` when missing, and `allowed_root` boundary rejection.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test cleaners::python`
Expected: FAIL to compile.

- [ ] **Step 3: Implement `src/cleaners/python.rs` and register `--python` in `src/cleaners/mod.rs`, `src/cli.rs`, `src/main.rs`**

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/cleaners/python.rs src/cleaners/mod.rs src/cli.rs src/main.rs
git commit -m "feat(cleaners): add Python global cache cleaners (pip, uv, poetry)"
```

---

### Task 2: Docker Cleaners (`src/cleaners/docker.rs`)

**Files:**
- Create: `src/cleaners/docker.rs`
- Modify: `src/cleaners/mod.rs`, `src/cli.rs`, `src/main.rs` (add `--docker` flag)

**Interfaces:**
- Consumes: `crate::utils::{command_exists, run_command_capture}`, `crate::cleaners::*`
- Produces:
  - `CleanCategory::Docker`
  - `pub fn parse_docker_size(input: &str) -> u64` (parses `"1.42GB"`, `"512MB"`, `"0B"`, `"12.5kB"`, `"3.2GiB"`, etc.)
  - `DockerBuildCacheCleaner` (queries `docker system df --format "{{.Type}}\t{{.Reclaimable}}"`, runs `docker builder prune -f` on `Permanent`, skips with clear message on `Trash`, never invokes prune on `DryRun`)
  - `DockerDanglingImagesCleaner` (runs `docker image prune -f` on `Permanent`, skips with clear message on `Trash`)

- [ ] **Step 1: Write failing unit tests in `src/cleaners/docker.rs`**

```rust
#[test]
fn parse_docker_size_handles_decimal_and_binary_units() {
    assert_eq!(parse_docker_size("0B"), 0);
    assert_eq!(parse_docker_size("512kB"), 512_000);
    assert_eq!(parse_docker_size("1.5GB (100%)"), 1_500_000_000);
    assert_eq!(parse_docker_size("2GiB"), 2 * 1024 * 1024 * 1024);
}

#[test]
fn docker_cleaner_skips_when_daemon_unavailable_and_refuses_trash_silently() {
    let offline = DockerBuildCacheCleaner::with_state(false, 0);
    assert!(!offline.detect());
    assert!(matches!(offline.clean(DeleteMode::DryRun).status, CleanStatus::Skipped(_)));

    let online = DockerBuildCacheCleaner::with_state(true, 1_000_000);
    assert_eq!(online.clean(DeleteMode::DryRun).status, CleanStatus::DryRun);
    assert!(matches!(online.clean(DeleteMode::Trash).status, CleanStatus::Skipped(_)));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test cleaners::docker`
Expected: FAIL to compile.

- [ ] **Step 3: Implement `src/cleaners/docker.rs` and wire `--docker`**

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/cleaners/docker.rs src/cleaners/mod.rs src/cli.rs src/main.rs
git commit -m "feat(cleaners): add Docker build cache and dangling image cleaners"
```

---

### Task 3: JVM & Mobile Cleaners (`src/cleaners/jvm.rs`) and Bun/Deno Cleaners (`src/cleaners/node.rs`)

**Files:**
- Create: `src/cleaners/jvm.rs`
- Modify: `src/cleaners/node.rs` (add `BunCleaner`, `DenoCleaner`)
- Modify: `src/cleaners/mod.rs`, `src/cli.rs`, `src/main.rs` (add `--jvm` flag)

**Interfaces:**
- Produces:
  - `CleanCategory::Jvm`
  - `GradleCleaner` (`GRADLE_USER_HOME/caches` or `~/.gradle/caches` — preserves `gradle.properties`)
  - `MavenCleaner` (`~/.m2/repository` — preserves `settings.xml`)
  - `FlutterPubCacheCleaner` (`PUB_CACHE` or `~/.pub-cache` / `%LocalAppData%\Pub\Cache`)
  - `BunCleaner` (`BUN_INSTALL_CACHE_DIR` or `~/.bun/install/cache`, `bun pm cache rm`)
  - `DenoCleaner` (`DENO_DIR` or OS cache dir `deno`)

- [ ] **Step 1: Write failing unit tests in `src/cleaners/jvm.rs` and `src/cleaners/node.rs`**

Verify `GradleCleaner` preserves `gradle.properties`, `MavenCleaner` preserves `settings.xml`, and `BunCleaner`/`DenoCleaner` respect `DryRun` and `Skipped` states.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test cleaners::jvm cleaners::node`
Expected: FAIL to compile.

- [ ] **Step 3: Implement `src/cleaners/jvm.rs`, add `BunCleaner`/`DenoCleaner` to `src/cleaners/node.rs`, and wire `--jvm`**

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test && cargo clippy --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/cleaners/jvm.rs src/cleaners/node.rs src/cleaners/mod.rs src/cli.rs src/main.rs
git commit -m "feat(cleaners): add Gradle, Maven, Flutter pub-cache, Bun, and Deno cleaners"
```

---

### Task 4: Project Scanner Extensions for Python & Modern JS/TS (`src/scanner.rs`) + Docs

**Files:**
- Modify: `src/scanner.rs`
- Modify: `README.md`

**Interfaces:**
- Produces in `src/scanner.rs`:
  - `ArtifactKind::PyCache` (`__pycache__`, default scan when sibling `.py` or Python manifest exists)
  - `ArtifactKind::PythonVenv` (`.venv` / `venv`, ONLY when `aggressive: true` AND sibling `pyproject.toml`/`requirements.txt`/`setup.py`/`Pipfile` exists)
  - `ArtifactKind::Turbo` (`.turbo`, ONLY when `aggressive: true` AND sibling `package.json` exists)
  - `ArtifactKind::ParcelCache` (`.parcel-cache`, ONLY when `aggressive: true` AND sibling `package.json` exists)

- [ ] **Step 1: Write failing unit tests in `src/scanner.rs`**

Assert `.venv` is ignored in non-aggressive mode, matched in aggressive mode with `pyproject.toml`, ignored without a Python manifest, `__pycache__` is matched, and `.turbo`/`.parcel-cache` match only with `--aggressive` + `package.json`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test scanner::tests`
Expected: FAIL.

- [ ] **Step 3: Implement new `ArtifactKind` variants and matching rules in `src/scanner.rs` and update `README.md`**

- [ ] **Step 4: Run full verification**

Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo build --release`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add src/scanner.rs README.md
git commit -m "feat(scanner): detect Python (__pycache__, .venv) and modern JS (.turbo, .parcel-cache) artifacts"
```
