// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

slint::include_modules!();

mod app;
mod build_info;
mod model;
mod planner_view;
mod plot;
mod session;
mod settings;
mod storage;
mod view;

fn main() -> Result<(), slint::PlatformError> {
    // `--demo`: start with the simulated devices and run two measurements automatically.
    // `--demo=N` runs N measurements instead (0 = just select the demo devices).
    let demo_runs = std::env::args().find_map(|a| match a.as_str() {
        "--demo" => Some(2),
        _ => a.strip_prefix("--demo=").and_then(|n| n.parse::<u32>().ok()),
    });
    let ui = AppWindow::new()?;
    center_on_screen(&ui);
    let _app = app::setup(&ui, demo_runs);
    let _planner = planner_view::setup(&ui);
    build_info::setup(&ui);
    #[cfg(windows)]
    let _icons = window_icons::apply_when_shown(&ui);
    ui.run()
}

/// Gives the window the exe's own icon (assets/app.ico, embedded by build.rs) for the taskbar
/// and Alt+Tab. Slint sets the window icon from one bitmap that Windows scales down roughly;
/// the icon resource holds a hand-tuned image per size and Windows picks the one it needs.
#[cfg(windows)]
mod window_icons {
    use std::rc::Rc;
    use std::time::Duration;

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::{ComponentHandle, Timer, TimerMode};

    use crate::AppWindow;

    type Handle = isize;
    #[link(name = "user32")]
    extern "system" {
        fn LoadImageW(instance: Handle, name: *const u16, kind: u32, cx: i32, cy: i32, flags: u32) -> Handle;
        fn GetSystemMetricsForDpi(index: i32, dpi: u32) -> i32;
        fn GetDpiForWindow(hwnd: Handle) -> u32;
        fn SendMessageW(hwnd: Handle, msg: u32, wparam: usize, lparam: isize) -> isize;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Handle;
    }
    const IMAGE_ICON: u32 = 1;
    const LR_DEFAULTCOLOR: u32 = 0;
    const SM_CXICON: i32 = 11;
    const SM_CYICON: i32 = 12;
    const SM_CXSMICON: i32 = 49;
    const SM_CYSMICON: i32 = 50;
    const WM_SETICON: u32 = 0x0080;
    const ICON_SMALL: usize = 0;
    const ICON_BIG: usize = 1;
    /// `1 ICON "app.ico"` in build.rs.
    const ICON_ID: usize = 1;

    /// The native window only exists once the event loop runs, so this checks every few ms
    /// until it does (giving up after 3 s). Keep the returned timer alive.
    pub fn apply_when_shown(ui: &AppWindow) -> Rc<Timer> {
        let timer = Rc::new(Timer::default());
        let (ui, this) = (ui.as_weak(), Rc::downgrade(&timer));
        let mut tries = 0;
        timer.start(TimerMode::Repeated, Duration::from_millis(30), move || {
            tries += 1;
            if ui.upgrade().is_none_or(|ui| apply(&ui)) || tries >= 100 {
                if let Some(t) = this.upgrade() {
                    t.stop();
                }
            }
        });
        timer
    }

    /// False while the window does not exist yet.
    fn apply(ui: &AppWindow) -> bool {
        let handle = ui.window().window_handle();
        let Ok(handle) = handle.window_handle() else { return false };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else { return true };
        let hwnd = win32.hwnd.get();
        // SAFETY: plain Win32 calls on our own window and module. The icon is named by its
        // resource id passed as the name pointer (MAKEINTRESOURCE).
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let dpi = GetDpiForWindow(hwnd).max(96);
            for (which, cx, cy) in [(ICON_BIG, SM_CXICON, SM_CYICON), (ICON_SMALL, SM_CXSMICON, SM_CYSMICON)] {
                let (w, h) = (GetSystemMetricsForDpi(cx, dpi), GetSystemMetricsForDpi(cy, dpi));
                let icon = LoadImageW(module, ICON_ID as *const u16, IMAGE_ICON, w, h, LR_DEFAULTCOLOR);
                if icon != 0 {
                    SendMessageW(hwnd, WM_SETICON, which, icon);
                }
            }
        }
        true
    }
}

/// Fit the window to the primary screen's work area and open it in the middle (Windows
/// otherwise puts it near the top-left corner). On a small or highly scaled screen (e.g. 1366×768
/// at 125 %, 1080p at 150–175 %) the preferred size would not fit: the window shrinks to the
/// work area, and is maximized if even the minimum size does not fit.
#[cfg(windows)]
fn center_on_screen(ui: &AppWindow) {
    use slint::ComponentHandle;

    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, out: *mut Rect, win_ini: u32) -> i32;
        fn GetDpiForSystem() -> u32;
    }
    const SPI_GETWORKAREA: u32 = 0x0030;
    // AppWindow's preferred and minimum size in app.slint, logical px.
    const PREFERRED: (f32, f32) = (1480.0, 800.0);
    const MINIMUM: (f32, f32) = (1024.0, 560.0);
    // Room left around the window for its shadow / resize border, logical px.
    const MARGIN: f32 = 16.0;

    let mut area = Rect::default();
    // SAFETY: plain Win32 queries writing into a properly sized local struct.
    let (ok, dpi) = unsafe { (SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut area, 0) != 0, GetDpiForSystem()) };
    if !ok || area.right <= area.left || area.bottom <= area.top {
        return;
    }
    let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    // The largest logical size up to the preferred one that fits the work area.
    let fit_w = (aw as f32 / scale - MARGIN).min(PREFERRED.0);
    let fit_h = (ah as f32 / scale - MARGIN).min(PREFERRED.1);
    if fit_w < MINIMUM.0 || fit_h < MINIMUM.1 {
        ui.window().set_maximized(true);
        return;
    }
    if fit_w < PREFERRED.0 || fit_h < PREFERRED.1 {
        ui.window().set_size(slint::LogicalSize::new(fit_w, fit_h));
    }
    let (w, h) = ((fit_w * scale).round() as i32, (fit_h * scale).round() as i32);
    let x = area.left + ((aw - w) / 2).max(0);
    let y = area.top + ((ah - h) / 2).max(0);
    ui.window().set_position(slint::PhysicalPosition::new(x, y));
}

#[cfg(not(windows))]
fn center_on_screen(_ui: &AppWindow) {}
