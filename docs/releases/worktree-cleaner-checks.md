# Worktree Cleaner release checks

Use disposable local Git repositories with a main checkout and two linked checkouts. Record the revision, OS, Git version, selected paths, observed results and retained branch tips. Mark each check complete only after observing the required behavior. Untested combinations remain **unverified**.

## Platform evidence

| Platform | CLI | Desktop |
| --- | --- | --- |
| macOS 27.3.1 arm64 | All three actions passed on temporary checkouts. | All three actions passed in SwiftUI. Optimized app build and signature verification passed. |
| Linux | All three actions passed interactively on arm64 musl in a network-disabled Alpine container. The x86_64 GNU target passed Cargo checks. | The x86_64 GNU target passed Cargo checks. Native UI unverified. |
| Windows | The x86_64 MSVC target passed Cargo checks. Native Git and Recycle Bin behavior unverified. | The x86_64 MSVC target passed Cargo checks. Native UI unverified. |

The initial working tree based on `d8602ed` passed 292 tests in the default configuration and 172 with default features disabled on macOS with Git 2.56.1. The configurations overlap. All eight Rust desktop tests passed on macOS, including keyboard cancellation and detached checkout protection. Formatting and Clippy passed for both crates.

After the test isolation and review changes, the Worktree Cleaner snapshot passed 295 default tests on macOS with access to the account's Trash blocked. All 16 worktree integration tests passed in an isolated Linux container. Removal tests cover recent Git activity, changed registration files, pins and open handles in the checkout's private Git directory.

The macOS CLI and SwiftUI runs used separate `web-terminal` and `web-desktop` checkouts. Each moved `app/.next` and `node_modules` separately to Trash and preserved a local edit in `main.txt`. Restore receipts recovered the sample folders. After cancellation checks, the two removal reviews used `trunk` as the base and required the unmerged warning and idle confirmation. Both `old-terminal` and `old-desktop` disappeared from the fixture while their branches retained commit `087001c`.

The Linux CLI moved `/tmp/sample/target` and `/tmp/sample/node_modules` to Freedesktop Trash and removed the checkout after both confirmations. Branch `topic` retained commit `9a24e42`. All 14 Linux [integration tests](../../tests/worktree_removal.rs) passed, including restore conflicts, successful restoration, batch cancellation and a permission failure on the second of two moves. The same suite checks merged and unmerged branch tips, changes after preview, sibling integrity and history write failures.

[Artifact unit tests](../../src/worktree_artifacts.rs) and the [linked checkout tests](../../tests/worktree_artifacts.rs) cover offline Cargo output, simulated npm and framework layouts, rejection of staged output and protection from ordinary project cleanup. The Swift helper simulation covered stale confirmations and omitted acknowledgments.

The custom Cargo fixture built a real package offline into `.scratch/ci/linux-target`. Scan and preview agreed on the byte count and owning manifest. Tests rejected a mismatched fingerprint, an external hard link, unknown files, pins and a held Cargo lock. The Linux Trash test rejected a changed manifest after preview, then moved and restored the target after a fresh review while preserving a neighboring file.

**Evidence limit.** npm lockfiles and timestamps can reveal later edits. They cannot prove that installed files match a package archive or identify every edit made before the installation record was written.

## Acceptance checklist

- [ ] **WT-01** Complete all three actions and observe blocked cases on every platform and interface above.
- [x] **WT-02** Clean builds and dependencies independently in a recent checkout. Preserve the other category, source, branch and registration.
- [x] **WT-03** Accept exactly 30 elapsed days. Reject one second less and every shorter override.
- [x] **WT-04** Protect detached HEAD. Require an extra acknowledgment for unmerged branches. Preserve both merged and unmerged branch tips.
- [x] **WT-05** Block removal for edits, ignored files, pins or locks, including changes after preview.
- [x] **WT-06** Scan explicitly selected hidden roots once despite overlap. Require opt-in for external checkouts. Exclude ordinary clones and containers from removal.
- [x] **WT-07** Distinguish repositories with matching branch names. Show checkout identity, activity, risk and reasons. Distinguish missing or stale registrations from empty checkouts.
- [ ] **WT-08** Start unselected. Separate detected, eligible and selected bytes. Deduplicate shared files and flag partial measurements. Verify scan, preview and cancellation leave Git, files and history unchanged.
- [x] **WT-09** Verify nested Cargo, Next.js and Nuxt output against manifests and Git. Reject credentials, tracked files, unknown binaries and missing evidence.
- [ ] **WT-10** Review one installation and its consumers. Warn about reinstall cost. Exercise an edited dependency and a linked store. Preserve manifests, locks and shared data.
- [ ] **WT-11** Move only reviewed artifacts to Trash or Recycle Bin. Reject busy, pinned, excluded, unowned or linked targets, mount crossings and unavailable Trash. Exercise macOS denial, Linux mounts and Windows junctions.
- [x] **WT-12** Test a new checkout of an old commit, recent tracked source under `target`, unrelated sibling changes and generated timestamps. Block missing, future or unreadable evidence.
- [x] **WT-13** Recheck identity, local changes, ignored files, Git operations, nested repositories, active use and protections immediately before removal.
- [x] **WT-14** Select a distinct local base. Verify ancestry, unmerged warnings and rejection of uncertain history.
- [x] **WT-15** Confirm one idle checkout with consequences visible. Default to cancel. Reject bulk, automated and reused consent.
- [x] **WT-16** Verify Git removed only the requested checkout and registration. Preserve the parent and sibling checkout. Report refusal or uncertainty without force or retry.
- [ ] **WT-17** Replace a reviewed path, change the index, move a branch or add a pin. Reject stale, repeated and overlapping actions.
- [x] **WT-18** Fail the second move and cancel a batch. Retain completed outcomes and stop dispatch after cancellation.
- [ ] **WT-19** Verify history and separate write failures. Distinguish logical bytes from free space. Verify restore receipts, replacement conflicts and Windows Recycle Bin guidance.
- [ ] **WT-20** Compare decisions across interfaces. Exercise keyboard review, escaped paths, Unicode and non-color risk labels. Confirm older cleanup paths skip protected artifacts and still serve ordinary projects.
