#[allow(dead_code)]
mod config;
mod guard;
mod library;
mod player;
mod shell;
mod tray;
mod ui;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};

const DEFAULT_DURATION_SECS: u64 = 8;

struct CliArgs {
    duration_secs: u64,
    file: Option<PathBuf>,
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--ui") {
        return ui::run_ui();
    }

    let cli = parse_cli_args(&args)?;

    shell::enable_dpi_awareness()?;

    let gpu = shell::select_minimum_power_gpu()?;
    println!(
        "[dxgi] iGPU selecionada (MINIMUM_POWER): {} (vendor=0x{:04X}, device=0x{:04X}, VRAM dedicada={} MiB)",
        gpu.name, gpu.vendor_id, gpu.device_id, gpu.dedicated_vram_mb
    );

    let host = shell::DesktopHost::create()?;

    if let Some(media_path) = cli.file {
        let mpv = player::MpvPlayer::new(host.hwnd_raw(), &gpu.name)?;
        mpv.load_file(&media_path)?;

        println!(
            "[m2] Reproduzindo '{}' atras dos icones por {}s (pressione Ctrl+C para encerrar antes)...",
            media_path.display(),
            cli.duration_secs
        );

        let loop_res = host.run_event_loop(Duration::from_secs(cli.duration_secs));
        // Ordem inversa de criacao obrigatoria: destruir libmpv antes do HWND hospedeiro.
        drop(mpv);
        drop(host);
        loop_res?;

        println!("[m2] Encerrado com liberacao do libmpv e restauracao limpa do papel de parede.");
        return Ok(());
    }

    println!(
        "[m1] Janela Win32 GDI escura ativa atras dos icones por {}s (pressione Ctrl+C para encerrar antes)...",
        cli.duration_secs
    );

    host.run_event_loop(Duration::from_secs(cli.duration_secs))?;
    drop(host);

    println!("[m1] Encerrado com restauracao limpa do papel de parede.");
    Ok(())
}

fn parse_cli_args(args: &[String]) -> Result<CliArgs> {
    let mut duration_secs = DEFAULT_DURATION_SECS;
    let mut file = None;
    let mut iter = args.iter();

    while let Some(arg) = iter.next() {
        if arg == "--duration" {
            let value = iter
                .next()
                .ok_or_else(|| anyhow!("faltou informar o valor apos --duration"))?;
            duration_secs = parse_positive_secs(value)?;
        } else if let Some(value) = arg.strip_prefix("--duration=") {
            duration_secs = parse_positive_secs(value)?;
        } else if arg == "--file" {
            let value = iter
                .next()
                .ok_or_else(|| anyhow!("faltou informar o caminho apos --file"))?;
            file = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--file=") {
            file = Some(PathBuf::from(value));
        } else {
            return Err(anyhow!("argumento desconhecido: '{}'", arg));
        }
    }

    Ok(CliArgs {
        duration_secs,
        file,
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
