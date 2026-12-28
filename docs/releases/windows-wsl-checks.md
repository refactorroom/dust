# Windows and WSL 2 acceptance record

**Unverified. WSL support is blocked.** No Windows runtime was available on 2026-12-16. Every unchecked item below remains unverified. Cross-compilation, simulated inventory and preview alone cannot establish isolation. Attach the actual evidence and date each result before claiming support.

## Disposable host and compatibility

- [ ] Record Windows build, locale, architecture, `wsl.exe --version`, `wsl.exe --list --verbose`, Dust revision, `dust --version`, release archive SHA-256 and installed helper versions and hashes. Use disposable Ubuntu and Debian WSL 2 instances with regular default users. Record each `id`, home and `go version`.
- [ ] On Windows, macOS and Linux record the results of `cargo test --locked` and `cargo test --locked --no-default-features`. Require all green. On Windows also run `cargo test --locked --test wsl` and confirm the named compatibility test and executable fixtures run.
- [ ] Compare native `dust --all --dry-run`, `dust scan` and `dust --print-schedule daily` with the native baseline on Windows hosts with WSL absent, inaccessible and available. Save outputs, exit codes and process traces showing no WSL launch. Never run the generated schedule.
- [ ] With **all distributions stopped**, capture stdout, stderr and exit codes from `wsl.exe --list --verbose`, `wsl.exe --list --running --quiet` and `dust wsl list`. Require both eligible names marked stopped and no startup. Check again with one running. Confirm unknown names never choose a fallback. Decline startup and repeat a scan with redirected input. Expect an incomplete report and no startup for a stopped distribution.
- [ ] Run `dust wsl setup --distro Ubuntu` and repeat for Debian. Record startup prompts, user, version, destination and separate install approval. Confirm declining leaves the helper untouched.

## Identical fixtures

Use fresh profiles with Go installed and **empty, local** Go build caches. Check `go env GOCACHE` in all three environments before seeding. Stop if any cache already contains data, resolves outside its user's home or crosses a mount. Avoid other builds during the check.

In each distribution as its default user run

```sh
cache=$(go env GOCACHE) &&
mkdir -p "$cache" && mkdir "$cache/aa" &&
probe="$cache/aa/aa00000000000000000000000000000000000000000000000000000000000000-d" &&
printf 'dust-wsl-fixture' > "$probe" &&
sha256sum "$probe"
```

In Windows PowerShell run

```powershell
$bucket = Join-Path (go env GOCACHE) aa
New-Item -ItemType Directory -Path $bucket -ErrorAction Stop
$probe = Join-Path $bucket 'aa00000000000000000000000000000000000000000000000000000000000000-d'
[IO.File]::WriteAllBytes($probe, [Text.Encoding]::ASCII.GetBytes('dust-wsl-fixture'))
Get-FileHash $probe -Algorithm SHA256
```

All three probes should have SHA-256 `7ed5c50df2f7e716b743d24f7d26dea67d95ba7fa55dce8deff629307e9f26e1`.

| Evidence | Ubuntu | Debian | Windows |
| --- | --- | --- | --- |
| User, cache path and initial SHA-256 | Unverified | Unverified | Unverified |
| After scan, dry run and cancel | Unverified | Unverified | Unverified |
| After Ubuntu Trash move | Unverified | Unverified | Unverified |
| After stopped-session check | Unverified | Unverified | Unverified |

## Isolation and recovery

- [ ] Save `dust wsl history --json` and `dust wsl scan --distro Ubuntu --distro Debian --json`. Check three separate environments, users, paths, eligibility and logical sizes. Record warnings and exit codes.
- [ ] In a Windows terminal run `dust wsl review --distro Ubuntu --distro Debian --dry-run`. Record startup consent, initially clear rows and the preview after toggling only Ubuntu's Go bucket by displayed group and row ID. Repeat without `--dry-run` and cancel at confirmation. Verify all hashes and history unchanged.
- [ ] Repeat live review in Trash mode. Save the exact preview. Require only Ubuntu's disposable bucket and 16 logical bytes before typing `MOVE TO TRASH`. Record the confirmation and result. Verify Ubuntu's original is absent and its Linux Trash receipt or destination identifies the moved bucket. Hash the moved probe. Require unchanged Debian and Windows probes at their original paths.
- [ ] Save `dust wsl history --json` and human output. Verify only Ubuntu was attempted, with matching mode, status and logical bytes. Check host change is unknown (JSON null) and no Windows savings are claimed.
- [ ] Start a fresh review of the Debian probe. After preview, have the disposable host operator stop that session externally. Confirm only the previously previewed Trash action. Capture running inventory immediately before and after confirmation **without entering Debian**. Require no restart, no success claim and no retry. Record exit code, diagnostics and history. Only then explicitly start Debian to verify its hash. Recheck the Windows probe and Ubuntu Trash destination.

Record tester, date, evidence locations, discrepancies and final verdict here. No live results have been recorded.

## Storage and reclaim

- [ ] Complete the [reclaim checks](windows-wsl-reclaim-checks.md) on both disposable distributions. Attach independent host samples, startup and consent traces, and pre/post retained-file hashes. Record every skipped stage as unverified. An eligible dry run establishes offline readiness only.
