#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod guard;
mod library;
mod logging;
mod player;
mod shell;
mod tray;
mod ui;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};

struct CliArgs {
    duration_secs: Option<u64>,
    file: Option<PathBuf>,
    no_pause_battery: bool,
    no_pause_occlusion: bool,
    reload_only: bool,
    list_only: bool,
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        logging::write_fatal(&format!("panic: {info}"));
    }));

    let exit_code = match run() {
        Ok(()) => 0,
        Err(err) => {
            let message = format!("{err:#}");
            logging::write_fatal(&message);
            eprintln!("Erro: {message}");
            1
        }
    };
    std::process::exit(exit_code);
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--ui") {
        return ui::run_ui();
    }

    // Build release usa subsistema GUI: reaproveita o terminal pai apenas para comandos de CLI.
    if args.iter().any(|a| a == "--list" || a == "--reload") {
        shell::attach_parent_console();
    }

    let cli = parse_cli_args(&args)?;

    if cli.reload_only {
        if guard::signal_daemon_reload() {
            println!("[ipc] Sinal de reload enviado ao daemon em execucao.");
            return Ok(());
        }
        return Err(anyhow!(
            "nenhum daemon fastwallpaper em execucao para receber --reload"
        ));
    }

    if cli.list_only {
        return print_detected_library();
    }

    let Some(_instance_lock) = shell::acquire_single_instance()? else {
        println!("[daemon] Ja existe uma instancia do fastwallpaper rodando; enviando sinal de reload.");
        let _ = guard::signal_daemon_reload();
        return Ok(());
    };

    let app_cfg = config::AppConfig::load_or_create()?;
    if let Ok(cfg_path) = config::AppConfig::default_path() {
        println!("[config] Carregado: {}", cfg_path.display());
    }
    log_library_summary(&app_cfg);

    shell::enable_dpi_awareness()?;

    let gpu = shell::select_minimum_power_gpu()?;
    println!(
        "[dxgi] iGPU selecionada (MINIMUM_POWER): {} (vendor=0x{:04X}, device=0x{:04X}, VRAM dedicada={} MiB)",
        gpu.name, gpu.vendor_id, gpu.device_id, gpu.dedicated_vram_mb
    );

    let host = shell::DesktopHost::create()?;

    let policy = guard::GuardPolicy {
        pause_on_battery: app_cfg.pause_on_battery && !cli.no_pause_battery,
        pause_on_occlusion: app_cfg.pause_on_occlusion && !cli.no_pause_occlusion,
    };
    let mut power_guard = guard::PowerOcclusionGuard::new(host.hwnd_raw(), policy)?;

    let initial_media = cli
        .file
        .clone()
        .or_else(|| app_cfg.active_wallpaper.clone());
    let cli_override_active = cli.file.is_some();

    let mut mpv: Option<player::MpvPlayer> = None;
    if let Some(ref media_path) = initial_media {
        attach_or_switch_media(&host, &gpu.name, &mut mpv, media_path);
    } else {
        println!("[daemon] Nenhum wallpaper ativo configurado; aguardando escolha na bandeja.");
    }

    power_guard.apply_to_player(mpv.as_mut())?;

    let system_tray = tray::SystemTray::new()?;
    system_tray.set_status_tooltip(&tray::format_status_tooltip(
        power_guard.reasons(),
        mpv.as_ref().and_then(|m| m.current_file()),
    ));
    if let Some(secs) = cli.duration_secs {
        println!(
            "[daemon] Bandeja ativa por {}s (pressione Ctrl+C ou clique em Sair na bandeja)...",
            secs
        );
    } else {
        println!("[daemon] Residente na bandeja do sistema (use o icone da bandeja ou Ctrl+C para sair).");
    }

    let loop_res = host.run_event_loop_with_hook(cli.duration_secs.map(Duration::from_secs), || {
        while let Some(action) = system_tray.poll_action() {
            match action {
                tray::TrayAction::ChooseWallpaper => {
                    if let Err(err) = tray::SystemTray::spawn_ui_process() {
                        eprintln!("[tray] falha ao abrir janela --ui: {err:#}");
                    }
                }
                tray::TrayAction::TogglePause => {
                    match power_guard.toggle_manual_pause(mpv.as_mut()) {
                        Ok(manual_paused) => system_tray.set_manual_pause_checked(manual_paused),
                        Err(err) => eprintln!("[tray] falha ao alternar pausa manual: {err:#}"),
                    }
                }
                tray::TrayAction::Quit => {
                    shell::request_quit();
                }
            }
        }

        if power_guard.take_reload_requested() {
            handle_live_reload(
                &host,
                &gpu.name,
                cli.no_pause_battery,
                cli.no_pause_occlusion,
                cli_override_active,
                &mut power_guard,
                &mut mpv,
            );
        }

        if let Err(err) = power_guard.poll_and_apply(mpv.as_mut()) {
            eprintln!("[guard] erro ao aplicar estado de pausa: {err:#}");
        }

        system_tray.set_status_tooltip(&tray::format_status_tooltip(
            power_guard.reasons(),
            mpv.as_ref().and_then(|m| m.current_file()),
        ));
    });

    // Ordem inversa de criacao obrigatoria: bandeja -> guardiao -> libmpv -> HWND desktop -> mutex.
    drop(system_tray);
    drop(power_guard);
    drop(mpv);
    drop(host);
    drop(_instance_lock);
    loop_res?;

    println!("[daemon] Encerrado com limpeza completa e restauracao do papel de parede.");
    Ok(())
}

fn attach_or_switch_media(
    host: &shell::DesktopHost,
    gpu_name: &str,
    mpv_slot: &mut Option<player::MpvPlayer>,
    media_path: &Path,
) {
    if !media_path.is_file() {
        eprintln!(
            "[daemon] Aviso: midia '{}' nao encontrada; mantendo daemon pronto na bandeja.",
            media_path.display()
        );
        return;
    }

    if let Some(ref mut existing) = mpv_slot {
        if existing.current_file() == Some(media_path) {
            return;
        }
        if let Err(err) = existing.load_file(media_path) {
            eprintln!("[reload] falha ao trocar midia ao vivo: {err:#}");
        }
        return;
    }

    match player::MpvPlayer::new(host.hwnd_raw(), gpu_name) {
        Ok(mut created) => {
            if let Err(err) = created.load_file(media_path) {
                eprintln!("[mpv] falha ao carregar '{}': {err:#}", media_path.display());
            } else {
                host.schedule_working_set_trim();
                *mpv_slot = Some(created);
            }
        }
        Err(err) => {
            eprintln!("[mpv] indisponivel ({err:#}); daemon seguira ativo na bandeja.");
        }
    }
}

fn handle_live_reload(
    host: &shell::DesktopHost,
    gpu_name: &str,
    cli_no_pause_battery: bool,
    cli_no_pause_occlusion: bool,
    cli_override_active: bool,
    power_guard: &mut guard::PowerOcclusionGuard,
    mpv_slot: &mut Option<player::MpvPlayer>,
) {
    let new_cfg = match config::AppConfig::load_or_create() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("[reload] falha ao recarregar config.toml: {err:#}");
            return;
        }
    };

    let new_policy = guard::GuardPolicy {
        pause_on_battery: new_cfg.pause_on_battery && !cli_no_pause_battery,
        pause_on_occlusion: new_cfg.pause_on_occlusion && !cli_no_pause_occlusion,
    };
    if let Err(err) = power_guard.update_policy(new_policy, mpv_slot.as_mut()) {
        eprintln!("[reload] falha ao atualizar GuardPolicy: {err:#}");
    }

    if !cli_override_active {
        let was_empty = mpv_slot.is_none();
        match new_cfg.active_wallpaper {
            Some(ref new_path) => {
                attach_or_switch_media(host, gpu_name, mpv_slot, new_path);
                if was_empty && mpv_slot.is_some() {
                    let _ = power_guard.apply_to_player(mpv_slot.as_mut());
                }
            }
            None => {
                if let Some(ref mut existing) = mpv_slot {
                    if existing.current_file().is_some() {
                        if let Err(err) = existing.stop() {
                            eprintln!("[reload] falha ao parar reproducao: {err:#}");
                        }
                    }
                }
            }
        }
    }

    println!("[reload] Configuracao reaplicada ao vivo.");
}

fn log_library_summary(cfg: &config::AppConfig) {
    let entries = library::scan_library(cfg);
    let mut local_count = 0usize;
    let mut steam_count = 0usize;
    for entry in &entries {
        match entry.source {
            library::WallpaperSource::Local => local_count += 1,
            library::WallpaperSource::SteamWorkshop { .. } => steam_count += 1,
        }
    }
    println!(
        "[library] {} wallpaper(s) detectados (Local: {}, Steam Workshop video: {})",
        entries.len(),
        local_count,
        steam_count
    );
}

fn print_detected_library() -> Result<()> {
    let cfg = config::AppConfig::load_or_create()?;
    println!(
        "Steam Workshop dir: {}",
        cfg.steam_workshop_dir
            .as_ref()
            .map_or_else(|| String::from("(nao detectado)"), |p| p.display().to_string())
    );
    let entries = library::scan_library(&cfg);
    let steam_videos: Vec<_> = entries
        .iter()
        .filter(|e| matches!(e.source, library::WallpaperSource::SteamWorkshop { .. }))
        .collect();
    let local_videos: Vec<_> = entries
        .iter()
        .filter(|e| matches!(e.source, library::WallpaperSource::Local))
        .collect();

    println!(
        "Total: {} | Local: {} | Steam Workshop (type=video): {}",
        entries.len(),
        local_videos.len(),
        steam_videos.len()
    );
    for entry in &entries {
        let tag = match &entry.source {
            library::WallpaperSource::Local => String::from("local"),
            library::WallpaperSource::SteamWorkshop { item_id } => format!("steam:{item_id}"),
        };
        println!(
            "  - [{}] {} -> {}",
            tag,
            entry.title,
            entry.media_path.display()
        );
    }
    Ok(())
}

fn parse_cli_args(args: &[String]) -> Result<CliArgs> {
    let mut duration_secs = None;
    let mut file = None;
    let mut no_pause_battery = false;
    let mut no_pause_occlusion = false;
    let mut reload_only = false;
    let mut list_only = false;
    let mut iter = args.iter();

    while let Some(arg) = iter.next() {
        if arg == "--duration" {
            let value = iter
                .next()
                .ok_or_else(|| anyhow!("faltou informar o valor apos --duration"))?;
            duration_secs = Some(parse_positive_secs(value)?);
        } else if let Some(value) = arg.strip_prefix("--duration=") {
            duration_secs = Some(parse_positive_secs(value)?);
        } else if arg == "--file" {
            let value = iter
                .next()
                .ok_or_else(|| anyhow!("faltou informar o caminho apos --file"))?;
            file = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--file=") {
            file = Some(PathBuf::from(value));
        } else if arg == "--no-pause-battery" {
            no_pause_battery = true;
        } else if arg == "--no-pause-occlusion" {
            no_pause_occlusion = true;
        } else if arg == "--reload" {
            reload_only = true;
        } else if arg == "--list" {
            list_only = true;
        } else {
            return Err(anyhow!("argumento desconhecido: '{}'", arg));
        }
    }

    Ok(CliArgs {
        duration_secs,
        file,
        no_pause_battery,
        no_pause_occlusion,
        reload_only,
        list_only,
    })
}

fn parse_positive_secs(value: &str) -> Result<u64> {
    let secs: u64 = value
        .parse()
        .with_context(|| format!("valor invalido para --duration: '{}'", value))?;
    if secs == 0 {
        return Err(anyhow!("--duration deve ser maior que 0"));
    }
    Ok(secs)
}
