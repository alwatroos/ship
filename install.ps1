<#
.SYNOPSIS
Installs (or uninstalls) the ship CLI on Windows.

.DESCRIPTION
Downloads the release archive for this machine, verifies its SHA-256 against the
release SHA256SUMS and copies ship.exe into a user directory. No admin rights needed.

  irm https://raw.githubusercontent.com/alwatroos/ship/main/install.ps1 | iex
  & ([scriptblock]::Create((irm https://raw.githubusercontent.com/alwatroos/ship/main/install.ps1))) -Version 0.1.0

.PARAMETER Version
Version to install, with or without a leading v (default: latest). Env: SHIP_VERSION.

.PARAMETER InstallDir
Install directory (default: $env:LOCALAPPDATA\Programs\ship\bin). Env: SHIP_INSTALL_DIR.

.PARAMETER Uninstall
Remove ship.exe from the install directory. Env: SHIP_UNINSTALL=1.

.NOTES
Env SHIP_INSTALL_BASE_URL overrides the releases base URL (used by tests).
#>
param(
    [string]$Version = $env:SHIP_VERSION,
    [string]$InstallDir = $env:SHIP_INSTALL_DIR,
    [switch]$Uninstall
)

# Returns the Rust target triple of this machine.
function Get-ShipTarget {
    $arch = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    switch ($arch) {
        'X64' { return 'x86_64-pc-windows-msvc' }
        'Arm64' { return 'aarch64-pc-windows-msvc' }
        default { throw "unsupported architecture: $arch" }
    }
}

# Returns the URL of an asset for the requested version.
function Get-ShipUrl {
    param([string]$Asset, [string]$Version)
    $base = $env:SHIP_INSTALL_BASE_URL
    if (-not $base) { $base = 'https://github.com/alwatroos/ship/releases' }
    if ($Version) { return "$base/download/v$Version/$Asset" }
    return "$base/latest/download/$Asset"
}

# Downloads a URL to a file, failing with a clear message when the release is missing.
function Save-ShipFile {
    param([string]$Url, [string]$Path)
    try {
        Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $Path
    } catch {
        throw "no release found at $Url"
    }
}

# Checks an archive against its exact entry in SHA256SUMS.
function Test-ShipChecksum {
    param([string]$Dir, [string]$Asset)
    $pattern = '^([0-9a-fA-F]{64})\s+\*?(\S+)$'
    $line = Get-Content (Join-Path $Dir 'SHA256SUMS') |
        Where-Object { $_ -match $pattern -and $Matches[2] -ceq $Asset } | Select-Object -First 1
    if (-not $line) { throw "no checksum for $Asset in SHA256SUMS" }
    $expected = ($line -split '\s+')[0]
    $actual = (Get-FileHash -Algorithm SHA256 -Path (Join-Path $Dir $Asset)).Hash
    if ($expected -ine $actual) { throw "checksum mismatch for $Asset (expected $expected, got $actual)" }
}

# Prints how to add a directory to the user PATH when it is missing there.
function Show-ShipPathHint {
    param([string]$Dir)
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $entries = @($userPath -split ';' | ForEach-Object { $_.TrimEnd('\') })
    if ($entries -contains $Dir.TrimEnd('\')) { return }
    Write-Host "$Dir is not on your PATH. Run this to add it for your user:"
    Write-Host "  [Environment]::SetEnvironmentVariable('Path', `"$Dir;`" + [Environment]::GetEnvironmentVariable('Path', 'User'), 'User')"
}

# Downloads and verifies the archive into a work directory, then copies ship.exe into a directory.
function Copy-ShipBinary {
    param([string]$Dir, [string]$Version, [string]$Work)
    $asset = "ship-$(Get-ShipTarget).zip"
    Save-ShipFile (Get-ShipUrl $asset $Version) (Join-Path $Work $asset)
    Save-ShipFile (Get-ShipUrl 'SHA256SUMS' $Version) (Join-Path $Work 'SHA256SUMS')
    Test-ShipChecksum $Work $asset
    Expand-Archive -Path (Join-Path $Work $asset) -DestinationPath (Join-Path $Work 'x')
    New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    Copy-Item -Force (Join-Path $Work 'x\ship.exe') (Join-Path $Dir 'ship.exe')
}

# Installs ship.exe into a directory and reports the installed version.
function Install-Ship {
    param([string]$Dir, [string]$Version)
    $work = Join-Path ([IO.Path]::GetTempPath()) "ship-install-$([Guid]::NewGuid().ToString('N'))"
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        Copy-ShipBinary $Dir $Version $work
    } finally {
        Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
    }
    $exe = Join-Path $Dir 'ship.exe'
    $installed = (& $exe --version) -split ' ' | Select-Object -Last 1
    Write-Host "ship $installed installed to $exe"
    Show-ShipPathHint $Dir
}

# Removes ship.exe from a directory; an absent binary is not an error.
function Uninstall-Ship {
    param([string]$Dir)
    $exe = Join-Path $Dir 'ship.exe'
    if (Test-Path $exe) {
        Remove-Item -Force $exe
        Write-Host "ship removed from $Dir"
    } else {
        Write-Host "ship is not installed in $Dir"
    }
}

# Entry point: resolves the settings and runs the install or uninstall.
function Invoke-ShipInstaller {
    param([string]$Version, [string]$InstallDir, [bool]$Uninstall)
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    if (-not $InstallDir) { $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\ship\bin' }
    if ($Uninstall -or $env:SHIP_UNINSTALL -eq '1') {
        Uninstall-Ship $InstallDir
    } else {
        Install-Ship $InstallDir ($Version -replace '^v', '')
    }
}

Invoke-ShipInstaller -Version $Version -InstallDir $InstallDir -Uninstall $Uninstall.IsPresent
