//! Milestone 2: Wrapper FFI dinamico (`libloading`) para `libmpv-2.dll` com `d3d11va` na iGPU.
//! Todo codigo `unsafe` de FFI do libmpv deve ficar isolado neste modulo.

use std::ffi::{c_char, c_double, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use libloading::Library;

/// Tipo opaco da C API do libmpv (`mpv_handle`).
#[repr(C)]
struct MpvHandle {
    _private: [u8; 0],
}

/// Estrutura parcial de evento conforme `mpv/client.h` (`mpv_event`).
#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

const MPV_FORMAT_INT64: c_int = 4;
const MPV_EVENT_NONE: c_int = 0;

type FnMpvCreate = unsafe extern "C" fn() -> *mut MpvHandle;
type FnMpvSetOption =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int;
type FnMpvSetOptionString =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int;
type FnMpvInitialize = unsafe extern "C" fn(*mut MpvHandle) -> c_int;
type FnMpvCommand = unsafe extern "C" fn(*mut MpvHandle, *const *const c_char) -> c_int;
type FnMpvSetPropertyString =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int;
type FnMpvWaitEvent = unsafe extern "C" fn(*mut MpvHandle, c_double) -> *mut MpvEvent;
type FnMpvTerminateDestroy = unsafe extern "C" fn(*mut MpvHandle);
type FnMpvErrorString = unsafe extern "C" fn(c_int) -> *const c_char;

struct MpvApi {
    mpv_create: FnMpvCreate,
    mpv_set_option: FnMpvSetOption,
    mpv_set_option_string: FnMpvSetOptionString,
    mpv_initialize: FnMpvInitialize,
    mpv_command: FnMpvCommand,
    mpv_set_property_string: FnMpvSetPropertyString,
    #[allow(dead_code)]
    mpv_wait_event: FnMpvWaitEvent,
    mpv_terminate_destroy: FnMpvTerminateDestroy,
    mpv_error_string: FnMpvErrorString,
}

impl MpvApi {
    /// Resolve os simbolos estritamente necessarios da C API do libmpv.
    ///
    /// # Safety
    /// A `Library` fornecida deve ser uma build valida da `libmpv-2.dll` (ABI x64 padrao).
    unsafe fn load(lib: &Library) -> Result<Self> {
        // SAFETY: Todos os simbolos seguem a assinatura documentada em `mpv/client.h`
        // e os ponteiros de funcao vivem apenas enquanto `Library` permanecer carregada.
        unsafe {
            Ok(Self {
                mpv_create: *lib
                    .get::<FnMpvCreate>(b"mpv_create\0")
                    .context("simbolo mpv_create ausente na libmpv-2.dll")?,
                mpv_set_option: *lib
                    .get::<FnMpvSetOption>(b"mpv_set_option\0")
                    .context("simbolo mpv_set_option ausente na libmpv-2.dll")?,
                mpv_set_option_string: *lib
                    .get::<FnMpvSetOptionString>(b"mpv_set_option_string\0")
                    .context("simbolo mpv_set_option_string ausente na libmpv-2.dll")?,
                mpv_initialize: *lib
                    .get::<FnMpvInitialize>(b"mpv_initialize\0")
                    .context("simbolo mpv_initialize ausente na libmpv-2.dll")?,
                mpv_command: *lib
                    .get::<FnMpvCommand>(b"mpv_command\0")
                    .context("simbolo mpv_command ausente na libmpv-2.dll")?,
                mpv_set_property_string: *lib
                    .get::<FnMpvSetPropertyString>(b"mpv_set_property_string\0")
                    .context("simbolo mpv_set_property_string ausente na libmpv-2.dll")?,
                mpv_wait_event: *lib
                    .get::<FnMpvWaitEvent>(b"mpv_wait_event\0")
                    .context("simbolo mpv_wait_event ausente na libmpv-2.dll")?,
                mpv_terminate_destroy: *lib
                    .get::<FnMpvTerminateDestroy>(b"mpv_terminate_destroy\0")
                    .context("simbolo mpv_terminate_destroy ausente na libmpv-2.dll")?,
                mpv_error_string: *lib
                    .get::<FnMpvErrorString>(b"mpv_error_string\0")
                    .context("simbolo mpv_error_string ausente na libmpv-2.dll")?,
            })
        }
    }
}

/// Player `libmpv` acoplado ao `HWND` do desktop com decodificacao `d3d11va` na iGPU.
pub struct MpvPlayer {
    handle: *mut MpvHandle,
    api: MpvApi,
    is_paused: bool,
    current_file: Option<PathBuf>,
    // Mantem a DLL carregada durante todo o ciclo de vida e depois do `mpv_terminate_destroy` no Drop.
    _library: Library,
}

impl MpvPlayer {
    /// Carrega `libmpv-2.dll`, configura opcoes de iGPU/baixa RAM e inicializa no `wid` informado.
    pub fn new(wid_hwnd: isize, igpu_adapter_name: &str) -> Result<Self> {
        let dll_path = locate_libmpv_dll()?;
        println!("[mpv] Carregando {}", dll_path.display());

        // SAFETY: `dll_path` aponta para `libmpv-2.dll` existente no disco; a `Library` e mantida viva em `_library`.
        let library = unsafe {
            Library::new(&dll_path).with_context(|| {
                format!(
                    "falha ao carregar '{}' via libloading (verifique arquitetura x64 e dependencias)",
                    dll_path.display()
                )
            })?
        };

        // SAFETY: `library` acabou de ser carregada com sucesso como `libmpv-2.dll`.
        let api = unsafe { MpvApi::load(&library)? };

        // SAFETY: `mpv_create` nao recebe parametros e retorna handle valido ou null.
        let handle = unsafe { (api.mpv_create)() };
        if handle.is_null() {
            return Err(anyhow!("mpv_create retornou ponteiro nulo"));
        }

        let mut player = Self {
            handle,
            api,
            is_paused: false,
            current_file: None,
            _library: library,
        };

        // Vincula a saida de video diretamente ao HWND hospedeiro (antes de mpv_initialize).
        let mut wid_i64 = wid_hwnd as i64;
        player.set_option_int64("wid", &mut wid_i64)?;

        // Flags obrigatorias de iGPU e orcamento enxuto de RAM/CPU.
        let required_options: &[(&str, &str)] = &[
            ("vo", "gpu"),
            ("gpu-api", "d3d11"),
            ("d3d11-adapter", igpu_adapter_name),
            ("hwdec", "d3d11va"),
            ("aid", "no"),
            ("sid", "no"),
            ("osc", "no"),
            ("osd-level", "0"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("loop-file", "inf"),
            ("cache", "no"),
            ("demuxer-max-bytes", "8MiB"),
            ("demuxer-max-back-bytes", "2MiB"),
            ("panscan", "1.0"),
            ("idle", "yes"),
            ("keep-open", "yes"),
            ("terminal", "no"),
            ("msg-level", "all=warn"),
        ];

        for &(name, value) in required_options {
            player.set_option_string(name, value)?;
        }

        // Otimizacoes best-effort de VRAM compartilhada (iGPU) e RAM (single-pass rgba8,
        // swapchain-depth=1, flip model, pool enxuto de frames d3d11va e Lua/autoload desligados).
        // Ignora silenciosamente caso alguma flag mude em versoes futuras da libmpv-2.dll.
        let low_mem_options: &[(&str, &str)] = &[
            ("scale", "bilinear"),
            ("cscale", "bilinear"),
            ("dscale", "bilinear"),
            ("dither", "no"),
            ("correct-downscaling", "no"),
            ("linear-downscaling", "no"),
            ("sigmoid-upscaling", "no"),
            ("hdr-compute-peak", "no"),
            ("fbo-format", "rgba8"),
            ("swapchain-depth", "1"),
            ("d3d11-flip", "yes"),
            ("hwdec-extra-frames", "2"),
            ("vd-lavc-threads", "2"),
            ("demuxer-readahead-secs", "1"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("sub-auto", "no"),
            ("audio-file-auto", "no"),
            ("gpu-shader-cache", "yes"),
        ];

        for &(name, value) in low_mem_options {
            let _ = player.set_option_string(name, value);
        }

        // SAFETY: `player.handle` e valido e todas as opcoes pre-init ja foram aplicadas.
        let init_status = unsafe { (player.api.mpv_initialize)(player.handle) };
        player.check_status(init_status, "mpv_initialize")?;

        println!(
            "[mpv] Inicializado | d3d11-adapter='{}' | hwdec=d3d11va | wid=0x{:X}",
            igpu_adapter_name, wid_hwnd as usize
        );

        Ok(player)
    }

    /// Carrega ou troca ao vivo um arquivo de video (`MP4`, `WebM`, `MKV`) ou `GIF` em loop
    /// infinito usando `["loadfile", <path>, "replace"]` sem recriar o player nem o `WorkerW`.
    pub fn load_file(&mut self, path: &Path) -> Result<()> {
        if !path.is_file() {
            return Err(anyhow!(
                "arquivo de midia nao encontrado: '{}'",
                path.display()
            ));
        }

        let path_str = path
            .to_str()
            .ok_or_else(|| anyhow!("caminho de arquivo contem bytes UTF-8 invalidos"))?;

        let cmd = CString::new("loadfile").context("falha ao criar CString 'loadfile'")?;
        let arg_path = CString::new(path_str).context("caminho do arquivo contem byte NUL")?;
        let mode = CString::new("replace").context("falha ao criar CString 'replace'")?;

        let args: [*const c_char; 4] = [
            cmd.as_ptr(),
            arg_path.as_ptr(),
            mode.as_ptr(),
            std::ptr::null(),
        ];

        // SAFETY: `self.handle` e valido e `args` e terminado em NULL com CStrings vivas nesta chamada.
        let status = unsafe { (self.api.mpv_command)(self.handle, args.as_ptr()) };
        self.check_status(status, "mpv_command(loadfile)")?;
        self.current_file = Some(path.to_path_buf());

        println!("[mpv] Carregando midia: {}", path.display());
        Ok(())
    }

    /// Interrompe a reproducao atual e limpa `current_file` mantendo a instancia viva.
    pub fn stop(&mut self) -> Result<()> {
        let cmd = CString::new("stop").context("falha ao criar CString 'stop'")?;
        let args: [*const c_char; 2] = [cmd.as_ptr(), std::ptr::null()];

        // SAFETY: `self.handle` e valido e `args` e terminado em NULL.
        let status = unsafe { (self.api.mpv_command)(self.handle, args.as_ptr()) };
        self.check_status(status, "mpv_command(stop)")?;
        self.current_file = None;
        Ok(())
    }

    /// Retorna o caminho do arquivo atualmente carregado no player.
    pub fn current_file(&self) -> Option<&Path> {
        self.current_file.as_deref()
    }

    /// Pausa ou retoma a decodificacao real (`pause=yes`/`no`) sem busy-wait,
    /// enviando comando ao `libmpv` somente quando o estado efetivo mudar.
    pub fn set_paused(&mut self, paused: bool) -> Result<()> {
        if self.is_paused == paused {
            return Ok(());
        }

        let name = CString::new("pause").context("falha ao criar CString 'pause'")?;
        let value = CString::new(if paused { "yes" } else { "no" })
            .context("falha ao criar CString de pausa")?;

        // SAFETY: `self.handle` e valido e `name`/`value` sao CStrings validas durante a chamada.
        let status = unsafe {
            (self.api.mpv_set_property_string)(self.handle, name.as_ptr(), value.as_ptr())
        };
        self.check_status(status, "mpv_set_property_string(pause)")?;
        self.is_paused = paused;
        Ok(())
    }

    /// Retorna o ultimo estado efetivo de pausa aplicado no `libmpv`.
    #[allow(dead_code)]
    pub fn is_paused(&self) -> bool {
        self.is_paused
    }

    /// Drena eventos pendentes sem bloquear (util para diagnostico e integracao no M3/M4).
    #[allow(dead_code)]
    pub fn drain_events(&self) -> Vec<(c_int, c_int)> {
        let mut events = Vec::new();
        loop {
            // SAFETY: `self.handle` e valido e timeout 0.0 garante retorno imediato sem bloquear.
            let ev_ptr = unsafe { (self.api.mpv_wait_event)(self.handle, 0.0) };
            if ev_ptr.is_null() {
                break;
            }
            // SAFETY: `mpv_wait_event` retorna ponteiro valido ate a proxima chamada na mesma instancia.
            let (event_id, error) = unsafe { ((*ev_ptr).event_id, (*ev_ptr).error) };
            if event_id == MPV_EVENT_NONE {
                break;
            }
            events.push((event_id, error));
        }
        events
    }

    fn set_option_int64(&mut self, name: &str, value: &mut i64) -> Result<()> {
        let c_name = CString::new(name)
            .with_context(|| format!("nome de opcao contem byte NUL: '{}'", name))?;
        // SAFETY: `self.handle` e valido; `value` aponta para `i64` valido durante `mpv_set_option`.
        let status = unsafe {
            (self.api.mpv_set_option)(
                self.handle,
                c_name.as_ptr(),
                MPV_FORMAT_INT64,
                (value as *mut i64).cast::<c_void>(),
            )
        };
        self.check_status(status, &format!("mpv_set_option({})", name))
    }

    fn set_option_string(&self, name: &str, value: &str) -> Result<()> {
        let c_name = CString::new(name)
            .with_context(|| format!("nome de opcao contem byte NUL: '{}'", name))?;
        let c_value = CString::new(value)
            .with_context(|| format!("valor da opcao '{}' contem byte NUL", name))?;
        // SAFETY: `self.handle` e valido e ambas as CStrings permanecem vivas durante a chamada.
        let status = unsafe {
            (self.api.mpv_set_option_string)(self.handle, c_name.as_ptr(), c_value.as_ptr())
        };
        self.check_status(status, &format!("mpv_set_option_string({})", name))
    }

    fn check_status(&self, status: c_int, context_label: &str) -> Result<()> {
        if status >= 0 {
            return Ok(());
        }
        // SAFETY: `mpv_error_string` retorna string C estatica legivel para qualquer codigo de erro.
        let err_msg = unsafe {
            let ptr = (self.api.mpv_error_string)(status);
            if ptr.is_null() {
                String::from("erro desconhecido")
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        };
        Err(anyhow!("{} falhou (codigo {}): {}", context_label, status, err_msg))
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` e valido e `_library` ainda nao foi descarregada (ordem de campos).
            unsafe {
                (self.api.mpv_terminate_destroy)(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

/// Procura `libmpv-2.dll` primeiro ao lado do executavel, depois em `./vendor/libmpv-2.dll`.
pub fn locate_libmpv_dll() -> Result<PathBuf> {
    let mut candidates = Vec::new();

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            candidates.push(exe_dir.join("libmpv-2.dll"));
        }
    }

    candidates.push(PathBuf::from("vendor").join("libmpv-2.dll"));

    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }

    let searched = candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(" | ");

    Err(anyhow!(
        "libmpv-2.dll nao encontrada (locais verificados: {}). Baixe o build x64 (mpv-dev-x86_64 do shinchiro) e coloque a DLL em ./vendor/libmpv-2.dll ou ao lado do fastwallpaper.exe.",
        searched
    ))
}
