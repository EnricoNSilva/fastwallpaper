//! Scanner de pastas locais e Steam Workshop (`431960/*/project.json` tipo `video`).
//! Modulo 100% safe Rust sem FFI.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::config::AppConfig;

const MAX_LOCAL_SCAN_DEPTH: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WallpaperSource {
    Local,
    SteamWorkshop { item_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WallpaperEntry {
    pub title: String,
    pub media_path: PathBuf,
    pub preview_path: Option<PathBuf>,
    pub source: WallpaperSource,
}

#[derive(Debug, Deserialize)]
struct SteamProjectJson {
    title: Option<String>,
    file: Option<String>,
    preview: Option<String>,
    #[serde(rename = "type")]
    item_type: Option<String>,
}

/// Verifica se a extensao do arquivo e suportada pelo pipeline (`mp4`, `webm`, `mkv`, `gif`).
pub fn is_supported_media_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("mp4")
                || ext.eq_ignore_ascii_case("webm")
                || ext.eq_ignore_ascii_case("mkv")
                || ext.eq_ignore_ascii_case("gif")
        })
}

/// Escaneia simultaneamente as pastas locais e a biblioteca Steam Workshop configuradas.
pub fn scan_library(config: &AppConfig) -> Vec<WallpaperEntry> {
    let mut entries = scan_local_dirs(&config.local_dirs);
    if let Some(ref workshop_dir) = config.steam_workshop_dir {
        entries.extend(scan_steam_workshop(workshop_dir));
    }

    entries.sort_by(|a, b| {
        a.title
            .to_ascii_lowercase()
            .cmp(&b.title.to_ascii_lowercase())
            .then_with(|| a.media_path.cmp(&b.media_path))
    });
    entries
}

/// Escaneia diretorios locais atras de `.mp4`, `.webm`, `.mkv` e `.gif` (ate profundidade 3).
pub fn scan_local_dirs(dirs: &[PathBuf]) -> Vec<WallpaperEntry> {
    let mut seen = HashSet::new();
    let mut results = Vec::new();

    for dir in dirs {
        if dir.is_dir() {
            collect_local_recursive(dir, 0, &mut seen, &mut results);
        }
    }

    results
}

fn collect_local_recursive(
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<WallpaperEntry>,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };

    for entry in read_dir.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };

        if file_type.is_dir() {
            if depth < MAX_LOCAL_SCAN_DEPTH {
                collect_local_recursive(&path, depth + 1, seen, out);
            }
            continue;
        }

        if !file_type.is_file() || !is_supported_media_file(&path) {
            continue;
        }

        if !seen.insert(path.clone()) {
            continue;
        }

        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Wallpaper Local")
            .to_string();

        out.push(WallpaperEntry {
            title,
            media_path: path,
            preview_path: None,
            source: WallpaperSource::Local,
        });
    }
}

/// Escaneia `431960/*/project.json` aceitando apenas `"type": "video"` (case-insensitive)
/// e ignorando `"scene"` ou JSONs malformados sem erro fatal.
pub fn scan_steam_workshop(workshop_dir: &Path) -> Vec<WallpaperEntry> {
    let Ok(read_dir) = fs::read_dir(workshop_dir) else {
        return Vec::new();
    };

    let mut entries = Vec::new();

    for item in read_dir.flatten() {
        let Ok(ft) = item.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }

        let item_dir = item.path();
        let project_path = item_dir.join("project.json");
        if !project_path.is_file() {
            continue;
        }

        let Ok(raw_json) = fs::read_to_string(&project_path) else {
            continue;
        };

        // Alguns `project.json` do Workshop contem UTF-8 BOM no inicio.
        let clean_json = raw_json.trim_start_matches('\u{feff}');
        let Ok(project) = serde_json::from_str::<SteamProjectJson>(clean_json) else {
            continue;
        };

        let is_video = project
            .item_type
            .as_deref()
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("video"));
        if !is_video {
            continue;
        }

        let Some(file_rel) = project
            .file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        let media_path = item_dir.join(file_rel);
        if !media_path.is_file() {
            continue;
        }

        let preview_path = project
            .preview
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|rel| item_dir.join(rel))
            .filter(|p| p.is_file());

        let item_id = item_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_string();

        let title = project
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                media_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| format!("Workshop #{item_id}"));

        entries.push(WallpaperEntry {
            title,
            media_path,
            preview_path,
            source: WallpaperSource::SteamWorkshop { item_id },
        });
    }

    entries
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{scan_local_dirs, scan_steam_workshop, WallpaperSource};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempLibraryDir(PathBuf);

    impl TempLibraryDir {
        fn new(label: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "fastwallpaper_lib_test_{}_{}_{}",
                label,
                std::process::id(),
                id
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("temp dir failed: {e}"));
            Self(dir)
        }
    }

    impl Drop for TempLibraryDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn workshop_scanner_accepts_video_and_ignores_scene_or_invalid_json() {
        let temp = TempLibraryDir::new("workshop");

        // Item 1: "type": "video" valido com preview existente.
        let item_video = temp.0.join("1001");
        fs::create_dir_all(&item_video).unwrap_or_else(|e| panic!("mkdir: {e}"));
        fs::write(item_video.join("cyberpunk.mp4"), b"fake-mp4")
            .unwrap_or_else(|e| panic!("write mp4: {e}"));
        fs::write(item_video.join("preview.jpg"), b"fake-jpg")
            .unwrap_or_else(|e| panic!("write preview: {e}"));
        fs::write(
            item_video.join("project.json"),
            r#"{"title": "Cyberpunk Rain", "type": "video", "file": "cyberpunk.mp4", "preview": "preview.jpg"}"#,
        )
        .unwrap_or_else(|e| panic!("write json: {e}"));

        // Item 2: "type": "Video" (case-insensitive + UTF-8 BOM) sem arquivo preview no disco.
        let item_upper = temp.0.join("1002");
        fs::create_dir_all(&item_upper).unwrap_or_else(|e| panic!("mkdir: {e}"));
        fs::write(item_upper.join("ocean.webm"), b"fake-webm")
            .unwrap_or_else(|e| panic!("write webm: {e}"));
        fs::write(
            item_upper.join("project.json"),
            "\u{feff}{\"title\": \"Ocean Loop\", \"type\": \"Video\", \"file\": \"ocean.webm\", \"preview\": \"missing.gif\"}",
        )
        .unwrap_or_else(|e| panic!("write json: {e}"));

        // Item 3: "type": "scene" (deve ser ignorado).
        let item_scene = temp.0.join("1003");
        fs::create_dir_all(&item_scene).unwrap_or_else(|e| panic!("mkdir: {e}"));
        fs::write(item_scene.join("scene.pkg"), b"fake-pkg")
            .unwrap_or_else(|e| panic!("write pkg: {e}"));
        fs::write(
            item_scene.join("project.json"),
            r#"{"title": "3D Scene", "type": "scene", "file": "scene.pkg"}"#,
        )
        .unwrap_or_else(|e| panic!("write json: {e}"));

        // Item 4: JSON malformado (deve ser ignorado sem erro fatal).
        let item_bad = temp.0.join("1004");
        fs::create_dir_all(&item_bad).unwrap_or_else(|e| panic!("mkdir: {e}"));
        fs::write(item_bad.join("project.json"), "{ invalid json")
            .unwrap_or_else(|e| panic!("write bad json: {e}"));

        // Item 5: "type": "video", mas arquivo de video ausente no disco (deve ser ignorado).
        let item_missing = temp.0.join("1005");
        fs::create_dir_all(&item_missing).unwrap_or_else(|e| panic!("mkdir: {e}"));
        fs::write(
            item_missing.join("project.json"),
            r#"{"title": "Ghost Video", "type": "video", "file": "ghost.mp4"}"#,
        )
        .unwrap_or_else(|e| panic!("write json: {e}"));

        let mut found = scan_steam_workshop(&temp.0);
        found.sort_by(|a, b| a.title.cmp(&b.title));

        assert_eq!(found.len(), 2);

        assert_eq!(found[0].title, "Cyberpunk Rain");
        assert_eq!(found[0].media_path, item_video.join("cyberpunk.mp4"));
        assert_eq!(found[0].preview_path, Some(item_video.join("preview.jpg")));
        assert_eq!(
            found[0].source,
            WallpaperSource::SteamWorkshop {
                item_id: String::from("1001")
            }
        );

        assert_eq!(found[1].title, "Ocean Loop");
        assert_eq!(found[1].media_path, item_upper.join("ocean.webm"));
        assert_eq!(found[1].preview_path, None);
    }

    #[test]
    fn local_scanner_collects_supported_extensions_only() {
        let temp = TempLibraryDir::new("local");
        let sub = temp.0.join("anime");
        fs::create_dir_all(&sub).unwrap_or_else(|e| panic!("mkdir: {e}"));

        fs::write(temp.0.join("a.mp4"), b"1").unwrap_or_else(|e| panic!("{e}"));
        fs::write(temp.0.join("b.GIF"), b"1").unwrap_or_else(|e| panic!("{e}"));
        fs::write(sub.join("c.webm"), b"1").unwrap_or_else(|e| panic!("{e}"));
        fs::write(sub.join("d.MKV"), b"1").unwrap_or_else(|e| panic!("{e}"));
        fs::write(sub.join("ignore.png"), b"1").unwrap_or_else(|e| panic!("{e}"));
        fs::write(temp.0.join("notes.txt"), b"1").unwrap_or_else(|e| panic!("{e}"));

        let found = scan_local_dirs(std::slice::from_ref(&temp.0));
        assert_eq!(found.len(), 4);
        assert!(found.iter().all(|e| e.source == WallpaperSource::Local));
    }
}
