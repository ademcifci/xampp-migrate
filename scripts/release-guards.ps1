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

# Every place that carries the app's version, as "<file>: <version>". The CLI,
# diagnostics and About view report the root crate's version, the MSI takes
# tauri.conf.json's and the release file names take package.json's, so a bump
# that misses one ships builds that disagree about what they are (pass 30 L11).
function Get-VersionSources([string]$Root) {
    $read = { param($rel) Get-Content -LiteralPath (Join-Path $Root $rel) -Raw }
    $sources = [ordered]@{}
    $sources['package.json'] = ((& $read 'package.json') | ConvertFrom-Json).version
    # Windows PowerShell's ConvertFrom-Json can't read the lock file's empty
    # "" key, so these two are matched as text.
    $lock = & $read 'package-lock.json'
    $m = [regex]::Match($lock, '(?m)^  "version":\s*"([^"]+)"')
    $sources['package-lock.json'] = if ($m.Success) { $m.Groups[1].Value } else { $null }
    $m = [regex]::Match($lock, '"packages":\s*\{\s*"":\s*\{[^{}]*?"version":\s*"([^"]+)"')
    $sources['package-lock.json (packages."")'] = if ($m.Success) { $m.Groups[1].Value } else { $null }
    $sources['src-tauri/tauri.conf.json'] = ((& $read 'src-tauri\tauri.conf.json') | ConvertFrom-Json).version
    foreach ($toml in @('Cargo.toml', 'src-tauri\Cargo.toml')) {
        $m = [regex]::Match((& $read $toml), '(?ms)^\[package\][^\[]*?^version\s*=\s*"([^"]+)"')
        $sources[$toml.Replace('\', '/')] = if ($m.Success) { $m.Groups[1].Value } else { $null }
    }
    $cargoLock = & $read 'Cargo.lock'
    foreach ($crate in @('xampp-toolbox', 'xampp-toolbox-gui')) {
        $m = [regex]::Match($cargoLock, '(?m)^name = "' + [regex]::Escape($crate) + '"\r?\nversion = "([^"]+)"')
        $sources["Cargo.lock ($crate)"] = if ($m.Success) { $m.Groups[1].Value } else { $null }
    }
    $sources
}

# Refuses a build whose version sources disagree, and returns the one version.
function Assert-VersionsAgree([string]$Root) {
    $sources = Get-VersionSources $Root
    # A version that couldn't be read counts as its own (wrong) value.
    $distinct = @($sources.Values | ForEach-Object { if ($_) { [string]$_ } else { '<missing>' } } | Sort-Object -Unique)
    if ($distinct.Count -ne 1 -or $distinct[0] -eq '<missing>') {
        $list = ($sources.GetEnumerator() | ForEach-Object { "$($_.Key): $($_.Value)" }) -join '; '
        throw "The version numbers don't agree, so the builds would report different versions: $list. " +
            "Bump every one of them (run cargo update -p xampp-toolbox -p xampp-toolbox-gui --offline and npm install --package-lock-only for the lock files)."
    }
    $distinct[0]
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

# release-hashes.json records the version and commit of the last build. A build
# of a different commit under that same version would give two different sets of
# installers one version number (diagnostics, About, --version and any shared
# hash couldn't tell them apart, and the MSI installs over the first without
# complaint), so refuse it unless -RebuildSameVersion says it's on purpose
# (CLAUDE.md: rebuilding the same commit to rule out a stale build).
function Assert-VersionNotReleased([string]$Root, [string]$Version, [string]$Commit, [switch]$RebuildSameVersion) {
    $file = Join-Path $Root 'release-hashes.json'
    if (-not (Test-Path -LiteralPath $file)) { return }
    $recorded = Get-Content -LiteralPath $file -Raw | ConvertFrom-Json
    if ([string]$recorded.version -ne $Version -or [string]$recorded.commit -eq $Commit) { return }
    $short = { param($c) ([string]$c).Substring(0, [Math]::Min(7, ([string]$c).Length)) }
    $message = "$Version was already built from $(& $short $recorded.commit); HEAD is $(& $short $Commit)."
    if (-not $RebuildSameVersion) {
        throw "$message Bump the version first (see NEXT_SESSION.md for the eight places), or pass -RebuildSameVersion to rebuild the same version on purpose."
    }
    Write-Warning "$message Rebuilding the same version on purpose (-RebuildSameVersion)."
}
