# Windows WSL reclaim validation

**Blocked at the native disk experiment. Live compaction remains disabled on every configuration.**

No isolated Windows VM with a backed-up disposable dynamic ext4 WSL disk was available. No Windows build, WSL version, storage configuration, API flags or native traces were collected. Dust has no privileged compaction adapter.

## Synthetic evidence

`cargo test --locked --bin dust reclaim_dispatch_guard` passed on macOS. The fake endpoint recorded zero calls for rejected requests, including a competing open after the last observation. It consumed the approval even on rejection. One valid request reached the recorder with the same simulated handle and replay produced no additional call. These tests assume authenticated observations and model exclusive access with a flag.

## Evidence required before enabling live support

1. In an isolated disposable Windows VM, record the Windows build, WSL version, volume and storage type, fixture backup and retained file hashes. Evaluate CompactVirtualDisk on a detached, dynamically expanding ext4 WSL VHDX. Keep the experiment out of hosted CI.
2. Retain timestamped API flags, return codes and handle traces linking the registered file and volume to the exact handle used for compaction. Demonstrate refusal when a competing open wins and continuous exclusivity through completion when Dust wins.
3. Verify caller token and executable identity, single-use authorization, rejection of substituted targets and no elevation retry on denial. Disconnect the coordinator and demonstrate terminal status retrieval by operation ID, safe handle release and reconciliation without resubmission.
4. Record allocation and volume free space before and after, with and without discard. Verify subsequent boot, retained hashes and sibling integrity. Complete the [two-distribution acceptance record](windows-wsl-checks.md).

## Candidate checklist

All native checks below are **unverified**. The compiled compatibility list is empty. Neither a CLI option nor an environment variable enables live work. Do not connect preparation to a privileged worker or admit any tuple until reviewers accept evidence of trusted elevation, exclusive access, interruption recovery and repeatable benefit. Repeat acceptance on the candidate build before release.

- [ ] A1 and A5. Run `cargo test --locked` and `pwsh -File .github/scripts/test-windows.ps1` on Windows. Capture process traces for native commands, storage and previews with stopped guests. Require no startup, installation, elevation, journal or history change. Reject invalid targets without fallback. Redirect each stream independently and require live refusal. Check one UTF-8 JSON object on stdout with diagnostics on stderr, nulls for missing measurements and preserved healthy siblings. Require exit 0 for complete storage or eligible complete preview, 1 for partial data, blocked preview or refused live request and 2 for syntax errors.
- [ ] A2. Back up both distributions and hash retained files in both. On equivalent fixtures sample at baseline, after moving a disposable fixture to Trash, after deleting only that fixture, after optional manual root TRIM and after detached experimental compaction. Compare with a control without TRIM. Favor Finish if TRIM meets the goal. Boot both and compare hashes.
- [ ] A3. Trace registration replacement, file swap, junction, restart, competing opener, concurrent cleanup, duplicate approval and concurrent reclaim. Require zero writes after invalidation and at most one dispatch. Check inherited allow and deny ACLs on the journal and lock files. Reject unsafe access and document any safe ACL rejected. Remap the drive during the lease and verify locks and events stay on the pinned volume.
- [ ] A4. Decline each prompt separately and check no subsequent action, automatic shutdown, unexpected elevation or restart. Verify named interactive storage warns before startup and leaves unknown measurements on decline or missing helper. Independently sample sparse allocation and total free bytes on a shared non-C volume during unrelated writes. Display shared free space once. Check 80 to 68 GiB allocated and 20 to 29 GiB free yield separate 12 and 9 GiB gains. Check zero, loss and missing data, and separate session and offline differences.
- [ ] A5. Inject cancellation, denied elevation, lost replies, interrupted journal writes and failed verification. Require no replay or cleanup savings. Verify completed work with missing samples stays incomplete. Treat a disk that cannot reopen as a recovery case and retain diagnostics for restoration from a verified backup.
- [ ] A6. Attach sanitized process and handle traces, UTC timestamps, raw samples, hashes, command outcomes and exact Windows build, WSL version, architecture, filesystem and disk layout. Record candidate revision, reviewer and decision alongside the linked two-distribution record.

## Rollback

Disable dispatch and preserve cleanup history and the per-user local data directory `dust-wsl-maintenance`, including `events.jsonl`. Never kill active disk work or assume a disconnected operation ended. Suspend competing cleanup across downgrade. On a disposable fixture with a pending event, compare both files byte for byte before downgrade, after inspection and on return. Verify the pending operation still blocks retry until terminal status and disk identity are independently reconciled. The portable journal test models this transition. A real binary downgrade remains unverified. Rollback cannot restore discarded blocks, deleted data, unsaved work or former disk allocation.
