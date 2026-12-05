# Copy UI smoke screenshots from .local-work into website/assets/screenshots for GitHub Pages.
# Run from repo root after: npm run build && node ui-tests/log-viewer.mjs (or npm run test:ui)

$ErrorActionPreference = "Stop"
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$dest = Join-Path $root "website\assets\screenshots"

$map = @{
  ".local-work\v3-home.png"                        = "home.png"
  ".local-work\v3-components.png"                  = "components.png"
  ".local-work\v3-servers.png"                     = "servers.png"
  ".local-work\log-viewer-ui.png"                  = "logs.png"
  ".local-work\carry-review-screenshots\light.png" = "carry-review.png"
  ".local-work\site-edit-form-900.png"             = "local-domains.png"
  ".local-work\component-pages\php-result.png"     = "php-update.png"
  ".local-work\component-pages\mariadb-review-1100.png" = "mariadb-update.png"
}

Set-Location $root
New-Item -ItemType Directory -Force -Path $dest | Out-Null

$missing = @()
foreach ($entry in $map.GetEnumerator()) {
  $src = Join-Path $root $entry.Key
  if (-not (Test-Path $src)) {
    $missing += $entry.Key
    continue
  }
  Copy-Item $src (Join-Path $dest $entry.Value) -Force
  Write-Host "Copied $($entry.Value)"
}

if ($missing.Count) {
  Write-Warning "Missing sources (run UI smoke / log-viewer tests first):"
  $missing | ForEach-Object { Write-Warning "  $_" }
  exit 1
}

Write-Host "All website screenshots updated."