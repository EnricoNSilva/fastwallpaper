//! Milestone 1: Integracao Win32 Progman -> WorkerW e selecao DXGI MINIMUM_POWER.
//! Todo codigo `unsafe` de janela/desktop deve ficar isolado neste modulo.

pub mod autostart;

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, BOOL, COLORREF, ERROR_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND,
    LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory6, DXGI_GPU_PREFERENCE_MINIMUM_POWER,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, UpdateWindow,
    HBRUSH, HGDIOBJ, PAINTSTRUCT,
};
use windows::Win32::System::Console::{
    AttachConsole, SetConsoleCtrlHandler, ATTACH_PARENT_PROCESS, CTRL_BREAK_EVENT,
    CTRL_CLOSE_EVENT, CTRL_C_EVENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowExW,
    FindWindowW, GetClassNameW, GetMessageW, GetSystemMetrics, GetWindow, GetWindowLongW,
    GetWindowRect, IsWindowVisible, KillTimer, PostMessageW, PostQuitMessage, RegisterClassExW,
    SendMessageTimeoutW, SetLayeredWindowAttributes, SetParent, SetTimer, SetWindowLongW,
    SetWindowPos, SystemParametersInfoW, TranslateMessage, UnregisterClassW, GWL_EXSTYLE,
    GWL_STYLE, GW_CHILD, GW_HWNDNEXT, HWND_BOTTOM, LWA_ALPHA, MSG, SMTO_NORMAL,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SPIF_SENDCHANGE, SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
    WS_VISIBLE,
};

const HOST_CLASS_NAME: PCWSTR = w!("FastWallpaperHostWindow");
const DAEMON_MUTEX_NAME: PCWSTR = w!("Local\\FastWallpaperDaemonMutex");
const TIMER_DURATION_ID: usize = 1;
const TIMER_TRIM_WS_ID: usize = 2;
const TRIM_WS_DELAY_MS: u32 = 1200;
/// Cor escura GDI (RGB 18, 24, 30 em formato 0x00BBGGRR) para validacao visual do Milestone 1.
const DARK_BG_COLOR: COLORREF = COLORREF(0x001E_1812);

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static ACTIVE_HOST_HWND: AtomicIsize = AtomicIsize::new(0);

/// Trava RAII de instancia unica via Named Mutex (`Local\FastWallpaperDaemonMutex`).
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: `self.handle` foi criado por `CreateMutexW` e pertence exclusivamente a esta struct.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Tenta adquirir o mutex de instancia unica do daemon.
/// Retorna `Ok(Some(guard))` se esta e a primeira instancia, ou `Ok(None)` se outro daemon ja existe.
pub fn acquire_single_instance() -> Result<Option<SingleInstanceGuard>> {
    // SAFETY: `DAEMON_MUTEX_NAME` e um PCWSTR estatico terminado em NUL; `bInitialOwner = false`.
    let handle = unsafe {
        CreateMutexW(None, false, DAEMON_MUTEX_NAME)
            .context("falha ao criar mutex de instancia unica Local\\FastWallpaperDaemonMutex")?
    };

    // SAFETY: Consulta `GetLastError` imediatamente apos `CreateMutexW` na mesma thread.
    let last_error = unsafe { GetLastError() };
    if last_error == ERROR_ALREADY_EXISTS {
        // SAFETY: Fecha o handle duplicado antes de retornar `None`.
        unsafe {
            let _ = CloseHandle(handle);
        }
        return Ok(None);
    }

    Ok(Some(SingleInstanceGuard { handle }))
}

/// Anexa ao console do terminal pai (build release sem console) para exibir saida de `--list`/`--reload`.
pub fn attach_parent_console() {
    // SAFETY: Apenas anexa ao console do processo pai se existir; falha e ignorada (ex.: aberto pela bandeja).
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// Solicita encerramento limpo do loop `GetMessageW` da janela hospedeira (ex.: item Sair da bandeja).
pub fn request_quit() {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    let raw_hwnd = ACTIVE_HOST_HWND.load(Ordering::SeqCst);
    if raw_hwnd != 0 {
        let hwnd = HWND(raw_hwnd as *mut c_void);
        // SAFETY: `PostMessageW` enfileira `WM_CLOSE` sem bloquear para encerrar o loop principal.
        unsafe {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

#[derive(Debug, Clone)]
pub struct GpuAdapterInfo {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_vram_mb: u64,
}

#[derive(Debug, Clone, Copy)]
enum AttachStrategy {
    ClassicSiblingWorkerW,
    RaisedDesktopProgmanBehindDefView,
}

impl AttachStrategy {
    fn label(self) -> &'static str {
        match self {
            Self::ClassicSiblingWorkerW => "Estrategia A (WorkerW irmao classico)",
            Self::RaisedDesktopProgmanBehindDefView => {
                "Estrategia B (Win11 24H2+ Raised Desktop: Progman atras de SHELLDLL_DefView)"
            }
        }
    }

    fn needs_layered_surface(self) -> bool {
        matches!(self, Self::RaisedDesktopProgmanBehindDefView)
    }
}

#[derive(Debug)]
struct HostTarget {
    strategy: AttachStrategy,
    progman: HWND,
    defview: Option<HWND>,
    parent: HWND,
    insert_after: Option<HWND>,
}

/// Configura Per-Monitor DPI Awareness v2 antes de consultar metricas ou criar janelas.
pub fn enable_dpi_awareness() -> Result<()> {
    // SAFETY: Chamada de processo sem ponteiros mutaveis; segura no inicio da thread principal.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .context("falha ao ativar DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2")?;
    }
    Ok(())
}

/// Enumera o adaptador preferencial de menor consumo (iGPU) via DXGI 1.6.
pub fn select_minimum_power_gpu() -> Result<GpuAdapterInfo> {
    // SAFETY: CreateDXGIFactory1 e EnumAdapterByGpuPreference sao chamadas COM padrao do DXGI;
    // os wrappers do crate `windows` gerenciam AddRef/Release automaticamente.
    let desc = unsafe {
        let factory: IDXGIFactory6 =
            CreateDXGIFactory1().context("falha ao criar IDXGIFactory6")?;
        let adapter: IDXGIAdapter1 = factory
            .EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_MINIMUM_POWER)
            .context("falha ao enumerar adaptador DXGI MINIMUM_POWER")?;
        adapter
            .GetDesc1()
            .context("falha ao obter DXGI_ADAPTER_DESC1")?
    };

    let len = desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.Description.len());
    let name = String::from_utf16_lossy(&desc.Description[..len]);

    Ok(GpuAdapterInfo {
        name,
        vendor_id: desc.VendorId,
        device_id: desc.DeviceId,
        dedicated_vram_mb: (desc.DedicatedVideoMemory as u64) / (1024 * 1024),
    })
}

/// Janela Win32 hospedeira encaixada atras dos icones da area de trabalho.
pub struct DesktopHost {
    hwnd: HWND,
    parent: HWND,
    progman: HWND,
    hinstance: HINSTANCE,
    bg_brush: HBRUSH,
}

impl DesktopHost {
    /// Descobre o container do desktop (`Progman`/`WorkerW`) e cria a janela GDI escura.
    pub fn create() -> Result<Self> {
        let target = discover_desktop_host()?;
        println!(
            "[shell] {} | Progman=0x{:X} | Parent=0x{:X} | DefView=0x{:X}",
            target.strategy.label(),
            target.progman.0 as usize,
            target.parent.0 as usize,
            target.defview.map_or(0, |h| h.0 as usize),
        );

        // SAFETY: GetModuleHandleW(None) retorna o HMODULE do executavel atual, valido enquanto o processo existir.
        let hinstance: HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .context("falha ao obter HMODULE do processo atual")?
                .into()
        };

        // SAFETY: CreateSolidBrush aloca um HBRUSH GDI liberado no Drop ou em caso de erro abaixo.
        let bg_brush = unsafe { CreateSolidBrush(DARK_BG_COLOR) };
        if bg_brush.is_invalid() {
            return Err(anyhow!("falha ao criar brush GDI de fundo"));
        }

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: hinstance,
            hbrBackground: bg_brush,
            lpszClassName: HOST_CLASS_NAME,
            ..Default::default()
        };

        // SAFETY: `wc` possui ponteiro estatico `HOST_CLASS_NAME` e `wnd_proc` com ABI system valida.
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            // SAFETY: `bg_brush` foi criado com sucesso acima e nao foi transferido a nenhuma janela.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(bg_brush.0));
            }
            return Err(anyhow!(
                "falha ao registrar classe de janela FastWallpaperHostWindow"
            ));
        }

        let (x, y, width, height) = compute_host_bounds(target.parent)?;
        println!(
            "[shell] Geometria relativa ao parent: x={}, y={}, {}x{}",
            x, y, width, height
        );

        let layered = target.strategy.needs_layered_surface();
        let mut ex_style = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let (style, initial_parent) = if layered {
            // No Win11 24H2+ (Progman cross-process com WS_EX_NOREDIRECTIONBITMAP),
            // criar como WS_POPUP + WS_EX_LAYERED e aplicar SetParent depois evita falha do CreateWindowExW.
            ex_style |= WS_EX_LAYERED;
            (WS_POPUP | WS_CLIPSIBLINGS | WS_CLIPCHILDREN, HWND::default())
        } else {
            (
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                target.parent,
            )
        };

        // SAFETY: Classe registrada acima; `initial_parent` e nulo (top-level temporario) ou HWND valido do shell.
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                HOST_CLASS_NAME,
                w!("fastwallpaper"),
                style,
                x,
                y,
                width,
                height,
                initial_parent,
                None,
                hinstance,
                None,
            )
        };

        let hwnd = match hwnd {
            Ok(h) if !h.is_invalid() => h,
            Ok(_) => {
                cleanup_class_and_brush(hinstance, bg_brush);
                return Err(anyhow!("CreateWindowExW retornou HWND invalido"));
            }
            Err(err) => {
                cleanup_class_and_brush(hinstance, bg_brush);
                return Err(err).context("falha ao criar janela hospedeira Win32");
            }
        };

        if layered {
            // SAFETY: `hwnd` foi criado com WS_EX_LAYERED nesta thread. No Win11 24H2/26H2
            // (Progman com WS_EX_NOREDIRECTIONBITMAP), `SetLayeredWindowAttributes` deve ser
            // chamado APOS `SetParent` e a conversao para `WS_CHILD` para que o DWM mantenha
            // a superficie layered filha valida (confirmado via PW_RENDERFULLCONTENT).
            let attach_res: Result<()> = unsafe {
                SetParent(hwnd, target.parent)
                    .context("falha ao anexar janela hospedeira ao Progman via SetParent")?;
                let cur_style = GetWindowLongW(hwnd, GWL_STYLE);
                let new_style =
                    (cur_style & !(WS_POPUP.0 as i32)) | (WS_CHILD.0 | WS_VISIBLE.0) as i32;
                let _ = SetWindowLongW(hwnd, GWL_STYLE, new_style);
                SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)
                    .context("falha ao configurar opacidade WS_EX_LAYERED da janela hospedeira")?;
                Ok(())
            };
            if let Err(err) = attach_res {
                // SAFETY: `hwnd` foi criado com sucesso acima e precisa ser destruido em caso de erro.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                cleanup_class_and_brush(hinstance, bg_brush);
                return Err(err);
            }
        }

        let insert_after = target.insert_after.unwrap_or(HWND_BOTTOM);
        let swp_flags = if layered {
            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_SHOWWINDOW
        } else {
            SWP_NOACTIVATE | SWP_SHOWWINDOW
        };
        // SAFETY: `hwnd` e um HWND recem-criado nesta thread; posiciona atras dos icones sem ativar foco.
        unsafe {
            SetWindowPos(hwnd, insert_after, x, y, width, height, swp_flags)
                .context("falha ao posicionar janela hospedeira na Z-order do desktop")?;
            let _ = InvalidateRect(hwnd, None, true);
            let _ = UpdateWindow(hwnd);
        }

        log_children_z_order(target.parent);

        ACTIVE_HOST_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        Ok(Self {
            hwnd,
            parent: target.parent,
            progman: target.progman,
            hinstance,
            bg_brush,
        })
    }

    /// Retorna o valor bruto do HWND hospedeiro para acoplar o `wid` do libmpv.
    pub fn hwnd_raw(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// Reagenda o trim one-shot de paginas frias (util ao carregar `libmpv` sob demanda no reload).
    pub fn schedule_working_set_trim(&self) {
        // SAFETY: `self.hwnd` pertence a thread atual; o timer e encerrado ao disparar ou no Drop.
        unsafe {
            let _ = SetTimer(self.hwnd, TIMER_TRIM_WS_ID, TRIM_WS_DELAY_MS, None);
        }
    }

    /// Executa o loop `GetMessageW` invocando `on_dispatch` apos cada mensagem processada.
    /// Se `duration` for `None`, permanece residente ate receber `Sair` na bandeja ou `Ctrl+C`.
    pub fn run_event_loop_with_hook<F>(
        &self,
        duration: Option<Duration>,
        mut on_dispatch: F,
    ) -> Result<()>
    where
        F: FnMut(),
    {
        STOP_REQUESTED.store(false, Ordering::SeqCst);

        // SAFETY: `console_ctrl_handler` tem assinatura Win32 valida e usa apenas atomics + PostMessageW.
        unsafe {
            SetConsoleCtrlHandler(Some(console_ctrl_handler), true)
                .context("falha ao registrar handler de Ctrl+C")?;
        }

        if let Some(dur) = duration {
            let duration_ms = u32::try_from(dur.as_millis()).unwrap_or(u32::MAX).max(1);
            // SAFETY: `self.hwnd` pertence a thread atual; o timer e encerrado no WM_TIMER ou Drop.
            let timer = unsafe { SetTimer(self.hwnd, TIMER_DURATION_ID, duration_ms, None) };
            if timer == 0 {
                return Err(anyhow!("falha ao agendar timer de duracao da janela"));
            }
        }

        self.schedule_working_set_trim();

        let mut msg = MSG::default();
        loop {
            // SAFETY: GetMessageW bloqueia sem busy-wait aguardando mensagens de todas as janelas da thread atual.
            let status = unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) };
            if status.0 <= 0 {
                break;
            }
            // SAFETY: `msg` foi preenchido com sucesso por GetMessageW.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            on_dispatch();
        }

        // SAFETY: Remove o handler antes de retornar para evitar callbacks apos o encerramento.
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), false);
        }

        Ok(())
    }
}

impl Drop for DesktopHost {
    fn drop(&mut self) {
        ACTIVE_HOST_HWND.store(0, Ordering::SeqCst);

        // SAFETY: `self.hwnd` pertence a esta instancia e ainda e valido ate DestroyWindow.
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_TRIM_WS_ID);
            let _ = KillTimer(self.hwnd, TIMER_DURATION_ID);
            let _ = DestroyWindow(self.hwnd);
        }

        cleanup_class_and_brush(self.hinstance, self.bg_brush);
        restore_desktop_wallpaper(self.parent, self.progman);
    }
}

fn cleanup_class_and_brush(hinstance: HINSTANCE, bg_brush: HBRUSH) {
    // SAFETY: Chamado apenas apos destruir a janela (ou falha na criacao), liberando classe e brush GDI.
    unsafe {
        let _ = UnregisterClassW(HOST_CLASS_NAME, hinstance);
        let _ = DeleteObject(HGDIOBJ(bg_brush.0));
    }
}

fn compute_host_bounds(parent: HWND) -> Result<(i32, i32, i32, i32)> {
    // SAFETY: GetSystemMetrics e GetWindowRect apenas consultam coordenadas de tela/janela.
    let (vx, vy, vw, vh, parent_rect) = unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let mut rect = RECT::default();
        GetWindowRect(parent, &mut rect)
            .context("falha ao obter retangulo do parent WorkerW/Progman")?;
        (vx, vy, vw, vh, rect)
    };

    if vw <= 0 || vh <= 0 {
        return Err(anyhow!(
            "dimensoes invalidas do desktop virtual: {}x{}",
            vw,
            vh
        ));
    }

    Ok((vx - parent_rect.left, vy - parent_rect.top, vw, vh))
}

#[derive(Default)]
struct EnumState {
    defview: Option<HWND>,
    sibling_workerw: Option<HWND>,
}

fn discover_desktop_host() -> Result<HostTarget> {
    // SAFETY: FindWindowW consulta a janela top-level Progman do Explorer.
    let progman = unsafe {
        FindWindowW(w!("Progman"), PCWSTR::null())
            .context("janela Progman nao encontrada (Explorer em execucao?)")?
    };

    // SAFETY: GetWindowLongW apenas le flags estendidas da janela Progman.
    let progman_ex_style = unsafe { GetWindowLongW(progman, GWL_EXSTYLE) } as u32;
    let is_raised_desktop = (progman_ex_style & WS_EX_NOREDIRECTIONBITMAP.0) != 0;

    // Dispara a criacao/separacao do WorkerW (0x052C).
    let mut msg_result: usize = 0;
    // SAFETY: SendMessageTimeoutW com timeout de 1s evita travar caso o shell esteja ocupado.
    unsafe {
        let _ = SendMessageTimeoutW(
            progman,
            0x052C,
            WPARAM(0x0D),
            LPARAM(0x01),
            SMTO_NORMAL,
            1000,
            Some(&mut msg_result),
        );
    }

    // No Win11 24H2 / 26H2 (Raised Desktop: Progman com WS_EX_NOREDIRECTIONBITMAP),
    // SHELLDLL_DefView e WorkerW sao filhos diretos de Progman; usar Estrategia B direto
    // evita anexar em algum WorkerW top-level oculto de sistema (ex.: 129x36).
    if is_raised_desktop {
        // SAFETY: Busca SHELLDLL_DefView como filho direto de Progman.
        let defview = unsafe {
            FindWindowExW(
                progman,
                HWND::default(),
                w!("SHELLDLL_DefView"),
                PCWSTR::null(),
            )
            .ok()
        }
        .filter(|h| !h.is_invalid());

        println!(
            "[shell] Raised Desktop detectado (Progman exstyle=0x{:X})",
            progman_ex_style
        );

        return Ok(HostTarget {
            strategy: AttachStrategy::RaisedDesktopProgmanBehindDefView,
            progman,
            defview,
            parent: progman,
            insert_after: defview,
        });
    }

    let mut state = EnumState::default();
    // SAFETY: `state` vive na stack durante toda a execucao sincrona de EnumWindows.
    unsafe {
        let _ = EnumWindows(
            Some(enum_windows_proc),
            LPARAM((&mut state as *mut EnumState) as isize),
        );
    }

    // Se ainda nao encontrou WorkerW irmao valido, tenta o disparo classico 0x052C (0, 0).
    if state.sibling_workerw.is_none() {
        // SAFETY: Mesma chamada com timeout para garantir compatibilidade com builds anteriores.
        unsafe {
            let _ = SendMessageTimeoutW(
                progman,
                0x052C,
                WPARAM(0),
                LPARAM(0),
                SMTO_NORMAL,
                1000,
                Some(&mut msg_result),
            );
            let _ = EnumWindows(
                Some(enum_windows_proc),
                LPARAM((&mut state as *mut EnumState) as isize),
            );
        }
    }

    // Estrategia A: WorkerW irmao visivel e de tamanho real logo apos SHELLDLL_DefView.
    if let Some(workerw) = state.sibling_workerw {
        return Ok(HostTarget {
            strategy: AttachStrategy::ClassicSiblingWorkerW,
            progman,
            defview: state.defview,
            parent: workerw,
            insert_after: None,
        });
    }

    // Estrategia B (fallback caso nao exista WorkerW top-level visivel).
    let defview = state.defview.or_else(|| {
        // SAFETY: Busca SHELLDLL_DefView como filho direto de Progman.
        unsafe {
            FindWindowExW(
                progman,
                HWND::default(),
                w!("SHELLDLL_DefView"),
                PCWSTR::null(),
            )
            .ok()
        }
        .filter(|h| !h.is_invalid())
    });

    Ok(HostTarget {
        strategy: AttachStrategy::RaisedDesktopProgmanBehindDefView,
        progman,
        defview,
        parent: progman,
        insert_after: defview,
    })
}

fn log_children_z_order(parent: HWND) {
    let mut order = Vec::new();
    // SAFETY: Percorre a lista encadeada de filhos diretos de `parent` (apenas leitura).
    let mut child = unsafe { GetWindow(parent, GW_CHILD) }.unwrap_or_default();
    while !child.is_invalid() && order.len() < 8 {
        let mut buf = [0u16; 64];
        // SAFETY: `buf` tem 64 UTF-16 code units; `GetClassNameW` garante terminacao NUL.
        let len = unsafe { GetClassNameW(child, &mut buf) };
        let class_name = if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::from("?")
        };
        // SAFETY: Consulta visibilidade apenas para diagnostico do HWND filho atual.
        let vis = unsafe { IsWindowVisible(child).as_bool() };
        order.push(format!(
            "{}(0x{:X},vis={})",
            class_name, child.0 as usize, vis
        ));
        // SAFETY: Avanca para o proximo filho na Z-order de `parent`.
        child = unsafe { GetWindow(child, GW_HWNDNEXT) }.unwrap_or_default();
    }
    println!("[shell] Z-order filhos de 0x{:X}: {}", parent.0 as usize, order.join(" > "));
}

/// Callback de `EnumWindows` para localizar `SHELLDLL_DefView` e o `WorkerW` irmao visivel seguinte.
unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` foi construido a partir de `&mut EnumState` valido na stack de `discover_desktop_host`.
    let state = unsafe { &mut *(lparam.0 as *mut EnumState) };

    // SAFETY: Busca filho imediato SHELLDLL_DefView em cada janela top-level.
    let defview = unsafe {
        FindWindowExW(
            hwnd,
            HWND::default(),
            w!("SHELLDLL_DefView"),
            PCWSTR::null(),
        )
    };

    if let Ok(defview_hwnd) = defview {
        if !defview_hwnd.is_invalid() {
            state.defview = Some(defview_hwnd);

            // Itera pelos WorkerW top-level seguintes ignorando janelas auxiliares ocultas/pequenas.
            let mut after = hwnd;
            loop {
                // SAFETY: Busca o proximo WorkerW top-level apos `after`.
                let next = unsafe {
                    FindWindowExW(HWND::default(), after, w!("WorkerW"), PCWSTR::null())
                };
                let Ok(workerw) = next else { break };
                if workerw.is_invalid() {
                    break;
                }

                // SAFETY: Consulta visibilidade e retangulo do candidato WorkerW.
                let (visible, rect) = unsafe {
                    let vis = IsWindowVisible(workerw).as_bool();
                    let mut r = RECT::default();
                    let ok = GetWindowRect(workerw, &mut r).is_ok();
                    (vis && ok, r)
                };
                let w = rect.right - rect.left;
                let h = rect.bottom - rect.top;
                if visible && w >= 200 && h >= 200 {
                    state.sibling_workerw = Some(workerw);
                    break;
                }
                after = workerw;
            }
            return BOOL(0);
        }
    }

    BOOL(1)
}

/// Window procedure da janela hospedeira GDI.
unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: BeginPaint/FillRect/EndPaint pareados dentro de WM_PAINT com `hwnd` valido.
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.is_invalid() {
                    let brush = CreateSolidBrush(DARK_BG_COLOR);
                    if !brush.is_invalid() {
                        let _ = FillRect(hdc, &ps.rcPaint, brush);
                        let _ = DeleteObject(HGDIOBJ(brush.0));
                    }
                }
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TRIM_WS_ID {
                // SAFETY: Remove o timer one-shot e libera paginas frias de inicializacao;
                // as paginas quentes do loop de decodificacao permanecem residentes.
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_TRIM_WS_ID);
                    let _ = K32EmptyWorkingSet(GetCurrentProcess());
                }
                return LRESULT(0);
            }
            if wparam.0 == TIMER_DURATION_ID {
                // SAFETY: Encerra timer e solicita saida limpa do loop GetMessageW.
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_DURATION_ID);
                    PostQuitMessage(0);
                }
                return LRESULT(0);
            }
            // SAFETY: Encaminha timers nao tratados ao procedimento padrao.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            // SAFETY: Sinaliza encerramento do loop de mensagens para executar Drop limpo.
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: Garante encerramento do loop caso a janela seja destruida externamente.
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => {
            // SAFETY: Delega mensagens padrao ao DefWindowProcW.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

/// Handler de `Ctrl+C` / fechamento de console que acorda o loop `GetMessageW` sem busy-wait.
unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> BOOL {
    if matches!(
        ctrl_type,
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT
    ) {
        STOP_REQUESTED.store(true, Ordering::SeqCst);
        let raw_hwnd = ACTIVE_HOST_HWND.load(Ordering::SeqCst);
        if raw_hwnd != 0 {
            let hwnd = HWND(raw_hwnd as *mut c_void);
            // SAFETY: PostMessageW e thread-safe e apenas enfileira WM_CLOSE na fila da janela.
            unsafe {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        return BOOL(1);
    }
    BOOL(0)
}

/// Reaplica o papel de parede atual do Windows e invalida o host para impedir tela preta residual.
fn restore_desktop_wallpaper(parent: HWND, progman: HWND) {
    let mut path_buf = [0u16; 512];
    // SAFETY: `path_buf` possui 512 UTF-16 code units; SystemParametersInfoW escreve caminho terminado em NUL.
    let got_wallpaper = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            path_buf.len() as u32,
            Some(path_buf.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };

    if got_wallpaper && path_buf[0] != 0 {
        // SAFETY: `path_buf` contem string UTF-16 terminada em NUL retornada por SPI_GETDESKWALLPAPER.
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                Some(path_buf.as_mut_ptr().cast()),
                SPIF_SENDCHANGE,
            );
        }
    }

    // SAFETY: InvalidateRect com None solicita repintura completa do desktop/host.
    unsafe {
        let _ = InvalidateRect(parent, None, true);
        if parent != progman {
            let _ = InvalidateRect(progman, None, true);
        }
    }
}
