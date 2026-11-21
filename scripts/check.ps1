# Local pre-commit gate — run by hand (or wire into a local git hook) before pushing.
# scripts/build-gui-release.ps1 runs this with -IncludeUiSmoke before every release build.
# Also run on GitHub Actions (`.github/workflows/ci.yml`, Windows) with UI smoke.
#
#   .\scripts\check.ps1              # Rust tests/lint + UI typecheck/build
#   .\scripts\check.ps1 -IncludeUiSmoke   # also Playwright smoke (same as CI;
#                                          # needs `npx playwright install chromium` once)
param(
    [switch]$IncludeUiSmoke,
    [switch]$SkipAudit,
    [string]$RealStackVendorRoot = "",
    # Optional real XAMPP folder, read only: its own config files are put
    # through the isolation checks and the carry-forward parser. Fixtures
    # can't stand in for a real install's files (1.0.5 to 1.0.8 refused every
    # stock install its test stack). Never the gate's default: an install
    # with a genuine finding fails it.
    [string]$RealInstallRoot = "",
    # With -RealInstallRoot: an extracted vendor "xampp" folder (its config
    # files are enough) to build the staged tree from, as a real upgrade
    # does. The check then also follows the configs to what would be promoted
    # and to what the review page would offer to carry.
    [string]$RealVendorRoot = "",
    # Optional PHP CLI: uses -n and fake mysqli, no database or XAMPP config.
    [string]$ProtocolPhp = ""
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
Push-Location $root

function Step([string]$Name, [scriptblock]$Action) {
    Write-Host ""
    Write-Host "== $Name ==" -ForegroundColor Cyan
    # Exit codes decide success. With "Stop", Windows PowerShell 5.1 turns
    # each line a tool writes to stderr (cargo's "Compiling …") into a
    # terminating error as soon as the script's output is redirected
    # (`check.ps1 *> log.txt`), failing a step that passed.
    $ErrorActionPreference = "Continue"
    & $Action
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FAILED: $Name" -ForegroundColor Red
        Pop-Location
        exit 1
    }
}

Step "cargo fmt (workspace, check only)" { cargo fmt --all -- --check }
Step "cargo test (workspace)" { cargo test --workspace }
Step "cargo clippy (workspace, deny warnings)" { cargo clippy --workspace --all-targets -- -D warnings }
Step "UI typecheck + build" { npm.cmd run build }
# The installer bundles THIRD-PARTY-NOTICES.txt; it must match Cargo.lock and
# package-lock.json, and every dependency's license must be on the allow-list.
Step "Third-party notices current, licenses allowed" { node scripts/third-party-notices.mjs --check }
# Dependency advisories (PR-08). Same commands as the CI `dependencies` job;
# CI is manual-only, so the local release gate must carry them. Needs network
# and `cargo install cargo-audit --locked` once. -SkipAudit is for offline
# iteration only; never use it for a build you intend to ship.
if (-not $SkipAudit) {
    Step "npm audit (including dev tools)" { npm.cmd audit --audit-level=moderate }
    Step "cargo audit (windows x86_64)" { cargo audit --target-os windows --target-arch x86_64 }
}
Step "Packaging failure regression" { powershell.exe -NoProfile -File tests/packaging_regression.ps1 }

if ($ProtocolPhp) {
    Step "Storage repair PHP protocol (fake database calls)" { & $ProtocolPhp -n tests/storage_repair_protocol.php }
}

if ($IncludeUiSmoke) {
    Step "UI smoke test (Playwright)" { npm.cmd run test:ui }
}

if ($RealInstallRoot) {
    $previousRealInstall = $env:XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT
    $previousRealVendor = $env:XAMPP_TOOLBOX_TEST_VENDOR_XAMPP_ROOT
    try {
        $env:XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT = (Resolve-Path -LiteralPath $RealInstallRoot).Path
        $env:XAMPP_TOOLBOX_TEST_VENDOR_XAMPP_ROOT = if ($RealVendorRoot) { (Resolve-Path -LiteralPath $RealVendorRoot).Path } else { $null }
        Step "Real install's own configs (read only)" { cargo test --lib -- --ignored real_install }
    } finally {
        $env:XAMPP_TOOLBOX_TEST_REAL_XAMPP_ROOT = $previousRealInstall
        $env:XAMPP_TOOLBOX_TEST_VENDOR_XAMPP_ROOT = $previousRealVendor
    }
}

if ($RealStackVendorRoot) {
    $previousVendorRoot = $env:XAMPP_TOOLBOX_TEST_VENDOR_ROOT
    try {
        $env:XAMPP_TOOLBOX_TEST_VENDOR_ROOT = (Resolve-Path -LiteralPath $RealStackVendorRoot).Path
        Step "Real disposable database/rehearsal qualification" { cargo test --test real_stack -- --ignored }
    } finally {
        $env:XAMPP_TOOLBOX_TEST_VENDOR_ROOT = $previousVendorRoot
    }
}

Write-Host ""
Write-Host "All checks passed." -ForegroundColor Green
Pop-Location
