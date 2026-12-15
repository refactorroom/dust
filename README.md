# dust

A macOS CLI & TUI cache cleaner for developer and system caches, written in Rust.

## Supported Caches

- **Go (`--go`)**: `GOCACHE` and `GOMODCACHE` (resolved via `go env`, with fallbacks to `~/Library/Caches/go-build` and `~/go/pkg/mod`).
- **Rust (`--rust`)**: Cargo caches under `$CARGO_HOME` / `~/.cargo` (`registry/cache`, `registry/src`, `git/checkouts`, `git/db`), preserving `~/.cargo/bin`.
- **Node.js (`--node`)**: `npm` cache, `pnpm` store, and `yarn` cache (via package manager clean commands or macOS Trash fallback).
- **macOS Dev Tools (`--macos`)**:
  - Xcode DerivedData (`~/Library/Developer/Xcode/DerivedData`, contents only)
  - Homebrew cache (`brew cleanup --prune=all` or `~/Library/Caches/Homebrew`)
  - CocoaPods cache (`~/Library/Caches/CocoaPods`, contents only)
- **Local Project Artifacts (`--projects <PATH>`)**:
  - Default: `node_modules` (paired with `package.json`) and `target` (paired with `Cargo.toml`)
  - With `--aggressive`: also includes `.next`, `.nuxt`, `dist`, and `build` (paired with `package.json`)

## Build & Install

```bash
# Build release binary (target/release/dust)
make build

# Build and install to ~/.cargo/bin/dust
make install
```

> **PATH Priority Note (`bootandy/dust`):** `make install` copies `dust` to `~/.cargo/bin/dust`. If you also have `bootandy/dust` installed (for example via Homebrew at `/opt/homebrew/bin/dust`), make sure `~/.cargo/bin` precedes `/opt/homebrew/bin` in your `PATH`:
>
> ```bash
> export PATH="$HOME/.cargo/bin:$PATH"
> ```

### Universal macOS Binary (Apple Silicon + Intel)

Ensure both Rust targets are installed, then combine them with `lipo`:

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
make universal
# Output: target/universal-apple-darwin/release/dust
```

## Usage

### Interactive TUI Mode

Running `dust` with no cleaner/project flags launches the interactive TUI:

```bash
# Scan global developer/macOS caches and launch the TUI
dust

# Explicitly launch the TUI
dust --tui

# Include local project artifacts under ~/Workspaces in the TUI
dust --tui --projects ~/Workspaces
```

TUI shortcuts: `↑`/`↓` or `j`/`k` move, `Space` toggle item, `a` select/deselect all, `t` toggle macOS Trash mode, `d` toggle Dry-Run mode, `Enter` confirm, `q`/`Esc` quit.

### CLI Mode

```bash
# Clean all supported global developer and macOS caches
dust --all

# Clean specific ecosystems
dust --go --rust
dust --node --macos
```

### Dry-Run Simulation

Preview exact reclaimable bytes without deleting anything (`--dry-run` / `-n` overrides `--trash`):

```bash
dust --all --dry-run
dust --all -n
```

### Project Artifact Scanning (`--older-than` & `--aggressive`)

Filter out active projects by minimum age in days (measured from the latest source/project file modification time) and include build output directories:

```bash
dust --projects ~/Workspaces --older-than 30 --aggressive
```

### macOS Trash & Non-Interactive Scripting

```bash
# Move matched project artifacts to macOS Trash instead of permanent deletion
dust --projects ~/Workspaces --trash

# Skip confirmation prompt in scripts or CI
dust --all --yes
```

## Safety Guardrails

- **Home confinement & canonicalization:** All paths are canonicalized before deletion and verified to live strictly inside `$HOME` (never `$HOME` itself or paths outside it).
- **System path blocklist:** Explicitly refuses `/`, `/System`, `/Applications`, and `/usr`.
- **Symlink protection:** Size calculation, age checks, and project scans never follow symlinks; deleting a symlink unlinks only the symlink itself.
- **Preserved directories:** Never deletes `~/.cargo/bin`, and cleans contents inside `Xcode/DerivedData` and `Caches/CocoaPods` without removing the parent folders.
- **Safe defaults & modes:** Interactive confirmation is required in CLI mode unless `--yes` (`-y`) is passed; `--dry-run` (`-n`) performs zero disk writes; `--trash` moves items to macOS Trash.
