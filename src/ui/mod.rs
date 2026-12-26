//! Interface efemera `--ui` em `egui` / `eframe` (glow).
//! 100% safe Rust (zero `unsafe`, zero `.unwrap()` / `.expect()`).
//! Ao fechar no `X`, o processo encerra e devolve 100% da RAM e texturas ao Windows.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, FontId, Frame, Layout, Margin, Pos2,
    Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
};
use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, ImageReader};

use crate::config::{self, AppConfig};
use crate::guard;
use crate::library::{self, WallpaperEntry, WallpaperSource};

const THUMB_MAX_W: u32 = 240;
const THUMB_MAX_H: u32 = 135;
const MAX_UPLOADS_PER_FRAME: usize = 6;
const DAEMON_POLL_INTERVAL: Duration = Duration::from_secs(2);
const STATUS_FADE_DURATION: Duration = Duration::from_secs(4);
const CARD_MIN_WIDTH: f32 = 220.0;
const CARD_SPACING: f32 = 12.0;

// Paleta escura minimalista inspirada no spotifast.
const BG_WINDOW: Color32 = Color32::from_rgb(14, 17, 22);
const BG_PANEL: Color32 = Color32::from_rgb(18, 22, 29);
const BG_CARD: Color32 = Color32::from_rgb(22, 27, 34);
const BG_CARD_HOVER: Color32 = Color32::from_rgb(31, 38, 48);
const BG_CARD_ACTIVE: Color32 = Color32::from_rgb(20, 35, 46);
const BG_PLACEHOLDER: Color32 = Color32::from_rgb(19, 25, 33);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(42, 49, 60);
const ACCENT: Color32 = Color32::from_rgb(56, 189, 248);
const ACCENT_HOVER: Color32 = Color32::from_rgb(125, 211, 252);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(230, 237, 243);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(139, 148, 158);
const TEXT_MUTED: Color32 = Color32::from_rgb(104, 114, 126);
const ONLINE_FG: Color32 = Color32::from_rgb(74, 222, 128);
const ONLINE_BG: Color32 = Color32::from_rgb(18, 45, 30);
const OFFLINE_FG: Color32 = Color32::from_rgb(251, 191, 36);
const OFFLINE_BG: Color32 = Color32::from_rgb(46, 35, 16);
const ERROR_FG: Color32 = Color32::from_rgb(248, 113, 113);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UiTab {
    Library,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceFilter {
    All,
    Steam,
    Local,
}

enum ThumbState {
    Loading,
    Ready(TextureHandle),
    Failed,
}

struct ThumbRequest {
    path: PathBuf,
    ctx: egui::Context,
}

struct ThumbResult {
    path: PathBuf,
    image: Option<ColorImage>,
}

struct StatusFeedback {
    text: String,
    is_error: bool,
    created_at: Instant,
}

/// Trava de instancia unica para `--ui` usando `File::try_lock` (100% safe Rust;
/// o Windows libera automaticamente se o processo fechar ou sofrer crash).
struct UiInstanceLock {
    _file: File,
}

impl UiInstanceLock {
    fn try_acquire() -> Option<Self> {
        let cfg_path = AppConfig::default_path().ok()?;
        let dir = cfg_path.parent()?;
        fs::create_dir_all(dir).ok()?;
        let lock_path = dir.join("ui.lock");

        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .ok()?;

        match file.try_lock() {
            Ok(()) => Some(Self { _file: file }),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Error(_)) => Some(Self { _file: file }),
        }
    }
}

/// Ponto de entrada do processo filho efemero `fastwallpaper.exe --ui`.
pub fn run_ui() -> Result<()> {
    let Some(_ui_lock) = UiInstanceLock::try_acquire() else {
        println!("[ui] Janela fastwallpaper --ui ja esta aberta.");
        return Ok(());
    };

    let config = AppConfig::load_or_create().unwrap_or_default();
    let entries = library::scan_library(&config);

    let viewport = egui::ViewportBuilder::default()
        .with_title("fastwallpaper")
        .with_inner_size([1040.0, 680.0])
        .with_min_inner_size([720.0, 480.0]);

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "fastwallpaper",
        options,
        Box::new(move |cc| {
            apply_dark_theme(&cc.egui_ctx);
            Ok(Box::new(WallpaperUiApp::new(config, entries)))
        }),
    )
    .map_err(|err| anyhow::anyhow!("falha ao executar janela egui (--ui): {err}"))?;

    Ok(())
}

struct WallpaperUiApp {
    active_tab: UiTab,
    config: AppConfig,
    entries: Vec<WallpaperEntry>,
    search_query: String,
    source_filter: SourceFilter,
    daemon_online: bool,
    last_daemon_check: Instant,
    status: Option<StatusFeedback>,
    thumbs: HashMap<PathBuf, ThumbState>,
    thumb_tx: Option<Sender<ThumbRequest>>,
    thumb_rx: Receiver<ThumbResult>,
    thumb_worker: Option<JoinHandle<()>>,
    autostart_enabled: bool,
}

impl WallpaperUiApp {
    fn new(config: AppConfig, entries: Vec<WallpaperEntry>) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<ThumbRequest>();
        let (res_tx, res_rx) = mpsc::channel::<ThumbResult>();

        let worker = thread::Builder::new()
            .name(String::from("fw-thumb-loader"))
            .spawn(move || thumbnail_worker_loop(req_rx, res_tx))
            .ok();

        let thumb_tx = if worker.is_some() { Some(req_tx) } else { None };
        let daemon_online = guard::is_daemon_running();

        Self {
            active_tab: UiTab::Library,
            config,
            entries,
            search_query: String::new(),
            source_filter: SourceFilter::All,
            daemon_online,
            last_daemon_check: Instant::now(),
            status: None,
            thumbs: HashMap::new(),
            thumb_tx,
            thumb_rx: res_rx,
            thumb_worker: worker,
            autostart_enabled: config::is_autostart_enabled().unwrap_or(false),
        }
    }

    fn set_status(&mut self, text: impl Into<String>, is_error: bool) {
        self.status = Some(StatusFeedback {
            text: text.into(),
            is_error,
            created_at: Instant::now(),
        });
    }

    fn reload_library(&mut self) {
        if let Ok(cfg) = AppConfig::load_or_create() {
            self.config = cfg;
        }
        self.entries = library::scan_library(&self.config);
        self.thumbs.retain(|_, state| matches!(state, ThumbState::Ready(_)));
        self.daemon_online = guard::is_daemon_running();
        self.last_daemon_check = Instant::now();
        self.set_status(
            format!("Biblioteca atualizada: {} item(ns)", self.entries.len()),
            false,
        );
    }

    fn save_and_signal(&mut self, ok_message: &str) {
        match self.config.save() {
            Ok(_) => {
                let signaled = guard::signal_daemon_reload();
                self.daemon_online = signaled;
                self.last_daemon_check = Instant::now();
                if signaled {
                    self.set_status(ok_message.to_string(), false);
                } else {
                    self.set_status(
                        format!("{ok_message} (daemon offline — clique em Iniciar Daemon)"),
                        false,
                    );
                }
            }
            Err(err) => {
                self.set_status(format!("Erro ao salvar config.toml: {err:#}"), true);
            }
        }
    }

    fn apply_wallpaper(&mut self, title: &str, path: PathBuf) {
        self.config.active_wallpaper = Some(path);
        let msg = format!("Aplicado no desktop: {title}");
        self.save_and_signal(&msg);
    }

    fn start_daemon(&mut self) {
        let result = std::env::current_exe()
            .context("falha ao resolver caminho do executavel")
            .and_then(|exe| Command::new(exe).spawn().context("falha ao iniciar daemon"));

        match result {
            Ok(_) => {
                self.daemon_online = true;
                self.last_daemon_check = Instant::now();
                self.set_status("Daemon iniciado na bandeja do sistema", false);
            }
            Err(err) => {
                self.set_status(format!("Erro ao iniciar daemon: {err:#}"), true);
            }
        }
    }

    fn drain_ready_thumbnails(&mut self, ctx: &egui::Context) {
        let mut uploaded = 0usize;
        while uploaded < MAX_UPLOADS_PER_FRAME {
            let Ok(result) = self.thumb_rx.try_recv() else {
                break;
            };
            match result.image {
                Some(color_img) => {
                    let tex_name = result.path.to_string_lossy().into_owned();
                    let handle = ctx.load_texture(tex_name, color_img, TextureOptions::LINEAR);
                    self.thumbs.insert(result.path, ThumbState::Ready(handle));
                }
                None => {
                    self.thumbs.insert(result.path, ThumbState::Failed);
                }
            }
            uploaded += 1;
        }
    }

    fn request_thumbnail_if_needed(&mut self, path: &Path, ctx: &egui::Context) {
        if self.thumbs.contains_key(path) {
            return;
        }
        let Some(ref tx) = self.thumb_tx else {
            self.thumbs.insert(path.to_path_buf(), ThumbState::Failed);
            return;
        };

        self.thumbs.insert(path.to_path_buf(), ThumbState::Loading);
        let _ = tx.send(ThumbRequest {
            path: path.to_path_buf(),
            ctx: ctx.clone(),
        });
    }

    fn draw_top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;

            let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 4.5, ACCENT);

            ui.label(
                RichText::new("fastwallpaper")
                    .size(18.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );

            ui.add_space(4.0);

            if self.daemon_online {
                draw_pill(ui, "● Ativo", ONLINE_FG, ONLINE_BG);
            } else {
                draw_pill(ui, "● Offline", OFFLINE_FG, OFFLINE_BG);
                if ui
                    .button(RichText::new("Iniciar Daemon").size(12.5).color(BG_WINDOW))
                    .clicked()
                {
                    self.start_daemon();
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let settings_selected = self.active_tab == UiTab::Settings;
                let lib_selected = self.active_tab == UiTab::Library;

                if tab_button(ui, "Configurações", settings_selected).clicked() {
                    self.active_tab = UiTab::Settings;
                }
                if tab_button(ui, "Biblioteca", lib_selected).clicked() {
                    self.active_tab = UiTab::Library;
                }
            });
        });
    }

    fn draw_library_view(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            let search_edit = egui::TextEdit::singleline(&mut self.search_query)
                .hint_text("Buscar wallpaper por nome...")
                .desired_width(240.0)
                .margin(Margin::symmetric(10, 6));
            ui.add(search_edit);

            if !self.search_query.is_empty() && ui.small_button("×").clicked() {
                self.search_query.clear();
            }

            ui.add_space(6.0);

            for (filter, label) in [
                (SourceFilter::All, "Todos"),
                (SourceFilter::Steam, "Steam"),
                (SourceFilter::Local, "Locais"),
            ] {
                let selected = self.source_filter == filter;
                if filter_chip(ui, label, selected).clicked() {
                    self.source_filter = filter;
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button(RichText::new("Recarregar").color(TEXT_PRIMARY))
                    .clicked()
                {
                    self.reload_library();
                }

                let filtered_count = self
                    .entries
                    .iter()
                    .filter(|e| matches_filter(e, &self.search_query, self.source_filter))
                    .count();
                ui.label(
                    RichText::new(format!("{filtered_count} wallpaper(s)"))
                        .size(12.5)
                        .color(TEXT_SECONDARY),
                );
            });
        });

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(10.0);

        let filtered_indices: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| matches_filter(e, &self.search_query, self.source_filter))
            .map(|(idx, _)| idx)
            .collect();

        if filtered_indices.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(60.0);
                ui.label(
                    RichText::new("Nenhum wallpaper encontrado")
                        .size(16.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(6.0);
                let hint = if self.entries.is_empty() {
                    "Adicione uma pasta local ou verifique a Steam Workshop na aba Configurações."
                } else {
                    "Tente ajustar a busca ou trocar o filtro de origem."
                };
                ui.label(RichText::new(hint).color(TEXT_SECONDARY));
                if self.entries.is_empty() {
                    ui.add_space(12.0);
                    if ui.button("Ir para Configurações").clicked() {
                        self.active_tab = UiTab::Settings;
                    }
                }
            });
            return;
        }

        let mut pending_apply: Option<(String, PathBuf)> = None;
        let active_path = self.config.active_wallpaper.clone();

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail_w = ui.available_width().max(CARD_MIN_WIDTH);
                let cols = ((avail_w + CARD_SPACING) / (CARD_MIN_WIDTH + CARD_SPACING))
                    .floor()
                    .clamp(1.0, 6.0) as usize;
                let card_w = ((avail_w - CARD_SPACING * (cols.saturating_sub(1) as f32))
                    / cols as f32)
                    .max(160.0);
                let thumb_h = (card_w * 9.0 / 16.0).round();

                for row in filtered_indices.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = CARD_SPACING;
                        for &idx in row {
                            let entry = self.entries[idx].clone();
                            if let Some(ref prev) = entry.preview_path {
                                self.request_thumbnail_if_needed(prev, ctx);
                            }

                            let is_active = active_path
                                .as_ref()
                                .is_some_and(|p| paths_equal_case_insensitive(p, &entry.media_path));

                            let tex = entry.preview_path.as_ref().and_then(|p| {
                                match self.thumbs.get(p) {
                                    Some(ThumbState::Ready(h)) => Some(h),
                                    _ => None,
                                }
                            });

                            if draw_wallpaper_card(ui, &entry, tex, is_active, card_w, thumb_h) {
                                pending_apply = Some((entry.title.clone(), entry.media_path.clone()));
                            }
                        }
                    });
                    ui.add_space(CARD_SPACING);
                }
            });

        if let Some((title, path)) = pending_apply {
            self.apply_wallpaper(&title, path);
        }
    }

    fn draw_settings_view(&mut self, ui: &mut Ui) {
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(760.0);

                // Secao 1: Comportamento automatico
                settings_section(ui, "Comportamento automático", |ui| {
                    let mut changed = false;
                    changed |= ui
                        .checkbox(
                            &mut self.config.pause_on_battery,
                            RichText::new("Pausar na bateria (AC/DC)").color(TEXT_PRIMARY),
                        )
                        .changed();
                    ui.add_space(4.0);
                    changed |= ui
                        .checkbox(
                            &mut self.config.pause_on_occlusion,
                            RichText::new("Pausar com janela maximizada / tela cheia")
                                .color(TEXT_PRIMARY),
                        )
                        .changed();

                    if changed {
                        self.save_and_signal("Preferências de pausa salvas e aplicadas");
                    }

                    ui.add_space(4.0);
                    let mut autostart = self.autostart_enabled;
                    if ui
                        .checkbox(
                            &mut autostart,
                            RichText::new("Iniciar com o Windows").color(TEXT_PRIMARY),
                        )
                        .changed()
                    {
                        match config::set_autostart_enabled(autostart) {
                            Ok(()) => {
                                self.autostart_enabled = autostart;
                                let msg = if autostart {
                                    "Inicialização automática ativada"
                                } else {
                                    "Inicialização automática desativada"
                                };
                                self.set_status(msg, false);
                            }
                            Err(err) => self.set_status(
                                format!("Erro ao alterar inicialização automática: {err:#}"),
                                true,
                            ),
                        }
                    }
                });

                ui.add_space(12.0);

                // Secao 2: Midia avulsa
                settings_section(ui, "Arquivo avulso", |ui| {
                    let active_label = self
                        .config
                        .active_wallpaper
                        .as_ref()
                        .map_or_else(
                            || String::from("Nenhum wallpaper ativo"),
                            |p| p.display().to_string(),
                        );
                    ui.label(
                        RichText::new(format!("Ativo: {active_label}"))
                            .size(12.5)
                            .color(TEXT_SECONDARY),
                    );
                    ui.add_space(8.0);
                    if ui
                        .button(RichText::new("Escolher arquivo avulso...").color(TEXT_PRIMARY))
                        .clicked()
                    {
                        if let Some(picked) = rfd::FileDialog::new()
                            .set_title("Selecionar vídeo ou GIF")
                            .add_filter("Vídeos e GIFs", &["mp4", "webm", "mkv", "gif"])
                            .pick_file()
                        {
                            let title = picked
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or("Arquivo local")
                                .to_string();
                            self.apply_wallpaper(&title, picked);
                        }
                    }
                });

                ui.add_space(12.0);

                // Secao 3: Steam Workshop
                settings_section(ui, "Steam Workshop (Wallpaper Engine — 431960)", |ui| {
                    let ws_label = self
                        .config
                        .steam_workshop_dir
                        .as_ref()
                        .map_or_else(
                            || String::from("Não detectado"),
                            |p| p.display().to_string(),
                        );
                    ui.label(RichText::new(ws_label).size(12.5).color(TEXT_SECONDARY));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Alterar pasta...").clicked() {
                            if let Some(dir) = rfd::FileDialog::new()
                                .set_title("Selecionar pasta steamapps/workshop/content/431960")
                                .pick_folder()
                            {
                                self.config.steam_workshop_dir = Some(dir);
                                self.entries = library::scan_library(&self.config);
                                self.save_and_signal("Pasta da Steam Workshop atualizada");
                            }
                        }
                        if ui.button("Auto-detectar").clicked() {
                            self.config.steam_workshop_dir = config::detect_steam_workshop_dir();
                            self.entries = library::scan_library(&self.config);
                            self.save_and_signal("Auto-detecção da Steam concluída");
                        }
                        if self.config.steam_workshop_dir.is_some() && ui.button("Limpar").clicked()
                        {
                            self.config.steam_workshop_dir = None;
                            self.entries = library::scan_library(&self.config);
                            self.save_and_signal("Pasta da Steam removida da configuração");
                        }
                    });
                });

                ui.add_space(12.0);

                // Secao 4: Pastas locais
                settings_section(ui, "Pastas locais", |ui| {
                    if ui.button("+ Adicionar Pasta").clicked() {
                        if let Some(dir) = rfd::FileDialog::new()
                            .set_title("Adicionar pasta de vídeos ou GIFs")
                            .pick_folder()
                        {
                            let exists = self
                                .config
                                .local_dirs
                                .iter()
                                .any(|p| paths_equal_case_insensitive(p, &dir));
                            if !exists {
                                self.config.local_dirs.push(dir);
                                self.entries = library::scan_library(&self.config);
                                self.save_and_signal("Pasta local adicionada");
                            } else {
                                self.set_status("Esta pasta já está na lista", false);
                            }
                        }
                    }

                    ui.add_space(8.0);

                    if self.config.local_dirs.is_empty() {
                        ui.label(
                            RichText::new("Nenhuma pasta local adicionada.")
                                .size(12.5)
                                .color(TEXT_MUTED),
                        );
                    } else {
                        let mut remove_idx: Option<usize> = None;
                        for (idx, dir) in self.config.local_dirs.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(dir.display().to_string())
                                        .size(12.5)
                                        .color(TEXT_PRIMARY),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("Remover").clicked() {
                                        remove_idx = Some(idx);
                                    }
                                });
                            });
                            if idx + 1 < self.config.local_dirs.len() {
                                ui.separator();
                            }
                        }
                        if let Some(idx) = remove_idx {
                            self.config.local_dirs.remove(idx);
                            self.entries = library::scan_library(&self.config);
                            self.save_and_signal("Pasta local removida");
                        }
                    }
                });
            });
    }

    fn draw_bottom_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let status_expired = self
                .status
                .as_ref()
                .is_some_and(|s| !s.is_error && s.created_at.elapsed() >= STATUS_FADE_DURATION);
            if status_expired {
                self.status = None;
            }

            match &self.status {
                Some(fb) => {
                    let color = if fb.is_error { ERROR_FG } else { ACCENT };
                    ui.label(RichText::new(&fb.text).size(12.0).color(color));
                }
                None => {
                    let hint = match self.active_tab {
                        UiTab::Library => "Clique em um card para aplicar ao desktop.",
                        UiTab::Settings => "Alterações são salvas automaticamente no config.toml.",
                    };
                    ui.label(RichText::new(hint).size(12.0).color(TEXT_MUTED));
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new("Fechar a janela devolve 100% da RAM ao Windows")
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            });
        });
    }
}

impl eframe::App for WallpaperUiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.last_daemon_check.elapsed() >= DAEMON_POLL_INTERVAL {
            self.daemon_online = guard::is_daemon_running();
            self.last_daemon_check = Instant::now();
        }

        self.drain_ready_thumbnails(ctx);

        // Mantem atualizacao leve apenas para refresh do badge de daemon.
        ctx.request_repaint_after(DAEMON_POLL_INTERVAL);

        egui::TopBottomPanel::top("top_bar")
            .frame(
                Frame::new()
                    .fill(BG_PANEL)
                    .inner_margin(Margin::symmetric(16, 12))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| self.draw_top_bar(ui));

        egui::TopBottomPanel::bottom("bottom_bar")
            .frame(
                Frame::new()
                    .fill(BG_PANEL)
                    .inner_margin(Margin::symmetric(16, 8))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| self.draw_bottom_bar(ui));

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BG_WINDOW)
                    .inner_margin(Margin::symmetric(16, 14)),
            )
            .show(ctx, |ui| match self.active_tab {
                UiTab::Library => self.draw_library_view(ui, ctx),
                UiTab::Settings => self.draw_settings_view(ui),
            });
    }
}

impl Drop for WallpaperUiApp {
    fn drop(&mut self) {
        // Fecha o canal para encerrar a thread de thumbnails antes da saida do processo.
        self.thumb_tx.take();
        if let Some(worker) = self.thumb_worker.take() {
            let _ = worker.join();
        }
    }
}

fn draw_wallpaper_card(
    ui: &mut Ui,
    entry: &WallpaperEntry,
    texture: Option<&TextureHandle>,
    is_active: bool,
    card_w: f32,
    thumb_h: f32,
) -> bool {
    let footer_h = 56.0;
    let total_size = Vec2::new(card_w, thumb_h + footer_h);
    let (card_rect, card_resp) = ui.allocate_exact_size(total_size, Sense::click());
    let hovered = card_resp.hovered();
    let mut clicked = card_resp.clicked();

    let bg = if is_active {
        BG_CARD_ACTIVE
    } else if hovered {
        BG_CARD_HOVER
    } else {
        BG_CARD
    };

    let border = if is_active {
        Stroke::new(2.0_f32, ACCENT)
    } else if hovered {
        Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.65))
    } else {
        Stroke::new(1.0_f32, BORDER_SUBTLE)
    };

    let radius = CornerRadius::same(8);
    let painter = ui.painter();
    painter.rect_filled(card_rect, radius, bg);

    // Area da thumbnail 16:9 no topo do card.
    let thumb_rect = Rect::from_min_size(card_rect.min, Vec2::new(card_w, thumb_h));
    let thumb_radius = CornerRadius {
        nw: 8,
        ne: 8,
        sw: 0,
        se: 0,
    };

    if let Some(tex) = texture {
        painter.image(
            tex.id(),
            thumb_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        painter.rect_filled(thumb_rect, thumb_radius, BG_PLACEHOLDER);
        let center = thumb_rect.center();
        painter.circle_filled(center, 20.0, Color32::from_rgba_unmultiplied(56, 189, 248, 28));
        let pts = vec![
            Pos2::new(center.x - 5.0, center.y - 8.0),
            Pos2::new(center.x - 5.0, center.y + 8.0),
            Pos2::new(center.x + 9.0, center.y),
        ];
        painter.add(egui::Shape::convex_polygon(pts, ACCENT, Stroke::NONE));

        let ext = media_extension_badge(&entry.media_path);
        painter.text(
            Pos2::new(center.x, center.y + 32.0),
            Align2::CENTER_CENTER,
            ext,
            FontId::proportional(11.0),
            TEXT_MUTED,
        );
    }

    // Badge ATIVO no canto superior esquerdo da thumbnail.
    if is_active {
        let badge_rect = Rect::from_min_size(thumb_rect.min + Vec2::new(8.0, 8.0), Vec2::new(48.0, 20.0));
        painter.rect_filled(badge_rect, CornerRadius::same(4), ACCENT);
        painter.text(
            badge_rect.center(),
            Align2::CENTER_CENTER,
            "ATIVO",
            FontId::proportional(10.5),
            BG_WINDOW,
        );
    }

    // Badge de origem/formato no canto superior direito da thumbnail.
    let badge_label = match entry.source {
        WallpaperSource::SteamWorkshop { .. } => String::from("STEAM"),
        WallpaperSource::Local => media_extension_badge(&entry.media_path),
    };
    let badge_bg = match entry.source {
        WallpaperSource::SteamWorkshop { .. } => Color32::from_rgba_unmultiplied(15, 23, 42, 215),
        WallpaperSource::Local => Color32::from_rgba_unmultiplied(14, 17, 22, 215),
    };
    let badge_fg = match entry.source {
        WallpaperSource::SteamWorkshop { .. } => ACCENT_HOVER,
        WallpaperSource::Local => TEXT_PRIMARY,
    };
    let badge_w = 14.0 + badge_label.len() as f32 * 6.5;
    let badge_rect = Rect::from_min_size(
        Pos2::new(thumb_rect.right() - badge_w - 8.0, thumb_rect.top() + 8.0),
        Vec2::new(badge_w, 20.0),
    );
    painter.rect_filled(badge_rect, CornerRadius::same(4), badge_bg);
    painter.text(
        badge_rect.center(),
        Align2::CENTER_CENTER,
        badge_label,
        FontId::proportional(10.5),
        badge_fg,
    );

    // Rodape com titulo truncado + formato + botao Aplicar/Ativo.
    let max_chars = ((card_w - 20.0) / 7.1).floor().max(12.0) as usize;
    let truncated = truncate_title(&entry.title, max_chars);
    painter.text(
        Pos2::new(card_rect.left() + 10.0, thumb_rect.bottom() + 16.0),
        Align2::LEFT_CENTER,
        truncated,
        FontId::proportional(13.0),
        TEXT_PRIMARY,
    );

    let ext_label = media_extension_badge(&entry.media_path);
    painter.text(
        Pos2::new(card_rect.left() + 10.0, thumb_rect.bottom() + 38.0),
        Align2::LEFT_CENTER,
        ext_label,
        FontId::proportional(11.0),
        TEXT_MUTED,
    );

    let btn_rect = Rect::from_min_size(
        Pos2::new(card_rect.right() - 68.0, thumb_rect.bottom() + 27.0),
        Vec2::new(58.0, 22.0),
    );
    let btn_resp = ui.interact(btn_rect, ui.id().with(&entry.media_path), Sense::click());
    let btn_bg = if is_active {
        ACCENT.gamma_multiply(0.22)
    } else if btn_resp.hovered() {
        ACCENT
    } else {
        Color32::from_rgb(33, 41, 52)
    };
    let btn_fg = if is_active {
        ACCENT_HOVER
    } else if btn_resp.hovered() {
        BG_WINDOW
    } else {
        TEXT_PRIMARY
    };
    painter.rect_filled(btn_rect, CornerRadius::same(4), btn_bg);
    painter.text(
        btn_rect.center(),
        Align2::CENTER_CENTER,
        if is_active { "Ativo" } else { "Aplicar" },
        FontId::proportional(11.5),
        btn_fg,
    );

    if btn_resp.clicked() {
        clicked = true;
    }

    // Borda desenhada por cima para destacar exatamente o contorno do card.
    painter.rect_stroke(card_rect, radius, border, StrokeKind::Inside);

    // Tooltip com titulo completo e caminho real do arquivo.
    let tooltip_text = format!("{}\n{}", entry.title, entry.media_path.display());
    card_resp.on_hover_text(tooltip_text);

    clicked
}

fn thumbnail_worker_loop(rx: Receiver<ThumbRequest>, tx: Sender<ThumbResult>) {
    while let Ok(req) = rx.recv() {
        let image = decode_preview_thumbnail(&req.path);
        if tx
            .send(ThumbResult {
                path: req.path,
                image,
            })
            .is_err()
        {
            break;
        }
        req.ctx.request_repaint();
    }
}

/// Decodifica a imagem de preview em background e redimensiona para no maximo `240x135`.
/// Para `.gif`, decodifica APENAS o primeiro frame para evitar pico de memoria.
fn decode_preview_thumbnail(path: &Path) -> Option<ColorImage> {
    let is_gif = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gif"));

    let dynamic = if is_gif {
        let file = File::open(path).ok()?;
        let decoder = GifDecoder::new(BufReader::new(file)).ok()?;
        let first_frame = decoder.into_frames().next()?.ok()?;
        image::DynamicImage::ImageRgba8(first_frame.into_buffer())
    } else {
        ImageReader::open(path)
            .ok()?
            .with_guessed_format()
            .ok()?
            .decode()
            .ok()?
    };

    let resized = dynamic.resize_to_fill(THUMB_MAX_W, THUMB_MAX_H, FilterType::Triangle);
    let rgba = resized.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

fn settings_section(ui: &mut Ui, title: &str, add_contents: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(BG_CARD)
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).size(14.5).strong().color(TEXT_PRIMARY));
            ui.add_space(10.0);
            add_contents(ui);
        });
}

fn draw_pill(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) {
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).strong().color(fg));
        });
}

fn tab_button(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let fill = if selected {
        ACCENT.gamma_multiply(0.18)
    } else {
        Color32::TRANSPARENT
    };
    let fg = if selected { ACCENT_HOVER } else { TEXT_SECONDARY };
    let stroke = if selected {
        Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.6))
    } else {
        Stroke::new(1.0_f32, Color32::TRANSPARENT)
    };
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).color(fg))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(88.0, 30.0)),
    )
}

fn filter_chip(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let fill = if selected { ACCENT } else { BG_CARD };
    let fg = if selected { BG_WINDOW } else { TEXT_SECONDARY };
    let stroke = if selected {
        Stroke::NONE
    } else {
        Stroke::new(1.0_f32, BORDER_SUBTLE)
    };
    ui.add(
        egui::Button::new(RichText::new(label).size(12.5).color(fg))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(12))
            .min_size(Vec2::new(56.0, 26.0)),
    )
}

fn matches_filter(entry: &WallpaperEntry, query: &str, filter: SourceFilter) -> bool {
    let source_ok = match filter {
        SourceFilter::All => true,
        SourceFilter::Steam => matches!(entry.source, WallpaperSource::SteamWorkshop { .. }),
        SourceFilter::Local => matches!(entry.source, WallpaperSource::Local),
    };
    if !source_ok {
        return false;
    }

    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }

    let q = trimmed.to_lowercase();
    entry.title.to_lowercase().contains(&q)
        || entry
            .media_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_lowercase().contains(&q))
}

fn truncate_title(title: &str, max_chars: usize) -> String {
    let chars: Vec<char> = title.chars().collect();
    if chars.len() <= max_chars {
        title.to_string()
    } else if max_chars <= 1 {
        String::from("…")
    } else {
        let mut out: String = chars[..max_chars - 1].iter().collect();
        out.push('…');
        out
    }
}

fn media_extension_badge(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from("VIDEO"))
}

fn paths_equal_case_insensitive(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

fn apply_dark_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_WINDOW;
    visuals.panel_fill = BG_PANEL;
    visuals.faint_bg_color = BG_CARD;
    visuals.extreme_bg_color = BG_WINDOW;
    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.32);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(30, 37, 46);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.bg_fill = BG_CARD_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.8));
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.bg_fill = ACCENT.gamma_multiply(0.28);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);
    ctx.set_visuals(visuals);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{matches_filter, media_extension_badge, truncate_title, SourceFilter};
    use crate::library::{WallpaperEntry, WallpaperSource};

    fn sample_entry(title: &str, path: &str, source: WallpaperSource) -> WallpaperEntry {
        WallpaperEntry {
            title: String::from(title),
            media_path: PathBuf::from(path),
            preview_path: None,
            source,
        }
    }

    #[test]
    fn filter_matches_source_and_case_insensitive_query() {
        let steam = sample_entry(
            "Nier:Automata (Amusement Park)",
            r"C:\ws\930835837\loop.mp4",
            WallpaperSource::SteamWorkshop {
                item_id: String::from("930835837"),
            },
        );
        let local = sample_entry(
            "Cyber City",
            r"C:\videos\cyber.webm",
            WallpaperSource::Local,
        );

        assert!(matches_filter(&steam, "", SourceFilter::All));
        assert!(matches_filter(&steam, "nier", SourceFilter::Steam));
        assert!(!matches_filter(&steam, "nier", SourceFilter::Local));
        assert!(matches_filter(&local, "cyber", SourceFilter::Local));
        assert!(matches_filter(&local, "webm", SourceFilter::All));
        assert!(!matches_filter(&local, "nier", SourceFilter::All));
    }

    #[test]
    fn truncate_title_handles_unicode_safely() {
        assert_eq!(truncate_title("Akihiko", 10), "Akihiko");
        assert_eq!(truncate_title("恕瑞玛 Azir Emperor", 8), "恕瑞玛 Azi…");
        assert_eq!(truncate_title("abc", 1), "…");
    }

    #[test]
    fn extension_badge_uppercases_and_falls_back() {
        assert_eq!(media_extension_badge(&PathBuf::from("a.mp4")), "MP4");
        assert_eq!(media_extension_badge(&PathBuf::from("b.gif")), "GIF");
        assert_eq!(media_extension_badge(&PathBuf::from("noext")), "VIDEO");
    }
}
