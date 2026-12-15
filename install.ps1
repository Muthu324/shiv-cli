# shiv-cli one-line installer (Windows)
#
#   irm https://github.com/Muthu324/shiv-cli/releases/latest/download/install.ps1 | iex
#
# Downloads the prebuilt shiv.exe from this repository's own GitHub Releases,
# verifies its SHA-256 checksum against the release checksums file, and
# installs it to %LOCALAPPDATA%\Programs\shiv-cli\shiv.exe. It does not modify
# your PATH.

$ErrorActionPreference = 'Stop'

$Repo = 'Muthu324/shiv-cli'
$Base = "https://github.com/$Repo/releases/latest/download"

$Arch = $env:PROCESSOR_ARCHITECTURE
if ($Arch -ne 'AMD64') {
    Write-Error "Unsupported architecture: $Arch (windows-x86_64 is supported; build from source for other platforms)."
    exit 1
}

$Asset = 'shiv-cli-windows-x86_64.zip'
$ChecksumsAsset = 'shiv-cli-checksums.txt'

$InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\shiv-cli'

$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $TempDir -Force | Out-Null

try {
    Write-Host "Downloading shiv-cli (windows-x86_64) from $Base ..."
    Invoke-WebRequest -UseBasicParsing -Uri "$Base/$Asset" -OutFile (Join-Path $TempDir $Asset)
    Invoke-WebRequest -UseBasicParsing -Uri "$Base/$ChecksumsAsset" -OutFile (Join-Path $TempDir $ChecksumsAsset)

    # Look the expected checksum up in the release's checksums file.
    $Expected = $null
    foreach ($line in Get-Content (Join-Path $TempDir $ChecksumsAsset)) {
        if ($line -match [regex]::Escape($Asset)) {
            $Expected = ($line -split '\s+' | Select-Object -First 1)
            break
        }
    }
    if (-not $Expected) { throw "Checksum for $Asset not found in the release checksums file" }

    $Actual = (Get-FileHash -Algorithm SHA256 (Join-Path $TempDir $Asset)).Hash.ToLower()
    if ($Actual -ne $Expected.ToLower()) {
        throw "Checksum mismatch for $Asset (expected $Expected, got $Actual)"
    }

    $ExtractDir = Join-Path $TempDir 'extract'
    Expand-Archive -Path (Join-Path $TempDir $Asset) -DestinationPath $ExtractDir -Force

    $Found = Get-ChildItem -Recurse -Path $ExtractDir -Filter 'shiv.exe' | Select-Object -First 1
    if ($null -eq $Found) { throw "shiv.exe not found in the archive" }

    if (-not (Test-Path $InstallDir)) { New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null }
    Copy-Item -Path $Found.FullName -Destination (Join-Path $InstallDir 'shiv.exe') -Force

    Write-Host ""
    Write-Host "Installed shiv-cli to $InstallDir\shiv.exe"

    $PathEnv = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ($null -eq $PathEnv -or $PathEnv -notlike "*$InstallDir*") {
        Write-Host "Note: $InstallDir is not on your user PATH yet. Add it, e.g.:"
        Write-Host "  [System.Environment]::SetEnvironmentVariable('Path', '$InstallDir;' + [Environment]::GetEnvironmentVariable('Path','User'), 'User')"
        Write-Host "(then open a new terminal)"
    }

    $Version = & (Join-Path $InstallDir 'shiv.exe') --version 2>$null
    Write-Host ""
    Write-Host "Version: $Version"
}
catch {
    Write-Error "shiv-cli install failed: $($_.Exception.Message)"
    exit 1
}
finally {
    Remove-Item -Recurse -Force $TempDir -ErrorAction SilentlyContinue
}
