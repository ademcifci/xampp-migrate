param(
    [Parameter(Mandatory = $true)][string]$TestBinary,
    [string]$VMName,
    [ValidateRange(1, 200000)][int]$SmallFiles = 200000
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$TestBinary = (Resolve-Path -LiteralPath $TestBinary).Path
$binaryRoot = [IO.Path]::GetFullPath((Join-Path $repoRoot 'target\release\deps')) + '\'
if (-not $TestBinary.StartsWith($binaryRoot, [StringComparison]::OrdinalIgnoreCase) -or
    [IO.Path]::GetFileName($TestBinary) -notmatch '^cutover_hash_performance-[0-9a-f]+\.exe$') {
    throw 'Select the optimized internal diagnostic built by cargo test --release --test cutover_hash_performance --no-run.'
}
$guestScript = Join-Path $PSScriptRoot 'test-cutover-hashing-guest.ps1'
if (-not $VMName) {
    $logRoot = Join-Path $repoRoot ('.local-work\hash-perf-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $logRoot | Out-Null
    & $guestScript -TestBinary $TestBinary -OutputRoot $logRoot -SmallFiles $SmallFiles
    exit $LASTEXITCODE
}

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    foreach ($argument in @($PSCommandPath, $TestBinary, $VMName)) {
        if ($argument -match '["\r\n]') { throw 'Arguments must not contain quotes or newlines.' }
    }
    $arguments = '-NoProfile -ExecutionPolicy Bypass -File "{0}" -TestBinary "{1}" -VMName "{2}" -SmallFiles {3}' -f $PSCommandPath, $TestBinary, $VMName, $SmallFiles
    $process = Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -ArgumentList $arguments -Wait -PassThru
    exit $process.ExitCode
}

$logRoot = Join-Path $repoRoot ('.local-work\hash-perf-vm-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $logRoot | Out-Null
$statusFile = Join-Path $logRoot 'status.txt'
try {
        $integration = Get-VMIntegrationService -VMName $VMName | Where-Object Name -eq 'Guest Service Interface'
        if (-not $integration) { throw 'Guest file-copy integration service not found; no VM settings were changed.' }
        $wasEnabled = $integration.Enabled
        $guestRoot = 'C:\XtbHashQualification-' + [guid]::NewGuid().ToString('N')
        $launcher = Join-Path $logRoot 'run.cmd'
        (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'test-cutover-hashing.cmd') -Raw).Replace('-OutputRoot "%~dp0."', ('-OutputRoot "%~dp0." -SmallFiles ' + $SmallFiles)) |
            Set-Content -Encoding ASCII -LiteralPath $launcher
        try {
            if (-not $wasEnabled) { Enable-VMIntegrationService -VMName $VMName -Name $integration.Name }
            foreach ($item in @(
                @{ Source = $TestBinary; Name = 'hash-diagnostic.exe' },
                @{ Source = $guestScript; Name = 'run.ps1' },
                @{ Source = $launcher; Name = 'run.cmd' }
            )) {
                Copy-VMFile -Name $VMName -SourcePath $item.Source -DestinationPath (Join-Path $guestRoot $item.Name) -FileSource Host -CreateFullPath
            }
        } finally {
            if (-not $wasEnabled) { Disable-VMIntegrationService -VMName $VMName -Name $integration.Name }
        }
        Set-Content -LiteralPath (Join-Path $logRoot 'guest-path.txt') -Value $guestRoot
        Set-Content -LiteralPath $statusFile -Value "Copied only; run $guestRoot\run.cmd inside $VMName"
        Write-Output "Diagnostic copied. Inside $VMName run: $guestRoot\run.cmd"
} catch {
    $_ | Out-String | Set-Content -LiteralPath (Join-Path $logRoot 'error.txt')
    Set-Content -LiteralPath $statusFile -Value 'Failed; inspect error.txt'
    throw
}
