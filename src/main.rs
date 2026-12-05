#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // GPUI 0.2.2's DirectComposition layer sits above all child HWNDs.
    // Its supported DXGI fallback lets the native mpv child remain visible.
    // Set the process-local option before GPUI or any worker creates threads.
    #[cfg(windows)]
    unsafe {
        std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "1");
    }
    still_radio::run();
}
