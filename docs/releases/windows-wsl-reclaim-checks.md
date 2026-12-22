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
