<#
.SYNOPSIS
  Installs a locally signed Newborg Win Utils .msixbundle.

.NOTES
  Step 1 (one-time, requires Administrator PowerShell):
    Trust the public certificate in LocalMachine\TrustedPeople:
      Import-Certificate -FilePath .\artifacts\cert\NewborgDev.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople

  Step 2 (normal user PowerShell):
    Run this script to sideload the signed .msixbundle:
      .\scripts\install-local.ps1
#>
[CmdletBinding()]
param(
    [string]$BundlePath = "",
    [string]$CerPath = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

if (-not $BundlePath) {
    $BundlePath = Get-ChildItem (Join-Path $RepoRoot "artifacts") -Filter "*.msixbundle" -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1 -ExpandProperty FullName
}
if (-not $BundlePath -or -not (Test-Path $BundlePath)) {
    throw "No .msixbundle found. Run .\scripts\build-msix.ps1 -CertThumbprint <thumbprint> first."
}

if (-not $CerPath) {
    $CerPath = Join-Path $RepoRoot "artifacts\cert\NewborgDev.cer"
}

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)

if (Test-Path $CerPath) {
    if ($isAdmin) {
        Write-Host "Importing $CerPath into Cert:\LocalMachine\TrustedPeople ..."
        Import-Certificate -FilePath $CerPath -CertStoreLocation "Cert:\LocalMachine\TrustedPeople" | Out-Null
    } else {
        Write-Host "Note: If sideloading fails with untrusted certificate, run this elevated once:"
        Write-Host "  Import-Certificate -FilePath `"$CerPath`" -CertStoreLocation Cert:\LocalMachine\TrustedPeople"
    }
}

Write-Host "Installing $BundlePath ..."
Add-AppxPackage -Path $BundlePath
Write-Host "Installed successfully."
