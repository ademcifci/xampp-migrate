$ErrorActionPreference = 'Stop'
$fixture = Join-Path ([System.IO.Path]::GetTempPath()) ('xampp-packaging-test-' + [guid]::NewGuid().ToString('N'))
$fixturePath = [System.IO.Path]::GetFullPath($fixture)
$tempRoot = [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath()).TrimEnd('\') + '\'
if (-not $fixturePath.StartsWith($tempRoot, [System.StringComparison]::OrdinalIgnoreCase)) { throw 'Fixture must remain under OS temp' }
if (Test-Path -LiteralPath $fixturePath) { throw 'Fixture must be new' }
New-Item -ItemType Directory -Path (Join-Path $fixturePath 'installer') -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $fixturePath 'target\release') -Force | Out-Null
Copy-Item -LiteralPath (Join-Path $PSScriptRoot '..\installer\build-release.ps1') -Destination (Join-Path $fixturePath 'installer\build-release.ps1')
[System.IO.File]::WriteAllText((Join-Path $fixturePath 'target\release\xampp-toolbox.exe'), 'old executable fixture')
$originalLocation = (Get-Location).Path
try {
    # Scope the fake native tool to this test script; no PATH/global edits.
    function cargo { $global:LASTEXITCODE = 42 }
    $failed = $false
    try { & (Join-Path $fixturePath 'installer\build-release.ps1') -OutDir (Join-Path $fixturePath 'output') }
    catch {
        if ($_.Exception.Message -notlike '*cargo build failed*42*') { throw }
        $failed = $true
    }
    if (-not $failed) { throw 'Build failure was not propagated' }
    if (Test-Path -LiteralPath (Join-Path $fixturePath 'output\xampp-toolbox.exe')) { throw 'Stale executable was published' }
    if ((Get-Location).Path -ne $originalLocation) { throw 'Working directory was not restored' }

    # Audit 2026-11-07: the default output folder held a stray control
    # character; every earlier run passed -OutDir, so a real one would fail.
    function cargo { $global:LASTEXITCODE = 0 }
    & (Join-Path $fixturePath 'installer\build-release.ps1') | Out-Null
    $published = Join-Path $fixturePath 'release\xampp-toolbox.exe'
    if (-not (Test-Path -LiteralPath $published)) { throw "Default output folder wasn't used: $published missing" }
    if ([System.IO.File]::ReadAllText($published) -ne 'old executable fixture') { throw 'Published executable differs from the build' }
    if ((Get-Location).Path -ne $originalLocation) { throw 'Working directory was not restored after a build' }
    Write-Host 'Packaging regression passed: build failure propagated, stale executable not copied, default release folder used, location restored.'
} finally {
    Set-Location -LiteralPath $originalLocation
    # Resolved target was checked above and belongs solely to this test.
    Remove-Item -LiteralPath $fixturePath -Recurse -Force
}
