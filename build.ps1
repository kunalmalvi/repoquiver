# Cross-platform release builds for RepoQuiver.
# Usage: .\build.ps1 [-Version 1.3.0]

param(
    [string]$Version = "",
    [string]$OutputDir = "dist"
)

$ErrorActionPreference = "Stop"
$Binary = "repoquiver"

if (-not $Version) {
    $Version = (git describe --tags --always --dirty 2>$null)
    if (-not $Version) { $Version = "dev" }
}

Write-Host "Building $Binary $Version" -ForegroundColor Cyan
if (!(Test-Path $OutputDir)) {
    New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
}

$platforms = @(
    @{GOOS = "windows"; GOARCH = "amd64"; Ext = ".exe"},
    @{GOOS = "windows"; GOARCH = "arm64"; Ext = ".exe"},
    @{GOOS = "darwin";  GOARCH = "amd64"; Ext = ""},
    @{GOOS = "darwin";  GOARCH = "arm64"; Ext = ""},
    @{GOOS = "linux";   GOARCH = "amd64"; Ext = ""},
    @{GOOS = "linux";   GOARCH = "arm64"; Ext = ""}
)

$env:CGO_ENABLED = "0"
foreach ($plat in $platforms) {
    $output = "$OutputDir/$Binary-$Version-$($plat.GOOS)-$($plat.GOARCH)$($plat.Ext)"
    Write-Host "  $($plat.GOOS)/$($plat.GOARCH) -> $output" -ForegroundColor Yellow
    $env:GOOS = $plat.GOOS
    $env:GOARCH = $plat.GOARCH
    & go build -tags "grammar_subset grammar_subset_javascript grammar_subset_typescript grammar_subset_tsx grammar_subset_python grammar_subset_rust" -ldflags="-s -w -X main.version=$Version" -o $output ./cmd/repoquiver
    if ($LASTEXITCODE -ne 0) {
        Write-Host "Build failed for $($plat.GOOS)/$($plat.GOARCH)" -ForegroundColor Red
        exit 1
    }
}
Remove-Item Env:GOOS, Env:GOARCH, Env:CGO_ENABLED

Write-Host ""
Write-Host "Done. Output in ${OutputDir}:" -ForegroundColor Green
Get-ChildItem $OutputDir | ForEach-Object { Write-Host "  $($_.Name)" }
