<#
.SYNOPSIS
    Mede RAM, uso de CPU (janela de 5s) e valida via nvidia-smi que o fastwallpaper.exe
    NAO acordou a GPU dedicada NVIDIA.
#>
param(
    [string]$ProcessName = "fastwallpaper",
    [int]$SampleSeconds = 5
)

Write-Host "=== fastwallpaper Performance Gate ===" -ForegroundColor Cyan

$procs = Get-Process -Name $ProcessName -ErrorAction SilentlyContinue
if (-not $procs) {
    Write-Host "[WARN] Processo '$ProcessName.exe' nao esta em execucao." -ForegroundColor Yellow
} else {
    $cpuBefore = ($procs | Measure-Object -Property CPU -Sum).Sum
    Start-Sleep -Seconds $SampleSeconds
    $procsAfter = Get-Process -Name $ProcessName -ErrorAction SilentlyContinue
    if ($procsAfter) {
        $cpuAfter = ($procsAfter | Measure-Object -Property CPU -Sum).Sum
        $cores = [Environment]::ProcessorCount
        $cpuPct = [math]::Round((($cpuAfter - $cpuBefore) / ($SampleSeconds * $cores)) * 100, 2)
        $wsMB   = [math]::Round((($procsAfter | Measure-Object -Property WorkingSet64 -Sum).Sum) / 1MB, 2)
        $privMB = [math]::Round((($procsAfter | Measure-Object -Property PrivateMemorySize64 -Sum).Sum) / 1MB, 2)

        Write-Host ("Instancias: {0} | Working Set: {1} MB | Private Bytes: {2} MB | CPU medio ({3}s): {4}%" -f $procsAfter.Count, $wsMB, $privMB, $SampleSeconds, $cpuPct) -ForegroundColor Green
        if ($wsMB -gt 60) {
            Write-Host "[ALERTA] Working Set acima do teto de 60 MB!" -ForegroundColor Red
        }
    }
}

Write-Host "`n--- Verificacao dGPU (nvidia-smi) ---" -ForegroundColor Cyan
$nvsmi = Get-Command "nvidia-smi" -ErrorAction SilentlyContinue
if ($nvsmi) {
    $out = & nvidia-smi --query-compute-apps=pid,process_name,used_memory --format=csv,noheader 2>&1
    $gfx = & nvidia-smi 2>&1 | Select-String -Pattern $ProcessName
    if ($gfx) {
        Write-Host "[FALHA] '$ProcessName' encontrado rodando na dGPU NVIDIA:" -ForegroundColor Red
        $gfx | ForEach-Object { Write-Host "  $_" -ForegroundColor Red }
    } else {
        Write-Host "[OK] '$ProcessName' AUSENTE da dGPU NVIDIA (0 MiB)." -ForegroundColor Green
    }
} else {
    Write-Host "[INFO] nvidia-smi nao encontrado nesta maquina." -ForegroundColor DarkGray
}
