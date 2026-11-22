<#
.SYNOPSIS
  Runs Windows App Certification Kit (appcert.exe) against the built .msixbundle and summarizes
  the resulting XML report into Markdown under artifacts\wack-summary.md.
  Requires Windows App Certification Kit installed and an elevated PowerShell session.
#>
[CmdletBinding()]
param(
    [string]$PackagePath = "",
    [string]$ReportXml = "",
    [string]$SummaryMd = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$Artifacts = Join-Path $RepoRoot "artifacts"
New-Item -ItemType Directory -Force -Path $Artifacts | Out-Null

if (-not $PackagePath) {
    $PackagePath = Get-ChildItem $Artifacts -Filter "*.msixbundle" -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1 -ExpandProperty FullName
}
if (-not $PackagePath -or -not (Test-Path $PackagePath)) {
    throw "Package not found. Build and sign an .msixbundle first."
}
if (-not $ReportXml) { $ReportXml = Join-Path $Artifacts "wack-report.xml" }
if (-not $SummaryMd) { $SummaryMd = Join-Path $Artifacts "wack-summary.md" }

$appcert = @(
    "C:\Program Files (x86)\Windows Kits\10\App Certification Kit\appcert.exe",
    (Get-Command appcert.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source)
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1

if (-not $appcert) {
    throw "appcert.exe (Windows App Certification Kit) not found."
}

Write-Host "Resetting WACK state..."
& $appcert reset
Write-Host "Testing $PackagePath ..."
& $appcert test -appxpackagepath $PackagePath -reportoutputpath $ReportXml

if (-not (Test-Path $ReportXml)) {
    throw "WACK did not produce $ReportXml"
}

[xml]$doc = Get-Content -Raw $ReportXml
$overall = $doc.REPORT.OVERALL_RESULT
$lines = @(
    "# WACK Certification Summary",
    "",
    "- **Package:** ``$(Split-Path -Leaf $PackagePath)``",
    "- **Overall result:** **$overall**",
    "- **Report XML:** ``$ReportXml``",
    "",
    "| Test | Result | Optional |",
    "|---|---|---|"
)
foreach ($t in $doc.SelectNodes("//TEST")) {
    $name = $t.NAME
    # RESULT is a child element holding CDATA; PowerShell would otherwise print "System.Xml.XmlElement".
    $resNode = $t.SelectSingleNode("RESULT")
    $res = if ($resNode) { $resNode.InnerText.Trim() } else { "" }
    $optional = $t.GetAttribute("OPTIONAL")
    $lines += "| $name | $res | $optional |"
}

$lines -join "`n" | Set-Content -Encoding UTF8 $SummaryMd
Write-Host "Wrote WACK summary to $SummaryMd (overall: $overall)"
