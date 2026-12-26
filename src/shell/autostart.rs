//! Inicializacao automatica com o Windows via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//! Nao exige privilegio de Administrador (apenas HKEY_CURRENT_USER).

use anyhow::{anyhow, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SAM_FLAGS, REG_SZ,
    REG_VALUE_TYPE,
};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: PCWSTR = w!("FastWallpaper");

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: `self.0` foi aberto por `RegOpenKeyExW` e pertence exclusivamente a esta struct.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn check(status: WIN32_ERROR, label: &str) -> Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(anyhow!("{label} falhou (codigo Win32 {})", status.0))
    }
}

fn open_run_key(access: REG_SAM_FLAGS) -> Result<RegKey> {
    let mut hkey = HKEY::default();
    // SAFETY: `RUN_KEY` e um PCWSTR estatico terminado em NUL e `hkey` e um ponteiro valido na stack.
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, 0, access, &mut hkey) };
    check(status, "RegOpenKeyExW(HKCU\\...\\Run)")?;
    Ok(RegKey(hkey))
}

/// Le o valor `FastWallpaper` da chave Run (`None` se nao existir).
pub fn read_value() -> Result<Option<String>> {
    let key = open_run_key(KEY_QUERY_VALUE)?;

    let mut value_type = REG_VALUE_TYPE::default();
    let mut size: u32 = 0;
    // SAFETY: Primeira chamada consulta apenas tipo e tamanho; ponteiros apontam para variaveis na stack.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            VALUE_NAME,
            None,
            Some(&mut value_type as *mut REG_VALUE_TYPE),
            None,
            Some(&mut size as *mut u32),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(status, "RegQueryValueExW(tamanho)")?;

    if (value_type != REG_SZ && value_type != REG_EXPAND_SZ) || size == 0 {
        return Ok(Some(String::new()));
    }

    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    let mut buf_bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` comporta `buf_bytes` bytes; o registro escreve no maximo esse tamanho.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            VALUE_NAME,
            None,
            None,
            Some(buf.as_mut_ptr().cast::<u8>()),
            Some(&mut buf_bytes as *mut u32),
        )
    };
    check(status, "RegQueryValueExW(dados)")?;

    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(Some(String::from_utf16_lossy(&buf[..len])))
}

/// Grava (ou sobrescreve) o valor `FastWallpaper` como REG_SZ.
pub fn write_value(command: &str) -> Result<()> {
    let key = open_run_key(KEY_SET_VALUE)?;
    let bytes: Vec<u8> = command
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    // SAFETY: `bytes` contem string UTF-16LE terminada em NUL, formato exigido por REG_SZ.
    let status = unsafe { RegSetValueExW(key.0, VALUE_NAME, 0, REG_SZ, Some(&bytes)) };
    check(status, "RegSetValueExW(FastWallpaper)")
}

/// Remove o valor `FastWallpaper` (idempotente).
pub fn delete_value() -> Result<()> {
    let key = open_run_key(KEY_SET_VALUE)?;
    // SAFETY: `key.0` e um HKEY aberto com KEY_SET_VALUE e `VALUE_NAME` e estatico.
    let status = unsafe { RegDeleteValueW(key.0, VALUE_NAME) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(status, "RegDeleteValueW(FastWallpaper)")
}
