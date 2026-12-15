# Dust architecture

Dust has one Rust library and one executable. The library discovers caches and project artifacts, estimates their sizes, and runs cleanup. The executable handles user input, confirmation, and output for three interfaces. The macOS app launches the executable as a subprocess.

## Project structure

```text
src/
├── lib.rs              Library API, plans, targets and desktop selection
├── cleaners/           Cache registry in mod.rs and one module per family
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
    CLI --> Plan["Plan::scan → Target::execute"]
    TUI --> Plan
    Desktop --> Named["desktop_caches"]
    Plan --> Scanner["Project scanner"]
    Plan --> Registry["Cleaner registry"]
    Named --> Registry
    Scanner --> Utils["Filesystem and command helpers"]
    Registry --> Utils
```

The default `frontend` feature enables the executable and its presentation dependencies. The [library](src/lib.rs) builds with `cargo build --locked --lib --no-default-features`. Its public API exposes discovered targets and results while keeping the scanner, cleaner registry, and raw deletion helpers private.

## From discovery to cleanup

1. [Dispatch](src/frontend/main.rs) checks desktop mode first. An explicit `--tui` or the absence of both cache flags and a project root opens the checklist. Other requests use the CLI.
2. [The CLI](src/frontend/cli.rs) selects cache families from flags. [The TUI](src/frontend/tui/mod.rs) requests all families. Both pass optional project scan settings to `Plan::scan`.
3. The plan lists available caches followed by project artifacts sorted by descending size, then path. Unavailable caches appear separately in `skipped` and do not contribute to confirmation totals.
4. The CLI asks for confirmation before destructive work unless the user supplied `--yes`. The TUI confirms the selected rows and sends their shared target handles to a worker. The worker reports progress over a channel.
5. Each target owns a cleaner or a project path. Its display label is never parsed to reconstruct the action. Execution returns a `CleanResult` with the target, category, byte count, and status. A scan is a point-in-time estimate. Files can change or disappear before execution.

## Desktop protocol

[The Swift client](macos/Cache.swift) calls [the desktop adapter](src/frontend/desktop.rs) with `--desktop --dry-run` to preview caches. Cleanup requires `--trash --yes` and at least one explicit `--cache` name. The library validates the entire selection before processing the first cache. One unknown name rejects the whole request.

Each output row contains a cache name, byte count, and error text separated by tabs. The adapter replaces tabs and line breaks in errors with spaces. The desktop API has no permanent deletion operation.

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
