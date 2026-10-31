# Interactive wrapper around xampp-toolbox CLI (staged / work-root only by default).
param(
    [string]$Exe = "",
    [string]$WorkRoot = "D:\xampp-toolbox-work",
    [string]$XamppRoot = "",
    [switch]$CutoverWizard
)

$ErrorActionPreference = "Stop"
if (-not $Exe) {
    $built = Join-Path $PSScriptRoot "..\target\release\xampp-toolbox.exe"
    $Exe = if (Test-Path $built) { $built } else { "xampp-toolbox" }
}

function Invoke-Migrate([string[]]$Args) {
    & $Exe @Args
    if ($LASTEXITCODE -ne 0) { throw "xampp-toolbox failed: $Args" }
}

$common = @("--work-root", $WorkRoot)
if ($XamppRoot) { $common += @("--xampp-root", $XamppRoot) }

if ($CutoverWizard) {
    Write-Host "Cutover wizard (production dry-run unless you pass allow flags)" -ForegroundColor Cyan
    Invoke-Migrate (@("cutover", "wizard", "start") + $common)
    Write-Host "Run: $Exe cutover wizard run $($common -join ' ')" -ForegroundColor Yellow
    exit 0
}

Write-Host "XAMPP migrate wizard (read-only / staged only)" -ForegroundColor Cyan
Invoke-Migrate (@("audit") + $common)
Invoke-Migrate (@("plan") + $common)
Write-Host "`nNext: backup, verify, stage, test isolate, wordpress rollout" -ForegroundColor Yellow

# Run directly (not via Invoke-Migrate): gates exits 2 on NO_GO, which is the
# expected state here since backup/stage/config-package haven't run yet on a
# fresh work-root. That's informational, not a script failure.
$gatesArgs = @("cutover", "gates") + $common
& $Exe $gatesArgs
Write-Host "(NO_GO above is expected until backup/stage/config-package are done - not a script failure)" -ForegroundColor DarkGray

Write-Host "Optional: cutover wizard - .\wizard.ps1 -CutoverWizard" -ForegroundColor Yellow
Write-Host "Done. Review reports under $WorkRoot\reports" -ForegroundColor Green
