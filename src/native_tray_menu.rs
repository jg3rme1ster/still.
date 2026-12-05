//! Preserve the original Windows popup renderer, including its geometry.
//! UXTheme's private dark-mode exports are optional and version-gated. They
//! only opt this process/window into the user's Windows theme; no colors,
//! menu styles, fonts, item flags, or operating-system preferences are changed.
use std::{cell::Cell, mem::size_of, sync::OnceLock};
use windows::{
    Win32::{
        Foundation::{FreeLibrary, HWND, LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            SystemInformation::OSVERSIONINFOW,
        },
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
                WM_ENTERMENULOOP, WM_NCDESTROY, WM_SETTINGCHANGE, WM_THEMECHANGED,
            },
        },
    },
    core::{PCSTR, s, w},
};

const SUBCLASS_ID: usize = 0x5354494c;
const ALLOW_DARK: i32 = 1;
type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
type AllowDarkModeForWindow = unsafe extern "system" fn(HWND, bool) -> bool;
type ShouldAppsUseDarkMode = unsafe extern "system" fn() -> bool;
type RefreshPolicy = unsafe extern "system" fn();
type FlushMenuThemes = unsafe extern "system" fn();

struct ThemeApi {
    // Hold the System32 module for the entire lifetime of cached function pointers.
    _module: usize,
    set_app_mode: SetPreferredAppMode,
    allow_window: AllowDarkModeForWindow,
    should_use_dark: ShouldAppsUseDarkMode,
    refresh_policy: RefreshPolicy,
    flush_menus: FlushMenuThemes,
}

fn theme_api() -> Option<&'static ThemeApi> {
    static API: OnceLock<Option<ThemeApi>> = OnceLock::new();
    API.get_or_init(ThemeApi::load).as_ref()
}

impl ThemeApi {
    fn load() -> Option<Self> {
        // Ordinal 135 used a different ABI before Windows 10 1903. RtlGetVersion
        // avoids the manifest-dependent version reported by GetVersionEx.
        // Its signature also matches the pinned windows/gpui implementation.
        unsafe {
            let ntdll = LoadLibraryExW(w!("ntdll.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let version = (|| {
                type GetVersion = unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32;
                let address = GetProcAddress(ntdll, s!("RtlGetVersion"))?;
                let get_version: GetVersion = std::mem::transmute(address);
                let mut info = OSVERSIONINFOW {
                    dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
                    ..Default::default()
                };
                (get_version(&mut info) >= 0).then_some(info)
            })();
            let _ = FreeLibrary(ntdll);
            let version = version?;
            if version.dwMajorVersion != 10 || version.dwBuildNumber < 18362 {
                return None;
            }

            let module =
                LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            // Ordinals/signatures are also used by Microsoft's PowerToys ZoomIt:
            // github.com/microsoft/PowerToys/blob/main/src/modules/ZoomIt/ZoomIt/Utility.cpp
            // Missing exports retain the ordinary Windows popup as a fallback.
            let result =
                (|| {
                    Some(Self {
                        _module: module.0 as usize,
                        set_app_mode: std::mem::transmute::<_, SetPreferredAppMode>(
                            GetProcAddress(module, PCSTR(135usize as *const u8))?,
                        ),
                        allow_window: std::mem::transmute::<_, AllowDarkModeForWindow>(
                            GetProcAddress(module, PCSTR(133usize as *const u8))?,
                        ),
                        should_use_dark: std::mem::transmute::<_, ShouldAppsUseDarkMode>(
                            GetProcAddress(module, PCSTR(132usize as *const u8))?,
                        ),
                        refresh_policy: std::mem::transmute::<_, RefreshPolicy>(GetProcAddress(
                            module,
                            PCSTR(104usize as *const u8),
                        )?),
                        flush_menus: std::mem::transmute::<_, FlushMenuThemes>(GetProcAddress(
                            module,
                            PCSTR(136usize as *const u8),
                        )?),
                    })
                })();
            if result.is_none() {
                let _ = FreeLibrary(module);
            }
            result
        }
    }

    fn refresh(&self, hwnd: HWND) {
        thread_local! { static REFRESHING: Cell<bool> = const { Cell::new(false) }; }
        // UXTheme may send nested notifications. Never recurse through a refresh.
        REFRESHING.with(|busy| {
            if busy.replace(true) {
                return;
            }
            unsafe {
                (self.refresh_policy)();
                let dark = (self.should_use_dark)() && !high_contrast();
                let _ = (self.allow_window)(hwnd, dark);
                (self.flush_menus)();
            }
            busy.set(false);
        });
    }
}

pub struct NativeTrayMenu {
    hwnd: HWND,
    subclassed: bool,
}

impl NativeTrayMenu {
    /// Call before creating the tray menu. AllowDark follows Windows; ForceDark
    /// would override the system choice and is deliberately never requested.
    pub fn prepare() {
        if let Some(api) = theme_api() {
            unsafe {
                (api.refresh_policy)();
                let _ = (api.set_app_mode)(ALLOW_DARK);
                (api.flush_menus)();
            }
        }
    }

    pub fn attach(hwnd: HWND) -> Self {
        let subclassed = if let Some(api) = theme_api() {
            api.refresh(hwnd);
            unsafe { SetWindowSubclass(hwnd, Some(menu_proc), SUBCLASS_ID, 0).as_bool() }
        } else {
            false
        };
        Self { hwnd, subclassed }
    }
}

impl Drop for NativeTrayMenu {
    fn drop(&mut self) {
        if self.subclassed {
            unsafe {
                let _ = RemoveWindowSubclass(self.hwnd, Some(menu_proc), SUBCLASS_ID);
            }
        }
    }
}

fn high_contrast() -> bool {
    let mut info = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            info.cbSize,
            Some(&mut info as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_err()
            || info.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0
    }
}

unsafe extern "system" fn menu_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match message {
        // Refresh on Windows notifications and before entering the native menu
        // loop, so changes while the app is hidden apply without polling.
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_ENTERMENULOOP => {
            if let Some(api) = theme_api() {
                api.refresh(hwnd);
            }
        }
        WM_NCDESTROY => unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(menu_proc), SUBCLASS_ID);
        },
        _ => {}
    }
    // Windows and muda retain every drawing, sizing, keyboard and command path.
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}
