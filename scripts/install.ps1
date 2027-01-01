# RepoQuiver installer (Windows PowerShell)
# Builds and installs the repoquiver binary with cargo, then non-destructively
# configures (or cleanly uninstalls) AI coding harness integrations.
#
# Usage:
#   .\scripts\install.ps1 [-Project "C:\path\to\repo"] [-Harness auto] [-DryRun] [-Uninstall]

param(
    [string]$Project = (Get-Location).Path,
    [string]$Harness = "auto",
    [switch]$DryRun,
    [switch]$Uninstall
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$Action = if ($Uninstall) { "uninstall" } else { "init" }
$Releases = "https://github.com/kunalmalvi/repoquiver/releases"
$OnWindows = $env:OS -eq "Windows_NT"
$Exe = if ($OnWindows) { ".exe" } else { "" }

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

# Reports a problem and how to do without a toolchain, then exits.
function Stop-Setup([string[]]$Problem) {
    $Asset = "the binary for your system"
    if ($OnWindows) {
        $Version = (Select-String -Path (Join-Path $RepoRoot "Cargo.toml") -Pattern '^version *= *"([^"]*)"' |
                Select-Object -First 1).Matches[0].Groups[1].Value
        $Arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "amd64" }
        $Asset = "repoquiver-$Version-windows-$Arch.exe"
    }
    $Command = (@("repoquiver", $Action, "--project", "`"$Project`"", "--harness", $Harness) + $ExtraArgs) -join " "
    $Message = @($Problem) + @(
        "",
        "Or use a prebuilt release binary, which needs neither Rust nor a C compiler:",
        "  1. Download $Asset from $Releases and check it against checksums.txt.",
        "  2. Save it on your PATH as repoquiver$Exe.",
        "  3. Run: $Command"
    )
    foreach ($Line in $Message) { [Console]::Error.WriteLine($Line) }
    exit 1
}

# Runs a cargo command that compiles.
function Invoke-CargoBuild([string[]]$Arguments) {
    & cargo @Arguments
    if ($LASTEXITCODE -ne 0) {
        Stop-Setup @(
            "Error: the build failed; see the cargo output above.",
            "Building needs a C compiler: on Windows, the Visual Studio Build Tools with the C++ workload."
        )
    }
}

function Invoke-RepoQuiver([string[]]$Arguments) {
    & $BinPath @Arguments
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Stop-Setup @(
        "Error: cargo was not found on PATH.",
        "Install Rust from https://rustup.rs, then re-run this script."
    )
}

Write-Host "  Runtime:          $(cargo --version)"

$InstallRoot = $env:CARGO_INSTALL_ROOT
if (-not $InstallRoot) { $InstallRoot = $env:CARGO_HOME }
if (-not $InstallRoot) { $InstallRoot = Join-Path $HOME ".cargo" }

if (-not $DryRun) {
    Invoke-CargoBuild @("install", "--path", $RepoRoot, "--locked", "--force", "--root", $InstallRoot)
}

$BinPath = Join-Path (Join-Path $InstallRoot "bin") "repoquiver$Exe"
if (-not (Test-Path $BinPath)) {
    $Found = Get-Command repoquiver -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($Found) { $BinPath = $Found.Source }
}
if (-not (Test-Path $BinPath) -and $DryRun) {
    # A dry run installs nothing; run the binary from the checkout's build directory.
    $TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $RepoRoot "target" }
    $Manifest = Join-Path $RepoRoot "Cargo.toml"
    Invoke-CargoBuild @("build", "--release", "--locked", "--manifest-path", $Manifest, "--target-dir", $TargetDir)
    $BinPath = Join-Path (Join-Path $TargetDir "release") "repoquiver$Exe"
}
if (-not (Test-Path $BinPath)) {
    Stop-Setup @("Error: could not find the repoquiver binary at $BinPath.")
}

if ($Uninstall) {
    Invoke-RepoQuiver (@("uninstall", "--project", $Project, "--harness", $Harness) + $ExtraArgs)
} else {
    Invoke-RepoQuiver (@("init", "--project", $Project, "--harness", $Harness, "--transport", "stdio-go") + $ExtraArgs)
    if (-not $DryRun) {
        Invoke-RepoQuiver @("doctor", "--project", $Project)
    }
}
