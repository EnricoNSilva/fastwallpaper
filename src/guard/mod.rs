//! Milestone 3: Guardiao orientado a eventos (AC/DC, fullscreen/maximizado, lock screen).
//! A maquina de estados pura vive em `state.rs`; o FFI Win32 de eventos fica isolado aqui.

pub mod state;

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use anyhow::{anyhow, Context, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, GetClassNameW,
    GetForegroundWindow, GetWindowRect, IsIconic, IsWindowVisible, IsZoomed, KillTimer,
    PostMessageW, RegisterClassExW, SetTimer, UnregisterClassW, CHILDID_SELF,
    EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND, OBJID_WINDOW, PBT_APMPOWERSTATUSCHANGE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_POWERBROADCAST, WM_TIMER,
    WM_WTSSESSION_CHANGE, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};

pub use state::{GuardPolicy, GuardState, PauseReasons};

use crate::player::MpvPlayer;

const GUARD_CLASS_NAME: PCWSTR = w!("FastWallpaperGuardEventWindow");
const TIMER_OCCLUSION_DEBOUNCE_ID: usize = 10;
const OCCLUSION_DEBOUNCE_MS: u32 = 180;
const WM_APP_GUARD_SYNC: u32 = WM_APP + 1;
const WM_APP_RELOAD: u32 = WM_APP + 2;

static GUARD_EVENT_HWND: AtomicIsize = AtomicIsize::new(0);
static DIRTY_POWER: AtomicBool = AtomicBool::new(false);
static DIRTY_OCCLUSION: AtomicBool = AtomicBool::new(false);
static DIRTY_SESSION: AtomicBool = AtomicBool::new(false);
static SESSION_LOCKED_SIGNAL: AtomicBool = AtomicBool::new(false);
static RELOAD_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Verifica se a janela oculta `FastWallpaperGuardEventWindow` do daemon esta ativa
/// sem enviar mensagens nem disparar reload.
pub fn is_daemon_running() -> bool {
    // SAFETY: `FindWindowW` apenas consulta a existencia da janela top-level oculta na sessao.
    matches!(unsafe { FindWindowW(GUARD_CLASS_NAME, PCWSTR::null()) }, Ok(h) if !h.is_invalid())
}

/// Localiza a janela oculta `FastWallpaperGuardEventWindow` do daemon ativo e envia
/// `WM_APP_RELOAD` via `PostMessageW` (IPC ultraleve sem threads extras).
pub fn signal_daemon_reload() -> bool {
    // SAFETY: `FindWindowW` consulta a janela top-level oculta do daemon na sessao atual.
    let Ok(hwnd) = (unsafe { FindWindowW(GUARD_CLASS_NAME, PCWSTR::null()) }) else {
        return false;
    };
    if hwnd.is_invalid() {
        return false;
    }
    // SAFETY: `PostMessageW` e thread/process-safe e acorda o `GetMessageW` do daemon.
    unsafe { PostMessageW(hwnd, WM_APP_RELOAD, WPARAM(0), LPARAM(0)).is_ok() }
}

/// Guardiao 100% event-driven com janela top-level oculta propria e hooks de oclusao.
pub struct PowerOcclusionGuard {
    event_hwnd: HWND,
    host_hwnd: HWND,
    wallpaper_monitor: HMONITOR,
    hinstance: HINSTANCE,
    wts_registered: bool,
    hooks: Vec<HWINEVENTHOOK>,
    state: GuardState,
    last_logged_reasons: Option<PauseReasons>,
}

impl PowerOcclusionGuard {
    /// Cria a janela top-level oculta (0x0), registra notificacoes de energia/sessao/oclusao
    /// na thread atual (`GetMessageW`) e avalia imediatamente o estado inicial.
    pub fn new(host_hwnd_raw: isize, policy: GuardPolicy) -> Result<Self> {
        let host_hwnd = HWND(host_hwnd_raw as *mut c_void);

        DIRTY_POWER.store(false, Ordering::SeqCst);
        DIRTY_OCCLUSION.store(false, Ordering::SeqCst);
        DIRTY_SESSION.store(false, Ordering::SeqCst);
        SESSION_LOCKED_SIGNAL.store(false, Ordering::SeqCst);
        RELOAD_REQUESTED.store(false, Ordering::SeqCst);

        // SAFETY: `GetModuleHandleW(None)` retorna o HMODULE valido do executavel atual.
        let hinstance: HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .context("falha ao obter HMODULE para janela do guardiao")?
                .into()
        };

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(guard_wnd_proc),
            hInstance: hinstance,
            lpszClassName: GUARD_CLASS_NAME,
            ..Default::default()
        };

        // SAFETY: `GUARD_CLASS_NAME` e estatico e `guard_wnd_proc` respeita a ABI Win32.
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            return Err(anyhow!(
                "falha ao registrar classe FastWallpaperGuardEventWindow"
            ));
        }

        // Janela top-level oculta (0x0, WS_POPUP sem WS_VISIBLE, parent None) para receber
        // WM_POWERBROADCAST e WM_WTSSESSION_CHANGE de forma confiavel.
        // SAFETY: Classe registrada acima; parent nulo cria janela top-level oculta nesta thread.
        let event_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                GUARD_CLASS_NAME,
                w!("fastwallpaper-guard"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                HWND::default(),
                None,
                hinstance,
                None,
            )
        };

        let event_hwnd = match event_hwnd {
            Ok(h) if !h.is_invalid() => h,
            Ok(_) => {
                // SAFETY: Desfaz o registro da classe em caso de falha na criacao da janela.
                unsafe {
                    let _ = UnregisterClassW(GUARD_CLASS_NAME, hinstance);
                }
                return Err(anyhow!("CreateWindowExW do guardiao retornou HWND invalido"));
            }
            Err(err) => {
                // SAFETY: Desfaz o registro da classe em caso de falha na criacao da janela.
                unsafe {
                    let _ = UnregisterClassW(GUARD_CLASS_NAME, hinstance);
                }
                return Err(err).context("falha ao criar janela top-level oculta do guardiao");
            }
        };

        GUARD_EVENT_HWND.store(event_hwnd.0 as isize, Ordering::SeqCst);

        // SAFETY: `event_hwnd` e uma janela top-level valida desta sessao; desregistrada no Drop.
        let wts_registered = unsafe {
            WTSRegisterSessionNotification(event_hwnd, NOTIFY_FOR_THIS_SESSION)
                .context("falha em WTSRegisterSessionNotification")?;
            true
        };

        let mut hooks = Vec::new();
        if policy.pause_on_occlusion {
            hooks = install_occlusion_hooks()?;
        }

        // SAFETY: `host_hwnd` e o HWND do wallpaper criado nesta thread; retorna monitor alvo.
        let wallpaper_monitor =
            unsafe { MonitorFromWindow(host_hwnd, MONITOR_DEFAULTTONEAREST) };

        let mut state = GuardState::new(policy);
        if policy.pause_on_battery {
            state.set_on_battery(query_is_on_battery());
        }
        if policy.pause_on_occlusion {
            state.set_occluded(evaluate_desktop_occlusion(
                host_hwnd,
                event_hwnd,
                wallpaper_monitor,
            ));
        }

        println!(
            "[guard] Ativo (battery_guard={}, occlusion_guard={}, session_lock_guard=true)",
            policy.pause_on_battery, policy.pause_on_occlusion
        );

        Ok(Self {
            event_hwnd,
            host_hwnd,
            wallpaper_monitor,
            hinstance,
            wts_registered,
            hooks,
            state,
            last_logged_reasons: None,
        })
    }

    /// Aplica imediatamente o estado atual do guardiao ao `MpvPlayer` (usado no startup/reload).
    pub fn apply_to_player(&mut self, player: Option<&mut MpvPlayer>) -> Result<()> {
        let paused = self.state.is_paused();
        let reasons = self.state.reasons();
        if let Some(mpv) = player {
            mpv.set_paused(paused)?;
        }

        if paused {
            println!("[guard] PAUSED (motivos: {})", reasons.format_active());
        } else {
            println!("[guard] RUNNING (sem motivos de pausa ativos)");
        }
        self.last_logged_reasons = Some(reasons);
        Ok(())
    }

    /// Motivos de pausa atuais (usado no tooltip da bandeja).
    pub fn reasons(&self) -> PauseReasons {
        self.state.reasons()
    }

    /// Retorna `true` uma vez quando o daemon recebeu `WM_APP_RELOAD` via IPC.
    pub fn take_reload_requested(&self) -> bool {
        RELOAD_REQUESTED.swap(false, Ordering::SeqCst)
    }

    /// Alterna o motivo `manual` (acionado pelo menu da bandeja) e sincroniza o player.
    pub fn toggle_manual_pause(&mut self, player: Option<&mut MpvPlayer>) -> Result<bool> {
        let manual = self.state.toggle_manual();
        self.sync_player_and_log(player)?;
        Ok(manual)
    }

    /// Atualiza a `GuardPolicy` ao vivo apos recarregar `config.toml`.
    pub fn update_policy(
        &mut self,
        new_policy: GuardPolicy,
        player: Option<&mut MpvPlayer>,
    ) -> Result<()> {
        let old_policy = self.state.policy();

        if !old_policy.pause_on_occlusion && new_policy.pause_on_occlusion && self.hooks.is_empty()
        {
            self.hooks = install_occlusion_hooks()?;
        } else if old_policy.pause_on_occlusion && !new_policy.pause_on_occlusion {
            for hook in self.hooks.drain(..) {
                if !hook.is_invalid() {
                    // SAFETY: Cada `hook` foi instalado por `SetWinEventHook` nesta thread.
                    unsafe {
                        let _ = UnhookWinEvent(hook);
                    }
                }
            }
            // SAFETY: Cancela eventual timer de debounce pendente na janela de eventos.
            unsafe {
                let _ = KillTimer(self.event_hwnd, TIMER_OCCLUSION_DEBOUNCE_ID);
            }
        }

        self.state.set_policy(new_policy);
        if new_policy.pause_on_battery {
            self.state.set_on_battery(query_is_on_battery());
        }
        if new_policy.pause_on_occlusion {
            self.state.set_occluded(evaluate_desktop_occlusion(
                self.host_hwnd,
                self.event_hwnd,
                self.wallpaper_monitor,
            ));
        }

        self.sync_player_and_log(player)
    }

    /// Processa sinais pendentes enfileirados pelos callbacks Win32 e sincroniza o `MpvPlayer`.
    pub fn poll_and_apply(&mut self, player: Option<&mut MpvPlayer>) -> Result<()> {
        let mut touched = false;

        if DIRTY_POWER.swap(false, Ordering::SeqCst) {
            if self.state.policy().pause_on_battery {
                self.state.set_on_battery(query_is_on_battery());
            }
            touched = true;
        }

        if DIRTY_SESSION.swap(false, Ordering::SeqCst) {
            let locked = SESSION_LOCKED_SIGNAL.load(Ordering::SeqCst);
            self.state.set_session_locked(locked);
            touched = true;
        }

        if DIRTY_OCCLUSION.swap(false, Ordering::SeqCst) {
            if self.state.policy().pause_on_occlusion {
                let occluded = evaluate_desktop_occlusion(
                    self.host_hwnd,
                    self.event_hwnd,
                    self.wallpaper_monitor,
                );
                self.state.set_occluded(occluded);
            }
            touched = true;
        }

        if !touched {
            return Ok(());
        }

        self.sync_player_and_log(player)
    }

    fn sync_player_and_log(&mut self, player: Option<&mut MpvPlayer>) -> Result<()> {
        let was_paused = self
            .last_logged_reasons
            .is_some_and(PauseReasons::is_paused);
        let now_paused = self.state.is_paused();
        let reasons = self.state.reasons();

        if let Some(mpv) = player {
            mpv.set_paused(now_paused)?;
        }

        if now_paused != was_paused || (now_paused && self.last_logged_reasons != Some(reasons)) {
            if now_paused {
                println!("[guard] PAUSED (motivos: {})", reasons.format_active());
            } else {
                println!("[guard] RESUMED");
            }
            self.last_logged_reasons = Some(reasons);
        } else if !now_paused {
            self.last_logged_reasons = Some(reasons);
        }

        Ok(())
    }
}

impl Drop for PowerOcclusionGuard {
    fn drop(&mut self) {
        GUARD_EVENT_HWND.store(0, Ordering::SeqCst);

        for hook in self.hooks.drain(..) {
            if !hook.is_invalid() {
                // SAFETY: Cada `hook` foi retornado por `SetWinEventHook` nesta mesma thread.
                unsafe {
                    let _ = UnhookWinEvent(hook);
                }
            }
        }

        // SAFETY: `self.event_hwnd` pertence a esta instancia/thread; limpa timer, WTS, janela e classe.
        unsafe {
            let _ = KillTimer(self.event_hwnd, TIMER_OCCLUSION_DEBOUNCE_ID);
            if self.wts_registered {
                let _ = WTSUnRegisterSessionNotification(self.event_hwnd);
            }
            let _ = DestroyWindow(self.event_hwnd);
            let _ = UnregisterClassW(GUARD_CLASS_NAME, self.hinstance);
        }
    }
}

fn install_occlusion_hooks() -> Result<Vec<HWINEVENTHOOK>> {
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    let ranges: &[(u32, u32)] = &[
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
        (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
    ];

    let mut hooks = Vec::with_capacity(ranges.len());
    for &(min_ev, max_ev) in ranges {
        // SAFETY: `WINEVENT_OUTOFCONTEXT` nao injeta DLL (`HMODULE::default()`) e entrega
        // callbacks diretamente na thread atual que executa `GetMessageW`.
        let hook = unsafe {
            SetWinEventHook(
                min_ev,
                max_ev,
                HMODULE::default(),
                Some(win_event_proc),
                0,
                0,
                flags,
            )
        };
        if hook.is_invalid() {
            for installed in hooks {
                // SAFETY: Remove hooks ja registrados antes de propagar o erro.
                unsafe {
                    let _ = UnhookWinEvent(installed);
                }
            }
            return Err(anyhow!(
                "falha ao instalar SetWinEventHook (range 0x{:X}..=0x{:X})",
                min_ev,
                max_ev
            ));
        }
        hooks.push(hook);
    }

    Ok(hooks)
}

/// Consulta `GetSystemPowerStatus`: retorna `true` apenas quando `ACLineStatus == 0` (bateria).
fn query_is_on_battery() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` aponta para struct valida inicializada na stack.
    if unsafe { GetSystemPowerStatus(&mut status) }.is_ok() {
        status.ACLineStatus == 0
    } else {
        false
    }
}

/// Avalia se a janela foreground atual oclui o monitor do wallpaper (maximizada ou >= 98% da area).
fn evaluate_desktop_occlusion(
    host_hwnd: HWND,
    guard_hwnd: HWND,
    wallpaper_monitor: HMONITOR,
) -> bool {
    // SAFETY: `GetForegroundWindow` apenas retorna o HWND atualmente em foco na sessao.
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() || fg == host_hwnd || fg == guard_hwnd {
        return false;
    }

    // SAFETY: Consultas read-only de visibilidade e minimizacao em `fg`.
    let visible_and_not_minimized =
        unsafe { IsWindowVisible(fg).as_bool() && !IsIconic(fg).as_bool() };
    if !visible_and_not_minimized {
        return false;
    }

    if is_ignored_shell_class(fg) || is_window_cloaked(fg) {
        return false;
    }

    // SAFETY: Verifica em qual monitor a janela foreground esta posicionada.
    let fg_monitor = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONULL) };
    if fg_monitor.is_invalid()
        || (!wallpaper_monitor.is_invalid() && fg_monitor != wallpaper_monitor)
    {
        return false;
    }

    // SAFETY: `IsZoomed` retorna diferente de zero quando a janela possui estilo WS_MAXIMIZE.
    if unsafe { IsZoomed(fg).as_bool() } {
        return true;
    }

    let Some(win_rect) = query_visible_window_bounds(fg) else {
        return false;
    };

    let mut mon_info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `mon_info.cbSize` foi inicializado com o tamanho exato de `MONITORINFO`.
    if !unsafe { GetMonitorInfoW(fg_monitor, &mut mon_info).as_bool() } {
        return false;
    }

    rect_covers_at_least_98_percent(win_rect, mon_info.rcMonitor)
}

fn is_ignored_shell_class(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    // SAFETY: `buf` comporta 64 code units UTF-16 para leitura do nome da classe Win32.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return false;
    }
    let class_name = String::from_utf16_lossy(&buf[..len as usize]);
    matches!(
        class_name.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    // SAFETY: `cloaked` e um `u32` valido na stack com tamanho `size_of::<u32>()`.
    let res = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };
    res.is_ok() && cloaked != 0
}

fn query_visible_window_bounds(hwnd: HWND) -> Option<RECT> {
    let mut extended = RECT::default();
    // SAFETY: `extended` e um `RECT` valido na stack para receber `DWMWA_EXTENDED_FRAME_BOUNDS`.
    let dwm_ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut extended as *mut RECT).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
        .is_ok()
    };
    if dwm_ok {
        return Some(extended);
    }

    let mut fallback = RECT::default();
    // SAFETY: Fallback padrao Win32 caso DWM nao retorne frame estendido.
    unsafe { GetWindowRect(hwnd, &mut fallback).ok() }.map(|()| fallback)
}

fn rect_covers_at_least_98_percent(win: RECT, mon: RECT) -> bool {
    let mon_w = i64::from((mon.right - mon.left).max(0));
    let mon_h = i64::from((mon.bottom - mon.top).max(0));
    let mon_area = mon_w * mon_h;
    if mon_area <= 0 {
        return false;
    }

    let inter_left = win.left.max(mon.left);
    let inter_top = win.top.max(mon.top);
    let inter_right = win.right.min(mon.right);
    let inter_bottom = win.bottom.min(mon.bottom);

    let inter_w = i64::from((inter_right - inter_left).max(0));
    let inter_h = i64::from((inter_bottom - inter_top).max(0));
    let inter_area = inter_w * inter_h;

    inter_area.saturating_mul(100) >= mon_area.saturating_mul(98)
}

fn schedule_occlusion_debounce() {
    let raw = GUARD_EVENT_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        let guard_hwnd = HWND(raw as *mut c_void);
        // SAFETY: Reutilizar o mesmo ID `TIMER_OCCLUSION_DEBOUNCE_ID` reinicia o countdown
        // de 180ms no kernel sem alocar recursos nem gerar polling continuo.
        unsafe {
            let _ = SetTimer(
                guard_hwnd,
                TIMER_OCCLUSION_DEBOUNCE_ID,
                OCCLUSION_DEBOUNCE_MS,
                None,
            );
        }
    }
}

fn wake_guard_sync(hwnd: HWND) {
    // SAFETY: `PostMessageW` enfileira `WM_APP_GUARD_SYNC` para acordar `GetMessageW` imediatamente.
    unsafe {
        let _ = PostMessageW(hwnd, WM_APP_GUARD_SYNC, WPARAM(0), LPARAM(0));
    }
}

/// Callback `WINEVENT_OUTOFCONTEXT` executado na thread do loop `GetMessageW`.
unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    match event {
        EVENT_SYSTEM_FOREGROUND | EVENT_SYSTEM_MINIMIZESTART | EVENT_SYSTEM_MINIMIZEEND => {
            schedule_occlusion_debounce();
        }
        EVENT_SYSTEM_MOVESIZEEND | EVENT_OBJECT_LOCATIONCHANGE => {
            if id_object != OBJID_WINDOW.0 || id_child != CHILDID_SELF as i32 || hwnd.is_invalid() {
                return;
            }
            // Filtra apenas eventos da janela foreground real para evitar tempestade de callbacks.
            // SAFETY: `GetForegroundWindow` e read-only e O(1).
            let fg = unsafe { GetForegroundWindow() };
            if hwnd == fg {
                schedule_occlusion_debounce();
            }
        }
        _ => {}
    }
}

/// Window procedure da janela top-level oculta de eventos do sistema.
unsafe extern "system" fn guard_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_POWERBROADCAST => {
            if wparam.0 as u32 == PBT_APMPOWERSTATUSCHANGE {
                DIRTY_POWER.store(true, Ordering::SeqCst);
                wake_guard_sync(hwnd);
            }
            LRESULT(1)
        }
        WM_WTSSESSION_CHANGE => {
            let code = wparam.0 as u32;
            if code == WTS_SESSION_LOCK {
                SESSION_LOCKED_SIGNAL.store(true, Ordering::SeqCst);
                DIRTY_SESSION.store(true, Ordering::SeqCst);
                wake_guard_sync(hwnd);
            } else if code == WTS_SESSION_UNLOCK {
                SESSION_LOCKED_SIGNAL.store(false, Ordering::SeqCst);
                DIRTY_SESSION.store(true, Ordering::SeqCst);
                wake_guard_sync(hwnd);
                schedule_occlusion_debounce();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_OCCLUSION_DEBOUNCE_ID {
                // SAFETY: Mata o timer one-shot imediatamente para manter zero timers ativos em repouso.
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_OCCLUSION_DEBOUNCE_ID);
                }
                DIRTY_OCCLUSION.store(true, Ordering::SeqCst);
                wake_guard_sync(hwnd);
                return LRESULT(0);
            }
            // SAFETY: Delega timers desconhecidos ao procedimento padrao.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_APP_GUARD_SYNC => LRESULT(0),
        WM_APP_RELOAD => {
            RELOAD_REQUESTED.store(true, Ordering::SeqCst);
            LRESULT(0)
        }
        _ => {
            // SAFETY: Delega mensagens padrao ao DefWindowProcW.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
