# Release builds of RepoQuiver into dist/.
# Usage: .\scripts\build.ps1 [-Version 2.0.0] [-OutputDir dist] [-Targets x86_64-pc-windows-msvc,aarch64-pc-windows-msvc]
#
# Without -Targets it builds for this machine. The release workflow builds all
# six release binaries, each on a runner of its own.
#
# -Version only names the files; `repoquiver --version` reports Cargo.toml's.

param(
    [string]$Version = "",
    [string]$OutputDir = "dist",
    [string[]]$Targets = @()
)

$ErrorActionPreference = "Stop"
$Binary = "repoquiver"
Set-Location (Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path))

if (-not $Version) {
    $Version = (Select-String -Path Cargo.toml -Pattern '^version *= *"([^"]*)"' |
            Select-Object -First 1).Matches[0].Groups[1].Value
}

# "-File" passes a comma-separated list as one string.
$Targets = @($Targets | ForEach-Object { $_ -split "," } | Where-Object { $_ })
if (-not $Targets) {
    $Targets = @((rustc -vV | Select-String -Pattern '^host: (.+)$').Matches[0].Groups[1].Value)
}

Write-Host "Building $Binary $Version" -ForegroundColor Cyan
if (!(Test-Path $OutputDir)) {
    New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
}
$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "target" }

foreach ($target in $Targets) {
    $os = switch -Wildcard ($target) {
        "*-linux-*" { "linux" }
        "*-apple-darwin" { "darwin" }
        "*-windows-*" { "windows" }
    }
    $arch = switch -Wildcard ($target) {
        "x86_64-*" { "amd64" }
        "aarch64-*" { "arm64" }
    }
    if (-not $os -or -not $arch) {
        Write-Error "Unsupported target: $target"
    }
    $ext = if ($os -eq "windows") { ".exe" } else { "" }
    $output = "$OutputDir/$Binary-$Version-$os-$arch$ext"
    Write-Host "  $os/$arch -> $output" -ForegroundColor Yellow

    $rustflags = $env:RUSTFLAGS
    if ($os -eq "windows") {
        # No Visual C++ redistributable needed to run the result.
        $env:RUSTFLAGS = "$rustflags -C target-feature=+crt-static"
    }
    try {
        & cargo build --release --locked --target $target
    } finally {
        $env:RUSTFLAGS = $rustflags
    }
    if ($LASTEXITCODE -ne 0) {
        Write-Host "Build failed for $target. Is it installed (rustup target add $target)?" -ForegroundColor Red
        exit 1
    }
    Copy-Item "$TargetDir/$target/release/$Binary$ext" $output
}

Write-Host ""
Write-Host "Done. Output in ${OutputDir}:" -ForegroundColor Green
Get-ChildItem $OutputDir | ForEach-Object { Write-Host "  $($_.Name)" }
