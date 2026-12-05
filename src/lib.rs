mod app;
#[cfg(feature = "desktop")]
mod desktop;
mod domain;
mod input;
mod model;
#[cfg(feature = "desktop")]
mod native_input;
#[cfg(feature = "desktop")]
mod native_tray_menu;
#[cfg(feature = "desktop")]
mod native_ui;
#[cfg(any(feature = "desktop", test))]
mod native_worker;
#[cfg(any(feature = "desktop", test))]
mod player;
mod playlist_io;
mod runtime;
mod secret;
mod store;
#[cfg(any(feature = "desktop", test))]
mod tray_hover;
#[cfg(all(windows, any(feature = "desktop", test)))]
mod updates;
mod youtube;
mod yt_dlp;

#[cfg(feature = "desktop")]
pub fn run() {
    if let Err(error) = start() {
        rfd::MessageDialog::new()
            .set_title("still. konnte nicht starten")
            .set_description(format!("{error:#}"))
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
}

#[cfg(feature = "desktop")]
fn start() -> anyhow::Result<()> {
    crate::updates::recover()?;
    let directory = std::env::var_os("STILL_DATA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or(std::env::current_exe()?.with_file_name("data"));
    std::fs::create_dir_all(&directory)?;
    let state = app::AppState::new(directory)?;
    native_ui::run(state)
}
