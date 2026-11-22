<#
.SYNOPSIS
  Runs the non-interactive snap (--selftest) and screenshot (--selftest-shot) self-tests against
  target\release\newborg-win-utils.exe and prints the structured JSON results.
#>
[CmdletBinding()]
param(
    [string]$ExePath = "",
    [switch]$SkipShot
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $ExePath) {
    $ExePath = Join-Path $RepoRoot "target\release\newborg-win-utils.exe"
}
if (-not (Test-Path $ExePath)) {
    throw "Executable not found at $ExePath. Run: cargo build --release"
}

$snapOut = Join-Path $env:TEMP "wu-selftest.json"
Write-Host "Running snap self-test: $ExePath --selftest $snapOut"
$p = Start-Process -FilePath $ExePath -ArgumentList @("--selftest", $snapOut) -Wait -PassThru
if (Test-Path $snapOut) {
    Get-Content $snapOut
}
if ($p.ExitCode -ne 0) {
    throw "Snap self-test failed with exit code $($p.ExitCode)"
}

if (-not $SkipShot) {
    $shotOut = Join-Path $env:TEMP "wu-selftest-shot.json"
    Write-Host "Running screenshot self-test: $ExePath --selftest-shot $shotOut"
    $p2 = Start-Process -FilePath $ExePath -ArgumentList @("--selftest-shot", $shotOut) -Wait -PassThru
    if (Test-Path $shotOut) {
        Get-Content $shotOut
    }
    if ($p2.ExitCode -ne 0) {
        throw "Screenshot self-test failed with exit code $($p2.ExitCode)"
    }
}

Write-Host "Self-tests passed."
