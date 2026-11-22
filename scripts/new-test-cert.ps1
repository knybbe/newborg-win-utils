<#
.SYNOPSIS
  Creates a self-signed code-signing certificate in Cert:\CurrentUser\My whose Subject matches
  the manifest Publisher ("CN=Newborg Dev") and exports ONLY the public .cer to artifacts\cert\.
  If -ExportPfx is set, prompts securely (or reads $env:NEWBORG_PFX_PASSWORD) and never prints it.
#>
[CmdletBinding()]
param(
    [string]$Subject = "CN=Newborg Dev",
    [switch]$ExportPfx
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$CertDir = Join-Path $RepoRoot "artifacts\cert"
New-Item -ItemType Directory -Force -Path $CertDir | Out-Null

$cert = New-SelfSignedCertificate `
    -Type Custom `
    -Subject $Subject `
    -KeyUsage DigitalSignature `
    -FriendlyName "Newborg Win Utils Local Dev Signing" `
    -CertStoreLocation "Cert:\CurrentUser\My" `
    -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")

$cerPath = Join-Path $CertDir "NewborgDev.cer"
Export-Certificate -Cert $cert -FilePath $cerPath -Force | Out-Null

Write-Host "Created code-signing certificate:"
Write-Host "  Subject:    $($cert.Subject)"
Write-Host "  Thumbprint: $($cert.Thumbprint)"
Write-Host "  Public CER: $cerPath"

if ($ExportPfx) {
    $pwd = if ($env:NEWBORG_PFX_PASSWORD) {
        ConvertTo-SecureString -String $env:NEWBORG_PFX_PASSWORD -AsPlainText -Force
    } else {
        Read-Host -Prompt "Enter password for exported PFX" -AsSecureString
    }
    $pfxPath = Join-Path $CertDir "NewborgDev.pfx"
    Export-PfxCertificate -Cert $cert -FilePath $pfxPath -Password $pwd -Force | Out-Null
    Write-Host "  PFX saved:  $pfxPath (password not displayed)"
}
