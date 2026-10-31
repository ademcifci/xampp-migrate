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
Copy-Item -LiteralPath $exe -Destination (Join-Path $OutDir "xampp-toolbox.exe") -Force
Write-Host "Built: $(Join-Path $OutDir 'xampp-toolbox.exe')"
} finally {
    Pop-Location
}
