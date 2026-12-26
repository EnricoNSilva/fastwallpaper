---
name: win32-workerw-shell
description: Use ao criar, depurar ou modificar a janela Win32 encaixada atras dos icones da area de trabalho (Progman/WorkerW), suporte a DPI, multi-monitor ou limpeza do desktop ao sair no Windows 11.
---

# Skill: Win32 WorkerW Shell (Windows 11 24H2 / 26xxx)

## Objetivo
Encaixar uma janela Win32 nativa atras dos icones do desktop (`SHELLDLL_DefView`) de forma compativel com o Windows 11 moderno, sem deixar artefatos nem tela preta ao encerrar.

## Regras Tecnicas Obrigatorias
1. **DPI Awareness antes de criar janelas:**
   - Chamar `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)` no inicio do processo para obter coordenadas fisicas reais de monitor (evita recorte/borrao em telas HiDPI/OLED).
2. **Descoberta do host atras dos icones (`Progman` -> `WorkerW`):**
   - Localizar `Progman = FindWindowW(w!("Progman"), None)`.
   - Enviar a mensagem nao-documentada `0x052C` com `SendMessageTimeoutW(progman, 0x052C, WPARAM(0x0D), LPARAM(0x01), SMTO_NORMAL, 1000, ...)` (ou `WPARAM(0), LPARAM(0)` como fallback) para garantir que o shell crie o `WorkerW` intermediario.
   - **Atencao ao Windows 11 24H2+ (builds 26100 / 26300 - Raised Desktop):**
     - Estrategia A (classica): enumerar janelas top-level (`EnumWindows`), achar a janela que contem filho `SHELLDLL_DefView` via `FindWindowExW`, e entao localizar o `WorkerW` irmao seguinte (`FindWindowExW(HWND::default(), parent_with_defview, w!("WorkerW"), None)`). Usar esse `WorkerW` como parent (`SetParent`).
     - Estrategia B (fallback Win11 24H2+ caso o `WorkerW` irmao nao exista): procurar um `WorkerW` **filho direto de `Progman`** (irmao de `SHELLDLL_DefView` dentro de `Progman`) ou anexar ao proprio `Progman` posicionando a janela atras de `SHELLDLL_DefView` via `SetWindowPos(hwnd, defview_hwnd, ..., SWP_NOACTIVATE)` (ou `HWND_BOTTOM`).
   - Sempre logar qual estrategia (A ou B) e quais HWNDs foram encontrados para facilitar diagnostico.
3. **Estilos da janela hospedeira:**
   - Estilo: `WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN` (sem borda/titulo).
   - Estilo estendido: `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` (nunca aparece no Alt+Tab nem rouba foco).
   - Nao usar `WS_EX_LAYERED` desnecessariamente quando for hospedar SwapChain D3D11 do `libmpv` (pode degradar composicao).
4. **Restauracao limpa ao encerrar (Drop / shutdown):**
   - Destruir a janela hospedeira (`DestroyWindow`).
   - Solicitar refresh do papel de parede nativo do Windows (ex.: ler caminho atual com `SPI_GETDESKWALLPAPER` e reaplicar via `SystemParametersInfoW(SPI_SETDESKWALLPAPER, ...)` ou invalidar/redesenhar `Progman`/`WorkerW`) para impedir tela preta residual.
5. **Isolamento `unsafe`:**
   - Todo FFI Win32 fica encapsulado em `src/shell/`.
   - Cada bloco `unsafe` deve ter comentario `// SAFETY:` explicando invariantes e ciclo de vida do `HWND`.
