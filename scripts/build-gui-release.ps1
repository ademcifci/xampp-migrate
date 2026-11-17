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
    [switch]$AllowDirty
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

    $msi = Get-ChildItem (Join-Path $rel "bundle\msi") -Filter "XAMPP Toolbox_${ver}_*.msi" | Select-Object -First 1
    if (-not $msi) {
        throw "the MSI for version $ver was not found under $rel\bundle\msi"
    }
    Copy-Item -LiteralPath $msi.FullName -Destination $OutDir -Force

    powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root "installer\build-inno-setup.ps1") -MsiPath $msi.FullName -Version $ver -OutDir $OutDir
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup packaging failed with exit code $LASTEXITCODE" }

    $artifactNames = @(
        "xampp-toolbox-gui-$ver.exe",
        $msi.Name,
        "xampp-toolbox-$ver.exe",
        "XAMPP-Toolbox-$ver-x64-setup.exe"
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
        generated_utc = [DateTime]::UtcNow.ToString("o")
        artifacts     = $artifacts
    }
    $json = ($payload | ConvertTo-Json -Depth 4) + "`n"
    [System.IO.File]::WriteAllText($hashesFile, $json, [System.Text.UTF8Encoding]::new($false))
    Write-Host ""
    Write-Host "Wrote $(Split-Path -Leaf $hashesFile) (commit this with release builds)" -ForegroundColor Green
} finally {
    Pop-Location
}
