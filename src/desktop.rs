//! Windows shell for the native UI. All HWND and tray operations run on the
//! GPUI thread; background services communicate through DesktopEvent only.
use crate::native_tray_menu::NativeTrayMenu;
use crate::tray_hover::{Action, HoverState, Presentation};
use anyhow::{Context, Result, bail};
use std::{sync::mpsc::Sender, time::Instant};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            CombineRgn, CreateEllipticRgn, CreateRectRgn, DeleteObject, GetMonitorInfoW, HGDIOBJ,
            MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow, RGN_DIFF,
            RGN_ERROR, ScreenToClient, SetWindowRgn,
        },
        UI::{
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

const TRAY_ID: &str = "still-native";
const COMPACT_WIDTH: f64 = 430.0;
const FULL_WIDTH: f64 = 1180.0;
const CLIENT_HEIGHT: f64 = 820.0;
pub const SEEK_BUTTON_SIZE: f32 = 52.;
// Each control is centered in a side lane with room for the record between them.
pub const SEEK_SIDE_FRACTION: f32 = 0.29;

#[derive(Debug, PartialEq, Eq)]
struct VideoLayout {
    frame: [i32; 4],
    clip: [i32; 4],
    buttons: Option<[[i32; 4]; 2]>,
}

#[derive(Clone, Debug)]
pub enum DesktopEvent {
    TogglePlayback,
    Previous,
    Next,
    WindowMode(bool),
    Quit,
    Activate,
    Error(String),
}

/// Keep this controller on the UI thread and call tick about every 80 ms.
/// The player must be released before Desktop, because it owns a child of the
/// video HWND. Hiding either HWND never destroys the player or stops its audio.
pub struct Desktop {
    main: HWND,
    video: HWND,
    // Detach our theme notification subclass before TrayIcon drops.
    _tray_menu: NativeTrayMenu,
    tray: TrayIcon,
    events: Sender<DesktopEvent>,
    compact: bool,
    topmost: bool,
    hover: HoverState,
    tray_bounds: Option<RECT>,
    full_position: Option<POINT>,
    video_bounds: Option<VideoLayout>,
    stage_hit: Option<RECT>,
    animations: bool,
    animations_checked: Instant,
    display_geometry: Option<(isize, u32, [i32; 4])>,
}

impl Desktop {
    pub fn attach(main_hwnd: isize, compact: bool, events: Sender<DesktopEvent>) -> Result<Self> {
        let main = HWND(main_hwnd as *mut std::ffi::c_void);
        if !unsafe { IsWindow(Some(main)) }.as_bool() {
            bail!("Das native Anwendungsfenster ist nicht verfügbar.");
        }
        NativeTrayMenu::prepare();
        let open = MenuItem::with_id("still-compact", "Kompakte App öffnen", true, None);
        let full = MenuItem::with_id("still-full", "Vollständige Oberfläche", true, None);
        let play = MenuItem::with_id("still-play", "Wiedergabe / Pause", true, None);
        let previous = MenuItem::with_id("still-previous", "Vorheriger Titel", true, None);
        let next = MenuItem::with_id("still-next", "Nächster Titel", true, None);
        let quit = MenuItem::with_id("still-quit", "still. beenden", true, None);
        let separator = PredefinedMenuItem::separator();
        let end = PredefinedMenuItem::separator();
        let menu = Menu::with_items(&[
            &open, &full, &separator, &play, &previous, &next, &end, &quit,
        ])?;
        let tray = TrayIconBuilder::new()
            .with_id(TRAY_ID)
            // Resource 1 is also the icon GPUI assigns to its Windows class.
            .with_icon(Icon::from_resource(1, Some((32, 32)))?)
            .with_tooltip("still.")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .context("Das Tray-Symbol konnte nicht erstellt werden.")?;
        let tray_menu = NativeTrayMenu::attach(HWND(tray.window_handle()));
        // STATIC is a built-in class. SS_BLACKRECT (0x4) provides a dark empty
        // surface until mpv creates its own child inside this dedicated host.
        let video = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!(""),
                WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | WINDOW_STYLE(0x4),
                0,
                0,
                1,
                1,
                Some(main),
                None,
                None,
                None,
            )
        }
        .context("Die native Videofläche konnte nicht erstellt werden.")?;
        unsafe {
            // GPUI keeps its standard client-area calculation; its custom
            // titlebar path adds resize insets even to fixed-size windows.
            // Remove the actual Windows caption here instead. The app header
            // supplies HTCAPTION through GPUI's WindowControlArea::Drag, and
            // show_at applies SWP_FRAMECHANGED with the resulting frame size.
            let style = GetWindowLongW(main, GWL_STYLE) as u32;
            SetWindowLongW(
                main,
                GWL_STYLE,
                ((style & !WS_CAPTION.0 & !WS_THICKFRAME.0 & !WS_MAXIMIZEBOX.0) | WS_CLIPCHILDREN.0)
                    as i32,
            );
        }
        let mut desktop = Self {
            main,
            video,
            _tray_menu: tray_menu,
            tray,
            events,
            compact,
            topmost: false,
            hover: HoverState::default(),
            tray_bounds: None,
            full_position: None,
            video_bounds: None,
            stage_hit: None,
            animations: client_animations_enabled(),
            animations_checked: Instant::now(),
            display_geometry: None,
        };
        desktop.show(compact)?;
        Ok(desktop)
    }

    pub fn compact(&self) -> bool {
        self.compact
    }
    pub fn pinned(&self) -> bool {
        self.hover.presentation == Presentation::Pinned
    }
    pub fn animations_enabled(&self) -> bool {
        self.animations
    }
    pub fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.main).as_bool() && !IsIconic(self.main).as_bool() }
    }
    pub fn video_hwnd(&self) -> isize {
        self.video.0 as isize
    }

    pub fn set_compact(&mut self, compact: bool) -> Result<()> {
        self.show(compact)
    }

    /// Explicit actions pin and activate the application. Hover uses the same
    /// geometry routine with activation disabled, and never calls this method.
    pub fn show(&mut self, compact: bool) -> Result<()> {
        self.hover.pin();
        self.show_at(compact, None, true)
    }

    pub fn hide(&mut self) -> Result<()> {
        self.hide_internal(true)
    }

    fn hide_internal(&mut self, explicit: bool) -> Result<()> {
        if explicit {
            let over_tray = cursor().ok().is_some_and(|point| self.over_tray(point));
            self.hover.sample(over_tray, true, Instant::now());
        }
        self.hover.hide(explicit);
        unsafe {
            let _ = ShowWindow(self.main, SW_HIDE);
        }
        Ok(())
    }

    pub fn set_always_on_top(&mut self, enabled: bool) -> Result<()> {
        unsafe {
            SetWindowPos(
                self.main,
                Some(if enabled {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                }),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )?;
        }
        self.topmost = enabled;
        Ok(())
    }

    pub fn hide_video(&mut self) {
        if self.video_bounds.take().is_some() {
            unsafe {
                let _ = ShowWindow(self.video, SW_HIDE);
            }
        }
    }

    // mpv's child HWND receives its own mouse messages. Sample the actual
    // window under the cursor so hovering works over both film and vinyl.
    pub fn pointer_over_stage(&self) -> bool {
        let Some(area) = self.stage_hit else {
            return false;
        };
        let Ok(mut point) = cursor() else {
            return false;
        };
        unsafe {
            let target = WindowFromPoint(point);
            (target == self.main || IsChild(self.main, target).as_bool())
                && ScreenToClient(self.main, &mut point).as_bool()
                && contains(area, point)
        }
    }

    /// The native child needs the same scroll clip and button hit areas as GPUI.
    pub fn set_stage_bounds(
        &mut self,
        frame: [f32; 4],
        clip: [f32; 4],
        visible: bool,
        show_seek: bool,
    ) -> Result<()> {
        if !frame.iter().chain(&clip).all(|value| value.is_finite()) {
            bail!("Die Videofläche hat ungültige Abmessungen.");
        }
        let [x, y, width, height] = frame;
        let scale = unsafe { GetDpiForWindow(self.main) }.max(96) as f64 / 96.0;
        let physical = |value: f32| (value as f64 * scale).round() as i32;
        let mut client = RECT::default();
        unsafe {
            GetClientRect(self.main, &mut client)?;
        }
        let left = physical(x);
        let top = physical(y);
        let width = physical(width).max(0);
        let height = physical(height).max(0);
        let [cx, cy, cw, ch] = clip;
        let clipping = RECT {
            left: physical(cx).max(0),
            top: physical(cy).max(0),
            right: physical(cx + cw).min(client.right),
            bottom: physical(cy + ch).min(client.bottom),
        };
        let region = [
            clipping.left.saturating_sub(left).clamp(0, width),
            clipping.top.saturating_sub(top).clamp(0, height),
            clipping.right.saturating_sub(left).clamp(0, width),
            clipping.bottom.saturating_sub(top).clamp(0, height),
        ];
        self.stage_hit = (region[2] > region[0] && region[3] > region[1]).then_some(RECT {
            left: left + region[0],
            top: top + region[1],
            right: left + region[2],
            bottom: top + region[3],
        });
        if !visible || self.stage_hit.is_none() {
            self.hide_video();
            return Ok(());
        }
        let buttons = show_seek.then(|| {
            let size = physical(SEEK_BUTTON_SIZE);
            let lane = (width as f32 * SEEK_SIDE_FRACTION).max(size as f32);
            let x = ((lane - size as f32) / 2.).round() as i32;
            let y = (height - size) / 2;
            [x, width - x - size].map(|x| [x, y, x + size, y + size])
        });
        let bounds = VideoLayout {
            frame: [left, top, width, height],
            clip: region,
            buttons,
        };
        if self.video_bounds.as_ref() == Some(&bounds) {
            return Ok(());
        }
        set_video_region(self.video, region, buttons)?;
        unsafe {
            SetWindowPos(
                self.video,
                Some(HWND_TOP),
                left,
                top,
                width.max(1),
                height.max(1),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }
        self.video_bounds = Some(bounds);
        Ok(())
    }

    fn show_at(&mut self, compact: bool, anchor: Option<POINT>, activate: bool) -> Result<()> {
        let returning = compact && !self.compact;
        let tray = if compact && (returning || anchor.is_some()) {
            self.refresh_tray_bounds();
            // Explorer can hide the icon inside a closed overflow panel.
            // Use the notification area's current monitor in that case.
            self.tray_bounds.or_else(|| {
                if returning && anchor.is_none() {
                    let bar = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.ok()?;
                    let area = unsafe { FindWindowExW(Some(bar), None, w!("TrayNotifyWnd"), None) };
                    window_rect(area.unwrap_or(bar)).ok()
                } else {
                    None
                }
            })
        } else {
            None
        };
        let anchor = tray
            .map(|rect| POINT {
                x: rect.left + (rect.right - rect.left) / 2,
                y: rect.top + (rect.bottom - rect.top) / 2,
            })
            .or(anchor);
        if !self.compact && !unsafe { IsIconic(self.main) }.as_bool() {
            let old = window_rect(self.main)?;
            self.full_position = Some(POINT {
                x: old.left,
                y: old.top,
            });
        }
        let saved = if compact { None } else { self.full_position };
        let destination = anchor.or(saved);
        let monitor = unsafe {
            destination
                .map(|point| MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST))
                .unwrap_or_else(|| MonitorFromWindow(self.main, MONITOR_DEFAULTTONEAREST))
        };
        let mut information = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            GetMonitorInfoW(monitor, &mut information).ok()?;
        }
        let work = information.rcWork;
        unsafe {
            // Restore minimized windows without focus before sizing. Move onto
            // the target display first; WM_DPICHANGED then supplies its true DPI.
            if IsIconic(self.main).as_bool() || IsZoomed(self.main).as_bool() {
                let _ = ShowWindow(self.main, SW_SHOWNOACTIVATE);
            }
            if MonitorFromWindow(self.main, MONITOR_DEFAULTTONEAREST) != monitor {
                SetWindowPos(
                    self.main,
                    None,
                    work.left,
                    work.top,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE,
                )?;
            }
        }
        let dpi = unsafe { GetDpiForWindow(self.main) }.max(96);
        let scale = dpi as f64 / 96.0;
        let margin = (12.0 * scale).round() as i32;
        let requested_width =
            ((if compact { COMPACT_WIDTH } else { FULL_WIDTH }) * scale).round() as i32;
        let requested_height = (CLIENT_HEIGHT * scale).round() as i32;
        let mut frame = RECT::default();
        unsafe {
            AdjustWindowRectExForDpi(
                &mut frame,
                WINDOW_STYLE(GetWindowLongW(self.main, GWL_STYLE) as u32),
                false,
                WINDOW_EX_STYLE(GetWindowLongW(self.main, GWL_EXSTYLE) as u32),
                dpi,
            )?;
        }
        let width = (requested_width + frame.right - frame.left)
            .min((work.right - work.left - 2 * margin).max(1));
        let height = (requested_height + frame.bottom - frame.top)
            .min((work.bottom - work.top - 2 * margin).max(1));
        let left = work.left + margin;
        let top = work.top + margin;
        let right = (work.right - width - margin).max(left);
        let bottom = (work.bottom - height - margin).max(top);
        let old = window_rect(self.main)?;
        let target = if compact {
            anchor.map(|point| POINT {
                x: point.x - width + margin,
                y: point.y - height - margin,
            })
        } else {
            saved
        }
        .unwrap_or(POINT {
            x: old.left,
            y: old.top,
        });
        // Pinning an existing preview passes no anchor and keeps its position.
        // Other tray opens share the same centering and monitor-edge clamp.
        let target = if compact && anchor.is_some() {
            tray.map(|tray| preview_position(tray, work, width, height, margin))
                .unwrap_or(target)
        } else {
            target
        };
        unsafe {
            SetWindowPos(
                self.main,
                Some(if self.topmost { HWND_TOPMOST } else { HWND_TOP }),
                target.x.clamp(left, right),
                target.y.clamp(top, bottom),
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            )?;
            if activate {
                let _ = ShowWindow(self.main, SW_SHOWNORMAL);
                let _ = SetForegroundWindow(self.main);
            }
            // SetWindowPos delivers WM_SIZE synchronously. When a GPUI action
            // still borrows App/Window, its resize callback cannot update the
            // logical viewport. Replay the final client size through the event
            // queue after that borrow ends; this neither shows nor focuses it.
            let mut client = RECT::default();
            GetClientRect(self.main, &mut client)?;
            let client_width = (client.right - client.left).clamp(1, u16::MAX as i32) as u32;
            let client_height = (client.bottom - client.top).clamp(1, u16::MAX as i32) as u32;
            PostMessageW(
                Some(self.main),
                WM_SIZE,
                WPARAM(SIZE_RESTORED as usize),
                LPARAM(((client_height << 16) | client_width) as isize),
            )?;
        }
        self.compact = compact;
        self.hide_video();
        self.stage_hit = None;
        self.display_geometry = Some(display_geometry(self.main)?);
        self.emit(DesktopEvent::WindowMode(compact));
        Ok(())
    }

    fn emit(&self, event: DesktopEvent) {
        let _ = self.events.send(event);
    }
    fn over_tray(&self, point: POINT) -> bool {
        self.tray_bounds
            .is_some_and(|bounds| contains(bounds, point))
    }

    fn remember_tray(&mut self, rect: tray_icon::Rect) {
        self.tray_bounds = (rect.size.width > 0 && rect.size.height > 0).then_some(RECT {
            left: rect.position.x.round() as i32,
            top: rect.position.y.round() as i32,
            right: (rect.position.x + rect.size.width as f64).round() as i32,
            bottom: (rect.position.y + rect.size.height as f64).round() as i32,
        });
    }

    fn refresh_tray_bounds(&mut self) {
        // Shell_NotifyIconGetRect also follows taskbar moves and overflow-panel
        // changes. Do not hit-test against stale bounds when the icon is absent.
        if let Some(rect) = self.tray.rect() {
            self.remember_tray(rect);
        } else {
            self.tray_bounds = None;
        }
    }

    fn tray_event(&mut self, event: TrayIconEvent) -> Result<()> {
        if !self.visible() && self.pinned() {
            self.hover.hide(false);
        }
        let pin_in_place = self.hover.presentation == Presentation::Preview && self.visible();
        let (action, point) = match event {
            TrayIconEvent::Enter { position, rect, .. }
            | TrayIconEvent::Move { position, rect, .. } => {
                self.remember_tray(rect);
                (
                    self.hover.enter(),
                    Some(POINT {
                        x: position.x.round() as i32,
                        y: position.y.round() as i32,
                    }),
                )
            }
            TrayIconEvent::Leave { .. } => {
                if cursor().is_ok_and(|point| !self.over_tray(point)) {
                    self.hover.leave();
                }
                (Action::None, None)
            }
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                position,
                rect,
                ..
            } => {
                self.remember_tray(rect);
                (
                    self.hover.click(),
                    Some(POINT {
                        x: position.x.round() as i32,
                        y: position.y.round() as i32,
                    }),
                )
            }
            _ => (Action::None, None),
        };
        match action {
            Action::Preview => self.show_at(true, point, false),
            Action::Pin => self.show_at(true, if pin_in_place { None } else { point }, true),
            Action::Hide => self.hide_internal(true),
            Action::None => Ok(()),
        }
    }

    /// Poll native event receivers without creating a second Windows event loop.
    /// Cursor checks also run while hidden: Windows can omit a tray Leave event,
    /// so real pointer samples must release click-to-hide suppression on exit.
    pub fn tick(&mut self) -> Result<()> {
        if self.animations_checked.elapsed().as_secs() >= 1 {
            self.animations = client_animations_enabled();
            self.animations_checked = Instant::now();
        }
        for _ in 0..128 {
            let Ok(event) = TrayIconEvent::receiver().try_recv() else {
                break;
            };
            if event.id().as_ref() == TRAY_ID {
                if let Err(error) = self.tray_event(event) {
                    let _ = self.hide_internal(false);
                    self.emit(DesktopEvent::Error(error.to_string()));
                }
            }
        }
        for _ in 0..32 {
            let Ok(event) = MenuEvent::receiver().try_recv() else {
                break;
            };
            match event.id.as_ref() {
                "still-compact" => {
                    self.hover.pin();
                    self.show_at(true, cursor().ok(), true)?;
                }
                "still-full" => self.show(false)?,
                "still-play" => self.emit(DesktopEvent::TogglePlayback),
                "still-previous" => self.emit(DesktopEvent::Previous),
                "still-next" => self.emit(DesktopEvent::Next),
                "still-quit" => self.emit(DesktopEvent::Quit),
                _ => {}
            }
        }
        if self.visible() && self.display_geometry != Some(display_geometry(self.main)?) {
            // GPUI follows WM_DPICHANGED's suggested size, which can exceed a
            // smaller destination display. Refit only when its geometry changed.
            self.show_at(self.compact, None, false)?;
        }
        self.refresh_tray_bounds();
        let visible = self.visible();
        if !visible && self.hover.presentation != Presentation::Hidden {
            self.hover.hide(false);
        }
        // A locked session or secure desktop can temporarily deny cursor access.
        // Skip this sample without changing hover state or surfacing an error.
        let Ok(point) = cursor() else {
            return Ok(());
        };
        let action = self.hover.sample(
            self.over_tray(point),
            visible && contains(window_rect(self.main)?, point),
            Instant::now(),
        );
        // Opening still requires a native tray Enter/Move event: a stored icon
        // rectangle can be covered by a fullscreen window or an overflow menu.
        if action == Action::Hide {
            self.hide_internal(false)?;
        }
        Ok(())
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = self.tray.set_visible(false);
        unsafe {
            if IsWindow(Some(self.video)).as_bool() {
                let _ = DestroyWindow(self.video);
            }
        }
    }
}

fn cursor() -> Result<POINT> {
    let mut point = POINT::default();
    unsafe {
        GetCursorPos(&mut point)?;
    }
    Ok(point)
}

fn set_video_region(
    hwnd: HWND,
    [left, top, right, bottom]: [i32; 4],
    buttons: Option<[[i32; 4]; 2]>,
) -> Result<()> {
    unsafe {
        let region = CreateRectRgn(left, top, right, bottom);
        if region.is_invalid() {
            bail!("Der Videoausschnitt konnte nicht erstellt werden.");
        }
        // Only these two discs expose the GPUI surface below the mpv window.
        // Windows uses the same region for painting and mouse hit testing.
        for [x1, y1, x2, y2] in buttons.into_iter().flatten() {
            let disc = CreateEllipticRgn(x1, y1, x2, y2);
            let cut = !disc.is_invalid()
                && CombineRgn(Some(region), Some(region), Some(disc), RGN_DIFF) != RGN_ERROR;
            if !disc.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(disc.0));
            }
            if !cut {
                let _ = DeleteObject(HGDIOBJ(region.0));
                bail!("Die Spulflächen konnten nicht eingeblendet werden.");
            }
        }
        // Windows takes ownership only after a successful SetWindowRgn.
        if SetWindowRgn(hwnd, Some(region), true) == 0 {
            let _ = DeleteObject(HGDIOBJ(region.0));
            bail!("Der Videoausschnitt konnte nicht gesetzt werden.");
        }
    }
    Ok(())
}

fn client_animations_enabled() -> bool {
    let mut enabled = windows::core::BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut windows::core::BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    enabled.as_bool()
}

fn window_rect(hwnd: HWND) -> Result<RECT> {
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(hwnd, &mut rect)?;
    }
    Ok(rect)
}

fn display_geometry(hwnd: HWND) -> Result<(isize, u32, [i32; 4])> {
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut information = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        GetMonitorInfoW(monitor, &mut information).ok()?;
    }
    let rect = information.rcWork;
    Ok((
        monitor.0 as isize,
        unsafe { GetDpiForWindow(hwnd) }.max(96),
        [rect.left, rect.top, rect.right, rect.bottom],
    ))
}

fn contains(rect: RECT, point: POINT) -> bool {
    point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
}

fn preview_position(tray: RECT, work: RECT, width: i32, height: i32, gap: i32) -> POINT {
    let center_x = tray.left + (tray.right - tray.left) / 2;
    let center_y = tray.top + (tray.bottom - tray.top) / 2;
    if tray.right <= work.left {
        POINT {
            x: tray.right + gap,
            y: center_y - height / 2,
        }
    } else if tray.left >= work.right {
        POINT {
            x: tray.left - width - gap,
            y: center_y - height / 2,
        }
    } else {
        // The work-area gap identifies a top taskbar. For auto-hidden bars or
        // overflow icons inside the work area, choose below only when above
        // cannot fit and below has more room. show_at clamps the final result.
        let above = tray.top - work.top;
        let below = work.bottom - tray.bottom;
        POINT {
            x: center_x - width / 2,
            y: if tray.bottom <= work.top || (above < height + gap && below > above) {
                tray.bottom + gap
            } else {
                tray.top - height - gap
            },
        }
    }
}

/// One process per portable data directory. No UI ownership is retained by the
/// listener: activation is a message, so shutdown cannot create an App cycle.
pub mod instance {
    use super::DesktopEvent;
    use std::{
        hash::{Hash, Hasher},
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc::Sender,
        },
    };
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_FAILED, WAIT_OBJECT_0,
        },
        System::Threading::{CreateEventW, CreateMutexW, SetEvent, WaitForSingleObject},
    };

    struct Handles {
        mutex: isize,
        event: isize,
    }
    impl Drop for Handles {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.event as HANDLE);
                CloseHandle(self.mutex as HANDLE);
            }
        }
    }
    pub struct Instance {
        handles: Arc<Handles>,
        stopped: Arc<AtomicBool>,
    }
    impl Instance {
        pub fn acquire(directory: &Path) -> std::io::Result<Option<Self>> {
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            directory
                .canonicalize()?
                .to_string_lossy()
                .to_lowercase()
                .hash(&mut hash);
            let name = format!("Local\\still-radio-{:016x}", hash.finish());
            let event_name: Vec<u16> = format!("{name}-activate\0").encode_utf16().collect();
            let mutex_name: Vec<u16> = format!("{name}-instance\0").encode_utf16().collect();
            unsafe {
                let event = CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr());
                if event.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let mutex = CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr());
                let existed = GetLastError() == ERROR_ALREADY_EXISTS;
                if mutex.is_null() {
                    let error = std::io::Error::last_os_error();
                    CloseHandle(event);
                    return Err(error);
                }
                let handles = Arc::new(Handles {
                    mutex: mutex as isize,
                    event: event as isize,
                });
                if existed {
                    if SetEvent(event) == 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    return Ok(None);
                }
                Ok(Some(Self {
                    handles,
                    stopped: Arc::new(AtomicBool::new(false)),
                }))
            }
        }

        pub fn listen(&self, events: Sender<DesktopEvent>) {
            let handles = self.handles.clone();
            let stopped = self.stopped.clone();
            std::thread::spawn(move || {
                while !stopped.load(Ordering::Acquire) {
                    let status = unsafe { WaitForSingleObject(handles.event as HANDLE, 1000) };
                    if status == WAIT_FAILED {
                        break;
                    }
                    if status == WAIT_OBJECT_0 && !stopped.load(Ordering::Acquire) {
                        if events.send(DesktopEvent::Activate).is_err() {
                            break;
                        }
                    }
                }
            });
        }
    }
    impl Drop for Instance {
        fn drop(&mut self) {
            self.stopped.store(true, Ordering::Release);
            unsafe {
                SetEvent(self.handles.event as HANDLE);
            }
        }
    }
}
