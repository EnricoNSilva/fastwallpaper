---
name: mpv-igpu-pipeline
description: Use ao implementar ou ajustar o wrapper FFI do libmpv-2.dll, selecao DXGI de iGPU (MINIMUM_POWER), flags de decodificacao D3D11VA e compatibilidade com MP4, WebM, MKV e GIF.
---

# Skill: libmpv iGPU Pipeline (`d3d11va`)

## Objetivo
Reproduzir videos e GIFs dentro do `HWND` do `WorkerW` usando **exclusivamente a iGPU** (Intel Arc) com decodificacao por hardware `d3d11va` e consumo minimo de RAM/CPU.

## Regras Tecnicas Obrigatorias
1. **Carregamento dinamico via `libloading` (sem `bindgen` nem `.lib`):**
   - Procurar `libmpv-2.dll` nesta ordem: ao lado do `fastwallpaper.exe`, depois em `./vendor/libmpv-2.dll`.
   - Bindar apenas as funcoes estritamente necessarias da C API (`mpv_create`, `mpv_set_option`, `mpv_set_option_string`, `mpv_initialize`, `mpv_command`, `mpv_set_property_string`, `mpv_wait_event`, `mpv_terminate_destroy`, `mpv_error_string`).
   - Retornar erro descritivo via `anyhow` se a DLL nao existir (explicando onde colocar `vendor/libmpv-2.dll`).
2. **Garantia de iGPU (nunca acordar a RTX 4050):**
   - Descobrir o nome exato do adaptador de menor consumo via DXGI (`IDXGIFactory6::EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_MINIMUM_POWER)` -> `DXGI_ADAPTER_DESC1::Description`).
   - Passar explicitamente `d3d11-adapter=<nome_exato_da_iGPU>` ao `libmpv` antes de `mpv_initialize`.
   - Nunca usar `gpu-api=opengl` ou `vulkan` como padrao no Windows hibrido se puder usar `gpu-api=d3d11` + `hwdec=d3d11va`.
3. **Flags obrigatorias de leveza do `libmpv`:**
   - `wid` = valor `isize`/`i64` do `HWND` da janela filha no `WorkerW`.
   - `vo=gpu`
   - `gpu-api=d3d11`
   - `hwdec=d3d11va` (com fallback seguro `d3d11va-copy` apenas se necessario).
   - `aid=no` (desliga trilha de audio — economiza threads e sessao de audio do Windows).
   - `sid=no` (desliga legendas).
   - `osc=no`, `osd-level=0`, `input-default-bindings=no`, `input-vo-keyboard=no` (zero HUD/input).
   - `loop-file=inf`
   - `cache=no` e `demuxer-max-bytes=16MiB` e `demuxer-max-back-bytes=4MiB` (trava o teto de RAM em arquivos grandes).
   - `keepaspect=no` ou `panscan=1.0` (preenche o monitor sem barras pretas mantendo proporcao via `panscan=1.0`).
   - `video-sync=audio` nao se aplica sem audio; deixar sincronizacao padrao de baixo overhead.
4. **Suporte a GIFs animados:**
   - O `libmpv`/FFmpeg decodifica `.gif` nativamente em loop com `loop-file=inf`.
   - Para GIFs pesados, manter `demuxer-max-bytes` limitado e garantir que `pause=yes` interrompa 100% do avanco de quadros.
5. **Encerramento limpo:**
   - Chamar `mpv_terminate_destroy` antes de destruir o `HWND` pai (ordem inversa de criacao evita crash na DLL ao sair).
