<#
.SYNOPSIS
  Builds Newborg Win Utils (x64 and optionally ARM64), stages MSIX payloads, packs per-arch
  .msix files with makeappx, bundles them into artifacts\NewborgWinUtils_<ver>_x64_arm64.msixbundle,
  and optionally signs with signtool.

.EXAMPLE
  .\scripts\build-msix.ps1
  .\scripts\build-msix.ps1 -CertThumbprint "AABBCC..." -Arm64BinDir "C:\prebuilt\arm64"
#>
[CmdletBinding()]
param(
    [string]$Version = "0.1.16.0",
    [string]$IdentityName = "KimNyberg.NewborgWinUtils",
    # Must equal the signing certificate's subject exactly (Windows refuses a package whose Publisher
    # differs). Local test signing keeps the default; CI passes the SignPath certificate subject.
    [string]$Publisher = "CN=Newborg Dev",
    [string]$PublisherDisplayName = "Kim Nyberg",
    [string]$Arm64BinDir = "",
    [string]$X64BinDir = "",
    [switch]$SkipArm64,
    [string]$CertThumbprint = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

function Find-KitTool([string]$ToolName) {
    $preferred = "C:\Program Files (x86)\Windows Kits\10\bin\10.0.19041.0\x64\$ToolName"
    if (Test-Path $preferred) { return $preferred }
    $kitsRoot = "C:\Program Files (x86)\Windows Kits\10\bin"
    if (Test-Path $kitsRoot) {
        $found = Get-ChildItem $kitsRoot -Directory |
            Sort-Object Name -Descending |
            ForEach-Object { Join-Path $_.FullName "x64\$ToolName" } |
            Where-Object { Test-Path $_ } |
            Select-Object -First 1
        if ($found) { return $found }
    }
    $cmd = Get-Command $ToolName -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    throw "Could not find $ToolName in Windows Kits 10 or PATH."
}

$MakeAppx = Find-KitTool "makeappx.exe"
$SignTool = if ($CertThumbprint) { Find-KitTool "signtool.exe" } else { $null }

$ArtifactsDir = Join-Path $RepoRoot "artifacts"
$StageRoot = Join-Path $ArtifactsDir "stage"
$PkgDir = Join-Path $ArtifactsDir "packages"
$TemplatePath = Join-Path $RepoRoot "packaging\Package.appxmanifest"
$AssetsSrc = Join-Path $RepoRoot "packaging\Assets"

if (-not (Test-Path (Join-Path $AssetsSrc "Square44x44Logo.png"))) {
    throw "Packaging assets missing under $AssetsSrc. Run: python scripts\gen-assets.py"
}

New-Item -ItemType Directory -Force -Path $ArtifactsDir, $StageRoot, $PkgDir | Out-Null
Get-ChildItem $PkgDir -Filter "*.msix" -ErrorAction SilentlyContinue | Remove-Item -Force

function Stage-And-Pack([string]$Arch, [string]$BinDir) {
    $appExe = Join-Path $BinDir "newborg-win-utils.exe"
    $settingsExe = Join-Path $BinDir "newborg-settings.exe"
    if (-not (Test-Path $appExe)) { throw "Missing binary: $appExe" }
    if (-not (Test-Path $settingsExe)) { throw "Missing binary: $settingsExe" }

    $stage = Join-Path $StageRoot $Arch
    if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
    New-Item -ItemType Directory -Force -Path $stage | Out-Null

    Copy-Item $appExe (Join-Path $stage "newborg-win-utils.exe")
    Copy-Item $settingsExe (Join-Path $stage "newborg-settings.exe")
    Copy-Item -Recurse $AssetsSrc (Join-Path $stage "Assets")

    # Values go into XML attributes: escape them (a SignPath/CA certificate subject such as
    # CN="SignPath Foundation", O=... contains double quotes). Plain .Replace() avoids regex
    # replacement-string surprises with '$' in values.
    $esc = { param([string]$v) [System.Security.SecurityElement]::Escape($v) }
    $manifest = Get-Content -Raw -Encoding UTF8 $TemplatePath
    $manifest = $manifest.Replace('{ARCH}', (& $esc $Arch))
    $manifest = $manifest.Replace('{VERSION}', (& $esc $Version))
    $manifest = $manifest.Replace('{IDENTITY_NAME}', (& $esc $IdentityName))
    $manifest = $manifest.Replace('{PUBLISHER}', (& $esc $Publisher))
    $manifest = $manifest.Replace('{PUBLISHER_DISPLAY_NAME}', (& $esc $PublisherDisplayName))
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText((Join-Path $stage "AppxManifest.xml"), $manifest, $utf8NoBom)

    $msixOut = Join-Path $PkgDir "NewborgWinUtils_${Version}_${Arch}.msix"
    Write-Host "Packing $msixOut ..."
    & $MakeAppx pack /o /d $stage /p $msixOut | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "makeappx pack failed for $Arch (exit $LASTEXITCODE)" }
    return $msixOut
}

Push-Location $RepoRoot
try {
    # 1. Build x64 release binaries
    if ($X64BinDir) {
        Write-Host "Using prebuilt x64 binaries from $X64BinDir (no compile)"
        $x64Bin = $X64BinDir
    } else {
        Write-Host "Building x86_64-pc-windows-msvc release binaries..."
        & cargo build --release --target x86_64-pc-windows-msvc --bin newborg-win-utils --bin newborg-settings
        if ($LASTEXITCODE -ne 0) { throw "x64 cargo build failed (exit $LASTEXITCODE)" }
        $x64Bin = Join-Path $RepoRoot "target\x86_64-pc-windows-msvc\release"
    }
    $builtPackages = @(Stage-And-Pack "x64" $x64Bin)

    # 2. Build or import ARM64 release binaries
    if ($Arm64BinDir) {
        Write-Host "Using prebuilt ARM64 binaries from $Arm64BinDir"
        $builtPackages += Stage-And-Pack "arm64" $Arm64BinDir
    } elseif (-not $SkipArm64) {
        Write-Host "Attempting aarch64-pc-windows-msvc release build..."
        & cargo build --release --target aarch64-pc-windows-msvc --bin newborg-win-utils --bin newborg-settings
        if ($LASTEXITCODE -eq 0) {
            $arm64Bin = Join-Path $RepoRoot "target\aarch64-pc-windows-msvc\release"
            $builtPackages += Stage-And-Pack "arm64" $arm64Bin
        } else {
            Write-Warning "ARM64 native link failed on this machine (Visual Studio ARM64 MSVC build tools/libs may not be installed). Skipping ARM64 package; pass -Arm64BinDir <path> with prebuilt ARM64 binaries or build on a machine with VS ARM64 tools to include ARM64 in the bundle."
        }
    } else {
        Write-Host "Skipping ARM64 build (-SkipArm64)."
    }

    # 3. Bundle into .msixbundle
    $bundlePath = Join-Path $ArtifactsDir "NewborgWinUtils_${Version}_x64_arm64.msixbundle"
    Write-Host "Bundling $($builtPackages.Count) package(s) into $bundlePath ..."
    & $MakeAppx bundle /o /d $PkgDir /p $bundlePath
    if ($LASTEXITCODE -ne 0) { throw "makeappx bundle failed (exit $LASTEXITCODE)" }

    # 4. Optional Authenticode signing
    if ($CertThumbprint) {
        Write-Host "Signing $bundlePath with certificate thumbprint $CertThumbprint ..."
        & $SignTool sign /fd SHA256 /sha1 $CertThumbprint /v $bundlePath
        if ($LASTEXITCODE -ne 0) { throw "signtool sign failed (exit $LASTEXITCODE)" }
    } else {
        Write-Host "Unsigned bundle created at: $bundlePath (pass -CertThumbprint to sign)."
    }
} finally {
    Pop-Location
}
