# Dust WSL 2 Disk Reclaim

**Design proposal · 21 December 2026 · Candidate for 0.5.0**

Audience — Windows CLI, Linux helper, release and QA engineers. This specification covers guided reclamation from one registered WSL 2 distribution at a time. No feature or release approval is implied.

## Outcome and evidence

A developer removes caches in Ubuntu but sees no increase in free space on Windows. Dust must help distinguish files still in Linux Trash, space reusable inside Linux, and storage returned to the Windows volume. The reported symptom does not establish which occurred. A successful operation can recover zero bytes.

**Current, inspected at `2ed6ec4`**

| Evidence | Behavior to preserve |
| --- | --- |
| [Command definitions](../../src/frontend/wsl/args.rs) and [dispatch](../../src/frontend/wsl/mod.rs) | Windows exposes list, setup, scan, review and history. No storage or reclaim command exists. |
| [Inventory](../../src/frontend/wsl/inventory.rs) and [transport](../../src/frontend/wsl/transport.rs) | Exact-name selection, WSL version and Docker exclusions, per-user registration checks and Linux sessions. A running session can keep a disk attached. |
| [Checklist](../../src/frontend/tui/environments.rs), [Trash](../../src/recycle.rs), [report](../../src/frontend/wsl/report.rs) and [history](../../src/history.rs) | Trash is the default. Logical bytes moved can remain on disk. Windows change is unknown. History aggregates cleanup results. |
| [Architecture](../../architecture.md), [compatibility tests](../../tests/wsl.rs) and [acceptance record](../../docs/releases/windows-wsl-checks.md) | The frontend coordinates user actions. Native commands must leave WSL alone. The live two-distribution gate remains open. |

The earlier WSL requirements (local design record `docs/requirements/windows-wsl.md`, excluded from Git) deferred compaction and prohibited automatic shutdown, elevation and Trash emptying. This proposal adds a separate opt-in maintenance command. Those restrictions continue to apply to cleanup. Virtual disks must never become cleanup targets.

**Platform constraints.** WSL 2 stores Linux data in a virtual disk. Its guest capacity can substantially exceed host allocation. A dynamic disk can retain space after deletion. Windows supports compaction of detached or read-only attached dynamic disks. Dust will require detachment. A Linux discard request does not prove physical recovery. See [WSL disk management](https://learn.microsoft.com/en-us/windows/wsl/disk-space), [compact vdisk](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/compact-vdisk) and [fstrim](https://man7.org/linux/man-pages/man8/fstrim.8.html).

## Proposed product contract

| Invocation | Behavior |
| --- | --- |
| `dust wsl storage [--distro NAME] [--json]` | Read-only host inventory for all eligible registrations or one exact name. Show physical allocation, containing volume, free space, state and blockers. Without explicit selection, never start Linux. |
| `dust wsl reclaim --distro NAME --dry-run [--json]` | Inspect one target. Show eligibility, actions requiring consent, risks, unknowns and blockers. Never launch Linux, elevate, TRIM, stop workloads, compact, install helpers or append history. |
| `dust wsl reclaim --distro NAME` | Interactive guided operation. Require terminal input, output and error streams. Always show a new preview. A prior dry run grants no authority. |

**R1 — Scope.** Windows only. Reject missing or repeated reclaim targets, arbitrary paths, WSL 1, Docker-managed or ambiguous registrations, unattended execution, live JSON, `--yes`, project flags and cleanup modes. No fallback to the default distribution. No scheduled reclaim, direct VHDX edits, resizing, sparse-mode conversion, unregistering, guest zero-filling or automatic service restart. The initial surface is the terminal. Native desktop changes are outside scope.

**R2 — Guided storage view.** Show the exact distribution, state, physical volume, VHDX allocation and observation time first. For a named distribution in interactive storage, offer a separate Linux inspection explaining possible startup. Decline, redirected output, JSON or a missing helper leaves guest fields unknown with a reason. Never silently install a helper. Reuse the existing verified non-root session and bounded, versioned wire protocol for a proposed read-only storage request. Reject incompatible helpers, malformed fields and mismatched registration or identity. The guest supplies measurements only. Windows resolves every host target independently.

Show root filesystem used bytes, current user's Linux Trash usage and existing supported global developer-cache measurements when available. Use the existing mount and pin protections. Show partial measurements explicitly. These figures can overlap. Never sum them or subtract Linux used space from VHDX size to promise a reclaimable amount. Offer the existing `dust wsl review` command for cache cleanup and a read-only Trash breakdown. Users manage Trash separately. Reclaim neither deletes nor restores files. Explain that discarding free blocks can make previously deleted data unrecoverable.

**R3 — Target binding.** The Windows coordinator resolves the caller's registration ID and registered disk location, then verifies a unique, local, regular, dynamically expanding, standalone WSL 2 VHDX. Bind the Windows user SID, registration ID, canonical disk location, volume identity, file ID and disk type to the preview. Reject reparse traversal, network storage, shared or differencing disks, unknown mappings and conflicting ownership. A filename or extension alone never proves ownership. Unsupported layouts remain inspectable only to the extent their identity can be established. Never search drives for candidate VHDX files. Escape all untrusted terminal text.

## Proposed operation and permissions

**R4 — State transitions.** Only the following forward transitions are allowed. Each approval applies to one target, operation and current preview. Cancel is the default. Changes to identity, selected action or affected workloads invalidate approval.

| State | Required condition and effect |
| --- | --- |
| Inspect | Resolve R3, collect fresh host data and show the proposed effects. Block if a concurrent Dust maintenance operation owns this registration or disk. Serialize live reclaim against Dust cleanup of the same distribution. |
| Prepare | Offer optional root-filesystem TRIM only in the selected running guest with explicit approval. For the initial scope, guide the user to run `sudo fstrim -v /` in that distribution. Dust never collects credentials or starts a root helper. Record manual completion as user-reported. Unsupported, failed or declined TRIM permits a fresh review of offline compaction with uncertain benefit. |
| Reassess | Measure again on the same volume. Show changes already observed. Offer Finish without compaction. If TRIM met the user's goal, stop here. A stopped distribution can go straight to offline review without starting it. |
| Quiesce | Close Dust's own helper pipes. Show active distributions, known Docker dependency and unknown workload state. Ask the user to save work and stop affected workloads externally. Never issue a shutdown automatically. An explicit user acknowledgment permits rechecking state only. Recheck without entering Linux. Active or uncertain attachment blocks compaction. |
| Review offline | Revalidate R3 and capture the immediate before sample. Show disk, volume, backup guidance, possible interruption and no guaranteed saving. Require explicit confirmation naming the distribution. Decline returns canceled and never requests elevation. |
| Compact | Request only the privilege required by the verified Windows backend. An elevated operation must validate the original caller and independently recheck the bound target, disk state and exclusive access. Consume approval once. Compact the same verified disk handle. No pathname substitution, shell interpolation or arbitrary privileged command interface. |
| Verify | Wait for terminal backend status, release the maintenance handle, then sample the same file and volume again. Do not start WSL to verify. Show per-stage outcomes and R5 measurements. Unlock after completion or safe handoff to recovery. |

Windows-wide [WSL shutdown](https://learn.microsoft.com/en-us/windows/wsl/basic-commands) can interrupt unrelated workloads. Dust must never imply that only the selected distribution is affected by a global shutdown. A reported stopped state alone is insufficient. If another application reopens the disk between preview and execution, abort before writing. If the backend cannot guarantee identity and exclusive access through execution, disable live compaction.

**R5 — Measurement contract.** Record UTC sample times, stable volume identity, file identity and unsigned 64-bit byte counts. Use checked signed differences without wrapping. Human output uses IEC units and labels gains and losses. Machine output uses integer bytes. Unsupported, failed, overflowed or incomparable values are null with a reason. Never substitute zero for missing evidence.

| Metric | Definition |
| --- | --- |
| `allocated_bytes` | Actual storage allocated to the host VHDX file. Validate sparse behavior against [Windows file storage reporting](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getcompressedfilesizew). Never substitute virtual capacity or apparent file length. |
| `volume_free_bytes` | Total free bytes of the volume containing the VHDX, including when mounted outside C:. Use [GetDiskFreeSpaceExW](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getdiskfreespaceexw) total free bytes. Display a shared volume once in aggregate views. |
| `disk_reduction_bytes` | Before allocation minus after allocation. A negative value means growth. |
| `volume_free_change_bytes` | After free bytes minus before free bytes. A negative value means the volume lost free space. Other processes may affect this observation. |

Show whole-session and compaction-only differences separately when preparation occurred. Use the initial sample for the former and the detached sample for the latter. Never add the differences. An unrelated download may reduce free space even if the VHDX shrank. Report both observations without assigning causality.

Example of a completed offline operation with other activity on the Windows volume

```text
Ubuntu · D:                         Before       After
VHDX allocated                      80 GiB      68 GiB
Windows volume free                 20 GiB      29 GiB

VHDX allocation decreased by 12 GiB
Windows free space increased by 9 GiB
```

## Proposed reporting and recovery

**R6 — Output.** Both read-only JSON forms emit one UTF-8 object on stdout. Diagnostics go to stderr. Required keys are `schema_version` (integer 1), `operation` (`storage` or `reclaim_preview`), `complete` (boolean) and `distributions` (array). Each row has a name, state (`running`, `stopped`, `unknown`), host sample, nullable guest measurements, eligibility (`eligible`, `blocked`, `unknown`), and arrays of blockers and warnings. Eligibility describes current offline readiness only. Optional guest data deliberately omitted in host-only mode does not make a complete host observation partial. A known blocker can coexist with a complete observation.

```json
{
  "schema_version": 1,
  "operation": "reclaim_preview",
  "complete": true,
  "distributions": [{
    "name": "Ubuntu",
    "state": "running",
    "host": {
      "sampled_at": "2026-12-21T08:00:00Z",
      "volume": "D:",
      "allocated_bytes": 85899345920,
      "volume_free_bytes": 21474836480
    },
    "guest": null,
    "eligibility": "blocked",
    "blockers": ["disk_attached"],
    "warnings": ["guest_not_requested"]
  }]
}
```

Guest objects contain nullable `root_used_bytes`, `trash_bytes` and `cache_bytes`. Unknown host fields use null. Preserve healthy siblings on failure. Exit 0 for complete storage, eligible complete preview or verified completion including zero gain. Exit 1 for incomplete observation, blocked preview, failed, canceled or indeterminate work. Exit 2 for syntax errors. A user choosing Finish after preparation gets a report of observed changes with compaction marked skipped. Exit 0 if observations are complete.

**R7 — Reliability.** Before privileged dispatch, persist a per-user operation ID and pending state in a separate restricted maintenance journal. Record registration, display name, action, timestamps, authorized stages, measurements and outcome. Exclude credentials, helper payloads and raw cache paths. Append final status by ID. Preserve the existing cleanup history format and savings totals. No maintenance record for storage, preview or cancellation before any action. If recording is unavailable, block dispatch. An unclosed record must trigger reconciliation on the next live operation, never automatic replay.

| Condition | Required response |
| --- | --- |
| Missing WSL, unknown distro, unsupported disk or denied privileges | Identify the blocker and stop without fallback or elevation loops. |
| Disk changed, restarted, busy or detached state unknown | Invalidate approval, close handles and require a new inspection. |
| Cancellation before dispatch | Stop new actions. Explain any earlier TRIM or shutdown effects that persist. |
| Cancellation during compaction, timeout, disconnect or crash | Do not force-kill an active disk operation. Continue observing if possible. If completion cannot be confirmed, report indeterminate and block retry until the prior operation is known to have ended and disk identity is revalidated. |
| Backend failed or reported success but verification failed | Distinguish failed execution from completed execution with incomplete measurements. Show verified fields only. Never infer recovery. |
| Disk cannot be reopened or filesystem integrity is suspect | Stop further maintenance, retain diagnostics and direct the user to recovery from a verified backup. Do not repair, unregister or replace the distribution automatically. |

**Rollout and rollback.** Inspection may ship independently. Keep live mutation disabled on unvalidated configurations. Removing the feature restores previous command behavior. It cannot undo TRIM, restore unsaved work, reverse a prior deletion or recreate a disk's former allocation. Downgrade must preserve cleanup history and any unresolved operation journal.

## Proposed verification and decisions

No reclamation tests were executed for this specification. Existing CI and helper tests cover earlier behavior only.

| Acceptance case | Observable result |
| --- | --- |
| A1 · R1–R2 | Native commands, storage inventory and dry run never start a stopped distribution or invoke maintenance. Unknown names, Docker internals, WSL 1, arbitrary paths and unattended mutation are rejected. |
| A2 · R2–R4 | On a disposable Windows host with two distributions, compare moving a fixture to Trash, intentionally deleting only that disposable fixture, optional TRIM and detached compaction. Record each sample. Verify retained files by hash, successful subsequent boot and intact sibling data. |
| A3 · R3–R4 | Swap registration, replace the file, introduce a junction, restart the distro or hold the disk open during confirmation. No compaction occurs. Concurrent invocation and duplicate confirmation produce at most one dispatch. |
| A4 · R4–R5 | Decline each prompt separately. Verify no later action, no automatic shutdown, no unexpected elevation and no reboot. Test a non-C: host volume, shared volume, sparse allocation and a simultaneous unrelated write. Reproduce the example deltas, zero, negative and unavailable results. |
| A5 · R6–R7 | Parse JSON and verify exit codes, missing fields, canceled elevation, incomplete journal, lost reply and failed post-sample. No retry or double-counted savings. Test failure injection with a fake backend. |
| A6 · Release | Retain Windows build, WSL version, storage type, timestamps, sample values, process trace and hash evidence. Complete the existing two-distribution acceptance record before claiming supported live reclamation. |

**Open decisions**

- **Windows backend and compatibility matrix — blocks live compaction.** Evaluate [CompactVirtualDisk](https://learn.microsoft.com/en-us/windows/win32/api/virtdisk/nf-virtdisk-compactvirtualdisk) on detached dynamic ext4 VHDX files. Require evidence for exclusive access, safe interruption, allocation reporting and repeatable benefit after discard. A passing NTFS test alone is insufficient. Unsupported layouts remain inspection-only.
- **Privilege boundary and recovery — blocks privileged dispatch.** Demonstrate authenticated caller binding, protection against substituted executables, and reconciliation after the coordinator exits. If these cannot be established, ship inspection and manual guidance only.
- **TRIM effectiveness — does not block inspection.** Compare equivalent fixtures with and without TRIM. If TRIM alone reliably achieves the user's storage goal, favor finishing there. Integrated root execution and automatic workload shutdown are excluded from this proposal.
