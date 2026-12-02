param(
    [Parameter(Mandatory = $true)][string]$TestBinary,
    [Parameter(Mandatory = $true)][string]$VMName
)
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$TestBinary = (Resolve-Path -LiteralPath $TestBinary).Path
$binaryRoot = [IO.Path]::GetFullPath((Join-Path $repoRoot 'target\release\deps')) + '\'
if (-not $TestBinary.StartsWith($binaryRoot, [StringComparison]::OrdinalIgnoreCase) -or
    [IO.Path]::GetFileName($TestBinary) -notmatch '^cutover_hash_sample-[0-9a-f]+\.exe$') {
    throw 'Select cargo test --release --test cutover_hash_sample --no-run output; internal diagnostic only.'
}
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    foreach ($argument in @($PSCommandPath, $TestBinary, $VMName)) {
        if ($argument -match '["\r\n]') { throw 'Arguments must not contain quotes or newlines.' }
    }
    $arguments = '-NoProfile -ExecutionPolicy Bypass -File "{0}" -TestBinary "{1}" -VMName "{2}"' -f $PSCommandPath, $TestBinary, $VMName
    $process = Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -ArgumentList $arguments -Wait -PassThru
    exit $process.ExitCode
}
$logRoot = Join-Path $repoRoot ('.local-work\hash-sample-vm-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $logRoot | Out-Null
try {
    $integration = Get-VMIntegrationService -VMName $VMName | Where-Object Name -eq 'Guest Service Interface'
    if (-not $integration) { throw 'Guest file-copy integration service not found.' }
    $wasEnabled = $integration.Enabled
    $guestRoot = 'C:\XtbHashSample-' + [guid]::NewGuid().ToString('N')
    $launcher = Join-Path $logRoot 'RUN.cmd'
    @'
@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0run.ps1" -TestBinary "%~dp0hash-sample.exe" -OutputRoot "%~dp0."
set "sample_exit=%ERRORLEVEL%"
echo Diagnostic exit code: %sample_exit%
echo Paste the RESULT.json file from the sample folder back into our conversation.
pause
exit /b %sample_exit%
'@ | Set-Content -Encoding ASCII -LiteralPath $launcher
    try {
        if (-not $wasEnabled) { Enable-VMIntegrationService -VMName $VMName -Name $integration.Name }
        foreach ($item in @(
            @{ Source = $TestBinary; Name = 'hash-sample.exe' },
            @{ Source = (Join-Path $PSScriptRoot 'test-cutover-hash-sample-guest.ps1'); Name = 'run.ps1' },
            @{ Source = $launcher; Name = 'RUN.cmd' }
        )) {
            Copy-VMFile -Name $VMName -SourcePath $item.Source -DestinationPath (Join-Path $guestRoot $item.Name) -FileSource Host -CreateFullPath
        }
    } finally {
        if (-not $wasEnabled) { Disable-VMIntegrationService -VMName $VMName -Name $integration.Name }
    }
    [ordered]@{
        vm = $VMName; guest_root = $guestRoot; copied_only = $true
        diagnostic_sha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $TestBinary).Hash
        integration_initially_enabled = $wasEnabled
        integration_finally_enabled = (Get-VMIntegrationService -VMName $VMName | Where-Object Name -eq 'Guest Service Interface').Enabled
    } | ConvertTo-Json | Set-Content -Encoding UTF8 -LiteralPath (Join-Path $logRoot 'prepared-vm.json')
    Write-Output "Copied only. Inside $VMName run: $guestRoot\RUN.cmd"
} catch {
    $_ | Out-String | Set-Content -LiteralPath (Join-Path $logRoot 'error.txt')
    throw
}
