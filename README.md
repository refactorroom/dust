<img align="right" width="96" src="docs/images/mascot.gif" alt="The dust bunny sweeping up sparkles">

# dust

See which developer caches take up the most space on your Mac. Clean one cache or move them all to Trash from a single window.

![The dust app scanning sample caches, showing a size breakdown and highlighting individual rows](docs/images/dust.gif)

## Install Dust on macOS

On an Apple Silicon Mac running macOS 14 or later, open `Dust-0.1.1-macOS-arm64.pkg` and follow the steps in Installer. Quit Dust first if you are upgrading. The package installs `/Applications/Dust.app` and leaves your caches and shell commands alone.

The local installer is unsigned and has not been notarized by Apple. If macOS blocks it, you can build the app from source.

## Build from source

Build on macOS 14 or later with the Xcode Command Line Tools and a stable [Rust toolchain](https://rustup.rs/).

```sh
make build
open ./build/Dust.app
```

Run `make installer` to create a package for your Mac’s architecture and a matching SHA-256 checksum in `build/`.

Dust scans global developer caches when it opens. Hover over a row to see its share of the total. Click **Clean** for one cache or **Clean All** for every cache listed. Review the names and estimated size before choosing **Move to Trash**. Disk space becomes available when you empty Trash.

Use **Rescan** (`⌘R`) to refresh the list. The bunny hops when the scan finishes. Turn on Reduce Motion in macOS Accessibility settings to skip the animations.

The desktop app uses Trash for every cleanup. For local project folders, dry runs, and scripts, use the terminal tools below. The previews use sample data.

## Terminal quick start

Run the interactive checklist in preview mode. If you only need the terminal binary, build it with `make cli`.

```sh
./build/dust --dry-run
```

![dust checklist showing eight selected caches and project directories totaling 5.84 GiB in Dry Run mode](docs/images/checklist.png)

Press `Space` to toggle a row. The total updates as you go. Press `Enter` to review your selection, check that the mode says **Dry Run**, then press `Enter` again to see the summary. Press `q` to exit.

To install the binary in `~/.cargo/bin`, run `make install`. The examples below assume that directory is on your `PATH`. If you also use the disk usage tool `bootandy/dust`, check `which dust` or call `~/.cargo/bin/dust` directly.

## Interactive checklist

Running `dust` with no arguments opens the checklist. To include projects alongside all detected global caches, add `--tui` and a project root.

```sh
dust --tui --projects ~/Workspaces --aggressive --dry-run
```

> **Every detected item starts selected.** The default mode is permanent deletion. Check the mode and selected total before confirming, especially after toggling dry run off.

| Key | Action |
| --- | --- |
| `↑` / `↓` or `k` / `j` | Move through targets or scroll the summary |
| `Space` | Toggle the highlighted item |
| `a` | Select all or clear the selection |
| `t` | Switch between Trash and permanent deletion |
| `d` | Toggle dry run |
| `Enter` | Open the confirmation dialog |
| `Enter` / `y` or `Esc` / `n` | Confirm or return to the checklist |
| `q` / `Esc` | Exit from the checklist or summary |

## Command line

A category flag or `--projects` runs a report without opening the checklist. Use `--dry-run` (`-n`) to preview the results. It takes precedence over `--trash`.

```sh
dust --all -n
dust --go --rust -n
dust --node --macos -n
dust --projects ~/Workspaces --aggressive -n
```

![Project-only CLI dry run listing six directories by size, totaling 4.10 GiB](docs/images/cli.png)

To clean up inactive projects, preview the matches first. The second command asks for confirmation before moving the matched directories to macOS Trash.

```sh
dust --projects ~/Workspaces --older-than 30 -n
dust --projects ~/Workspaces --older-than 30 --trash
```

The age filter uses the latest modification time in each project, skipping `.git` and build or dependency directories. It applies only to project artifacts. Use `--yes` (`-y`) to skip the CLI confirmation in scripts.

## What dust scans

`--all` includes the four global categories. Project scans always require `--projects PATH`.

| Flag | Targets |
| --- | --- |
| `--go` | Go build and module caches from `go env`, with fallbacks to `~/Library/Caches/go-build` and `~/go/pkg/mod` |
| `--rust` | `registry/cache`, `registry/src`, `git/checkouts` and `git/db` under `$CARGO_HOME` or `~/.cargo`. Installed binaries are preserved. |
| `--node` | npm cache, pnpm store and Yarn cache |
| `--macos` | Homebrew cache and the contents of Xcode DerivedData and the CocoaPods cache |
| `--projects PATH` | `target` beside `Cargo.toml` and `node_modules` beside `package.json` |
| `--projects PATH --aggressive` | Also includes `.next`, `.nuxt`, `dist` and `build` beside `package.json` |

Review aggressive matches carefully. A directory name and a nearby manifest cannot tell you whether the contents can be rebuilt.

Project scans skip symlinks. For direct filesystem cleanup, dust checks that paths are inside your home directory and refuses the home directory itself. Permanent cleanup can also invoke external tools such as npm or Homebrew, which use their own settings.

## Development

See [Dust architecture](architecture.md) for the source tree and [the harness guide](docs/architecture.md) for module conventions.

| Command | Use it to |
| --- | --- |
| `make help` | List development and build commands |
| `make structure` | Find missing, duplicate or unregistered Rust modules |
| `make architecture` | Check structure, library isolation and frontend behavior |
| `make fmt` | Apply rustfmt |
| `make check` | Check structure, formatting, Clippy and the full Rust test suite |

To build a universal binary for Apple Silicon and Intel, install both Rust targets and run the Makefile's universal build.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
make universal
```

The resulting binary is at `target/universal-apple-darwin/release/dust`.

## License

[MIT](LICENSE)
