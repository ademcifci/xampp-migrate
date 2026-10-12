# Build release binary and optional zip for distribution.
param(
    [string]$OutDir = "$PSScriptRoot\..\dist"
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
Push-Location $root
cargo build --release
$exe = Join-Path $root "target\release\xampp-migrate.exe"
if (-not (Test-Path $exe)) { throw "Build failed: $exe missing" }
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
Copy-Item -LiteralPath $exe -Destination (Join-Path $OutDir "xampp-migrate.exe") -Force
Write-Host "Built: $(Join-Path $OutDir 'xampp-migrate.exe')"
Pop-Location
