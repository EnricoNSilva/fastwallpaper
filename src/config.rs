//! Configuracao TOML (sera expandida no Milestone 4).

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub active_wallpaper: Option<String>,
    pub pause_on_battery: bool,
    pub pause_on_fullscreen: bool,
    pub pause_on_maximized: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_wallpaper: None,
            pause_on_battery: true,
            pause_on_fullscreen: true,
            pause_on_maximized: true,
        }
    }
}
