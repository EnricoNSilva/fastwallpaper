---
name: rust-perf-gate
description: Use ao finalizar qualquer milestone ou otimizacao para validar compilacao limpa, RAM, CPU e ausencia da dGPU NVIDIA via scripts/check-perf.ps1.
---

# Skill: Rust Performance & Quality Gate

## Checklist Obrigatorio ao Fechar Cada Milestone
1. **Compilacao e Lint Compactos:**
   ```powershell
   cargo check --message-format=short
   cargo clippy --all-targets --message-format=short -- -D warnings
   ```
2. **Auditoria de `unsafe` e `unwrap`:**
   - Confirmar que nenhum `unsafe` vazou para fora de `src/shell/` ou `src/player/`.
   - Confirmar que nao ha `.unwrap()` em codigo de producao.
3. **Medicao Real no Windows (build `--release`):**
   - Compilar com `cargo build --release --message-format=short`.
   - Com o `fastwallpaper.exe` em execucao, rodar:
     ```powershell
     powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\check-perf.ps1
     ```
4. **Criterios de Aprovacao:**
   - **RAM (Working Set):** `< 60 MB` em execucao ativa (meta `25-45 MB`).
   - **dGPU (`nvidia-smi`):** `fastwallpaper.exe` **ausente** dos processos da RTX 4050 (`0 MiB`).
   - **CPU em pausa (M3+):** `~0%` delta de CPU ao longo de 5 segundos pausado.
   - **Shutdown limpo:** ao encerrar o processo, o papel de parede nativo do Windows retorna intacto.
