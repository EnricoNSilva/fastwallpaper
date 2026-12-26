# Pasta `vendor/` (DLLs Nativas Locais)

Esta pasta guarda binarios nativos ignorados pelo Git (`*.dll` esta no `.gitignore`).

## A partir do Milestone 2 (`libmpv`)
1. Baixe a build oficial x86_64 mais recente de **`mpv-dev-x86_64-*.7z`** (builds do `shinchiro` no GitHub/SourceForge).
2. Extraia apenas o arquivo **`libmpv-2.dll`** para esta pasta:
   ```text
   fastwallpaper/vendor/libmpv-2.dll
   ```
3. O `fastwallpaper` carregara a DLL dinamicamente via `libloading` sem precisar de `bindgen`, Clang ou arquivos `.lib`.
