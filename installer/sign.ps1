# Authenticode-signs one file. Tauri calls this for the app executable and
# each installer (`bundle.windows.signCommand` in src-tauri/tauri.conf.json).
#
# Configure with environment variables (nothing machine-specific is stored):
#   XAMPP_TOOLBOX_SIGN_THUMBPRINT  SHA-1 thumbprint of a code-signing
#                                  certificate in the current user's or the
#                                  computer's Personal store.
#   XAMPP_TOOLBOX_SIGN_TIMESTAMP   RFC 3161 timestamp server
#                                  (default http://timestamp.digicert.com).
#   XAMPP_TOOLBOX_SIGNTOOL         signtool.exe to use (default: PATH, then
#                                  the newest Windows SDK).
#   XAMPP_TOOLBOX_REQUIRE_SIGNING  1 = fail when no certificate is set. Use
#                                  for every build that leaves this machine.
# Without a thumbprint the file is left unsigned and a warning is printed, so
# development builds still work.
param([Parameter(Mandatory = $true)][string]$Path)

$ErrorActionPreference = "Stop"
if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "sign.ps1: no file at $Path" }

$thumbprint = ($env:XAMPP_TOOLBOX_SIGN_THUMBPRINT -replace '\s', '')
if (-not $thumbprint) {
    if ($env:XAMPP_TOOLBOX_REQUIRE_SIGNING -eq "1") {
        Write-Error "sign.ps1: XAMPP_TOOLBOX_REQUIRE_SIGNING=1 but XAMPP_TOOLBOX_SIGN_THUMBPRINT is not set; refusing to produce an unsigned $Path"
        exit 1
    }
    Write-Warning "sign.ps1: XAMPP_TOOLBOX_SIGN_THUMBPRINT is not set; $Path is UNSIGNED (fine for development, not for release)"
    exit 0
}

$signtool = $env:XAMPP_TOOLBOX_SIGNTOOL
if (-not $signtool) {
    $onPath = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($onPath) { $signtool = $onPath.Source }
}
if (-not $signtool) {
    $kits = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
    $signtool = Get-ChildItem -Path $kits -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' } |
        Sort-Object FullName -Descending |
        Select-Object -First 1 -ExpandProperty FullName
}
if (-not $signtool) { throw "sign.ps1: signtool.exe not found; install the Windows SDK or set XAMPP_TOOLBOX_SIGNTOOL" }

$timestamp = if ($env:XAMPP_TOOLBOX_SIGN_TIMESTAMP) { $env:XAMPP_TOOLBOX_SIGN_TIMESTAMP } else { "http://timestamp.digicert.com" }
& $signtool sign /sha1 $thumbprint /fd SHA256 /tr $timestamp /td SHA256 /d "XAMPP Toolbox" $Path
if ($LASTEXITCODE -ne 0) { throw "sign.ps1: signtool failed with exit code $LASTEXITCODE for $Path" }
& $signtool verify /pa $Path
if ($LASTEXITCODE -ne 0) { throw "sign.ps1: the signature on $Path did not verify" }
