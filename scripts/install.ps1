# OxAgent Windows Installer
$Repo = "davidhaggerty/oxagent"
$ApiUrl = "https://api.github.com/repos/$Repo/releases/latest"

Write-Host "==> OxAgent installer" -ForegroundColor Cyan
Write-Host "==> Fetching latest release..." -ForegroundColor Cyan

$Release = Invoke-RestMethod -Uri $ApiUrl -Headers @{ "User-Agent" = "OxAgent-Installer" }
$Version = $Release.tag_name
Write-Host "==> Latest version: $Version" -ForegroundColor Green

$Asset = $Release.assets | Where-Object { $_.name -match "\.msi$" } | Select-Object -First 1
if (-not $Asset) {
    Write-Error "No MSI installer found in release $Version"
    exit 1
}

$AssetName = $Asset.name
$TempFile = Join-Path $env:TEMP $AssetName

Write-Host "==> Downloading $AssetName..." -ForegroundColor Cyan
Invoke-WebRequest -Uri $Asset.browser_download_url -OutFile $TempFile -UseBasicParsing

Write-Host "==> Installing OxAgent..." -ForegroundColor Cyan
$Process = Start-Process -FilePath "msiexec.exe" -ArgumentList "/i", "$TempFile", "/qn", "/norestart" -Wait -PassThru
if ($Process.ExitCode -ne 0) {
    Write-Error "Installation failed with exit code $($Process.ExitCode)"
    exit 1
}

Remove-Item -Path $TempFile -Force
Write-Host "==> Installed successfully!" -ForegroundColor Green
Write-Host "==> Launch OxAgent from your Start Menu." -ForegroundColor Cyan
