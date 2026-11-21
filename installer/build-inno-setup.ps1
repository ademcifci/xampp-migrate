# Wrap an already-built MSI; never rebuild or replace its application payload.
param(
    [Parameter(Mandatory = $true)][string]$MsiPath,
    [Parameter(Mandatory = $true)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [string]$OutDir = '',
    [string]$CompilerPath = '',
    # Set by build-gui-release.ps1, which just built this MSI and records the
    # result itself. Without it (a re-wrap of an existing release) the MSI must
    # be the one release-hashes.json records, and that file is updated here.
    [switch]$Fresh
)
$ErrorActionPreference = 'Stop'
if (-not $OutDir) { $OutDir = Join-Path $PSScriptRoot '..\release' }
$msi = (Resolve-Path -LiteralPath $MsiPath).Path
if ([System.IO.Path]::GetExtension($msi) -ne '.msi') { throw 'Expected an MSI package' }
if (-not $CompilerPath) {
    # Prefer Inno 7 even when PATH still points at an older side-by-side install.
    foreach ($base in @($env:ProgramFiles, ${env:ProgramFiles(x86)})) {
        if (-not $base) { continue }
        $candidate = Join-Path $base 'Inno Setup 7\ISCC.exe'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $CompilerPath = $candidate
            break
        }
    }
    if (-not $CompilerPath) {
        $command = Get-Command ISCC.exe -ErrorAction SilentlyContinue
        if ($command) { $CompilerPath = $command.Source }
        else { $CompilerPath = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe' }
    }
}
if (-not (Test-Path -LiteralPath $CompilerPath -PathType Leaf)) {
    throw 'Install Inno Setup 7 (recommended: 7.1.1) or pass -CompilerPath pointing to ISCC.exe.'
}
Write-Host "Inno Setup compiler: $CompilerPath"
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$output = (Resolve-Path -LiteralPath $OutDir).Path
$setup = Join-Path $output "XAMPP-Toolbox-$Version-x64-setup.exe"
$inputHash = (Get-FileHash -LiteralPath $msi -Algorithm SHA256).Hash
# A re-wrap of the real release folder must be of the MSI release-hashes.json
# records. The packaging tests use scratch folders and are not affected.
$hashesFile = Join-Path $PSScriptRoot '..\release-hashes.json'
$releaseDir = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\release')).TrimEnd('\')
$recordRewrap = (-not $Fresh) -and (Test-Path -LiteralPath $hashesFile) -and
    ($output.TrimEnd('\') -eq $releaseDir)
$recorded = $null
$commit = $null
if ($recordRewrap) {
    # The record credits the setup EXE to HEAD, so HEAD must be what was
    # wrapped: refuse uncommitted changes (to xampp-toolbox.iss or anything
    # else), as build-gui-release.ps1 does. release-hashes.json itself may be
    # modified, by an earlier re-wrap waiting to be committed (pass 30 L10).
    $repo = Join-Path $PSScriptRoot '..'
    $commit = (& git -C $repo rev-parse HEAD)
    if ($LASTEXITCODE -ne 0 -or -not $commit) { throw 'Not a git checkout with a commit, so the re-wrap cannot record what it was built from.' }
    $commit = ([string]$commit).Trim()
    $status = @(& git -C $repo status --porcelain)
    if ($LASTEXITCODE -ne 0) { throw 'git status failed, so it cannot be told whether the tree is clean.' }
    $dirty = @($status | Where-Object { $_ -and ($_.Substring(3).Trim('"') -ne 'release-hashes.json') })
    if ($dirty.Count -gt 0) {
        throw "The working tree has uncommitted changes ($(($dirty | ForEach-Object { $_.Substring(3) }) -join ', ')), so the re-wrap can't be credited to commit $commit. Commit them first."
    }
    $recorded = Get-Content -LiteralPath $hashesFile -Raw | ConvertFrom-Json
    if ($recorded.version -ne $Version) {
        throw "release-hashes.json is for $($recorded.version), not $Version. Build a release with scripts\build-gui-release.ps1."
    }
    $recordedMsi = @($recorded.artifacts | Where-Object { $_.name -like '*.msi' })
    if ($recordedMsi.Count -ne 1 -or $recordedMsi[0].sha256 -ne $inputHash) {
        throw 'This MSI is not the one release-hashes.json records for this version; refusing to wrap it. Use scripts\build-gui-release.ps1 for a new build.'
    }
}
# Compile to a fresh directory so a failed compiler can never publish a stale EXE.
$scratch = Join-Path $output ('.inno-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $scratch | Out-Null
try {
    & $CompilerPath '/Qp' "/DAppVersion=$Version" "/DMsiPath=$msi" "/DSetupOutputDir=$scratch" (Join-Path $PSScriptRoot 'xampp-toolbox.iss')
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup compiler failed with exit code $LASTEXITCODE" }
    $compiled = Join-Path $scratch ([System.IO.Path]::GetFileName($setup))
    if (-not (Test-Path -LiteralPath $compiled -PathType Leaf)) { throw 'Inno Setup did not produce the setup executable' }
    if ((Get-FileHash -LiteralPath $msi -Algorithm SHA256).Hash -ne $inputHash) { throw 'MSI changed while packaging' }
    $setupHash = (Get-FileHash -LiteralPath $compiled -Algorithm SHA256).Hash
    $recordJson = $null
    if ($recordRewrap) {
        # Record the re-wrap in the same file the build script writes, so no
        # hand edit is needed. Worked out before the EXE is published, so a
        # failure here leaves release\ and release-hashes.json still agreeing
        # (pass 30 L10).
        $entry = @($recorded.artifacts | Where-Object { $_.name -eq [System.IO.Path]::GetFileName($setup) })
        if ($entry.Count -ne 1) { throw 'release-hashes.json has no entry for the setup executable' }
        $entry[0].sha256 = $setupHash.ToUpperInvariant()
        $entry[0].size_bytes = (Get-Item -LiteralPath $compiled).Length
        $record = [ordered]@{
            compiler            = 'Inno Setup'
            compiler_version    = (Get-Item -LiteralPath $CompilerPath).VersionInfo.ProductVersion
            embedded_msi_sha256 = $inputHash.ToUpperInvariant()
            commit              = $commit
            generated_utc       = [DateTime]::UtcNow.ToString('o')
        }
        $recorded | Add-Member -NotePropertyName bootstrapper_repackage -NotePropertyValue $record -Force
        $recordJson = ($recorded | ConvertTo-Json -Depth 5) + "`n"
    }
    Copy-Item -LiteralPath $compiled -Destination $setup -Force
    if ((Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash -ne $setupHash) { throw "The copied $setup does not match what was compiled" }
    Write-Host "Built: $setup"
    Write-Host "Embedded MSI SHA-256: $inputHash"
    Write-Host "Setup SHA-256: $setupHash"
    if ($recordRewrap) {
        [System.IO.File]::WriteAllText($hashesFile, $recordJson, [System.Text.UTF8Encoding]::new($false))
        Write-Host 'Recorded the re-wrap in release-hashes.json (commit it).'
    }
} finally {
    # Scratch was created under the resolved output directory by this run only.
    $scratchPath = [System.IO.Path]::GetFullPath($scratch)
    if (-not $scratchPath.StartsWith($output.TrimEnd('\') + '\', [System.StringComparison]::OrdinalIgnoreCase)) {
        throw 'Refusing to remove a scratch directory outside the output directory'
    }
    Remove-Item -LiteralPath $scratchPath -Recurse -Force
}
