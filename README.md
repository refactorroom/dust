# dust

A cross-platform CLI & TUI cache cleaner for developer and system caches on **macOS**, **Linux**, and **Windows**, written in Rust.

## Supported Platforms

| Platform | Architecture | System Cleaner (`--system`) | Trash Integration (`--trash`) |
| --- | --- | --- | --- |
| **macOS** | Apple Silicon (`aarch64`) & Intel (`x86_64`, universal binary) | Xcode DerivedData, Homebrew, CocoaPods | macOS Trash |
| **Linux** | `x86_64`, `aarch64` | Linuxbrew, Flatpak, XDG dev & thumbnail caches | Freedesktop Trash |
| **Windows** | `x86_64` | NuGet, Scoop, Chocolatey, WinGet | Windows Recycle Bin |

## Supported Caches

### Cross-Platform Developer Caches

- **Go (`--go`)**: `GOCACHE` and `GOMODCACHE` (resolved via `go env`, with fallbacks to `~/go/pkg/mod` and OS-native build cache directories: `~/Library/Caches/go-build` on macOS, `$XDG_CACHE_HOME/go-build` / `~/.cache/go-build` on Linux, `%LocalAppData%\go-build` on Windows).
- **Rust (`--rust`)**: Cargo caches under `$CARGO_HOME` / `~/.cargo` (`registry/cache`, `registry/src`, `git/checkouts`, `git/db`), preserving `~/.cargo/bin`.
- **Node.js (`--node`)**: `npm` cache, `pnpm` store, and `yarn` cache (via package manager clean commands or Trash / Recycle Bin fallback, with OS-native path fallbacks):
  - `npm`: `~/.npm` (macOS/Linux), `%LocalAppData%\npm-cache` (Windows)
  - `pnpm`: `~/Library/pnpm/store` (macOS), `$XDG_DATA_HOME/pnpm/store` / `~/.local/share/pnpm/store` (Linux), `%LocalAppData%\pnpm\store` (Windows)
  - `yarn`: `~/Library/Caches/Yarn` (macOS), `$XDG_CACHE_HOME/yarn` / `~/.cache/yarn` (Linux), `%LocalAppData%\Yarn\Cache` (Windows)

### OS-Native System Caches (`--system`, alias `--macos`)

Use `--system` (or the backwards-compatible `--macos` alias) to clean caches specific to the active OS:

- **macOS**:
  - Xcode DerivedData (`~/Library/Developer/Xcode/DerivedData`, contents only)
  - Homebrew cache (`brew cleanup --prune=all` or `~/Library/Caches/Homebrew`, contents only)
  - CocoaPods cache (`~/Library/Caches/CocoaPods`, contents only)
- **Linux**:
  - Linuxbrew cache (`brew cleanup --prune=all` or `$HOMEBREW_CACHE` / `$XDG_CACHE_HOME/Homebrew`, contents only)
  - Flatpak unused runtimes & cache (`flatpak uninstall --user --unused --noninteractive -y` on permanent delete, or `$XDG_CACHE_HOME/flatpak`, contents only)
  - XDG Dev & Thumbnail caches (`thumbnails`, `pip`, `mypy`, `pre-commit`, `typescript`, `node-gyp` under `$XDG_CACHE_HOME` / `~/.cache`, contents only)
- **Windows**:
  - NuGet cache (`dotnet nuget locals all --clear` or `$NUGET_PACKAGES` / `%USERPROFILE%\.nuget\packages`, contents only)
  - Scoop cache (`scoop cache rm *` or `%SCOOP%\cache` / `~/scoop/cache`, contents only)
  - Chocolatey download cache (`%LocalAppData%\Temp\chocolatey`, contents only)
  - WinGet temporary installer cache (`%LocalAppData%\Temp\WinGet`, contents only)

### Local Project Artifacts (`--projects <PATH>`)

- **Default**: `node_modules` (paired with `package.json`) and `target` (paired with `Cargo.toml`)
- **With `--aggressive`**: also includes `.next`, `.nuxt`, `dist`, and `build` (paired with `package.json`)

## Installation

### Prebuilt Release Binaries

Download the archive for your platform from the [GitHub Releases](../../releases) page (along with `SHA256SUMS.txt` for verification):

- **macOS (Universal — Apple Silicon + Intel):** `dust-universal-apple-darwin.tar.gz`
  ```bash
  tar -xzf dust-universal-apple-darwin.tar.gz
  install -d ~/.cargo/bin
  install -m 755 dust ~/.cargo/bin/dust
  ```
- **Linux (`x86_64` / `aarch64`):** `dust-x86_64-unknown-linux-gnu.tar.gz` or `dust-aarch64-unknown-linux-gnu.tar.gz`
  ```bash
  tar -xzf dust-x86_64-unknown-linux-gnu.tar.gz
  install -d ~/.local/bin
  install -m 755 dust ~/.local/bin/dust
  ```
- **Windows (`x86_64`):** `dust-x86_64-pc-windows-msvc.zip`
  ```powershell
  Expand-Archive dust-x86_64-pc-windows-msvc.zip -DestinationPath "$env:USERPROFILE\.cargo\bin"
  ```

### Build from Source

Requires a stable Rust toolchain (`rustc` + `cargo`).

#### macOS & Linux

```bash
# Build release binary (target/release/dust)
make build

# Build and install to ~/.cargo/bin/dust
make install
```

#### macOS Universal Binary (Apple Silicon + Intel)

Ensure both Rust targets are installed, then combine them with `lipo`:

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
make universal
# Output: target/universal-apple-darwin/release/dust
```

#### Windows

```powershell
cargo build --release
# Binary: target\release\dust.exe

# Or install directly into Cargo's bin directory:
cargo install --path .
```

> **PATH Priority Note (`bootandy/dust`):** `make install` / `cargo install` places `dust` in `~/.cargo/bin` (`%USERPROFILE%\.cargo\bin` on Windows). If you also have `bootandy/dust` installed (for example via Homebrew at `/opt/homebrew/bin/dust` or system package managers), ensure `~/.cargo/bin` precedes other bin directories in your `PATH`:
>
> ```bash
> export PATH="$HOME/.cargo/bin:$PATH"
> ```

## Usage

### Interactive TUI Mode

Running `dust` with no cleaner/project flags launches the interactive TUI:

```bash
# Scan global developer and OS-native system caches and launch the TUI
dust

# Explicitly launch the TUI
dust --tui

# Include local project artifacts under ~/Workspaces in the TUI
dust --tui --projects ~/Workspaces
```

TUI shortcuts: `↑`/`↓` or `j`/`k` move, `Space` toggle item, `a` select/deselect all, `t` toggle Trash / Recycle Bin mode, `d` toggle Dry-Run mode, `Enter` confirm, `q`/`Esc` quit.

### CLI Mode

```bash
# Clean all supported global developer and OS-native system caches
dust --all

# Clean specific ecosystems
dust --go --rust
dust --node --system

# Backwards-compatible alias for --system
dust --macos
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

### Trash / Recycle Bin & Non-Interactive Scripting

```bash
# Move matched project artifacts to the OS Trash / Recycle Bin instead of permanent deletion
dust --projects ~/Workspaces --trash

# Skip confirmation prompt in scripts or CI
dust --all --yes
```

## Safety Guardrails

- **Home confinement & canonicalization:** All paths are canonicalized before deletion (stripping Windows `\\?\` verbatim prefixes for comparison) and verified to live strictly inside the user's home directory (`$HOME` / `%USERPROFILE%`, never the home directory itself or paths outside it).
- **Per-OS system path blocklists:** Hardcoded refusal for root and OS-critical directories:
  - **macOS:** `/`, `/System`, `/Applications`, `/usr`
  - **Linux:** `/`, `/usr`, `/etc`, `/var`, `/boot`, `/bin`, `/sbin`, `/lib`, `/proc`, `/sys`
  - **Windows:** Drive roots (e.g. `C:\`), `C:\Windows`, `C:\Program Files`, `C:\Program Files (x86)`, `C:\ProgramData` (case-insensitive)
- **Symlink protection:** Size calculation, age checks, and project scans never follow symlinks; deleting a symlink (including Windows directory symlinks and junctions) unlinks only the symlink itself.
- **Preserved directories:** Never deletes `~/.cargo/bin`, and cleans contents inside system cache parent directories (`Xcode/DerivedData`, `Caches/CocoaPods`, `Caches/Homebrew`, `$XDG_CACHE_HOME/*`, `%LocalAppData%\Temp\chocolatey`, `%LocalAppData%\Temp\WinGet`, etc.) without removing the parent folders.
- **Safe defaults & modes:** Interactive confirmation is required in CLI mode unless `--yes` (`-y`) is passed; `--dry-run` (`-n`) performs zero disk writes; `--trash` moves items to the OS Trash / Recycle Bin.
