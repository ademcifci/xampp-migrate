param(
    [Parameter(Mandatory = $true)][string]$TestBinary,
    [Parameter(Mandatory = $true)][string]$OutputRoot,
    [string]$SourceRoot = 'C:\xampp-original\htdocs',
    [string]$CopyRoot = 'C:\xampp\htdocs'
)
$ErrorActionPreference = 'Stop'
$TestBinary = (Resolve-Path -LiteralPath $TestBinary).Path
$OutputRoot = (Resolve-Path -LiteralPath $OutputRoot).Path
$SourceRoot = (Resolve-Path -LiteralPath $SourceRoot).Path
$CopyRoot = (Resolve-Path -LiteralPath $CopyRoot).Path
foreach ($root in @($SourceRoot, $CopyRoot, $OutputRoot)) {
    $ancestor = Get-Item -Force -LiteralPath $root
    while ($ancestor) {
        if ($ancestor.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Input and output roots must not traverse reparse points.' }
        $ancestor = $ancestor.Parent
    }
}
$runRoot = Join-Path $OutputRoot ('sample-' + [guid]::NewGuid().ToString('N'))
# Check before creating any output, including the environment receipt.
foreach ($tree in @($SourceRoot, $CopyRoot)) {
    if ($runRoot.StartsWith($tree.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Output must be outside both input trees.'
    }
}
New-Item -ItemType Directory -Path $runRoot | Out-Null
$machine = Get-CimInstance Win32_ComputerSystem
$os = Get-CimInstance Win32_OperatingSystem
[ordered]@{
    captured_at = [DateTime]::UtcNow.ToString('o')
    machine = $env:COMPUTERNAME
    os = $os.Caption
    os_build = $os.BuildNumber
    logical_processors = $machine.NumberOfLogicalProcessors
    memory_bytes = $machine.TotalPhysicalMemory
    source_root = $SourceRoot
    copy_root = $CopyRoot
    diagnostic_sha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $TestBinary).Hash
    scope = 'Read-only bounded sample; no services, database, settings or cache changes. Not full integrity verification.'
} | ConvertTo-Json | Set-Content -Encoding UTF8 -LiteralPath (Join-Path $runRoot 'environment.json')
$env:XTB_HASH_SOURCE = $SourceRoot
$env:XTB_HASH_COPY = $CopyRoot
$env:XTB_HASH_REPORT = Join-Path $runRoot 'timings.json'
$ErrorActionPreference = 'Continue'
& $TestBinary --exact compare_existing_tree_samples --ignored --nocapture --test-threads=1 2>&1 |
    Tee-Object -FilePath (Join-Path $runRoot 'diagnostic.log')
$testExit = $LASTEXITCODE
if ($testExit -eq 0 -and -not (Select-String -LiteralPath (Join-Path $runRoot 'diagnostic.log') -SimpleMatch 'test result: ok. 1 passed; 0 failed')) { $testExit = 1 }
Set-Content -LiteralPath (Join-Path $runRoot 'exit-code.txt') -Value $testExit
Write-Output "Results: $runRoot"
if ($testExit -eq 0) {
    # One text file to paste back, including all timing rows and the environment.
    $timings = Get-Content -LiteralPath $env:XTB_HASH_REPORT -Raw | ConvertFrom-Json
    $timings.PSObject.Properties.Remove('sample_paths')
    [ordered]@{
        environment = Get-Content -LiteralPath (Join-Path $runRoot 'environment.json') -Raw | ConvertFrom-Json
        timings = $timings
    } | ConvertTo-Json -Depth 12 | Set-Content -Encoding UTF8 -LiteralPath (Join-Path $runRoot 'RESULT.json')
    Write-Output "Paste back: $runRoot\RESULT.json"
}
exit $testExit
