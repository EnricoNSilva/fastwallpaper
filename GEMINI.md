# fastwallpaper — Regras do Workspace

Projeto em Rust (Windows 11 x64): papel de parede animado ultraleve com **Win32 WorkerW**, **`libmpv` (`d3d11va` na iGPU)** e **`egui` sob demanda**.

## Arquitetura Inegociavel (Binario Unico, 2 Modos)
- **Modo padrao (`fastwallpaper.exe`):** daemon residente enxuto (`WorkerW` + `libmpv` + bandeja). Sem WebView, sem Electron e sem janela `egui` viva em segundo plano.
- **Modo interface (`fastwallpaper.exe --ui`):** processo filho efemero em `egui` aberto a partir da bandeja. Ao clicar no `X`, o processo encerra e devolve 100% da RAM/VRAM de fontes e thumbnails ao Windows.

## Orcamento Rigido de Performance (Criterio de Aceite)
- **Daemon rodando video 1080p:** RAM `< 60 MB` (meta ideal `25-45 MB`), CPU `< 1,5%`.
- **dGPU NVIDIA (`nvidia-smi`):** obrigatoriamente **`0 MiB`** e `fastwallpaper.exe` ausente da lista de processos da dGPU (sempre na iGPU via DXGI `MINIMUM_POWER`).
- **Pausado (bateria, tela cheia/maximizada ou tela bloqueada):** CPU `~0%` com pausa real de decodificacao (`mpv pause=yes`), zero *busy-wait*.

## Regras de Codigo e Seguranca
- **Zero `.unwrap()` / `.expect()`** em caminhos de producao: usar `anyhow::Result` / `thiserror`.
- **Isolamento de `unsafe`:** permitido exclusivamente em `src/shell/` (Win32/DXGI), `src/player/` (FFI `libloading` do `libmpv`) e `src/guard/` (eventos/hooks Win32 de energia, sessao e oclusao, mantendo `PauseReasons` puro sem FFI). Toda funcao/bloco `unsafe` deve ter comentario `// SAFETY:`.
- **Limpeza garantida:** ao sair (Ctrl+C, bandeja ou panic), restaurar o desktop normalmente para nao deixar tela preta.
- **Planejamento antes de editar `unsafe`:** apresentar mini-plano de 3-5 linhas antes de alterar codigo Win32/FFI.

## Economia de Cota no Antigravity
- **Progressive Disclosure:** carregue apenas a skill relevante em `.agent/skills/` antes de mexer naquela camada (`win32-workerw-shell`, `mpv-igpu-pipeline`, `power-occlusion-guard`, `rust-perf-gate`).
- **Leitura fatiada:** use faixas de linha ao inspecionar arquivos; nunca despeje logs extensos no contexto.
- **Compilacao compacta:** use sempre `cargo check --message-format=short` e `cargo clippy --message-format=short`.
- **Uso de `/swarm`:** somente em modulos desacoplados (ex.: scanner Steam vs. config TOML); **nunca** em codigo Win32/FFI acoplado.
- **Rate-limit (`429`):** pausar e reportar ao usuario sem retries automaticos em cascata.

## Estado Atual dos Milestones
- [x] **M1:** Spike Win32 `WorkerW` + deteccao DXGI `MINIMUM_POWER` (prova visual + `0 MiB` na dGPU)
- [x] **M2:** Wrapper `libloading` para `libmpv-2.dll` (`d3d11va` na iGPU + MP4/WebM/GIF)
- [ ] **M3:** Guardiao *event-driven* (bateria AC/DC, fullscreen/maximizado, lock screen)
- [ ] **M4:** Bandeja (`tray-icon`) + config TOML/IPC + scanner local/Steam Workshop (`431960`) + janela `--ui` (`egui`)
