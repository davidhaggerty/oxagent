# Install the published Windows x64 desktop bundle (not a source build).
$ErrorActionPreference = 'Stop'
$Repo = "davidhaggerty/oxagent"
$ApiUrl = "https://api.github.com/repos/$Repo/releases/latest"
$Release = Invoke-RestMethod -Uri $ApiUrl -Headers @{ 'User-Agent' = 'OxAgent-Installer' }
$Version = $Release.tag_name
if ($Version -notmatch '^v?\d+\.\d+\.\d+$') {
    throw "Unexpected OxAgent release tag: $Version"
}
$AssetName = "OxAgent_$($Version.TrimStart('v'))_x64-setup.exe"
$Asset = $Release.assets | Where-Object { $_.name -eq $AssetName } | Select-Object -First 1
if (-not $Asset) {
    throw "No $AssetName found in release $Version"
}

$TempDir = Join-Path $env:TEMP ([guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $TempDir | Out-Null
try {
    $TempFile = Join-Path $TempDir $AssetName
    Write-Host "==> Downloading $AssetName..." -ForegroundColor Cyan
    Invoke-WebRequest -Uri $Asset.browser_download_url -OutFile $TempFile -UseBasicParsing
    Write-Host '==> Installing OxAgent...' -ForegroundColor Cyan
    $Process = Start-Process -FilePath $TempFile -ArgumentList '/S' -Wait -PassThru
    if ($Process.ExitCode -ne 0) {
        throw "Installation failed with exit code $($Process.ExitCode)"
    }
} finally {
    Remove-Item -LiteralPath $TempDir -Recurse -Force
}
Write-Host '==> Installed successfully! Launch OxAgent from your Start Menu.' -ForegroundColor Green
