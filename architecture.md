# Dust architecture

Dust has one Rust library, one CLI/TUI executable, a native SwiftUI app on macOS, and a lightweight pure-Rust desktop shell for Windows and Linux. The library discovers caches and project artifacts, estimates their sizes, and runs cleanup. The executable handles user input, confirmation, and output for the CLI, TUI, and macOS desktop subprocess protocol.

## Project structure

```text
src/
├── lib.rs              Library API, plans, targets and desktop selection
├── config.rs           TOML configuration, excludes, pins and defaults
├── cleaners/           Cache registry in mod.rs and one module per family
├── platform.rs         Non-lossy path identity and file manager reveal checks
├── policy.rs           Recovery classification and identity snapshots
├── projects.rs         Project Explorer discovery, ownership, git guard and planning
├── worktrees/          Linked checkout inventory, Git evidence, busy checks and review
├── worktree_artifacts.rs  Build and dependency validation for linked checkouts
├── review.rs           Selection, preview and confirmation
├── execution.rs        Revalidation, execution-time pin recheck and deletion
├── recycle.rs          Native Trash, journal and restore
├── trash_review.rs     Receipt verification, selected deletion and volume measurement
├── scanner.rs          Project discovery and artifact matching
├── utils.rs            Filesystem checks, Activity boundary and external commands
└── frontend/           Binary crate
    ├── main.rs         Dispatch
    ├── cli.rs          Argument parsing and noninteractive cleanup
    ├── desktop.rs      Swift protocol adapter (--desktop and --desktop-projects)
    ├── projects.rs     `dust projects` subcommands (scan, list, clean, pin, unpin)
    ├── worktrees.rs    Worktree CLI and Swift review protocol
    ├── trash.rs        Selected Trash deletion CLI and Swift review protocol
    ├── ui.rs           CLI output and shared formatting
    └── tui/
        ├── mod.rs      State, input, terminal lifecycle and worker
        └── render.rs   Ratatui layout and drawing
desktop/
├── Cargo.toml          Standalone workspace for Windows/Linux desktop GUI
└── src/                Rust desktop UI for projects, worktrees and Trash
tests/
├── structure.rs        Module ownership and file placement
├── architecture.rs     Library contracts without frontend dependencies
├── projects_explorer.rs Cross-platform Project Explorer acceptance suite
├── worktree_artifacts.rs  Artifact checks and legacy cleanup isolation
├── worktree_removal.rs    Git, Trash and branch retention tests
└── cli.rs              Binary behavior in temporary homes
macos/                  Swift app and packaging
```

Cargo uses [the binary path in Cargo.toml](Cargo.toml) to keep the frontend module tree separate from the library. Add library modules under `src/` and interface modules under `src/frontend/`. Run `make structure` after moving files. See the [module conventions](docs/architecture.md#adding-a-module) for an example.

## Dependency map

```mermaid
flowchart TD
    Swift["macOS app · SwiftUI"] -->|"dust-cli"| Main
    DesktopShell["Windows/Linux GUI · desktop/ (egui/eframe + rfd)"] -->|"dust library"| Projects["Project Explorer · projects.rs"]
    Shell["Shell"] --> Main["src/frontend/main.rs"]
    Main --> CLI["CLI · cli.rs"]
    Main --> ProjectsCLI["Projects CLI · frontend/projects.rs"]
    Main --> WorktreesCLI["Worktree CLI and Swift protocol"]
    WorktreesCLI --> Worktrees["Worktree reviews · worktrees/"]
    DesktopShell --> Worktrees
    Worktrees --> Artifacts["Artifact checks and native Trash"]
    Worktrees --> Git["Git worktree remove"]
    Main --> TrashCLI["Trash CLI and Swift protocol"]
    TrashCLI --> TrashReview["Selected Trash review · trash_review.rs"]
    DesktopShell --> TrashReview
    TrashReview --> Journal["Native Trash receipts · recycle.rs"]
    TrashReview --> Delete["Verify and remove selected entries"]
    Main --> TUI["Checklist · tui/mod.rs"]
    Main --> Desktop["Desktop protocol · desktop.rs"]
    CLI --> Plan["Plan::scan → CleanupPlan → ConfirmedPlan"]
    TUI --> Plan
    Desktop --> Plan
    ProjectsCLI --> Projects
    Desktop --> Projects
    Projects --> Plan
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

## Selected Trash deletion

Each new move with a native receipt records a SHA-256 digest of the receipt and the ordered filesystem metadata from the reviewed tree. This detects changes to names, identities, link counts, sizes and timestamps without storing a list of child paths or reading file contents. The private journal and operating system account form the trust boundary. The digest checks consistency within that boundary.

The [Trash review](src/trash_review.rs) resolves explicit receipt IDs inside the local Trash, checks ownership and mount boundaries, and rechecks pins, exclusions and the metadata digest before each deletion. Older records without a digest do not grant deletion authority. Restoring requires a free original destination. Deleting a verified Trash entry can proceed even if the original path has since been rebuilt.

On macOS and Linux, execution claims the individual entry in a private sibling directory and removes reviewed files by identity. On Linux it checks the matching Freedesktop metadata file before removal. On Windows, Dust resolves the selected shell item by original path, volume and file ID. It records the paired Recycle Bin metadata file at move time, removes reviewed entries through verified handles, and removes that metadata only after the directory is gone. A late addition prevents removal of the directory. The [CLI](src/frontend/trash.rs) and both desktop shells report logical size independently of the before and after samples of available space on one volume.

## Project Explorer (`src/projects.rs`)

[src/projects.rs](src/projects.rs) implements the library-level Project Explorer (`explore_projects`, `filter_and_sort_projects`, and `plan_from_project_artifacts`):

- **Nearest valid manifest:** Associates each artifact with its nearest valid Rust, Node, or Python manifest rather than an arbitrary ancestor.
- **Shared workspace ownership:** Detects Cargo and Node workspace roots and records member ownership evidence (`WorkspaceOwnership`) on shared artifacts.
- **Git-tracked guard:** Blocks uncertain `dist` and `build` directories when git repository evidence is unavailable or tracked files are present.
- **Inactivity boundary:** Uses `Activity` from [src/utils.rs](src/utils.rs) (`age >= DAYS * 86,400s`, skipping `.git` and known generated trees); unknown, future, or unreadable modification times map to `Activity::Unknown` and are never eligible under `--older-than`.
- **Pin persistence:** Respects `pins` stored in [src/config.rs](src/config.rs), with execution-time pin rechecking in [src/execution.rs](src/execution.rs).

## Desktop GUI & Protocol

Dust retains its native SwiftUI app on macOS (`macos/`) while adding a lightweight pure-Rust `egui`/`eframe` + `rfd` desktop shell in `desktop/` for Windows and Linux:

- **macOS (`macos/`):** Holds live Rust subprocess sessions via [src/frontend/desktop.rs](src/frontend/desktop.rs). Legacy `--desktop --permanent --yes` startup remains global-caches-only. The Project Explorer tab uses `--desktop-projects` NDJSON sessions with `NSOpenPanel` folder picking, Trash review, `⌘R` refresh, keyboard navigation, focus restoration, and `accessibilityReduceMotion` support.
- **Windows & Linux (`desktop/`):** Standalone Cargo workspace linking the `dust` library (`default-features = false`) directly, avoiding Swift/WebView/Node runtime overhead while providing native folder picking (`rfd`) and Project Explorer scan, filter, pin, and Trash cleanup flows.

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
