# Architecture harness

See [Dust architecture](../architecture.md) for the module map and cleanup flow.

Run `make architecture` from the repository root. The harness uses Cargo and temporary projects. It does not require a running terminal UI or the Swift app.

| Check | Contract |
| --- | --- |
| `make structure` | Every Rust source under `src/` belongs to the library or frontend module tree. |
| `cargo test --locked --no-default-features --test architecture` | The library builds without the frontend dependencies. A planned target retains its identity across threads and reports a missing artifact. |
| `cargo test --locked --no-default-features --doc` | Compile-fail examples guard the privacy of the filesystem and project deletion helpers. |
| `cargo test --locked --bin dust --test cli` | The binary handles confirmation, worker progress, and desktop protocol validation. Process tests use temporary homes. |

Run `cargo test --locked` for the full suite, including individual cleaners and filesystem safety checks.

## Testing Trash safely

macOS FileManager and the Windows shell use the signed-in account's Trash or Recycle Bin even when a test sets a temporary `HOME`. Cargo also builds the CLI used by process tests without `cfg(test)`.

- Use the injected mover in [execution tests](../src/execution.rs) to verify successful project moves and pin handling. Keep the destination inside the test's temporary directory.
- For macOS and Windows process tests, preview Trash operations or remove the fixture from the reviewed path before confirming to exercise stale-item protection. Never send an eligible fixture to the native Trash. The [receipt tests](../src/recycle.rs) use a private directory on macOS.
- On Linux, set `HOME` and `XDG_DATA_HOME` in a child process and verify that the moved files land under the temporary `XDG_DATA_HOME/Trash/files`.

## Adding a module

For example, to add a new cache family called `python`, create `src/cleaners/python.rs` and declare `mod python;` in `src/cleaners/mod.rs`. Register the cleaner separately and add tests for its behavior. A module declaration alone does not enable a cleaner.

Run `make structure` after a move or rename. The [structure test](../tests/structure.rs) parses Rust syntax with the test-only `syn` dependency. It starts at `src/lib.rs` and `src/frontend/main.rs`, follows file-backed module declarations, and reports unreachable source files with their paths.

- Use either `name.rs` or `name/mod.rs` for a module. Prefer the directory form when splitting a feature into several files.
- Keep UI modules under `src/frontend/`. Import library types through `dust` and avoid `#[path]` overrides.
- Keep unit tests next to their implementation in an inline `#[cfg(test)]` module. Place process and public API tests in `tests/`.

The check follows ordinary file declarations regardless of feature flags. It does not expand macros or discover files declared inside inline modules. If the project adopts generated modules or another binary, update the harness and its fixtures alongside that change.
