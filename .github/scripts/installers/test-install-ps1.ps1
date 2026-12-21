<#
.SYNOPSIS
Scenario tests for install.ps1 against a fake release server.

.DESCRIPTION
<Base>/good has latest/, <Base>/pinned has only download/v1.2.3, <Base>/bad has
latest/ with tampered checksums (see fake-release.sh). The installer runs in a
child process of the same PowerShell edition as this script, so exit codes are real.

.PARAMETER Base
Base URL of the fake release server.
#>
param(
    [Parameter(Mandatory)][string]$Base
)

$ErrorActionPreference = 'Stop'
$installer = Join-Path (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path 'install.ps1'
$psExe = (Get-Process -Id $PID).Path
$tmp = Join-Path ([IO.Path]::GetTempPath()) "ship-ps1-test-$([Guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $tmp | Out-Null
'SHIP_VERSION', 'SHIP_INSTALL_DIR', 'SHIP_UNINSTALL' | ForEach-Object {
    Remove-Item "Env:$_" -ErrorAction SilentlyContinue
}
$script:BaseUrl = $Base
$script:Out = ''
$script:Status = 0

# Ends the run with the last installer output.
function Exit-Test {
    param([string]$Message)
    Write-Host "FAIL: $Message"
    Write-Host "--- output ---"
    Write-Host $script:Out
    exit 1
}

# Runs install.ps1 against a tree; sets Out and Status.
function Invoke-Installer {
    param([string]$Tree, [string[]]$InstallerArgs)
    $env:SHIP_INSTALL_BASE_URL = "$($script:BaseUrl)/$Tree"
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $script:Out = (& $psExe -NoProfile -ExecutionPolicy Bypass -File $installer @InstallerArgs 2>&1 | Out-String)
    $script:Status = $LASTEXITCODE
    $ErrorActionPreference = $previous
}

function Initialize-InstallDir {
    $dir = Join-Path $tmp ([Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $dir | Out-Null
    return $dir
}

function Assert-Status {
    param([int]$Expected)
    if ($script:Status -ne $Expected) { Exit-Test "expected exit $Expected, got $($script:Status)" }
}

function Assert-Output {
    param([string]$Text)
    if (-not $script:Out.Contains($Text)) { Exit-Test "output does not contain: $Text" }
}

function Assert-Installed {
    param([string]$Dir)
    $exe = Join-Path $Dir 'ship.exe'
    if (-not (Test-Path $exe)) { Exit-Test "missing $exe" }
    if ((& $exe --version) -notmatch '^ship ') { Exit-Test 'ship --version did not run' }
}

function Test-Latest {
    $dir = Initialize-InstallDir
    Invoke-Installer 'good' @('-InstallDir', $dir)
    Assert-Status 0
    Assert-Installed $dir
    Assert-Output 'installed to'
    Assert-Output 'SetEnvironmentVariable'
}

function Test-Pinned {
    $dir = Initialize-InstallDir
    Invoke-Installer 'pinned' @('-Version', '1.2.3', '-InstallDir', $dir)
    Assert-Status 0
    Assert-Installed $dir
}

function Test-BadChecksum {
    $dir = Initialize-InstallDir
    Invoke-Installer 'bad' @('-InstallDir', $dir)
    Assert-Status 1
    Assert-Output 'checksum mismatch'
    if (Test-Path (Join-Path $dir 'ship.exe')) { Exit-Test 'binary installed despite a bad checksum' }
}

function Test-Uninstall {
    $dir = Initialize-InstallDir
    Invoke-Installer 'good' @('-InstallDir', $dir)
    Invoke-Installer 'good' @('-InstallDir', $dir, '-Uninstall')
    Assert-Status 0
    if (Test-Path (Join-Path $dir 'ship.exe')) { Exit-Test 'binary still present after uninstall' }
    Invoke-Installer 'good' @('-InstallDir', $dir, '-Uninstall')
    Assert-Status 0
}

try {
    foreach ($scenario in 'Test-Latest', 'Test-Pinned', 'Test-BadChecksum', 'Test-Uninstall') {
        & $scenario
        Write-Host "ok: $scenario"
    }
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
