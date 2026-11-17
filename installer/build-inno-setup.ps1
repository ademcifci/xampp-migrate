# Wrap an already-built MSI; never rebuild or replace its application payload.
param(
    [Parameter(Mandatory = $true)][string]$MsiPath,
    [Parameter(Mandatory = $true)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [string]$OutDir = '',
    [string]$CompilerPath = ''
)
$ErrorActionPreference = 'Stop'
if (-not $OutDir) { $OutDir = Join-Path $PSScriptRoot '..\release' }
$msi = (Resolve-Path -LiteralPath $MsiPath).Path
if ([System.IO.Path]::GetExtension($msi) -ne '.msi') { throw 'Expected an MSI package' }
if (-not $CompilerPath) {
    $command = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($command) { $CompilerPath = $command.Source }
    else { $CompilerPath = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe' }
}
if (-not (Test-Path -LiteralPath $CompilerPath -PathType Leaf)) {
    throw 'Install Inno Setup 6 or pass -CompilerPath pointing to ISCC.exe.'
}
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$output = (Resolve-Path -LiteralPath $OutDir).Path
$setup = Join-Path $output "XAMPP-Toolbox-$Version-x64-setup.exe"
$inputHash = (Get-FileHash -LiteralPath $msi -Algorithm SHA256).Hash
# Compile to a fresh directory so a failed compiler can never publish a stale EXE.
$scratch = Join-Path $output ('.inno-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $scratch | Out-Null
try {
    & $CompilerPath '/Qp' "/DAppVersion=$Version" "/DMsiPath=$msi" "/DSetupOutputDir=$scratch" (Join-Path $PSScriptRoot 'xampp-toolbox.iss')
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup compiler failed with exit code $LASTEXITCODE" }
    $compiled = Join-Path $scratch ([System.IO.Path]::GetFileName($setup))
    if (-not (Test-Path -LiteralPath $compiled -PathType Leaf)) { throw 'Inno Setup did not produce the setup executable' }
    if ((Get-FileHash -LiteralPath $msi -Algorithm SHA256).Hash -ne $inputHash) { throw 'MSI changed while packaging' }
    Copy-Item -LiteralPath $compiled -Destination $setup -Force
    Write-Host "Built: $setup"
    Write-Host "Embedded MSI SHA-256: $inputHash"
    Write-Host "Setup SHA-256: $((Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash)"
} finally {
    # Scratch was created under the resolved output directory by this run only.
    $scratchPath = [System.IO.Path]::GetFullPath($scratch)
    if (-not $scratchPath.StartsWith($output.TrimEnd('\') + '\', [System.StringComparison]::OrdinalIgnoreCase)) {
        throw 'Refusing to remove a scratch directory outside the output directory'
    }
    Remove-Item -LiteralPath $scratchPath -Recurse -Force
}
