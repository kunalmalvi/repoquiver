# RepoQuiver Cross-Platform Installer (Windows PowerShell)
# Installs the authoritative Go binary (if Go 1.23+ is available, otherwise falls back to Node.js 22+)
# and non-destructively configures (or cleanly uninstalls) AI coding harness integrations.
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

if (Get-Command go -ErrorAction SilentlyContinue) {
    Write-Host "  Runtime:          Go authoritative core ($(go version))"
    if (-not $DryRun) {
        Push-Location $RepoRoot
        try {
            & go install ./cmd/repoquiver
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
    if (Test-Path $BinPath) {
        if ($Uninstall) {
            & $BinPath uninstall --project $Project --harness $Harness @ExtraArgs
        } else {
            & $BinPath init --project $Project --harness $Harness --transport stdio-go @ExtraArgs
            if (-not $DryRun) {
                & $BinPath doctor --project $Project
            }
        }
        exit 0
    }
}

if (Get-Command node -ErrorAction SilentlyContinue) {
    Write-Host "  Runtime:          Node.js fallback CLI ($(node -v))"
    $CliPath = Join-Path $RepoRoot "server\cli.ts"
    if ($Uninstall) {
        & node $CliPath uninstall --project $Project --harness $Harness @ExtraArgs
    } else {
        & node $CliPath init --project $Project --harness $Harness --transport stdio-node @ExtraArgs
        if (-not $DryRun) {
            & node $CliPath doctor --project $Project
        }
    }
    exit 0
}

Write-Error "Neither Go 1.23+ nor Node.js 22+ was found on PATH. Install Go 1.23+ or Node.js 22+ and re-run."
exit 1
