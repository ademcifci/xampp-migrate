param(
    [Parameter(Mandatory = $true)][string]$TestBinary,
    [Parameter(Mandatory = $true)][string]$OutputRoot,
    [ValidateRange(1, 200000)][int]$SmallFiles = 200000
)
$ErrorActionPreference = 'Stop'
$TestBinary = (Resolve-Path -LiteralPath $TestBinary).Path
$OutputRoot = (Resolve-Path -LiteralPath $OutputRoot).Path
$fixtureRoot = Join-Path $OutputRoot 'fixture'
if (Test-Path -LiteralPath $fixtureRoot) { throw 'Fixture root already exists; refusing to overwrite anything.' }
$driveName = [IO.Path]::GetPathRoot($OutputRoot).TrimEnd('\').TrimEnd(':')
if ((Get-PSDrive -Name $driveName).Free -lt 6GB) { throw 'At least 6 GiB free space required.' }
$machine = Get-CimInstance Win32_ComputerSystem
$os = Get-CimInstance Win32_OperatingSystem
[ordered]@{
    captured_at = [DateTime]::UtcNow.ToString('o')
    machine = $env:COMPUTERNAME
    os = $os.Caption
    os_build = $os.BuildNumber
    logical_processors = $machine.NumberOfLogicalProcessors
    memory_bytes = $machine.TotalPhysicalMemory
    free_disk_bytes_before = (Get-PSDrive -Name $driveName).Free
    small_files = $SmallFiles
    cache_context = 'Uncontrolled; fixture generated and copied immediately before reads.'
    scope = 'copy, resync and real full-content hash checks only; no service/database/swap or end-to-end downtime claim'
} | ConvertTo-Json | Set-Content -Encoding UTF8 -LiteralPath (Join-Path $OutputRoot 'host.json')
$env:XAMPP_TOOLBOX_HASH_PERF_ROOT = $fixtureRoot
$env:XAMPP_TOOLBOX_HASH_PERF_FILES = "$SmallFiles"
$env:XAMPP_TOOLBOX_QUICK_HTDOCS_PROMOTE_CHECK = '0'
$ErrorActionPreference = 'Continue'
& $TestBinary --exact mixed_file_copy_resync_and_full_hash_timings --ignored --nocapture --test-threads=1 2>&1 |
    Tee-Object -FilePath (Join-Path $OutputRoot 'diagnostic.log')
$testExit = $LASTEXITCODE
if ($testExit -eq 0 -and -not (Select-String -LiteralPath (Join-Path $OutputRoot 'diagnostic.log') -SimpleMatch 'test result: ok. 1 passed; 0 failed')) { $testExit = 1 }
Set-Content -LiteralPath (Join-Path $OutputRoot 'exit-code.txt') -Value $testExit
exit $testExit
