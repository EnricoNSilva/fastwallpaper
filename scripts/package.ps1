<#
.SYNOPSIS
    Compila o fastwallpaper em release e monta a pasta portatil .\dist\
    (fastwallpaper.exe + libmpv-2.dll).
#>
param(
    [string]$OutDir = "dist"
)

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    Write-Host "=== fastwallpaper Package ===" -ForegroundColor Cyan

    cargo build --release --message-format=short
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[FALHA] cargo build --release terminou com codigo $LASTEXITCODE" -ForegroundColor Red
        exit $LASTEXITCODE
    }

    $exe = Join-Path $root "target\release\fastwallpaper.exe"
    $dll = Join-Path $root "vendor\libmpv-2.dll"
    foreach ($required in @($exe, $dll)) {
        if (-not (Test-Path $required -PathType Leaf)) {
            Write-Host "[FALHA] Arquivo obrigatorio ausente: $required" -ForegroundColor Red
            exit 1
        }
    }

    $dist = Join-Path $root $OutDir
    if (Test-Path $dist) {
        Remove-Item $dist -Recurse -Force
    }
    New-Item -ItemType Directory -Path $dist | Out-Null
    Copy-Item -Path $exe, $dll -Destination $dist

    Write-Host "`nConteudo de $dist :" -ForegroundColor Cyan
    $files = Get-ChildItem $dist -File
    foreach ($f in $files) {
        Write-Host ("  {0,-22} {1,10:N2} MB" -f $f.Name, ($f.Length / 1MB))
    }
    $totalMB = ($files | Measure-Object -Property Length -Sum).Sum / 1MB
    Write-Host ("Tamanho total: {0:N2} MB" -f $totalMB) -ForegroundColor Green
}
finally {
    Pop-Location
}
