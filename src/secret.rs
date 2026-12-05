use anyhow::{Context, Result, bail};
use std::path::Path;

pub fn configured(directory: &Path) -> bool {
    directory.join("youtube-key.dpapi").is_file()
}

pub fn save(directory: &Path, key: &str) -> Result<()> {
    let key = key.trim();
    if !(20..=200).contains(&key.len())
        || !key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        bail!("Bitte einen gültigen YouTube-Data-API-Schlüssel eingeben.");
    }
    let encrypted = protect(key.as_bytes(), false)?;
    let temporary = directory.join("youtube-key.dpapi.tmp");
    std::fs::write(&temporary, encrypted)
        .context("Der API-Schlüssel konnte nicht gespeichert werden.")?;
    std::fs::rename(temporary, directory.join("youtube-key.dpapi"))?;
    Ok(())
}

pub fn load(directory: &Path) -> Result<Option<String>> {
    let path = directory.join("youtube-key.dpapi");
    if !path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read(path)?;
    let decrypted=protect(&raw,true).context("Der gespeicherte Schlüssel kann nur mit dem ursprünglichen Windows-Benutzer gelesen werden. Bitte erneut eintragen.")?;
    Ok(Some(String::from_utf8(decrypted)?))
}

pub fn clear(directory: &Path) -> Result<()> {
    let path = directory.join("youtube-key.dpapi");
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(windows)]
fn protect(bytes: &[u8], decrypt: bool) -> Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // DPAPI owns the returned allocation. Copy before releasing it with LocalFree.
    unsafe {
        let success = if decrypt {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if success == 0 {
            bail!("Windows konnte den API-Schlüssel nicht schützen oder entschlüsseln.");
        }
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData as _);
        Ok(result)
    }
}

#[cfg(not(windows))]
fn protect(_: &[u8], _: bool) -> Result<Vec<u8>> {
    bail!("Die Schlüsselablage dieser Ausgabe benötigt Windows.")
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn key_is_not_stored_as_plaintext_and_can_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let key = "AIza-test-key-12345678901234567890";
        save(dir.path(), key).unwrap();
        assert_eq!(load(dir.path()).unwrap().as_deref(), Some(key));
        assert!(
            !std::fs::read(dir.path().join("youtube-key.dpapi"))
                .unwrap()
                .windows(key.len())
                .any(|s| s == key.as_bytes())
        );
        save(dir.path(), "AIza-replacement-12345678901234567890").unwrap();
        clear(dir.path()).unwrap();
        assert!(!configured(dir.path()));
    }
}

