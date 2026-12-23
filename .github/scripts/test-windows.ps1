# Elevated runners create files owned by BUILTIN\Administrators. Dust deliberately
# rejects group-owned caches. Use the runner's own SID for new test fixtures.
$ErrorActionPreference = 'Stop'
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class FixtureOwner {
    [DllImport("advapi32.dll", SetLastError = true)]
    public static extern bool SetTokenInformation(IntPtr token, int infoClass,
        ref IntPtr owner, int size);
}
'@
$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent(
    [System.Security.Principal.TokenAccessLevels]::Query -bor
    [System.Security.Principal.TokenAccessLevels]::AdjustDefault)
$sid = $identity.User
$bytes = [byte[]]::new($sid.BinaryLength)
$sid.GetBinaryForm($bytes, 0)
$owner = [Runtime.InteropServices.Marshal]::AllocHGlobal($bytes.Length)
try {
    [Runtime.InteropServices.Marshal]::Copy($bytes, 0, $owner, $bytes.Length)
    # TokenOwner (4) is a structure containing a single SID pointer.
    if (![FixtureOwner]::SetTokenInformation($identity.Token, 4, [ref]$owner, [IntPtr]::Size)) {
        throw [ComponentModel.Win32Exception]::new([Runtime.InteropServices.Marshal]::GetLastWin32Error())
    }
} finally {
    [Runtime.InteropServices.Marshal]::FreeHGlobal($owner)
    $identity.Dispose()
}
# The runner's default TEMP can contain an 8.3 alias. Journal validation
# requires the full path and a private ACL inherited by test fixtures.
$testRoot = Join-Path $env:LOCALAPPDATA ("dust-tests-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $testRoot | Out-Null
$env:TEMP = $testRoot
$env:TMP = $testRoot
$fixture = New-TemporaryFile
try {
    if ((Get-Acl $fixture.FullName).GetOwner([System.Security.Principal.SecurityIdentifier]) -ne $sid) {
        throw 'Temporary files must belong to the test user'
    }
} finally {
    Remove-Item -LiteralPath $fixture.FullName
}
cargo test --locked --no-default-features
if ($LASTEXITCODE) { exit $LASTEXITCODE }
# Exercise redirected reclaim, strict JSON, exit codes and history with fake wsl.exe.
cargo test --locked --test wsl native_commands_ignore_inaccessible_and_available_wsl -- --exact
if ($LASTEXITCODE) { exit $LASTEXITCODE }
cargo test --locked
if ($LASTEXITCODE) { exit $LASTEXITCODE }
cargo test --manifest-path desktop/Cargo.toml --locked
exit $LASTEXITCODE
