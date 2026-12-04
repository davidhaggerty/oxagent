# OxAgent CLI installer (Windows).
# Downloads the latest standalone `oxagent.exe` from GitHub releases and installs
# it under %LOCALAPPDATA%\Programs\oxagent, adding that directory to the user PATH.
$ErrorActionPreference = "Stop"

$Repo = "davidhaggerty/oxagent"
$AssetName = "oxagent-x86_64-pc-windows-msvc.zip"
$InstallDir = if ($env:INSTALL_DIR) { $env:INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "Programs\oxagent" }

Write-Host "==> OxAgent CLI installer" -ForegroundColor Cyan
Write-Host "==> Fetching latest release..." -ForegroundColor Cyan

$Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ "User-Agent" = "OxAgent-Installer" }
$Version = $Release.tag_name
Write-Host "==> Latest version: $Version" -ForegroundColor Green

$Asset = $Release.assets | Where-Object { $_.name -eq $AssetName } | Select-Object -First 1
if (-not $Asset) {
    Write-Error "Asset '$AssetName' not found in release $Version."
    exit 1
}

$TempFile = Join-Path $env:TEMP $AssetName
Write-Host "==> Downloading $AssetName..." -ForegroundColor Cyan
Invoke-WebRequest -Uri $Asset.browser_download_url -OutFile $TempFile -UseBasicParsing

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
Write-Host "==> Installing to $InstallDir..." -ForegroundColor Cyan
Expand-Archive -Path $TempFile -DestinationPath $InstallDir -Force
Remove-Item -Path $TempFile -Force

# Add to the user PATH if it is not already present.
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($userPath -and ($userPath.Split(';') -notcontains $InstallDir)) {
    $newPath = if ($userPath) { "$InstallDir;$userPath" } else { $InstallDir }
    [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
    Write-Host "==> Added $InstallDir to your user PATH (restart your terminal to apply)." -ForegroundColor Yellow
}

Write-Host "==> Done. Run: oxagent --help" -ForegroundColor Green
