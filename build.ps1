param(
    [string]$Cargo = 'cargo',
    [string]$Target,
    [switch]$Installer,
    [string]$Iscc
)

$ErrorActionPreference = 'Stop'
$appRoot = $PSScriptRoot
if ($Cargo -eq 'cargo' -and -not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $rustupToolchains = Join-Path $env:USERPROFILE '.rustup/toolchains'
    $installedCargo = Get-ChildItem -LiteralPath $rustupToolchains -Directory -ErrorAction SilentlyContinue |
        Where-Object Name -Like 'stable-*' |
        ForEach-Object { Join-Path $_.FullName 'bin/cargo.exe' } |
        Where-Object { Test-Path -LiteralPath $_ } |
        Select-Object -First 1
    if (-not $installedCargo) { throw 'Rust Cargo was not found. Install Rust or pass -Cargo.' }
    $Cargo = $installedCargo
}

# A portable GNU toolchain can be used when the Windows SDK is missing.
if (-not $Target -and -not (Get-Command rc.exe -ErrorAction SilentlyContinue)) {
    $portable = Join-Path $env:LOCALAPPDATA 'CDX-build'
    $rust = Get-ChildItem -LiteralPath (Join-Path $portable 'rust-gnu') -Directory -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending | Select-Object -First 1
    $mingw = Get-ChildItem -LiteralPath $portable -Directory -Filter 'llvm-mingw-*-msvcrt-x86_64' -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending | Select-Object -First 1
    if ($rust -and $mingw) {
        $rustBin = Join-Path $rust.FullName 'rustc/bin'
        $mingwBin = Join-Path $mingw.FullName 'bin'
        $env:RUSTC = Join-Path $rustBin 'rustc.exe'
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = Join-Path $mingwBin 'x86_64-w64-mingw32-gcc.exe'
        $env:CDX_WINDRES = Join-Path $mingwBin 'x86_64-w64-mingw32-windres.exe'
        $env:PATH = "$rustBin;$mingwBin;$env:PATH"
        $Target = 'x86_64-pc-windows-gnu'
    }
}

$targetRoot = Join-Path $appRoot 'target'
$outDir = Join-Path $appRoot 'dist'
$arguments = @('build', '--locked', '--release', '--target-dir', $targetRoot)
if ($Target) {
    $arguments += @('--target', $Target)
    $targetRoot = Join-Path $targetRoot $Target
}

Push-Location -LiteralPath $appRoot
try {
    & $Cargo @arguments
    if ($LASTEXITCODE -ne 0) { throw 'Rust build failed.' }
} finally { Pop-Location }

New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$output = Join-Path $outDir 'CDX.exe'
Copy-Item -LiteralPath (Join-Path $targetRoot 'release/CDX.exe') -Destination $output -Force
Copy-Item -LiteralPath (Join-Path $appRoot 'assets/cdx.ico') -Destination (Join-Path $outDir 'CDX.ico') -Force
Write-Output $output

if ($Installer) {
    if (-not $Iscc) {
        $Iscc = @(
            (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
            (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe')
            (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
        ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
    }
    if (-not $Iscc) { throw 'Install Inno Setup 6 or pass -Iscc with the path to ISCC.exe.' }
    & $Iscc /Q (Join-Path $appRoot 'assets\installer.iss')
    if ($LASTEXITCODE -ne 0) { throw 'CDX installer build failed.' }
    Write-Output (Join-Path $outDir 'CDX-Setup.exe')
}
