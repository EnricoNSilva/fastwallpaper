<#
.SYNOPSIS
    Mede RAM e CPU (janela de amostragem) do daemon e do processo --ui separadamente
    e valida via nvidia-smi que o fastwallpaper.exe NAO acordou a GPU dedicada NVIDIA.
#>
param(
    [string]$ProcessName = "fastwallpaper",
    [int]$SampleSeconds = 5,
    [double]$DaemonRamLimitMB = 60
)

Write-Host "=== fastwallpaper Performance Gate ===" -ForegroundColor Cyan

# Classifica cada instancia pela linha de comando (CIM): '--ui' = janela efemera, demais = daemon.
$targets = @(
    Get-CimInstance Win32_Process -Filter "Name='$ProcessName.exe'" -ErrorAction SilentlyContinue |
        ForEach-Object {
            $role = if ($_.CommandLine -match '(^|\s)--ui(\s|$)') { 'ui' } else { 'daemon' }
            [pscustomobject]@{ Id = [int]$_.ProcessId; Role = $role }
        }
)

if ($targets.Count -eq 0) {
    Write-Host "[WARN] Processo '$ProcessName.exe' nao esta em execucao." -ForegroundColor Yellow
} else {
    $cpuBefore = @{}
    foreach ($t in $targets) {
        $p = Get-Process -Id $t.Id -ErrorAction SilentlyContinue
        if ($p) { $cpuBefore[$t.Id] = $p.TotalProcessorTime.TotalSeconds }
    }

    Start-Sleep -Seconds $SampleSeconds
    $cores = [Environment]::ProcessorCount

    foreach ($role in @('daemon', 'ui')) {
        $label = if ($role -eq 'daemon') { 'Daemon' } else { 'UI (--ui)' }
        $group = @($targets | Where-Object { $_.Role -eq $role })
        if ($group.Count -eq 0) {
            Write-Host ("[{0}] nao esta em execucao." -f $label) -ForegroundColor DarkGray
            continue
        }

        foreach ($t in $group) {
            $p = Get-Process -Id $t.Id -ErrorAction SilentlyContinue
            if (-not $p) {
                Write-Host ("[{0}] PID {1} encerrou durante a amostragem." -f $label, $t.Id) -ForegroundColor DarkGray
                continue
            }

            $cpuPct = 0
            if ($cpuBefore.ContainsKey($t.Id)) {
                $delta = $p.TotalProcessorTime.TotalSeconds - $cpuBefore[$t.Id]
                $cpuPct = [math]::Round(($delta / ($SampleSeconds * $cores)) * 100, 2)
            }
            $wsMB = [math]::Round($p.WorkingSet64 / 1MB, 2)
            $privMB = [math]::Round($p.PrivateMemorySize64 / 1MB, 2)

            $color = if ($role -eq 'daemon') { 'Green' } else { 'Gray' }
            Write-Host ("[{0}] PID {1} | Working Set: {2} MB | Private Bytes: {3} MB | CPU medio ({4}s): {5}%" -f $label, $t.Id, $wsMB, $privMB, $SampleSeconds, $cpuPct) -ForegroundColor $color

            if ($role -eq 'daemon' -and $wsMB -gt $DaemonRamLimitMB) {
                Write-Host ("[ALERTA] Daemon acima do teto de {0} MB!" -f $DaemonRamLimitMB) -ForegroundColor Red
            }
        }
    }
}

Write-Host "`n--- Verificacao dGPU (nvidia-smi) ---" -ForegroundColor Cyan
$nvsmi = Get-Command "nvidia-smi" -ErrorAction SilentlyContinue
if ($nvsmi) {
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
