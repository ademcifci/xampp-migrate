# Builds and copies ONLY the CLI binary (xampp-toolbox.exe) to dist/.
# This does not build the desktop GUI and does not regenerate the Vite
# frontend bundle under dist/assets — for the GUI app, use
# `npm run tauri:build` instead (its beforeBuildCommand reruns
# `npm run build` to refresh dist/ before bundling).
param(
    [string]$OutDir = "$PSScriptRoot\..\dist"
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
Push-Location $root
try {
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
$exe = Join-Path $root "target\release\xampp-toolbox.exe"
if (-not (Test-Path $exe)) { throw "Build failed: $exe missing" }
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$out = Join-Path $OutDir "xampp-toolbox.exe"
Copy-Item -LiteralPath $exe -Destination $out -Force
# Signed like the desktop app and installers: same script, same
# XAMPP_TOOLBOX_SIGN_* / XAMPP_TOOLBOX_REQUIRE_SIGNING settings. Without a
# thumbprint it warns and leaves the file unsigned.
& powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "sign.ps1") $out
if ($LASTEXITCODE -ne 0) { throw "signing $out failed with exit code $LASTEXITCODE" }
Write-Host "Built: $out"
} finally {
    Pop-Location
}
