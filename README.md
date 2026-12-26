# fastwallpaper

Gerenciador de papel de parede animado ultraleve em **Rust** para Windows 11, focado em baixo uso de RAM, baixo consumo de CPU e **zero acordar da GPU dedicada (dGPU)** em notebooks hibridos.

## Filosofia
- **Daemon minimo:** apenas `Win32 WorkerW` + `libmpv` (`d3d11va` na iGPU) + icone na bandeja.
- **Interface descartavel (`--ui`):** a janela `egui` roda em um processo separado e fecha completamente da memoria ao clicar no `X`.
- **Compativel com a Steam Workshop:** le diretamente os wallpapers de tipo `"video"` da pasta `steamapps/workshop/content/431960/`.

## Estrutura do Repositorio
```text
fastwallpaper/
├── GEMINI.md                     # Regras permanentes do agente e orcamento de performance
├── Cargo.toml                    # Manifesto Rust (inicia enxuto para o M1)
├── docs/ARCHITECTURE.md          # Arquitetura, IPC e plano dos 4 milestones
├── scripts/check-perf.ps1        # Medicao de RAM, CPU e validacao 0 MiB na dGPU (nvidia-smi)
├── vendor/                       # Coloque aqui a libmpv-2.dll (x86_64) a partir do M2
├── .agent/skills/                # 4 Agent Skills sob demanda para o Antigravity
└── src/                          # Modulos Rust (stubs compilaveis prontos para M1 -> M4)
```

## Proximos Passos no Antigravity
1. Desative MCPs desnecessarios neste workspace (Gemini Docs, Chrome DevTools/Playwright, Drive).
2. Abra a pasta `fastwallpaper` no Antigravity.
3. Valide o scaffold com:
   ```powershell
   cargo check --message-format=short
   ```
4. Peca ao Antigravity para implementar o **Milestone 1** seguindo `GEMINI.md` e `.agent/skills/win32-workerw-shell/SKILL.md`.
5. Antes do **Milestone 2**, baixe a `libmpv-2.dll` (x86_64) das builds oficiais do `shinchiro` e coloque em `vendor/libmpv-2.dll` (veja `vendor/README.md`).
