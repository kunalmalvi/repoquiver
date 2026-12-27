# RepoQuiver Cross-Platform Installer (Windows PowerShell)
# Installs the authoritative Go binary (Go 1.26+ required) and non-destructively
# configures (or cleanly uninstalls) AI coding harness integrations.
#
# Usage:
#   .\install.ps1 [-Project "C:\path\to\repo"] [-Harness auto] [-DryRun] [-Uninstall]

param(
    [string]$Project = (Get-Location).Path,
    [string]$Harness = "auto",
    [switch]$DryRun,
    [switch]$Uninstall
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$Action = if ($Uninstall) { "uninstall" } else { "init" }

Write-Host "RepoQuiver Setup ($Action)" -ForegroundColor Cyan
Write-Host "  Target workspace: $Project"
Write-Host "  Harness target:   $Harness"
if ($DryRun) {
    Write-Host "  Mode:             dry-run (no files will be modified)"
}

$ExtraArgs = @()
if ($DryRun) {
    $ExtraArgs += "--dry-run"
}

if (-not (Get-Command go -ErrorAction SilentlyContinue)) {
    Write-Error "Go 1.26+ was not found on PATH. Install Go from https://go.dev/dl or download a prebuilt repoquiver release binary, then re-run."
    exit 1
}

Write-Host "  Runtime:          Go authoritative core ($(go version))"
if (-not $DryRun) {
    Push-Location $RepoRoot
    try {
        & go install -tags "grammar_subset grammar_subset_javascript grammar_subset_typescript grammar_subset_tsx grammar_subset_python grammar_subset_rust" ./cmd/repoquiver
    } finally {
        Pop-Location
    }
}

$GoPath = (& go env GOPATH).Trim()
$BinPath = Join-Path $GoPath "bin\repoquiver.exe"
if (-not (Test-Path $BinPath)) {
    $Cmd = Get-Command repoquiver -ErrorAction SilentlyContinue
    if ($Cmd) { $BinPath = $Cmd.Source }
}

if (-not (Test-Path $BinPath)) {
    Write-Error "Could not locate built repoquiver.exe binary at $BinPath."
    exit 1
}

if ($Uninstall) {
    & $BinPath uninstall --project $Project --harness $Harness @ExtraArgs
} else {
    & $BinPath init --project $Project --harness $Harness --transport stdio-go @ExtraArgs
    if (-not $DryRun) {
        & $BinPath doctor --project $Project
    }
}
