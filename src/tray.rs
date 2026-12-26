//! Icone minimo na bandeja do sistema (`tray-icon`) integrado ao loop `GetMessageW`.
//! Gera icone RGBA 32x32 em memoria sem arquivos `.ico` externos.

use std::cell::RefCell;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::guard::PauseReasons;

const ICON_SIZE: u32 = 32;
// Limite do szTip do NOTIFYICONDATAW (128 code units incluindo NUL).
const MAX_TOOLTIP_CHARS: usize = 127;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ChooseWallpaper,
    TogglePause,
    Quit,
}

pub struct SystemTray {
    tray: TrayIcon,
    last_tooltip: RefCell<String>,
    pause_item: MenuItem,
    choose_id: MenuId,
    pause_id: MenuId,
    quit_id: MenuId,
}

impl SystemTray {
    /// Cria o icone na bandeja e anexa o menu de contexto na thread atual do `GetMessageW`.
    pub fn new() -> Result<Self> {
        let icon = build_in_memory_icon()?;

        let menu = Menu::new();
        let choose_item = MenuItem::new("Escolher Wallpaper", true, None);
        let pause_item = MenuItem::new("Pausar / Retomar", true, None);
        let separator = PredefinedMenuItem::separator();
        let quit_item = MenuItem::new("Sair", true, None);

        let choose_id = choose_item.id().clone();
        let pause_id = pause_item.id().clone();
        let quit_id = quit_item.id().clone();

        menu.append(&choose_item)
            .context("falha ao adicionar item 'Escolher Wallpaper' ao menu")?;
        menu.append(&pause_item)
            .context("falha ao adicionar item 'Pausar / Retomar' ao menu")?;
        menu.append(&separator)
            .context("falha ao adicionar separador ao menu da bandeja")?;
        menu.append(&quit_item)
            .context("falha ao adicionar item 'Sair' ao menu")?;

        let tray = TrayIconBuilder::new()
            .with_tooltip("fastwallpaper")
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .build()
            .context("falha ao registrar icone na bandeja do Windows")?;

        Ok(Self {
            tray,
            last_tooltip: RefCell::new(String::from("fastwallpaper")),
            pause_item,
            choose_id,
            pause_id,
            quit_id,
        })
    }

    /// Drena um clique pendente do menu da bandeja sem bloquear.
    pub fn poll_action(&self) -> Option<TrayAction> {
        let event = MenuEvent::receiver().try_recv().ok()?;
        if event.id == self.choose_id {
            Some(TrayAction::ChooseWallpaper)
        } else if event.id == self.pause_id {
            Some(TrayAction::TogglePause)
        } else if event.id == self.quit_id {
            Some(TrayAction::Quit)
        } else {
            None
        }
    }

    /// Atualiza o rotulo de pausa manual para refletir o estado atual na bandeja.
    pub fn set_manual_pause_checked(&self, manual_paused: bool) {
        let label = if manual_paused {
            "Retomar (Pausado)"
        } else {
            "Pausar / Retomar"
        };
        self.pause_item.set_text(label);
    }

    /// Atualiza o tooltip do icone apenas quando o texto muda (evita chamadas Shell_NotifyIcon redundantes).
    pub fn set_status_tooltip(&self, text: &str) {
        if self.last_tooltip.borrow().as_str() == text {
            return;
        }
        if self.tray.set_tooltip(Some(text)).is_ok() {
            text.clone_into(&mut self.last_tooltip.borrow_mut());
        }
    }

    /// Abre o processo filho efemero `fastwallpaper.exe --ui`.
    pub fn spawn_ui_process() -> Result<()> {
        let exe = std::env::current_exe().context("falha ao resolver caminho do executavel atual")?;
        Command::new(exe)
            .arg("--ui")
            .spawn()
            .context("falha ao iniciar processo filho fastwallpaper.exe --ui")?;
        Ok(())
    }
}

/// Monta o tooltip da bandeja a partir dos motivos de pausa e do wallpaper atual.
pub fn format_status_tooltip(reasons: PauseReasons, current_file: Option<&Path>) -> String {
    let Some(file) = current_file else {
        return String::from("fastwallpaper — Sem wallpaper ativo");
    };

    let header = if reasons.is_paused() {
        let mut labels = Vec::with_capacity(4);
        if reasons.manual {
            labels.push("manual");
        }
        if reasons.on_battery {
            labels.push("bateria");
        }
        if reasons.occluded {
            labels.push("oclusão");
        }
        if reasons.session_locked {
            labels.push("tela bloqueada");
        }
        format!("fastwallpaper — Pausado ({})", labels.join(", "))
    } else {
        String::from("fastwallpaper — Ativo")
    };

    let name = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("wallpaper");
    let full = format!("{header}\n{name}");
    if full.chars().count() <= MAX_TOOLTIP_CHARS {
        full
    } else {
        let mut cut: String = full.chars().take(MAX_TOOLTIP_CHARS - 1).collect();
        cut.push('…');
        cut
    }
}

fn build_in_memory_icon() -> Result<Icon> {
    let rgba = generate_icon_rgba_32x32();
    Icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE)
        .context("falha ao construir icone RGBA 32x32 da bandeja")
}

/// Desenha em memoria um icone 32x32 com moldura azul-ciano (`#38BDF8`), fundo escuro (`#12181E`)
/// e simbolo "Play" centralizado em branco.
fn generate_icon_rgba_32x32() -> Vec<u8> {
    let size = ICON_SIZE as i32;
    let mut buf = vec![0u8; (ICON_SIZE * ICON_SIZE * 4) as usize];

    for y in 0..size {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;

            // Recorte suave dos 4 cantos externos (raio simples de 4px).
            let dx_edge = x.min(size - 1 - x);
            let dy_edge = y.min(size - 1 - y);
            if dx_edge + dy_edge < 3 {
                continue;
            }

            let is_border = x <= 2 || x >= size - 3 || y <= 2 || y >= size - 3;

            // Triangulo "Play" apontando para a direita: x em [12..=22], |y - 15.5| proporcional.
            let in_play_triangle = if (12..=22).contains(&x) {
                let progress = 22 - x; // 10 na base esquerda, 0 na ponta direita
                let half_h = (progress * 7) / 10;
                let center_y = 15;
                (y - center_y).abs() <= half_h
            } else {
                false
            };

            let (r, g, b, a) = if in_play_triangle {
                (240, 249, 255, 255)
            } else if is_border {
                (56, 189, 248, 255)
            } else {
                (18, 24, 30, 255)
            };

            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = a;
        }
    }

    buf
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{format_status_tooltip, generate_icon_rgba_32x32, ICON_SIZE, MAX_TOOLTIP_CHARS};
    use crate::guard::PauseReasons;

    #[test]
    fn tooltip_reflects_active_paused_and_empty_states() {
        let file = Path::new(r"C:\ws\930835837\Nier Park.mp4");
        assert_eq!(
            format_status_tooltip(PauseReasons::default(), None),
            "fastwallpaper — Sem wallpaper ativo"
        );
        assert_eq!(
            format_status_tooltip(PauseReasons::default(), Some(file)),
            "fastwallpaper — Ativo\nNier Park"
        );
        let reasons = PauseReasons {
            on_battery: true,
            occluded: true,
            ..PauseReasons::default()
        };
        assert_eq!(
            format_status_tooltip(reasons, Some(file)),
            "fastwallpaper — Pausado (bateria, oclusão)\nNier Park"
        );
        let long = "x".repeat(300);
        let long_path = format!(r"C:\{long}.mp4");
        let tip = format_status_tooltip(PauseReasons::default(), Some(Path::new(&long_path)));
        assert_eq!(tip.chars().count(), MAX_TOOLTIP_CHARS);
    }

    #[test]
    fn generated_tray_icon_has_valid_rgba_dimensions_and_opaque_center() {
        let bytes = generate_icon_rgba_32x32();
        assert_eq!(bytes.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);

        // Pixel central (15, 15) faz parte do triangulo Play branco opaco.
        let center_idx = ((15 * ICON_SIZE + 15) * 4) as usize;
        assert_eq!(bytes[center_idx + 3], 255);
        assert!(bytes[center_idx] >= 200);
    }
}
