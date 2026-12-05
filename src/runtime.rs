//! Release helpers always live in `lib` next to the application, independent of cwd.
use anyhow::{Result, anyhow, bail};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

pub fn file(environment: &str, name: &str) -> Result<PathBuf> {
    resolve(
        &std::env::current_exe()?,
        std::env::var_os(environment).as_deref(),
        name,
    )
}

fn resolve(executable: &Path, override_path: Option<&OsStr>, name: &str) -> Result<PathBuf> {
    // Explicit absolute overrides keep development and isolated tests independent
    // of the package layout. Invalid overrides must never silently fall back.
    let path = match override_path {
        Some(path) => PathBuf::from(path),
        None => executable
            .parent()
            .ok_or_else(|| anyhow!("Der Programmordner ist nicht verfügbar."))?
            .join("lib")
            .join(name),
    };
    if !path.is_absolute() || !path.is_file() {
        bail!(
            "{name} fehlt oder hat keinen gültigen absoluten Pfad. Bitte das vollständige Release mit dem lib-Unterordner entpacken."
        );
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_helpers_resolve_in_lib_beside_executable() {
        let directory = tempfile::tempdir().unwrap();
        let app_directory = directory.path().join("still radio ü");
        let lib = app_directory.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let executable = app_directory.join("still-radio.exe");
        for name in ["yt-dlp.exe", "deno.exe", "libmpv-2.dll"] {
            let bundled = lib.join(name);
            std::fs::write(&bundled, []).unwrap();
            assert_eq!(resolve(&executable, None, name).unwrap(), bundled);
        }
    }

    #[test]
    fn missing_lib_helper_does_not_use_legacy_app_directory() {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("still-radio.exe");
        std::fs::write(directory.path().join("yt-dlp.exe"), []).unwrap();
        assert!(resolve(&executable, None, "yt-dlp.exe").is_err());
        std::fs::create_dir_all(directory.path().join("lib/yt-dlp.exe")).unwrap();
        assert!(resolve(&executable, None, "yt-dlp.exe").is_err());
    }

    #[test]
    fn absolute_override_wins_and_invalid_override_never_falls_back() {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("still-radio.exe");
        let bundled = directory.path().join("lib/yt-dlp.exe");
        std::fs::create_dir_all(bundled.parent().unwrap()).unwrap();
        std::fs::write(&bundled, []).unwrap();
        let development = directory.path().join("development-yt-dlp.exe");
        std::fs::write(&development, []).unwrap();
        assert_eq!(
            resolve(&executable, Some(development.as_os_str()), "yt-dlp.exe").unwrap(),
            development
        );
        for path in [
            PathBuf::from("lib/yt-dlp.exe"),
            PathBuf::new(),
            directory.path().join("missing.exe"),
            directory.path().to_path_buf(),
        ] {
            assert!(resolve(&executable, Some(path.as_os_str()), "yt-dlp.exe").is_err());
        }
    }
}
