# Build GUI + MSI into target\, then wrap that MSI with Inno Setup.
# The NSIS installer remains disabled. See README "Antivirus false positives".
# Runs the full test gate (scripts/check.ps1 -IncludeUiSmoke) before building.
# Writes release-hashes.json at the repo root (tracked in git; release\ is not).
#
# Always uses the workspace target dir so the portable exe and the MSI
# bundle the same binary (avoid building via a separate CARGO_TARGET_DIR).
param(
    [string]$OutDir = (Join-Path $PSScriptRoot "..\release"),
    [switch]$SkipTests,
    # For a local experiment only: a build from uncommitted changes can't be
    # rebuilt from a commit, so it must never be shipped.
    [switch]$AllowDirty,
    # Rebuild a version release-hashes.json already records for a different
    # commit. Never for a build that changes source: bump the version instead.
    [switch]$RebuildSameVersion
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
if ($root.Path -match '\.claude[\\/]worktrees[\\/]') {
    throw "Refusing to build a release from an agent worktree ($($root.Path)). " +
        "Run this from the main repo checkout so target\ and release\ match the " +
        "copy that gets published. See CLAUDE.md."
}
. (Join-Path $PSScriptRoot "release-guards.ps1")
$provenance = Get-BuildProvenance $root.Path
Assert-CleanTree $provenance -AllowDirty:$AllowDirty
# Before anything is built: a version bump that missed a file would ship a CLI
# and About view that report the old version (pass 30 L11).
$buildVersion = Assert-VersionsAgree $root.Path
# Two different builds must not share one version number.
Assert-VersionNotReleased $root.Path $buildVersion $provenance.commit -RebuildSameVersion:$RebuildSameVersion
$target = Join-Path $root "target"
$env:CARGO_TARGET_DIR = $target
$hashesFile = Join-Path $root "release-hashes.json"

Push-Location $root
try {
    if (-not $SkipTests) {
        Write-Host "Running full test suite (check.ps1 -IncludeUiSmoke)..." -ForegroundColor Cyan
        powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root "scripts\check.ps1") -IncludeUiSmoke
        if ($LASTEXITCODE -ne 0) { throw "check.ps1 failed with exit code $LASTEXITCODE" }
    } else {
        Write-Warning "Skipping tests (-SkipTests). Do not ship builds produced this way."
    }

    # The MSI bundles this file, so it must match the locked dependencies
    # (check.ps1 runs this too, but not with -SkipTests).
    node scripts/third-party-notices.mjs --check
    if ($LASTEXITCODE -ne 0) { throw "THIRD-PARTY-NOTICES.txt is out of date or a license isn't allowed" }
    $notices = Join-Path $root "THIRD-PARTY-NOTICES.txt"

    npm.cmd run tauri:build
    if ($LASTEXITCODE -ne 0) { throw "tauri build failed with exit code $LASTEXITCODE" }

    powershell.exe -NoProfile -File (Join-Path $root "installer\build-release.ps1") -OutDir $OutDir
    if ($LASTEXITCODE -ne 0) { throw "CLI build failed with exit code $LASTEXITCODE" }

    $rel = Join-Path $target "release"
    $ver = (Get-Content (Join-Path $root "package.json") -Raw | ConvertFrom-Json).version
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

    $gui = Join-Path $rel "xampp-toolbox-gui.exe"
    $guiVer = Join-Path $OutDir "xampp-toolbox-gui-$ver.exe"
    Copy-Item -LiteralPath $gui -Destination $guiVer -Force
    $cli = Join-Path $rel "xampp-toolbox.exe"
    $cliVer = Join-Path $OutDir "xampp-toolbox-$ver.exe"
    Copy-Item -LiteralPath $cli -Destination $cliVer -Force

    # Catch a mismatched/stale copy before it ships: the file in release\
    # must be byte-for-byte what this run just compiled into target\release.
    foreach ($pair in @(@($gui, $guiVer), @($cli, $cliVer))) {
        $srcHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $pair[0]).Hash
        $dstHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $pair[1]).Hash
        if ($srcHash -ne $dstHash) {
            throw "published $($pair[1]) does not match the build it was just copied from " +
                "($($pair[0])) - refusing to write release-hashes.json"
        }
    }
    # installer\build-release.ps1 also leaves an unversioned xampp-toolbox.exe
    # here. It isn't in release-hashes.json, so a release uploaded from this
    # folder would include a file with no published hash (pass 17 L3); the
    # versioned copy just checked is the one that ships.
    $cliAlias = Join-Path $OutDir "xampp-toolbox.exe"
    if (Test-Path -LiteralPath $cliAlias) {
        Remove-Item -LiteralPath $cliAlias -Force
    }

    $msi = Get-ChildItem (Join-Path $rel "bundle\msi") -Filter "XAMPP Toolbox_${ver}_*.msi" | Select-Object -First 1
    if (-not $msi) {
        throw "the MSI for version $ver was not found under $rel\bundle\msi"
    }
    Copy-Item -LiteralPath $msi.FullName -Destination $OutDir -Force
    $msiCopy = Join-Path $OutDir $msi.Name
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $msi.FullName).Hash -ne (Get-FileHash -Algorithm SHA256 -LiteralPath $msiCopy).Hash) {
        throw "published $msiCopy does not match the MSI it was just copied from ($($msi.FullName))"
    }

    # What the MSI installs must be what this run built: the app (apart from
    # Tauri's bundle-type marker) and the license notices.
    $unpacked = Expand-MsiPayload $msiCopy
    try {
        Assert-SameBuildExceptBundleMarker -Bundled (Find-MsiFile $unpacked "xampp-toolbox-gui.exe" $msi.Name) -Built $gui -Label "the app inside $($msi.Name)"
        $bundledNotices = Find-MsiFile $unpacked "THIRD-PARTY-NOTICES.txt" $msi.Name
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $bundledNotices).Hash -ne (Get-FileHash -Algorithm SHA256 -LiteralPath $notices).Hash) {
            throw "THIRD-PARTY-NOTICES.txt inside $($msi.Name) differs from the one in the repo"
        }
    } finally {
        Remove-Item -LiteralPath $unpacked -Recurse -Force -ErrorAction SilentlyContinue
    }
    Write-Host "Checked $($msi.Name): it installs this build's app and license notices." -ForegroundColor Green
    Copy-Item -LiteralPath $notices -Destination $OutDir -Force

    powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root "installer\build-inno-setup.ps1") -MsiPath $msi.FullName -Version $ver -OutDir $OutDir -Fresh
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup packaging failed with exit code $LASTEXITCODE" }

    $artifactNames = @(
        "xampp-toolbox-gui-$ver.exe",
        $msi.Name,
        "xampp-toolbox-$ver.exe",
        "XAMPP-Toolbox-$ver-x64-setup.exe",
        "THIRD-PARTY-NOTICES.txt"
    )
    $artifacts = [System.Collections.Generic.List[object]]::new()
    Write-Host ""
    Write-Host "Built $ver" -ForegroundColor Green
    foreach ($name in $artifactNames) {
        $path = Join-Path $OutDir $name
        if (-not (Test-Path -LiteralPath $path)) {
            throw "expected artifact missing: $path"
        }
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToUpperInvariant()
        $bytes = (Get-Item -LiteralPath $path).Length
        Write-Host "SHA-256 ${name}: $hash"
        $artifacts.Add([ordered]@{
            name       = $name
            sha256     = $hash
            size_bytes = $bytes
        })
    }

    $payload = [ordered]@{
        version       = $ver
        commit        = $provenance.commit
        dirty         = $provenance.dirty
        tests_ran     = -not $SkipTests
        # Checked above: the MSI's app is this build's (bundle-type marker aside).
        msi_payload_matches_exe = $true
        # What the setup executable wraps: the MSI hashed above, unchanged
        # (build-inno-setup.ps1 refuses an MSI that changed while packaging).
        setup_embeds_msi_sha256 = ($artifacts | Where-Object { $_.name -eq $msi.Name } | Select-Object -First 1).sha256
        generated_utc = [DateTime]::UtcNow.ToString("o")
        artifacts     = $artifacts
    }
    $json = ($payload | ConvertTo-Json -Depth 4) + "`n"
    [System.IO.File]::WriteAllText($hashesFile, $json, [System.Text.UTF8Encoding]::new($false))
    Write-Host ""
    Write-Host "Wrote $(Split-Path -Leaf $hashesFile) (commit this with release builds)" -ForegroundColor Green
    # Only what release-hashes.json records may be published: anything else
    # in the output folder (an earlier version's files) is moved to
    # "release archive" so an upload of the folder can't carry it (pass 31 L2).
    $unrecorded = @(Get-ChildItem -LiteralPath $OutDir -File | Where-Object { $artifactNames -notcontains $_.Name })
    if ($unrecorded.Count -gt 0) {
        $archive = Join-Path (Split-Path -Parent (Resolve-Path -LiteralPath $OutDir).Path) ("release archive\superseded-" + $ver + "-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
        New-Item -ItemType Directory -Force -Path $archive | Out-Null
        foreach ($file in $unrecorded) { Move-Item -LiteralPath $file.FullName -Destination $archive }
        Write-Warning ("Moved files release-hashes.json doesn't record out of $OutDir into '$archive': " +
            (($unrecorded | ForEach-Object Name) -join ", "))
    }
} finally {
    Pop-Location
}
