# Dot-sourced by build-gui-release.ps1 (and tested by tests/packaging_regression.ps1):
# what a release build records about the tree it was built from, and the refusal
# to build from a tree with uncommitted changes.

# The commit HEAD points at, and whether the working tree differs from it
# (any modified, staged or untracked file counts, as in build.rs, which embeds
# "<sha>-dirty" in the binary the same way).
function Get-BuildProvenance([string]$Root) {
    $commit = (& git -C $Root rev-parse HEAD)
    if ($LASTEXITCODE -ne 0 -or -not $commit) {
        throw "$Root is not a git checkout with a commit, so the build can't record what it was built from."
    }
    $status = (& git -C $Root status --porcelain)
    if ($LASTEXITCODE -ne 0) {
        throw "git status failed in $Root, so it can't be told whether the tree is clean."
    }
    [ordered]@{
        commit = ([string]$commit).Trim()
        dirty  = [bool]$status
    }
}

# A release must be reproducible from a commit: refuse a dirty tree unless the
# caller said so (-AllowDirty is for local experiments, never for a build to ship).
function Assert-CleanTree($Provenance, [switch]$AllowDirty) {
    if ($Provenance.dirty -and -not $AllowDirty) {
        throw "The working tree has uncommitted changes, so this build couldn't be rebuilt from commit $($Provenance.commit). " +
            "Commit them first, or pass -AllowDirty for a build you will not ship."
    }
    if ($Provenance.dirty) {
        Write-Warning "Building from a dirty tree (-AllowDirty). Do not ship this build."
    }
}

# The MSI must carry the binary this run built and tested (see CLAUDE.md: a
# published installer once held a different binary from the tested one).
# Tauri's bundler patches one marker in the copy it bundles, so the build's
# `__TAURI_BUNDLE_TYPE_VAR_UNK` reads `__TAURI_BUNDLE_TYPE_VAR_MSI` in the MSI;
# everything else must be byte-for-byte the same.
function Assert-SameBuildExceptBundleMarker([string]$Bundled, [string]$Built, [string]$Label) {
    # Latin-1 maps each byte to one character, so string comparison is a
    # byte comparison.
    $latin1 = [System.Text.Encoding]::GetEncoding(28591)
    $bundledText = $latin1.GetString([System.IO.File]::ReadAllBytes($Bundled))
    $builtText = $latin1.GetString([System.IO.File]::ReadAllBytes($Built))
    $marker = '__TAURI_BUNDLE_TYPE_VAR_'
    $found = [regex]::Matches($builtText, [regex]::Escape("${marker}UNK")).Count
    if ($found -ne 1) {
        throw "$Built has $found Tauri bundle-type markers, not one, so $Label can't be compared with it."
    }
    $expected = $builtText.Replace("${marker}UNK", "${marker}MSI")
    if (-not [string]::Equals($bundledText, $expected, [System.StringComparison]::Ordinal)) {
        throw "$Label differs from the binary this run built ($Built) by more than Tauri's bundle-type marker. " +
            "Don't ship it: run cargo clean --release and build again with scripts\build-gui-release.ps1."
    }
}

# Unpacks an MSI with an administrative install (no elevation, nothing
# registered) and returns the folder. The caller removes it.
function Expand-MsiPayload([string]$Msi) {
    # msiexec can't open a path with `..` in it (exit 1619), and the
    # release folder's default is `scripts\..\release`.
    $Msi = [System.IO.Path]::GetFullPath($Msi)
    $folder = Join-Path ([System.IO.Path]::GetTempPath()) ('xampp-toolbox-msi-check-' + [guid]::NewGuid().ToString('N'))
    $process = Start-Process -FilePath (Join-Path $env:SystemRoot 'System32\msiexec.exe') `
        -ArgumentList @('/a', "`"$Msi`"", '/qn', "TARGETDIR=`"$folder`"") -Wait -PassThru
    if ($process.ExitCode -ne 0) {
        throw "Couldn't unpack $Msi to check its contents (msiexec exit code $($process.ExitCode))."
    }
    $folder
}

# Exactly one file called $Name inside an unpacked MSI.
function Find-MsiFile([string]$Folder, [string]$Name, [string]$Msi) {
    $found = @(Get-ChildItem -LiteralPath $Folder -Recurse -File -Filter $Name)
    if ($found.Count -ne 1) {
        throw "Expected one $Name inside $Msi, found $($found.Count)."
    }
    $found[0].FullName
}
