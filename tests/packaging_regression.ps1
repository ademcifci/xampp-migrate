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

    # Build provenance (audit 2026-11-12, A6-02): the release records its commit
    # and refuses a dirty tree.
    . (Join-Path $PSScriptRoot '..\scripts\release-guards.ps1')
    $repo = Join-Path $fixturePath 'repo'
    New-Item -ItemType Directory -Path $repo -Force | Out-Null
    & git -C $repo init -q
    [System.IO.File]::WriteAllText((Join-Path $repo 'a.txt'), 'one')
    & git -C $repo add a.txt
    & git -C $repo -c user.name=fixture -c user.email=fixture@example.invalid commit -q -m fixture
    $clean = Get-BuildProvenance $repo
    if ($clean.dirty) { throw 'A freshly committed tree was reported dirty' }
    if ($clean.commit -notmatch '^[0-9a-f]{40}$') { throw "Commit not recorded: $($clean.commit)" }
    Assert-CleanTree $clean
    [System.IO.File]::WriteAllText((Join-Path $repo 'b.txt'), 'untracked')
    $dirty = Get-BuildProvenance $repo
    if (-not $dirty.dirty) { throw 'An untracked file was not reported as a dirty tree' }
    $refused = $false
    try { Assert-CleanTree $dirty } catch { $refused = $_.Exception.Message -like '*uncommitted changes*' }
    if (-not $refused) { throw 'A dirty tree was not refused' }
    Assert-CleanTree $dirty -AllowDirty -WarningAction SilentlyContinue
    $notRepo = Join-Path $fixturePath 'not-a-repo'
    New-Item -ItemType Directory -Path $notRepo -Force | Out-Null
    $failed = $false
    try { Get-BuildProvenance $notRepo | Out-Null } catch { $failed = $true }
    if (-not $failed) { throw 'A folder with no git commit was accepted as a build source' }
    Write-Host 'Build provenance regression passed: commit recorded, dirty tree refused, -AllowDirty explicit.'

    # Release status must include build inputs and evidence that the gate ran.
    New-Item -ItemType Directory -Path (Join-Path $repo 'scripts') -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '..\scripts\release-status.ps1') -Destination (Join-Path $repo 'scripts\release-status.ps1')
    $statusScript = Join-Path $repo 'scripts\release-status.ps1'
    $extraInputs = @('build.rs', 'vite.config.ts', 'THIRD-PARTY-NOTICES.txt')
    foreach ($inputPath in $extraInputs) {
        [System.IO.File]::WriteAllText((Join-Path $repo $inputPath), 'baseline')
    }
    & git -C $repo add scripts build.rs vite.config.ts THIRD-PARTY-NOTICES.txt
    & git -C $repo -c user.name=fixture -c user.email=fixture@example.invalid commit -q -m inputs
    $releaseCommit = ([string](& git -C $repo rev-parse HEAD)).Trim()
    $releaseRecord = Join-Path $repo 'release-hashes.json'
    foreach ($gate in @(',"tests_ran":true', ',"tests_ran":false', '')) {
        [System.IO.File]::WriteAllText($releaseRecord, ('{"version":"0.0.1","commit":"' + $releaseCommit + '","dirty":false' + $gate + '}'))
        $statusText = (& $statusScript 6>&1 | Out-String)
        $expected = if ($gate -eq ',"tests_ran":true') { '*is CURRENT*' } else { '*is STALE*tests were skipped or their execution was not recorded*' }
        if ($statusText -notlike $expected) { throw "Release gate evidence was misreported: $statusText" }
    }
    [System.IO.File]::WriteAllText($releaseRecord, ('{"version":"0.0.1","commit":"' + $releaseCommit + '","dirty":false,"tests_ran":true}'))
    foreach ($inputPath in $extraInputs) {
        [System.IO.File]::WriteAllText((Join-Path $repo $inputPath), 'changed')
        $statusText = (& $statusScript 6>&1 | Out-String)
        if ($statusText -notlike '*is STALE*uncommitted changes*') { throw "Changed $inputPath was missed: $statusText" }
        [System.IO.File]::WriteAllText((Join-Path $repo $inputPath), 'baseline')
    }
    [System.IO.File]::WriteAllText((Join-Path $repo 'build.rs'), 'committed change')
    & git -C $repo add build.rs
    & git -C $repo -c user.name=fixture -c user.email=fixture@example.invalid commit -q -m changed-input
    $statusText = (& $statusScript 6>&1 | Out-String)
    if ($statusText -notlike '*is STALE*source changed since*') { throw "Committed build input change was missed: $statusText" }
    Write-Host 'Release status regression passed: missing/skipped gate and changed build inputs are stale.'

    # Pass 30 L11: every version source must agree before a release build.
    $versions = Join-Path $fixturePath 'versions'
    New-Item -ItemType Directory -Path (Join-Path $versions 'src-tauri') -Force | Out-Null
    $repoRoot = Join-Path $PSScriptRoot '..'
    foreach ($f in @('package.json', 'package-lock.json', 'Cargo.toml', 'Cargo.lock', 'src-tauri\Cargo.toml', 'src-tauri\tauri.conf.json')) {
        Copy-Item -LiteralPath (Join-Path $repoRoot $f) -Destination (Join-Path $versions $f)
    }
    $current = Assert-VersionsAgree $versions
    if ($current -notmatch '^\d+\.\d+\.\d+$') { throw "Version sources didn't yield one version: $current" }
    $rootToml = Join-Path $versions 'Cargo.toml'
    $text = [System.IO.File]::ReadAllText($rootToml)
    [System.IO.File]::WriteAllText($rootToml, $text.Replace("version = `"$current`"", 'version = "0.0.1"'))
    $message = ''
    try { Assert-VersionsAgree $versions | Out-Null } catch { $message = $_.Exception.Message }
    if ($message -notlike "*don't agree*Cargo.toml: 0.0.1*") { throw "A missed version bump was not refused: $message" }
    Write-Host 'Version agreement regression passed: a bump that misses a file is refused.'

    # Audit 2026-11-26 pass 37 L2: a released version isn't rebuilt from another commit.
    $released = Join-Path $fixturePath 'released'
    New-Item -ItemType Directory -Path $released -Force | Out-Null
    $oldCommit = 'b925cd0e9f4d0b5fe902fab3bb633fc03281007a'
    $newCommit = 'af9e3e7000000000000000000000000000000000'
    Assert-VersionNotReleased $released '2.0.37' $newCommit
    [System.IO.File]::WriteAllText((Join-Path $released 'release-hashes.json'), "{`"version`":`"2.0.37`",`"commit`":`"$oldCommit`"}")
    Assert-VersionNotReleased $released '2.0.37' $oldCommit
    Assert-VersionNotReleased $released '2.0.38' $newCommit
    $message = ''
    try { Assert-VersionNotReleased $released '2.0.37' $newCommit } catch { $message = $_.Exception.Message }
    if ($message -notlike '*2.0.37 was already built from b925cd0; HEAD is af9e3e7*Bump the version first*-RebuildSameVersion*') { throw "A reused version was not refused: $message" }
    Assert-VersionNotReleased $released '2.0.37' $newCommit -RebuildSameVersion -WarningAction SilentlyContinue
    Write-Host 'Released-version regression passed: a different commit under a recorded version is refused unless -RebuildSameVersion.'

    # The MSI's app may differ from the build only by Tauri's bundle-type marker.
    $built = Join-Path $fixturePath 'built.exe'
    $bundled = Join-Path $fixturePath 'bundled.exe'
    [System.IO.File]::WriteAllText($built, 'head __TAURI_BUNDLE_TYPE_VAR_UNK tail')
    [System.IO.File]::WriteAllText($bundled, 'head __TAURI_BUNDLE_TYPE_VAR_MSI tail')
    Assert-SameBuildExceptBundleMarker -Bundled $bundled -Built $built -Label 'fixture MSI app'
    foreach ($case in @(
            @('head __TAURI_BUNDLE_TYPE_VAR_MSI tall', 'head __TAURI_BUNDLE_TYPE_VAR_UNK tail', '*by more than*'),
            @('head __TAURI_BUNDLE_TYPE_VAR_UNK tail', 'head __TAURI_BUNDLE_TYPE_VAR_UNK tail', '*by more than*'),
            @('head tail', 'head tail', '*has 0 Tauri bundle-type markers*'))) {
        [System.IO.File]::WriteAllText($bundled, $case[0])
        [System.IO.File]::WriteAllText($built, $case[1])
        $message = ''
        try { Assert-SameBuildExceptBundleMarker -Bundled $bundled -Built $built -Label 'fixture MSI app' }
        catch { $message = $_.Exception.Message }
        if ($message -notlike $case[2]) { throw "MSI payload check accepted or misreported '$($case[0])': $message" }
    }
    # msiexec refuses a path with `..` (1619); the release build passes one.
    $fakeMsi = Join-Path $fixturePath 'not-an.msi'
    [System.IO.File]::WriteAllText($fakeMsi, 'not an MSI')
    $message = ''
    try { Expand-MsiPayload (Join-Path $fixturePath '..\' | Join-Path -ChildPath ((Split-Path -Leaf $fixturePath) + '\not-an.msi')) | Out-Null }
    catch { $message = $_.Exception.Message }
    if ($message -notlike "*Couldn't unpack $fakeMsi *") { throw "Expand-MsiPayload didn't normalize the MSI path: $message" }
    Write-Host 'MSI payload regression passed: only the bundle-type marker may differ; MSI paths are normalized.'

    # An Inno compiler failure must not publish an earlier setup executable.
    $innoOut = Join-Path $fixturePath 'inno-output'
    New-Item -ItemType Directory -Path $innoOut | Out-Null
    $payload = Join-Path $fixturePath 'payload.msi'
    [System.IO.File]::WriteAllText($payload, 'MSI fixture; never installed')
    $oldSetup = Join-Path $innoOut 'XAMPP-Toolbox-2.0.3-x64-setup.exe'
    [System.IO.File]::WriteAllText($oldSetup, 'old setup fixture')
    $compiler = Join-Path $fixturePath 'ISCC.cmd'
    $innoBuild = Join-Path $PSScriptRoot '..\installer\build-inno-setup.ps1'
    foreach ($code in @(42, 0)) {
        [System.IO.File]::WriteAllText($compiler, "@exit /b $code`r`n")
        $message = ''
        try { & $innoBuild -MsiPath $payload -Version '2.0.3' -OutDir $innoOut -CompilerPath $compiler }
        catch { $message = $_.Exception.Message }
        $expected = if ($code -eq 42) { '*compiler failed with exit code 42*' } else { '*did not produce*' }
        if ($message -notlike $expected) { throw "Unexpected Inno failure: $message" }
        if ([System.IO.File]::ReadAllText($oldSetup) -ne 'old setup fixture') { throw 'Failed packaging replaced an existing setup' }
        if (@(Get-ChildItem -LiteralPath $innoOut -Directory -Filter '.inno-*').Count) { throw 'Inno scratch directory was not cleaned up' }
    }
    $global:LASTEXITCODE = 0
    Write-Host 'Inno regression passed: compiler failures and missing output refuse stale setup files; scratch cleaned up.'
} finally {
    Set-Location -LiteralPath $originalLocation
    # Resolved target was checked above and belongs solely to this test.
    Remove-Item -LiteralPath $fixturePath -Recurse -Force
}
