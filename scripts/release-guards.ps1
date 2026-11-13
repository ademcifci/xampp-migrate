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
