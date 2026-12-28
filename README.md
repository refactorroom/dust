<img align="right" width="96" src="docs/images/mascot.gif" alt="The dust bunny sweeping up sparkles">

# dust

See which developer caches take up the most space on **macOS**, **Linux**, and **Windows**. The CLI and terminal checklist default to Trash. The [Worktree Cleaner](#worktree-cleaner) in this source build can move generated files to Trash or remove a reviewed Git checkout while keeping its branch. See the [0.5.2 release notes](docs/releases/0.5.2.md).

![The dust app scanning sample caches, showing a size breakdown and highlighting individual rows](docs/images/dust.gif)

## Supported Platforms

| Platform | Architecture | System Cleaner (`--system`) | Trash Integration (`--trash`) |
| --- | --- | --- | --- |
| **macOS** | Apple Silicon (`aarch64`) & Intel (`x86_64`, universal binary) | Xcode DerivedData, Homebrew, CocoaPods | macOS Trash |
| **Linux** | `x86_64`, `aarch64` | Disabled | Freedesktop Trash |
| **Windows** | `x86_64` | Disabled | Windows Recycle Bin |

## Install Dust

[Download Dust and follow the installation guide](https://refactorroom.github.io/dust/download.html) for macOS, Windows or Linux.

### macOS Desktop App

On macOS 14 or later, download the installer from [GitHub Releases](../../releases). Choose `Dust-0.5.2-macOS-arm64.pkg` for Apple Silicon or `Dust-0.5.2-macOS-x86_64.pkg` for Intel.

Quit Dust and open the package to see what changed. If Dust is already in `/Applications/Dust.app`, Installation Type shows **Update Dust to 0.5.2**. Otherwise it shows **Install Dust 0.5.2**. Your caches and shell commands stay untouched.

The app opens with a global scan. Review Cleanup opens a preview for eligible caches. If a cache reports an access issue, **Full Disk Access Help** explains how to open System Settings. Enabling Full Disk Access grants broad access to private files. Reopen Dust or rescan after changing the setting. Actual access, ownership and scope checks still apply. **Permanently Delete** bypasses Trash and cannot be undone. Cancel to keep the files.

The installer is unsigned and has not been notarized by Apple. If macOS blocks it, you can build the app from source.

### Prebuilt CLI / TUI Release Binaries

Download the archive for your platform from the [GitHub Releases](../../releases) page (along with `SHA256SUMS.txt` for verification):

- **macOS (Universal — Apple Silicon + Intel):** `dust-universal-apple-darwin.tar.gz`
  ```sh
  tar -xzf dust-universal-apple-darwin.tar.gz
  install -d ~/.cargo/bin
  install -m 755 dust ~/.cargo/bin/dust
  ```
- **Linux (`x86_64` / `aarch64`):** `dust-x86_64-unknown-linux-gnu.tar.gz` or `dust-aarch64-unknown-linux-gnu.tar.gz`
  ```sh
  tar -xzf dust-x86_64-unknown-linux-gnu.tar.gz
  install -d ~/.local/bin
  install -m 755 dust ~/.local/bin/dust
  ```
- **Windows (`x86_64`):** `dust-x86_64-pc-windows-msvc.zip`
  ```powershell
  Expand-Archive dust-x86_64-pc-windows-msvc.zip -DestinationPath "$env:USERPROFILE\.cargo\bin"
  ```

## Build from source

### macOS (Desktop App + CLI)

Build on macOS 14 or later with the Xcode Command Line Tools and a stable [Rust toolchain](https://rustup.rs/).

```sh
make app
open ./build/Dust.app
```

`make build` is an alias for `make app`. Run `make installer` to create a package for your Mac’s architecture and a matching SHA-256 checksum in `build/`.

The macOS app includes **Global Caches**, **Projects**, **Worktrees** and **Trash**. Choose a folder to inspect local projects or linked Git checkouts. Project and worktree artifact reviews use Trash. [Review selected Trash items](#permanently-delete-selected-trash-items) when you are ready to reclaim disk space.

In **Global Caches**, open **Review Cleanup** to check eligible paths and sizes. **Permanently Delete** bypasses Trash. Choose Cancel to leave files in place.

Use **Rescan** (`⌘R`) to refresh the list. The bunny hops when the scan finishes. Turn on Reduce Motion in macOS Accessibility settings to skip the animations.

Click a row with a chevron to see individual sizes and Clean buttons. Go reviews the entire build and test cache as one item. Confirming runs `go clean -cache`, which keeps downloaded modules and fuzz inputs. Active builds can refill the cache immediately. A pin or exclusion inside the cache blocks the whole purge.

Use the terminal tools below for dry runs and scripts. The previews use sample data.

### Windows and Linux (Desktop GUI)

Windows and Linux use a lightweight pure-Rust desktop shell (`desktop/`) built with `egui`/`eframe` and `rfd` for the Project Explorer:

```sh
# Run directly from source (Windows, Linux, or macOS)
cargo run --manifest-path desktop/Cargo.toml

# Build a release binary with Cargo
cargo build --manifest-path desktop/Cargo.toml --release

# Or on Linux/macOS only, install into build/dust-desktop:
make desktop
```

On Linux, building `desktop/` from source requires GTK 3, xkbcommon, and Wayland development headers (for example, `libgtk-3-dev libxkbcommon-dev libwayland-dev` on Debian/Ubuntu).

### Rust CLI and TUI on all platforms

Use stable Rust and your platform’s linker. The terminal build needs no Swift, app signing or icon tools.

```sh
# Linux / macOS CLI only
cargo build --locked --release
# or: cargo install --path .
```

```powershell
# Windows
cargo build --locked --release
# Binary: target\release\dust.exe
# Or install directly into Cargo's bin directory:
cargo install --path .
```

### Experimental WSL 2 commands on Windows

[Windows acceptance checks](docs/releases/windows-wsl-checks.md) remain unverified. WSL support is pending validation on a disposable two-distribution host. Native commands, including `--all` and generated schedules, leave WSL alone.

Extract the complete Windows release zip and keep the `helpers` directory beside `dust.exe`. Source builds and `cargo install` do not include the bundle. In PowerShell, choose one distribution by its listed name.

```powershell
.\dust.exe wsl list
.\dust.exe wsl setup --distro "Ubuntu"
```

Setup asks for permission to inspect and potentially start the distribution. It then shows the version, default Linux user and destination before asking to install or update `~/.local/lib/dust/dust`. Declining leaves the helper unchanged. Setup requires a non-root user, a GNU/Linux distribution on x86_64 or aarch64 and a user-owned home on the distribution’s root filesystem. It rejects symlinks, mounted destinations and unrelated existing binaries.

Run setup separately for each distribution and repeat after upgrading Dust. Scans and dry runs never install or update a helper.

After setup, repeat `--distro` to include multiple distributions alongside Windows. An interactive scan asks for permission to start each selected distribution if needed. A noninteractive scan skips stopped distributions. Review requires an interactive terminal.

```powershell
.\dust.exe wsl scan --distro Ubuntu --distro Debian --json
.\dust.exe wsl review --distro Ubuntu --dry-run
.\dust.exe wsl review --distro Ubuntu --distro Debian
.\dust.exe wsl history --json
```

Review starts with all rows clear. Enter a displayed `group.id` to toggle a row, then `preview` to inspect the full selection. Expensive rows require individual selection. Dry runs finish at preview. For a live review, confirm only the intended rows with `MOVE TO TRASH`. Linux Trash stays within the selected distribution. A failed Trash move never falls back to deletion. The separate `permanent` mode requires `DELETE PERMANENTLY` after an irreversible deletion warning.

WSL inspection covers eligible local Go, Cargo, Node and Python caches. Project traversal and unattended cleanup are excluded. Check history for attempted actions and logical bytes. A move to Trash makes no promise of Windows disk savings. If an outcome is uncertain, inspect the files and history before any new review.

### WSL disk storage on Windows

```powershell
dust wsl storage
dust wsl storage --distro Ubuntu
dust wsl storage --distro Ubuntu --json
dust wsl reclaim --distro Ubuntu --dry-run
```

Storage shows the distribution state, physical Windows volume, allocated VHDX space and sample time. Free space belongs to the whole volume, even when several distributions share it. Terminal sizes use IEC units such as GiB. Add `--json` to either read-only command for byte counts and `null` for unknown measurements.

**Live reclaim is disabled on every configuration.** A dry run checks only offline readiness. It never starts Linux, installs a helper or grants approval. A running distribution or attached disk blocks offline work. Unknown ownership prevents a reliable preview. Complete storage and an eligible complete preview exit 0. Incomplete observations, blocked previews and live requests exit 1. Invalid syntax exits 2.

With one named distribution in an interactive terminal, storage first shows host data and asks before Linux inspection. Answering yes can start that distribution and requires a compatible helper already installed. Decline to leave guest values unknown. JSON, redirected streams and unnamed inventory stay host-only. Linux root usage, your Trash and developer caches can overlap. Manage Trash separately and use `dust wsl review --distro Ubuntu` to review cache cleanup.

Before manual maintenance, save work and verify a backup. Discard can make deleted data unrecoverable. If you choose to discard free blocks, first verify the intended running distribution and root filesystem in your Linux terminal. Run `sudo fstrim -v /` there yourself. Never enter credentials into Dust. Check Windows allocation and volume free space again and finish if you have enough space. Discarded bytes do not predict Windows savings. A global WSL shutdown can interrupt every distribution and Docker. Dust does not shut down WSL or compact disks. See the [validation and rollback record](docs/releases/windows-wsl-reclaim-checks.md).

## Read-only inspection

Run `dust scan` for a plain report of all supported global scan providers. Use the binary in `target/release` after a source build. Nothing in the report can be cleaned from this command.

```sh
dust scan
dust scan --ecosystem bun --ecosystem uv --tui
dust scan --projects "my workspace" --aggressive
dust scan --projects . --older-than 30 --ecosystem cargo
```

Choose `go`, `cargo`, `npm`, `pnpm`, `yarn`, `bun`, `pip`, `uv`, `gopls`, `golangci-lint`, `playwright` or `macos`. A project root alone selects only projects. Repeat `--ecosystem` to add globals. Scan is always read-only, including for providers eligible for cleanup in other modes.

The total counts logical file lengths once per known file identity. Shared rows identify the first owner in native path order. Partial sizes omit unreadable files. Warnings explain skipped roots and unavailable tools. Use Ctrl-C to cancel or press q in the read-only TUI. Omit `--tui` when piping output. See [provider rules and limitations](docs/releases/0.2.0.md).

## Terminal quick start

Run the interactive checklist in preview mode. If you only need the terminal binary on macOS, build it with `make cli`.

```sh
./build/dust --dry-run
```

![dust checklist showing eight selected caches and project directories totaling 5.84 GiB in Dry Run mode](docs/images/checklist.png)

Press `Space` to toggle a row. The total updates as you go. Press `Enter` to review your selection, check that the mode says **Dry Run**, then press `Enter` again to see the summary. Press `q` to exit.

To install the binary in `~/.cargo/bin`, run `make install` (or `cargo install --path .`). The examples below assume that directory is on your `PATH`. If you also use the disk usage tool `bootandy/dust`, check `which dust` or call `~/.cargo/bin/dust` directly.

## Interactive checklist

Running `dust` with no arguments opens the checklist. To include projects alongside all detected global caches, add `--tui` and a project root.

```sh
dust --tui --all --projects ~/Workspaces --aggressive --dry-run
```

> **Only verified low-risk rebuildable rows start selected.** Downloads need opt-in. Expensive rows require individual selection. Sensitive, incomplete and unknown rows stay blocked. Review paths and impact before confirming.

| Key | Action |
| --- | --- |
| `↑` / `↓` or `k` / `j` | Move through targets or scroll the summary |
| `Space` | Toggle the highlighted item |
| `a` | Select all or clear the selection (scoped to visible rows when filtered) |
| `/` | Filter targets live by name or category (`Enter` keeps filter, `Esc` clears) |
| `s` | Cycle sort order (`Size`, `Name`, `Category`) |
| `o` | Reveal the highlighted target in Finder / Explorer / file manager |
| `t` | Switch between Trash / Recycle Bin and permanent deletion |
| `d` | Enter dry run or return to Trash. Command-line -n locks preview. |
| `Enter` | Open the confirmation dialog |
| `Enter` / `y` or `Esc` / `n` | Confirm or return to the checklist |
| `q` / `Esc` | Exit from the checklist or summary |

The top bar shows current free space. Selected sizes are unique logical bytes. Trash moves may free no space.

## Command line

A category flag or `--projects` runs a report without opening the checklist. Use `--dry-run` (`-n`) to preview the results. It takes precedence over `--trash`, `--permanent` and `--yes`. The two mutation modes conflict even in a preview. With `--init-config`, a dry run prints the intended path without creating the file.

```sh
dust --all -n
dust --go --rust -n
dust --node --python --docker --jvm -n
dust --system -n
dust --projects ~/Workspaces --aggressive -n
```

![Project-only CLI dry run listing six directories by size, totaling 4.10 GiB](docs/images/cli.png)

To clean up inactive projects, preview the matches first. The second command asks for confirmation before moving the matched directories to Trash / Recycle Bin.

```sh
dust --projects ~/Workspaces --older-than 30 -n
dust --projects ~/Workspaces --older-than 30 --trash
```

The age filter uses the latest modification time in each project, skipping `.git` and known generated trees (`node_modules`, `target`, `.next`, `.nuxt`, `dist`, `build`, `__pycache__`, `.venv`, `venv`, `.turbo`, `.parcel-cache`). A project is eligible only when `age >= DAYS * 86,400s`; unknown, future, or unreadable modification times are treated as `Activity::Unknown` and are never eligible under `--older-than`. It applies only to project artifacts. Replace old `dust --projects PATH -y` scripts with `dust --projects PATH -n`, then `dust --projects PATH --trash --yes` or `dust --projects PATH --permanent --yes`. Without both terminal input and output a mutation requires an explicit mode and --yes. Protection always applies.

### Project Explorer (`dust projects`)

Use `dust projects` to inspect, filter, pin, and clean project artifacts across one or more workspace roots:

```sh
dust projects scan ~/Workspaces
dust projects scan ~/Workspaces --aggressive --older-than 30 --json
dust projects list ~/Workspaces --search api --stack rust --sort size
dust projects clean ~/Workspaces --older-than 30 --dry-run
dust projects clean ~/Workspaces --older-than 30 --trash --yes
dust projects pin ~/Workspaces/critical-repo
dust projects unpin ~/Workspaces/critical-repo
```

- `scan`: Discovers projects by nearest valid manifest, computes shared workspace ownership evidence, and guards uncertain `dist`/`build` directories when git repository evidence is unavailable.
- `list`: Filters by `--search` substring and `--stack` (`rust`, `node`, `python`, `mixed`), and sorts by `--sort` (`size`, `oldest`, `newest`, `name`).
- `clean`: Previews (`-n` / `--dry-run`) or cleans eligible artifacts (`--trash` or `--permanent`, with `--yes` for non-interactive runs), rechecking pinned paths at execution time.
- `pin` / `unpin`: Persists pinned project or artifact paths in `config.toml` (`pins`) so they are skipped during cleanup.

### Worktree Cleaner

Open **Worktrees** on desktop and choose a folder, or select **Scan Codex Worktrees**. You can also scan explicit locations from the CLI. Include any separate worktree locations you want to inspect. Dust reports linked checkouts outside the selected roots without scanning their files.

```sh
dust worktrees scan ~/.codex/worktrees
dust worktrees scan ~/Projects/example/.worktrees --json
```

Review a single directory using its path relative to a checkout. Replace the example paths with ones from your scan.

```sh
checkout="$HOME/.codex/worktrees/example/my-repo"
dust worktrees clean-builds "$checkout" target --dry-run
dust worktrees clean-builds "$checkout" .scratch/ci/linux-target --dry-run
dust worktrees clean-builds "$checkout" apps/web/.next --dry-run
dust worktrees clean-dependencies "$checkout" node_modules --dry-run
dust worktrees remove "$checkout" --base main --dry-run
```

Omit `--dry-run` to review interactively. Cancel by pressing Enter. Each action has a separate confirmation. No unattended cleanup or force option is available.

- **Clean Builds** reviews ignored Cargo `target` and `*-target` directories, Next.js `.next` and Nuxt `.nuxt` with recognizable output and a matching manifest.
- **Clean Dependencies** reviews local npm `node_modules` installations backed by matching lockfiles. Linked stores, unknown installation layouts and detected local edits block cleanup. Lockfiles and dates alone cannot prove that every installed file is unchanged. Python environments are inspection-only.
- **Remove Worktree** requires at least 30 full days since the latest verified tracked-file or local checkout activity. Select a different local base branch. An unmerged branch needs a separate acknowledgment. Git removes the checkout directly and retains the local branch. **This bypasses Trash.** A missing original parent can prevent restoring earlier Trash moves.

For a custom Cargo directory such as `linux-target`, Dust looks for a Cargo cache marker and matches build fingerprints to the nearest named package in the checkout. A workspace-only manifest, unknown output, an active build lock or a hard link outside the directory blocks the move. Internal hard links count once. Only the selected build directory goes to Trash.

Close active builds, editors and agents first. Dust can detect open files and locks on supported systems, but cannot see every unsaved editor buffer. A detached HEAD, missing activity evidence, changed files, untracked or ignored data (including generated files) or an uncertain registration blocks removal. Review artifacts separately, then rescan. Dust never discards ignored files as part of a removal review.

Artifact cleanup uses Trash or Recycle Bin and keeps the checkout. A move may free no space until you empty Trash yourself. Pins, exclusions and Git locks still apply. Older project cleanup commands skip linked or ambiguous Git checkouts. Use `dust --history --json` for outcomes and logical byte counts. See the [platform checks](docs/releases/worktree-cleaner-checks.md).

### Permanently delete selected Trash items

Open **Trash** in the desktop app. Select the specific items Dust moved, choose **Review Deletion**, and check the original paths, Trash locations and sizes. Nothing starts selected. Type `DELETE SELECTED` to enable permanent deletion. Cancel keeps the items in Trash.

In the terminal, list the receipts and substitute the exact IDs you want to review.

```sh
dust trash list
dust trash list --json
dust trash delete ID1 ID2 --dry-run
dust trash delete ID1 ID2
```

The last command prompts in an interactive terminal. Enter `DELETE SELECTED` to proceed or press Enter to cancel. **Deletion is permanent.** The command accepts Dust receipt IDs only. It has no empty-all or unattended mode. If you rebuilt a project after cleanup, the new files at the original location stay in place.

Dust checks the native Trash entry against the file identities, sizes and timestamps recorded at the move. A mismatch, a pin or exclusion, an unsafe link, or an unverifiable receipt blocks deletion. Older receipts without a file inventory remain usable for restore where supported. Only new verified moves qualify here. On Windows, Dust requires a matching entry in the local Recycle Bin. Use the system Trash for items Dust cannot verify.

The preview shows **logical size**, counting internal hard links once. After confirmation Dust shows each outcome and samples **available space** on the same volume before and after the batch. The observed change can be smaller than the selected size, zero or negative. Other disk activity, filesystem snapshots and delayed reclamation can affect the measurement. Missing measurements are reported as unavailable.

### Scripting, History, and Scheduled Runs

Use `--json` for machine-readable output (no ANSI colors, no spinner, no prompts). JSON mutation requires an explicit mode and `--yes`. The preview goes to stderr and the report uses `logical_bytes` on stdout.

```sh
dust --all --dry-run --json
dust --projects ~/Workspaces --older-than 30 --trash --yes --json
```

Real (non-dry-run) cleanups automatically append a summary record to your local history log (`history.jsonl` under your OS local data directory). Inspect logical deletion totals and recent runs with `--history` (optionally paired with `--json`):

```sh
dust --history
dust --history --json
```

Generate a dry-run-by-default OS schedule template (`launchd` plist on macOS, `systemd` user service + timer on Linux, or Task Scheduler PowerShell script on Windows):

```sh
dust --print-schedule daily
dust --print-schedule weekly
```

## What dust scans

`--all` selects Go, Rust, Node, Python, Docker, JVM, and macOS. The macOS category is omitted on other hosts, where an explicit `--macos` returns an unsupported error. Linux and Windows system cleanup stays disabled. Project scans always require `--projects PATH`.

| Flag | Targets |
| --- | --- |
| `--go` | Permanent cleanup runs `go clean -cache` for the verified default Go build cache, including entries added after review. Downloaded modules and fuzz inputs are kept. Trash uses reviewed buckets. |
| `--rust` | `registry/cache`, `registry/src`, `git/checkouts` and `git/db` under `$CARGO_HOME` or `~/.cargo`. Installed binaries are preserved. |
| `--node` | npm, pnpm, Yarn, Bun and Playwright |
| `--python` | pip and uv inspection |
| `--docker`, `--jvm` | Unverified external scopes are skipped |
| `--macos`, `--system` | Homebrew, Xcode DerivedData and CocoaPods inspection on macOS. Other system cleanup is blocked. |
| `--projects PATH` | `target` beside `Cargo.toml`, `node_modules` beside `package.json`, and `__pycache__` beside a `.py` file or Python manifest (`pyproject.toml`, `requirements.txt`, `setup.py`, `Pipfile`) |
| `--projects PATH --aggressive` | Also includes `.next`, `.nuxt`, `.turbo`, `.parcel-cache`, `dist`, and `build` beside `package.json`, plus `.venv` and `venv` beside a Python manifest (`pyproject.toml`, `requirements.txt`, `setup.py`, `Pipfile`) |

Review aggressive matches carefully. A directory name and a nearby manifest cannot tell you whether the contents can be rebuilt.

Project scans skip symlinks. For direct filesystem cleanup, dust enforces OS-specific safety blocklists (`/` and `/System`, `/Applications`, `/usr` on macOS; `/`, `/usr`, `/etc`, `/var`, `/boot`, `/bin`, `/sbin`, `/lib`, `/proc`, `/sys` on Linux; drive roots and `C:\Windows`, `C:\Program Files`, `C:\Program Files (x86)`, `C:\ProgramData` on Windows) and refuses the home directory itself. External cleaners are disabled. Only reviewed children of recognized global caches are eligible. Custom caches are inspection-only. Where a stable receipt exists, use `dust restore ID` in a terminal. A replacement at the original path blocks restore.

## Configuration

Dust optionally loads an OS-native TOML configuration file:

- **macOS:** `~/Library/Application Support/dust/config.toml`
- **Linux:** `$XDG_CONFIG_HOME/dust/config.toml` (defaults to `~/.config/dust/config.toml`)
- **Windows:** `%APPDATA%\dust\config.toml`

Generate a commented starter file without overwriting an existing one:

```sh
dust --init-config
dust --init-config --config ./my-dust.toml
```

Use `--config PATH` to load an explicit file instead of the default path. CLI flags always override values in `[defaults]`, and `--dry-run` always takes precedence over `trash = true`. In CLI mode, `[[custom_caches]]` entries run under `--all` (and always appear in the interactive TUI).

```toml
# Workspace roots scanned automatically when launching the TUI without --projects.
project_roots = ["~/Workspaces", "~/Projects"]

# Paths excluded from scanning or deletion. Any target matching or nested
# under an excluded path is skipped.
exclude = ["~/Workspaces/critical-repo"]

# Paths pinned via `dust projects pin` (skipped during cleanup).
pins = []

[defaults]
trash = true
older_than = 30
aggressive = false

# User-defined cache directories (must stay inside your home directory and
# pass Dust's built-in safety blocklist).
[[custom_caches]]
name = "My Tool Cache"
path = "~/Library/Caches/my-tool"
```

## Development

See [Dust architecture](architecture.md) for the source tree and [the harness guide](docs/architecture.md) for module conventions.

| Command | Use it to |
| --- | --- |
| `make help` | List development and build commands |
| `make structure` | Find missing, duplicate or unregistered Rust modules |
| `make architecture` | Check structure, library isolation and frontend behavior |
| `make fmt` | Apply rustfmt |
| `make check` | Check structure, formatting, Clippy and the full Rust test suite |

To build a macOS universal binary for Apple Silicon and Intel, install both Rust targets and run the Makefile's universal build.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
make universal
```

The resulting binary is at `target/universal-apple-darwin/release/dust`.

## License

[MIT](LICENSE)
