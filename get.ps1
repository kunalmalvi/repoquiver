# RepoQuiver installer for Windows. Downloads a release binary, checks it against
# the release's checksums.txt, and installs it for the current user.
#
#   irm https://raw.githubusercontent.com/kunalmalvi/repoquiver/main/get.ps1 | iex
#
# Environment:
#   REPOQUIVER_VERSION      version to install, such as 2.1.0 (default: the
#                           newest release with a binary for this system)
#   REPOQUIVER_INSTALL_DIR  where to put it (default:
#                           %LOCALAPPDATA%\Programs\repoquiver)
#   REPOQUIVER_BASE_URL     a mirror serving releases.json and
#                           download/v<version>/<asset>
#
# Everything is in one script block, so that a download cut short runs nothing,
# and "iex" leaves no variables or functions behind. It never calls "exit",
# which would close the window it was pasted into.

& {
    Set-StrictMode -Off
    $ErrorActionPreference = "Stop"
    # Windows PowerShell downloads crawl while it draws the progress bar.
    $ProgressPreference = "SilentlyContinue"

    if ($env:OS -ne "Windows_NT") {
        throw "repoquiver: this installer is for Windows; on Linux and macOS use get.sh"
    }
    # Older .NET Framework does not offer TLS 1.2 unless asked. 0 leaves it to Windows.
    if ([int][Net.ServicePointManager]::SecurityProtocol -ne 0) {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    }

    # A 32-bit PowerShell reports the real processor in the second variable.
    $machine = $env:PROCESSOR_ARCHITEW6432
    if (-not $machine) { $machine = $env:PROCESSOR_ARCHITECTURE }
    if ($machine -eq "AMD64") { $arch = "amd64" }
    elseif ($machine -eq "ARM64") { $arch = "arm64" }
    else { throw "repoquiver: there is no release binary for $machine" }

    if ($env:REPOQUIVER_BASE_URL) {
        $base = $env:REPOQUIVER_BASE_URL.TrimEnd("/")
        $listing = "$base/releases.json"
        $downloads = "$base/download"
    } else {
        $listing = "https://api.github.com/repos/kunalmalvi/repoquiver/releases?per_page=100"
        $downloads = "https://github.com/kunalmalvi/repoquiver/releases/download"
    }
    # Plain http is for a mirror on this machine only.
    if ($downloads -notmatch '^(https://|http://(127\.0\.0\.1|localhost)(:\d+)?/)') {
        throw "repoquiver: REPOQUIVER_BASE_URL must use https"
    }

    function Save-Url([string]$Url, [string]$File) {
        try {
            $response = Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $File -PassThru
        } catch {
            throw "repoquiver: cannot download ${Url}: $($_.Exception.Message)"
        }
        # Windows PowerShell follows a redirect from https to http.
        $final = $response.BaseResponse.ResponseUri
        if (-not $final) { $final = $response.BaseResponse.RequestMessage.RequestUri }
        if ($Url.StartsWith("https:") -and $final.Scheme -ne "https") {
            throw "repoquiver: $Url redirected to $final, which is not https"
        }
    }

    $version = "$env:REPOQUIVER_VERSION" -replace '^v', ''
    if ($version -and $version -notmatch '^[0-9A-Za-z.+-]+$') {
        throw "repoquiver: REPOQUIVER_VERSION is not a version: $version"
    }

    $directory = $env:REPOQUIVER_INSTALL_DIR
    if (-not $directory) { $directory = Join-Path $env:LOCALAPPDATA "Programs\repoquiver" }
    $directory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($directory)
    [void][IO.Directory]::CreateDirectory($directory)
    # Left by an earlier update while the binary it replaced was running.
    Get-ChildItem -LiteralPath $directory -Force |
        Where-Object { $_.Name -match '^\.repoquiver-[0-9a-f]{32}\.old$' } |
        Remove-Item -Force -ErrorAction SilentlyContinue
    # Beside the destination, so that the last step stays on one volume.
    $work = Join-Path $directory (".repoquiver-" + [Guid]::NewGuid().ToString("N"))
    [void][IO.Directory]::CreateDirectory($work)
    try {
        if (-not $version) {
            $list = Join-Path $work "releases.json"
            try {
                Save-Url $listing $list
            } catch {
                throw "repoquiver: cannot list the releases; try again later, or set REPOQUIVER_VERSION. $($_.Exception.Message)"
            }
            $releases = Get-Content -LiteralPath $list -Raw | ConvertFrom-Json
            $mine = @()
            $every = @()
            foreach ($release in $releases) {
                foreach ($file in $release.assets) {
                    # Pre-releases do not match, and are passed over.
                    if ($file.name -match '^repoquiver-(\d+\.\d+\.\d+)-([a-z]+-[a-z0-9]+)(\.exe)?$' -and
                        $release.tag_name -eq "v$($Matches[1])") {
                        $every += [version]$Matches[1]
                        if ($Matches[2] -eq "windows-$arch") { $mine += [version]$Matches[1] }
                    }
                }
            }
            if ($mine.Count -eq 0) { throw "repoquiver: found no release with a windows-$arch binary" }
            $version = "$($mine | Sort-Object | Select-Object -Last 1)"
            $newest = "$($every | Sort-Object | Select-Object -Last 1)"
            if ($version -ne $newest) {
                Write-Host "Release v$newest has no windows-$arch binary; installing v$version, the newest that has one."
            }
        }

        $asset = "repoquiver-$version-windows-$arch.exe"
        $binary = Join-Path $work $asset
        $sums = Join-Path $work "checksums.txt"
        Write-Host "Downloading $asset"
        Save-Url "$downloads/v$version/$asset" $binary
        Save-Url "$downloads/v$version/checksums.txt" $sums
        $expected = $null
        foreach ($line in [IO.File]::ReadAllLines($sums)) {
            $fields = $line.Trim() -split '\s+'
            if ($fields.Count -eq 2 -and $fields[1].TrimStart('*') -eq $asset) { $expected = $fields[0] }
        }
        if (-not $expected) { throw "repoquiver: checksums.txt does not list $asset; nothing was installed" }
        $actual = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash
        if ($actual -ne $expected) {
            throw "repoquiver: checksum mismatch for $asset (expected $expected, got $actual); nothing was installed"
        }

        $installed = & $binary --version
        if ($LASTEXITCODE -ne 0) {
            throw "repoquiver: the downloaded binary does not run on this system; nothing was installed"
        }
        $target = Join-Path $directory "repoquiver.exe"
        if (Test-Path -LiteralPath $target -PathType Container) {
            throw "repoquiver: $target is a directory"
        }
        if (Test-Path -LiteralPath $target) {
            # A running program cannot be overwritten, but it can be renamed.
            $old = Join-Path $directory (".repoquiver-" + [Guid]::NewGuid().ToString("N") + ".old")
            try {
                # Atomic.
                [IO.File]::Replace($binary, $target, $old)
            } catch {
                if (Test-Path -LiteralPath $target) { [IO.File]::Move($target, $old) }
                try {
                    [IO.File]::Move($binary, $target)
                } catch {
                    [IO.File]::Move($old, $target)
                    throw
                }
            }
            Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
        } else {
            [IO.File]::Move($binary, $target)
        }
    } finally {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }

    Write-Host "Installed $installed to $target"
    $paths = $env:Path -split ';' | ForEach-Object { $_.TrimEnd('\') }
    if ($paths -notcontains $directory.TrimEnd('\')) {
        $quoted = $directory.Replace("'", "''")
        Write-Host ""
        Write-Host "Add it to your PATH. For this terminal:"
        Write-Host "  `$env:Path = '$quoted;' + `$env:Path"
        Write-Host "To keep it, add $directory to Path under 'Edit environment variables for your account'."
    }
    Write-Host ""
    Write-Host "Next, set up your project:"
    Write-Host "  cd C:\path\to\your\project; repoquiver init"
}
