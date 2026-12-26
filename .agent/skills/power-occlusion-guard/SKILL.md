---
name: power-occlusion-guard
description: Use ao implementar pausa automatica na bateria, deteccao de janela maximizada/fullscreen ou pausa em bloqueio de tela/sessao sem polling pesado.
---

# Skill: Power & Occlusion Guard (100% Event-Driven)

## Objetivo
Pausar a decodificacao do `libmpv` imediatamente quando o wallpaper nao precisa gastar energia — **sem loops de polling continuo** que acordam a CPU.

## Sinais e Mecanismos Win32
1. **Energia (AC vs. Bateria):**
   - Consultar estado inicial com `GetSystemPowerStatus` (`ACLineStatus == 0` -> bateria).
   - Reagir a mudancas via mensagem `WM_POWERBROADCAST` (`PBT_APMPOWERSTATUSCHANGE`) na janela oculta de controle/eventos.
2. **Bloqueio de Tela / Sessao:**
   - Registrar a janela de controle com `WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION)`.
   - Pausar em `WM_WTSSESSION_CHANGE` -> `WTS_SESSION_LOCK` e retomar em `WTS_SESSION_UNLOCK`.
   - Lembrar de chamar `WTSUnRegisterSessionNotification` ao sair.
3. **Oclusao (Janela Maximizada ou Tela Cheia):**
   - Usar `SetWinEventHook` para `EVENT_SYSTEM_FOREGROUND`, `EVENT_SYSTEM_MOVESIZEEND` e `EVENT_OBJECT_LOCATIONCHANGE` (filtrando eventos irrelevantes para nao gerar tempestade de callbacks).
   - Ao receber evento, avaliar a janela em foco (`GetForegroundWindow`):
     - Ignorar o proprio `Progman`, `WorkerW`, `Shell_TrayWnd` (barra de tarefas) e janelas invisiveis/cloaked (`DWMWA_CLOAKED`).
     - Considerar ocluido se `IsZoomed(fg)` for verdadeiro ou se o retangulo da janela cobrir >= 98% do monitor alvo (`MonitorFromWindow` + `GetMonitorInfoW`).
   - Aplicar um *debounce* curto (~150-250 ms) se necessario para evitar alternancias rapidas em Alt+Tab.
4. **Maquina de Estados de Pausa (Motivos Compostos):**
   - Manter uma bitmask/struct `PauseReasons { manual, on_battery, occluded, session_locked }`.
   - O `libmpv` so recebe `pause=no` quando **todos** os motivos ativos estiverem limpos; qualquer motivo ativo envia `pause=yes`.
   - So chamar `mpv_set_property_string("pause", ...)` quando o booleano efetivo mudar (evita chamadas redundantes).
