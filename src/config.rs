//! Configuracao persistente em `%APPDATA%\fastwallpaper\config.toml` (100% safe Rust).

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

const APP_DIR_NAME: &str = "fastwallpaper";
const CONFIG_FILE_NAME: &str = "config.toml";
const DEFAULT_STEAM_WORKSHOP_431960: &str =
    r"C:\Program Files (x86)\Steam\steamapps\workshop\content\431960";
const DEFAULT_STEAM_LIBRARY_VDF: &str =
    r"C:\Program Files (x86)\Steam\steamapps\libraryfolders.vdf";

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub active_wallpaper: Option<PathBuf>,
    pub local_dirs: Vec<PathBuf>,
    pub steam_workshop_dir: Option<PathBuf>,
    #[serde(default = "default_true")]
    pub pause_on_battery: bool,
    #[serde(default = "default_true")]
    pub pause_on_occlusion: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_wallpaper: None,
            local_dirs: Vec::new(),
            steam_workshop_dir: detect_steam_workshop_dir(),
            pause_on_battery: true,
            pause_on_occlusion: true,
        }
    }
}

impl AppConfig {
    /// Retorna `%APPDATA%\fastwallpaper\config.toml`.
    pub fn default_path() -> Result<PathBuf> {
        let appdata = std::env::var_os("APPDATA")
            .ok_or_else(|| anyhow!("variavel de ambiente APPDATA nao definida"))?;
        Ok(PathBuf::from(appdata)
            .join(APP_DIR_NAME)
            .join(CONFIG_FILE_NAME))
    }

    /// Carrega `%APPDATA%\fastwallpaper\config.toml`, criando-o com valores padrao se nao existir.
    pub fn load_or_create() -> Result<Self> {
        let path = Self::default_path()?;
        if path.is_file() {
            let mut cfg = Self::load_from_path(&path)?;
            if cfg.steam_workshop_dir.is_none() {
                cfg.steam_workshop_dir = detect_steam_workshop_dir();
            }
            Ok(cfg)
        } else {
            let cfg = Self::default();
            cfg.save_to_path(&path)?;
            Ok(cfg)
        }
    }

    /// Le e desserializa um arquivo `config.toml` especifico.
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("falha ao ler configuracao em '{}'", path.display()))?;
        toml::from_str(&raw)
            .with_context(|| format!("TOML invalido em '{}'", path.display()))
    }

    /// Salva atomicamente em `%APPDATA%\fastwallpaper\config.toml`.
    pub fn save(&self) -> Result<PathBuf> {
        let path = Self::default_path()?;
        self.save_to_path(&path)?;
        Ok(path)
    }

    /// Salva atomicamente escrevendo em `<arquivo>.tmp`, sincronizando e renomeando.
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).with_context(|| {
                    format!("falha ao criar diretorio de config '{}'", parent.display())
                })?;
            }
        }

        let serialized =
            toml::to_string_pretty(self).context("falha ao serializar AppConfig para TOML")?;

        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(CONFIG_FILE_NAME);
        let tmp_path = path.with_file_name(format!("{file_name}.tmp"));

        {
            let mut tmp_file = File::create(&tmp_path).with_context(|| {
                format!(
                    "falha ao criar arquivo temporario '{}'",
                    tmp_path.display()
                )
            })?;
            tmp_file
                .write_all(serialized.as_bytes())
                .with_context(|| format!("falha ao gravar '{}'", tmp_path.display()))?;
            tmp_file
                .sync_all()
                .with_context(|| format!("falha ao sincronizar '{}'", tmp_path.display()))?;
        }

        fs::rename(&tmp_path, path).with_context(|| {
            format!(
                "falha ao renomear atomicamente '{}' para '{}'",
                tmp_path.display(),
                path.display()
            )
        })?;

        Ok(())
    }
}

/// Comando gravado na chave Run: caminho do executavel entre aspas (suporta espacos).
pub fn autostart_command_for(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// Retorna `true` se `HKCU\...\Run\FastWallpaper` aponta para o executavel atual.
pub fn is_autostart_enabled() -> Result<bool> {
    let exe = std::env::current_exe().context("falha ao resolver executavel atual")?;
    let expected = autostart_command_for(&exe);
    Ok(crate::shell::autostart::read_value()?
        .is_some_and(|v| v.trim().eq_ignore_ascii_case(&expected)))
}

/// Ativa/desativa a inicializacao automatica com o Windows (sem Administrador).
pub fn set_autostart_enabled(enabled: bool) -> Result<()> {
    if enabled {
        let exe = std::env::current_exe().context("falha ao resolver executavel atual")?;
        crate::shell::autostart::write_value(&autostart_command_for(&exe))
    } else {
        crate::shell::autostart::delete_value()
    }
}

/// Auto-detecta a pasta `workshop\content\431960` (Wallpaper Engine) na instalacao padrao
/// da Steam ou em bibliotecas secundarias listadas em `libraryfolders.vdf`.
pub fn detect_steam_workshop_dir() -> Option<PathBuf> {
    let default_dir = PathBuf::from(DEFAULT_STEAM_WORKSHOP_431960);
    if default_dir.is_dir() {
        return Some(default_dir);
    }

    let vdf_path = Path::new(DEFAULT_STEAM_LIBRARY_VDF);
    if let Ok(vdf_content) = fs::read_to_string(vdf_path) {
        for lib_root in parse_steam_library_roots(&vdf_content) {
            let candidate = lib_root
                .join("steamapps")
                .join("workshop")
                .join("content")
                .join("431960");
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }

    None
}

fn parse_steam_library_roots(vdf_content: &str) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for line in vdf_content.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("\"path\"") else {
            continue;
        };
        let rest = rest.trim();
        if let Some(unquoted) = rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            let normalized = unquoted.replace("\\\\", "\\");
            if !normalized.is_empty() {
                roots.push(PathBuf::from(normalized));
            }
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{autostart_command_for, parse_steam_library_roots, AppConfig};

    #[test]
    fn autostart_command_quotes_paths_with_spaces() {
        let exe = PathBuf::from(r"C:\Users\eoric\OneDrive - FEI\fastwallpaper\fastwallpaper.exe");
        assert_eq!(
            autostart_command_for(&exe),
            r#""C:\Users\eoric\OneDrive - FEI\fastwallpaper\fastwallpaper.exe""#
        );
    }

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempTestDir(PathBuf);

    impl TempTestDir {
        fn new(label: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "fastwallpaper_cfg_test_{}_{}_{}",
                label,
                std::process::id(),
                id
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("temp dir failed: {e}"));
            Self(dir)
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn default_values_enable_power_and_occlusion_guards() {
        let cfg = AppConfig::default();
        assert!(cfg.active_wallpaper.is_none());
        assert!(cfg.local_dirs.is_empty());
        assert!(cfg.pause_on_battery);
        assert!(cfg.pause_on_occlusion);
    }

    #[test]
    fn toml_roundtrip_and_partial_deserialization() {
        let original = AppConfig {
            active_wallpaper: Some(PathBuf::from(r"C:\Videos\loop.mp4")),
            local_dirs: vec![PathBuf::from(r"C:\Videos"), PathBuf::from(r"D:\Wallpapers")],
            steam_workshop_dir: Some(PathBuf::from(
                r"C:\Program Files (x86)\Steam\steamapps\workshop\content\431960",
            )),
            pause_on_battery: false,
            pause_on_occlusion: true,
        };

        let raw = toml::to_string_pretty(&original).unwrap_or_else(|e| panic!("serialize: {e}"));
        let parsed: AppConfig =
            toml::from_str(&raw).unwrap_or_else(|e| panic!("deserialize: {e}"));
        assert_eq!(parsed, original);

        // TOML parcial deve preencher defaults sem falhar.
        let minimal: AppConfig = toml::from_str("pause_on_battery = false\n")
            .unwrap_or_else(|e| panic!("minimal toml: {e}"));
        assert!(!minimal.pause_on_battery);
        assert!(minimal.pause_on_occlusion);
        assert!(minimal.local_dirs.is_empty());
    }

    #[test]
    fn atomic_save_creates_nested_dir_overwrites_and_removes_tmp() {
        let temp = TempTestDir::new("atomic");
        let cfg_path = temp.0.join("nested").join("config.toml");
        let tmp_path = temp.0.join("nested").join("config.toml.tmp");

        let mut cfg = AppConfig {
            active_wallpaper: Some(PathBuf::from(r"C:\test\first.mp4")),
            local_dirs: vec![PathBuf::from(r"C:\test")],
            steam_workshop_dir: None,
            pause_on_battery: true,
            pause_on_occlusion: true,
        };

        cfg.save_to_path(&cfg_path)
            .unwrap_or_else(|e| panic!("first save failed: {e}"));
        assert!(cfg_path.is_file());
        assert!(!tmp_path.exists());

        // Segunda gravacao deve sobrescrever atomicamente o arquivo existente no Windows.
        cfg.active_wallpaper = Some(PathBuf::from(r"C:\test\second.webm"));
        cfg.pause_on_battery = false;
        cfg.save_to_path(&cfg_path)
            .unwrap_or_else(|e| panic!("second save failed: {e}"));
        assert!(!tmp_path.exists());

        let loaded = AppConfig::load_from_path(&cfg_path)
            .unwrap_or_else(|e| panic!("reload failed: {e}"));
        assert_eq!(
            loaded.active_wallpaper,
            Some(PathBuf::from(r"C:\test\second.webm"))
        );
        assert!(!loaded.pause_on_battery);
    }

    #[test]
    fn parses_steam_libraryfolders_vdf_paths() {
        let sample = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "C:\\Program Files (x86)\\Steam"
    }
    "1"
    {
        "path"      "D:\\SteamLibrary"
    }
}
"#;
        let roots = parse_steam_library_roots(sample);
        assert_eq!(
            roots,
            vec![
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\SteamLibrary"),
            ]
        );
    }
}
