# Builds and copies ONLY the CLI binary (xampp-toolbox.exe) to release/.
# Not dist/: Vite empties dist/ on every UI build (`emptyOutDir`), which
# deleted a CLI binary published there.
# This does not build the desktop GUI and does not regenerate the Vite
# frontend bundle under dist/assets — for the GUI app, use
# `npm run tauri:build` instead (its beforeBuildCommand reruns
# `npm run build` to refresh dist/ before bundling).
param(
    [string]$OutDir = (Join-Path $PSScriptRoot "..\release")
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
# Releases are not code-signed (decided 2026-11-06); publish the SHA-256
# below with the release so downloads can be checked.
Write-Host "SHA-256: $((Get-FileHash -Algorithm SHA256 -LiteralPath $out).Hash)"
Write-Host "Built: $out"
} finally {
    Pop-Location
}
