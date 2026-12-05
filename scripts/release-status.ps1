# Read-only: says whether release\ was built from the source that is checked out
# now. Prints release-hashes.json's version and commit, the current HEAD, and
# whether anything that goes into the installers changed in between. Changes
# nothing.
$ErrorActionPreference = "Stop"
$root = (Resolve-Path "$PSScriptRoot\..").Path
$file = Join-Path $root "release-hashes.json"
if (-not (Test-Path -LiteralPath $file)) {
    Write-Host "No release-hashes.json: nothing has been built from this checkout."
    return
}
$recorded = Get-Content -LiteralPath $file -Raw | ConvertFrom-Json
$head = ([string](& git -C $root rev-parse HEAD)).Trim()
if ($LASTEXITCODE -ne 0 -or -not $head) { throw "$root is not a git checkout with a commit." }
$short = { param($c) ([string]$c).Substring(0, [Math]::Min(7, ([string]$c).Length)) }
Write-Host "release-hashes.json: version $($recorded.version), commit $(& $short $recorded.commit), dirty $($recorded.dirty)"
Write-Host "HEAD:                commit $(& $short $head)"
$paths = @('src', 'src-tauri', 'ui', 'Cargo.toml', 'Cargo.lock', 'package.json', 'package-lock.json', 'installer', 'build.rs', 'vite.config.ts', 'THIRD-PARTY-NOTICES.txt', 'scripts')
& git -C $root cat-file -e "$($recorded.commit)^{commit}" 2>$null
if ($LASTEXITCODE -ne 0) {
    Write-Host "release\ can't be compared: commit $(& $short $recorded.commit) isn't in this repository."
    return
}
& git -C $root diff --quiet $recorded.commit HEAD -- @paths
$changed = $LASTEXITCODE -ne 0
$uncommitted = [bool](& git -C $root status --porcelain -- @paths)
if ($recorded.dirty) {
    Write-Host "release\ is STALE: version $($recorded.version) was built from a dirty tree; rebuild from a commit before qualifying"
} elseif ($recorded.tests_ran -ne $true) {
    Write-Host "release\ is STALE: tests were skipped or their execution was not recorded; rebuild with the full test gate before qualifying"
} elseif ($changed -or $uncommitted) {
    $why = if ($changed) { "source changed since $($recorded.version) was built" } else { "source has uncommitted changes since $($recorded.version) was built" }
    Write-Host "release\ is STALE: $why; bump and rebuild before qualifying"
} else {
    Write-Host "release\ is CURRENT"
}
