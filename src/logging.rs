//! Log de erros fatais em `%APPDATA%\fastwallpaper\fastwallpaper.log` (100% safe Rust).
//! Necessario porque o build release roda sem console (`windows_subsystem = "windows"`).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::AppConfig;

const LOG_FILE_NAME: &str = "fastwallpaper.log";
const MAX_LOG_BYTES: u64 = 64 * 1024;

pub fn log_path() -> Option<PathBuf> {
    let cfg = AppConfig::default_path().ok()?;
    cfg.parent().map(|dir| dir.join(LOG_FILE_NAME))
}

/// Acrescenta uma linha com timestamp; trunca o arquivo quando passa de 64 KB.
pub fn write_fatal(message: &str) {
    let Some(path) = log_path() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }

    let too_big = fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG_BYTES);
    let mut opts = OpenOptions::new();
    opts.create(true);
    if too_big {
        opts.write(true).truncate(true);
    } else {
        opts.append(true);
    }

    if let Ok(mut file) = opts.open(&path) {
        let _ = writeln!(file, "[{}] {}", format_utc_timestamp(SystemTime::now()), message);
    }
}

pub fn format_utc_timestamp(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let rem = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Converte dias desde 1970-01-01 em data civil (algoritmo de Howard Hinnant), evitando dependencia de `chrono`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = yoe as i64 + era * 400;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::format_utc_timestamp;

    #[test]
    fn formats_known_utc_dates() {
        assert_eq!(format_utc_timestamp(UNIX_EPOCH), "1970-01-01 00:00:00 UTC");
        let leap = UNIX_EPOCH + Duration::from_secs(951_868_800 + 3_723);
        assert_eq!(format_utc_timestamp(leap), "2000-03-01 01:02:03 UTC");
    }
}
