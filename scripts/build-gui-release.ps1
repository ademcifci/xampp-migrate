# Build GUI + installers into the repo's target\ and copy to release\.
# Always uses the workspace target dir so the portable exe and NSIS/MSI
# bundle the same binary (avoid building via a separate CARGO_TARGET_DIR).
param(
    [string]$OutDir = (Join-Path $PSScriptRoot "..\release")
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
$target = Join-Path $root "target"
$env:CARGO_TARGET_DIR = $target

Push-Location $root
try {
    npm.cmd run tauri:build
    if ($LASTEXITCODE -ne 0) { throw "tauri build failed with exit code $LASTEXITCODE" }

    powershell.exe -NoProfile -File (Join-Path $root "installer\build-release.ps1") -OutDir $OutDir

    $rel = Join-Path $target "release"
    $ver = (Get-Content (Join-Path $root "package.json") -Raw | ConvertFrom-Json).version
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

    $gui = Join-Path $rel "xampp-toolbox-gui.exe"
    $guiVer = Join-Path $OutDir "xampp-toolbox-gui-$ver.exe"
    Copy-Item -LiteralPath $gui -Destination $guiVer -Force
    Copy-Item -LiteralPath (Join-Path $rel "xampp-toolbox.exe") -Destination (Join-Path $OutDir "xampp-toolbox-$ver.exe") -Force

    $msi = Get-ChildItem (Join-Path $rel "bundle\msi") -Filter "XAMPP Toolbox_${ver}_*.msi" | Select-Object -First 1
    $nsis = Get-ChildItem (Join-Path $rel "bundle\nsis") -Filter "XAMPP Toolbox_${ver}_*.exe" | Select-Object -First 1
    if (-not $msi -or -not $nsis) {
        throw "installers for version $ver not found under $rel\bundle"
    }
    Copy-Item -LiteralPath $msi.FullName -Destination $OutDir -Force
    Copy-Item -LiteralPath $nsis.FullName -Destination $OutDir -Force

    Write-Host ""
    Write-Host "Built $ver" -ForegroundColor Green
    foreach ($name in @("xampp-toolbox-gui-$ver.exe", $msi.Name, $nsis.Name, "xampp-toolbox-$ver.exe")) {
        $path = Join-Path $OutDir $name
        Write-Host "SHA-256 ${name}: $((Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash)"
    }
} finally {
    Pop-Location
}
