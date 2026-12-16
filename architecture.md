# Dust architecture

Dust has one Rust library and one executable. The library discovers caches and project artifacts, estimates their sizes, and runs cleanup. The executable handles user input, confirmation, and output for three interfaces. The macOS app launches the executable as a subprocess.

## Project structure

```text
src/
├── lib.rs              Library API, plans, targets and desktop selection
├── cleaners/           Cache registry in mod.rs and one module per family
├── policy.rs           Recovery classification and identity snapshots
├── review.rs           Selection, preview and confirmation
├── execution.rs        Revalidation and deletion
├── recycle.rs          Native Trash, journal and restore
├── scanner.rs          Project discovery and artifact matching
├── utils.rs            Filesystem checks and external commands
└── frontend/           Binary crate
    ├── main.rs         Dispatch
    ├── cli.rs          Argument parsing and noninteractive cleanup
    ├── desktop.rs      Swift protocol adapter
    ├── ui.rs           CLI output and shared formatting
    └── tui/
        ├── mod.rs      State, input, terminal lifecycle and worker
        └── render.rs   Ratatui layout and drawing
tests/
├── structure.rs        Module ownership and file placement
├── architecture.rs     Library contracts without frontend dependencies
└── cli.rs              Binary behavior in temporary homes
macos/                  Swift app and packaging
```

Cargo uses [the binary path in Cargo.toml](Cargo.toml) to keep the frontend module tree separate from the library. Add library modules under `src/` and interface modules under `src/frontend/`. Run `make structure` after moving files. See the [module conventions](docs/architecture.md#adding-a-module) for an example.

## Dependency map

```mermaid
flowchart TD
    Swift["macOS app · Cache.swift"] -->|"dust-cli --desktop"| Main
    Shell["Shell"] --> Main["src/frontend/main.rs"]
    Main --> CLI["CLI · cli.rs"]
    Main --> TUI["Checklist · tui/mod.rs"]
    Main --> Desktop["Desktop protocol · desktop.rs"]
    CLI --> Plan["Plan::scan → CleanupPlan → ConfirmedPlan"]
    TUI --> Plan
    Desktop --> Plan
    Plan --> Scanner["Project scanner"]
    Plan --> Registry["Providers + policy snapshots"]
    Scanner --> Utils["Filesystem and command helpers"]
    Registry --> Utils
```

The default `frontend` feature enables the executable and its presentation dependencies. The [library](src/lib.rs) builds with `cargo build --locked --lib --no-default-features`. Its public API exposes discovered targets and results while keeping the scanner, cleaner registry, and raw deletion helpers private.

## From discovery to cleanup

1. [Dispatch](src/frontend/main.rs) checks desktop mode first. An explicit `--tui` or the absence of both cache flags and a project root opens the checklist. Other requests use the CLI.
2. [CLI](src/frontend/cli.rs) and [TUI](src/frontend/tui/mod.rs) pass the selected families and project settings to discovery. The default checklist includes global families and configured project roots.
3. [Policy](src/policy.rs) captures private directory and file identities, ownership, layout evidence and impact. Only verified rebuildable rows start selected.
4. [Review](src/review.rs) binds exact rows, deduplicated logical sizes and mode to a single-use preview. Changes invalidate confirmation.
5. [Execution](src/execution.rs) verifies the snapshot again and reports each outcome. [Trash adapters](src/recycle.rs) record moves and validate native receipts for no-replace restoration.

## Desktop protocol

[Swift](macos/Cache.swift) holds a live [Rust session](src/frontend/desktop.rs) for the global scan. Version 1 uses newline-delimited JSON. When the user reviews eligible caches, the app requests a preview by session row IDs, then presents the paths, impact and permanent deletion total. Confirmation sends the current token to the same process. Closing the session loses that authority. Legacy name-based requests support inspection only.

## Safety and extension points

| Change | Where it belongs | What to verify |
| --- | --- | --- |
| Add a global cache | [Cleaner registry](src/cleaners/mod.rs) and a family implementation | Detection, size, dry run, supported cleanup modes, and registration order |
| Recognize a project artifact | [Scanner](src/scanner.rs) | Manifest checks, age filters, symlink exclusion, and traversal stopping at matched directories |
| Change deletion policy | [Filesystem helpers](src/utils.rs) | Allowed roots, protected paths, symlinks, and missing targets |
| Change terminal output | [CLI rendering](src/frontend/ui.rs) or [TUI rendering](src/frontend/tui/render.rs) | Confirmation, progress, and result display |

Direct filesystem cleanup checks paths against an allowed root. Some permanent cache operations delegate to external tools that use their own configuration. Test changes with temporary projects and isolated home directories.

## Verification

Run `make architecture` to check the library boundary and frontend contracts. See the [architecture harness guide](docs/architecture.md) for individual commands and coverage. Run `cargo test --locked` for the full Rust suite.
