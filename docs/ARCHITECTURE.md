# Arquitetura — fastwallpaper

## 1. Visao Geral
O `fastwallpaper` e compilado como um **unico executavel** (`fastwallpaper.exe`) com dois modos de execucao para impedir que bibliotecas de interface grafica fiquem residentes na RAM enquanto o usuario apenas usa o PC:

1. **Daemon (`fastwallpaper.exe`):**
   - Cria a janela hospedeira atras dos icones do desktop (`src/shell/`).
   - Inicializa o `libmpv-2.dll` forcando renderizacao e decodificacao na iGPU (`src/player/`).
   - Escuta eventos do Windows para pausar automaticamente em bateria, fullscreen/maximizado ou bloqueio de tela (`src/guard/`).
   - Mantem um icone minimo na bandeja do sistema (`src/tray.rs`) e um canal IPC simples (Windows Named Pipe ou comando via arquivo/mensagem) para receber troca de wallpaper da UI.
2. **Interface Sob Demanda (`fastwallpaper.exe --ui`):**
   - Processo filho lancado pelo menu da bandeja.
   - Usa `egui` (`eframe`) para listar wallpapers locais e da Steam Workshop (`src/library/`), exibir miniaturas e editar `config.toml`.
   - Ao aplicar um wallpaper, envia o comando ao daemon (ou grava `config.toml` + sinaliza reload).
   - Ao fechar no `X`, o processo encerra imediatamente — `0 MB` residuais de UI.

## 2. Metas Quantitativas (Performance Gate)

| Cenario | RAM (Working Set) | CPU | dGPU NVIDIA (`nvidia-smi`) |
|---|---|---|---|
| Daemon ativo (1080p@30/60fps na iGPU) | `< 60 MB` (alvo `25-45 MB`) | `< 1,5%` | `0 MiB` (ausente) |
| Daemon pausado (bateria / fullscreen / lock) | `< 50 MB` | `~0%` | `0 MiB` (ausente) |
| Janela `--ui` fechada | `0 MB` (processo encerrado) | `0%` | `0 MiB` |

## 3. Roadmap Incremental (4 Milestones)

### Milestone 1 — Spike Win32 `WorkerW` + DXGI iGPU
- **Objetivo:** validar o encaixe atras dos icones no Windows 11 (incluindo builds 24H2 / 26xxx) sem dependencias de video.
- **Entregaveis:**
  - Enumeracao DXGI com `DXGI_GPU_PREFERENCE_MINIMUM_POWER` imprimindo o nome exato do adaptador iGPU (ex.: `Intel(R) Arc(TM) Graphics`).
  - Janela Win32 GDI solida encaixada atras dos icones no monitor principal.
  - Flags `--duration <segundos>` (padrao 8s) e tratamento de `Ctrl+C` com restauracao limpa do wallpaper.
- **Aceite:** visualmente atras dos icones, sem piscar, restauracao limpa ao sair e `0 MiB` na dGPU via `scripts/check-perf.ps1`.

### Milestone 2 — Motor de Video `libmpv` na iGPU
- **Objetivo:** reproduzir MP4, WebM, MKV e GIF em loop suave sem acordar a RTX.
- **Entregaveis:**
  - Wrapper FFI enxuto em `src/player/` usando `libloading` sobre `vendor/libmpv-2.dll`.
  - Opcoes criticas: `wid=<HWND>`, `vo=gpu`, `gpu-api=d3d11`, `d3d11-adapter=<iGPU DXGI>`, `hwdec=d3d11va`, `aid=no`, `loop-file=inf`, `demuxer-max-bytes=16MiB`, `cache=no`.
  - CLI de teste: `fastwallpaper.exe --video <caminho>`.
- **Aceite:** reproducao fluida em 1080p, RAM `< 60 MB`, CPU `< 1,5%`, `0 MiB` na dGPU.

### Milestone 3 — Guardiao Orientado a Eventos (Bateria & Oclusao)
- **Objetivo:** zerar consumo quando o wallpaper nao esta visivel ou na bateria.
- **Entregaveis:**
  - `WM_POWERBROADCAST` (`PBT_APMPOWERSTATUSCHANGE`): pausa na bateria (configuravel).
  - `SetWinEventHook` (`EVENT_SYSTEM_FOREGROUND`, `EVENT_OBJECT_LOCATIONCHANGE`): detecta janela maximizada/fullscreen no monitor alvo.
  - `WTSRegisterSessionNotification`: pausa ao bloquear a sessao (`Win + L`).
  - Pausa real via `mpv_set_property_string("pause", "yes")` / `"no"`.
- **Aceite:** CPU cai para `~0%` ao maximizar qualquer janela ou desconectar da tomada, retomando instantaneamente ao voltar para a area de trabalho.

### Milestone 4 — Bandeja, Biblioteca Steam Workshop e UI `egui`
- **Objetivo:** usabilidade completa no dia a dia.
- **Entregaveis:**
  - `config.toml` em `%APPDATA%/fastwallpaper/config.toml`.
  - Scanner de pastas locais + `steamapps/workshop/content/431960/*/project.json` filtrando `"type": "video"` (ignorando `"scene"` proprietario de forma limpa).
  - Icone na bandeja (`Pausar/Retomar`, `Escolher Wallpaper`, `Sair`).
  - Janela `fastwallpaper.exe --ui` em `egui` com grid de cards, preview estatico (`preview.jpg`/`preview.gif` da Workshop ou frame em cache) e checkboxes de pausa.

## 4. Limites Conhecidos
- Wallpapers do tipo `"scene"` da Steam Workshop usam formato proprietario `.pkg` e motor de shaders proprio do Wallpaper Engine; sao ignorados deliberadamente pelo scanner para manter o app simples e leve.
