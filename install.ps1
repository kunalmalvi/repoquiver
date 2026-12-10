# RepoQuiver Zero-Touch Installer (Windows PowerShell)
# Installs RepoQuiver (Go binary if Go 1.23+ is available, otherwise Node.js 22+ runtime)
# and automatically configures detected AI coding harnesses in the target repository.
#
# Usage:
#   .\install.ps1 [-Project "C:\path\to\repo"] [-Harness auto]

param(
    [string]$Project = (Get-Location).Path,
    [string]$Harness = "auto"
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $MyInvocation.MyCommand.Path

Write-Host "RepoQuiver Zero-Touch Setup" -ForegroundColor Cyan
Write-Host "  Target workspace: $Project"
Write-Host "  Harness target:   $Harness"

if (Get-Command go -ErrorAction SilentlyContinue) {
    Write-Host "  Runtime:          Go ($(go version))"
    Push-Location $RepoRoot
    try {
        & go install ./cmd/repoquiver
    } finally {
        Pop-Location
    }
    $GoPath = (& go env GOPATH).Trim()
    $BinPath = Join-Path $GoPath "bin\repoquiver.exe"
    if (Test-Path $BinPath) {
        & $BinPath init --project $Project --harness $Harness --transport stdio-go
        & $BinPath doctor --project $Project
        exit 0
    }
}

if (Get-Command node -ErrorAction SilentlyContinue) {
    Write-Host "  Runtime:          Node.js ($(node -v))"
    $CliPath = Join-Path $RepoRoot "server\cli.ts"
    & node $CliPath init --project $Project --harness $Harness --transport stdio-node
    & node $CliPath doctor --project $Project
    exit 0
}

Write-Error "Neither Go 1.23+ nor Node.js 22+ was found on PATH. Install Node.js 22+ or Go 1.23+ and re-run."
exit 1
