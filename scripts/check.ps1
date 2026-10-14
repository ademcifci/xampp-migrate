# Local pre-commit gate — runs everything a CI pipeline would, without a
# CI pipeline. No GitHub Actions in this repo by design; run this by hand
# (or wire it into a local git hook) before pushing.
#
#   .\scripts\check.ps1              # Rust tests/lint + UI typecheck/build
#   .\scripts\check.ps1 -IncludeUiSmoke   # also runs the Playwright UI smoke test
#                                          # (needs `npx playwright install chromium` once)
param(
    [switch]$IncludeUiSmoke
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
Push-Location $root

function Step([string]$Name, [scriptblock]$Action) {
    Write-Host ""
    Write-Host "== $Name ==" -ForegroundColor Cyan
    & $Action
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FAILED: $Name" -ForegroundColor Red
        Pop-Location
        exit 1
    }
}

Step "cargo test (workspace)" { cargo test --workspace }
Step "cargo clippy (workspace, deny warnings)" { cargo clippy --workspace --all-targets -- -D warnings }
Step "UI typecheck + build" { npm run build }

if ($IncludeUiSmoke) {
    Step "UI smoke test (Playwright)" { npm run test:ui }
}

Write-Host ""
Write-Host "All checks passed." -ForegroundColor Green
Pop-Location
