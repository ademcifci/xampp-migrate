param(
    [Parameter(Mandatory = $true)][string]$TestBinary,
    [Parameter(Mandatory = $true)][string]$VendorRoot
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$TestBinary = (Resolve-Path -LiteralPath $TestBinary).Path
$VendorRoot = (Resolve-Path -LiteralPath $VendorRoot).Path
$expectedBinaryRoot = [IO.Path]::GetFullPath((Join-Path $repoRoot 'target\debug\deps')) + '\'
if (-not $TestBinary.StartsWith($expectedBinaryRoot, [StringComparison]::OrdinalIgnoreCase) -or
    [IO.Path]::GetFileName($TestBinary) -notmatch '^xampp_toolbox-[0-9a-f]+\.exe$') {
    throw 'Select the repository library test executable built by cargo test --lib --no-run.'
}
foreach ($relative in @('apache\bin\httpd.exe', 'mysql\bin\mysqld.exe', 'mysql\backup\ibdata1')) {
    if (-not (Test-Path -LiteralPath (Join-Path $VendorRoot $relative))) {
        throw "Vendor fixture is missing $relative"
    }
}
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    foreach ($argument in @($PSCommandPath, $TestBinary, $VendorRoot)) {
        if ($argument -match '["\r\n]') { throw 'Paths must not contain quotes or newlines.' }
    }
    $arguments = '-NoProfile -ExecutionPolicy Bypass -File "{0}" -TestBinary "{1}" -VendorRoot "{2}"' -f $PSCommandPath, $TestBinary, $VendorRoot
    $process = Start-Process -FilePath 'powershell.exe' -Verb RunAs -WindowStyle Hidden -ArgumentList $arguments -Wait -PassThru
    exit $process.ExitCode
}

Set-Location -LiteralPath $repoRoot
$env:XAMPP_TOOLBOX_TEST_VENDOR_ROOT = $VendorRoot
$env:XAMPP_TOOLBOX_QUICK_HTDOCS_PROMOTE_CHECK = '0'
$logRoot = Join-Path $repoRoot '.local-work'
New-Item -ItemType Directory -Path $logRoot -Force | Out-Null
$env:XAMPP_TOOLBOX_INSTALL_REGISTRY = Join-Path $logRoot 'cancel-qualification-registry'
$log = Join-Path $logRoot 'cancel-qualification-live.log'
# Windows PowerShell treats native stderr as error records even on success.
$ErrorActionPreference = 'Continue'
& $TestBinary --exact 'cutover_wizard::steps::cancellation_qualification::real_services_restart_after_cancelling_each_htdocs_hash_pass' --ignored --nocapture --test-threads=1 2>&1 |
    Tee-Object -FilePath $log
$testExit = $LASTEXITCODE
if ($testExit -eq 0 -and -not (Select-String -LiteralPath $log -SimpleMatch 'test result: ok. 1 passed; 0 failed')) {
    Write-Error 'The selected executable did not report the qualification test passing.'
    $testExit = 1
}
Set-Content -LiteralPath (Join-Path $logRoot 'cancel-qualification-exit-code.txt') -Value $testExit
Write-Output "Qualification exit code: $testExit; log: $log"
exit $testExit
