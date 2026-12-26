//! Platform window helpers.
//!
//! AppKit on this macOS release has a `_NSTouchBarFinderObservation` KVO bug
//! that crashes the process when a GPUI/AppKit window is closed. qView's
//! dialogs behave like closeable windows, so we keep each dialog's native
//! window alive and `orderOut:` it instead. Reopening calls
//! `makeKeyAndOrderFront:` on the same window.

use gpui_kit::{App, Window};

#[cfg(target_os = "macos")]
mod platform {
    use gpui_kit::Window;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    fn ns_window(window: &Window) -> Option<*mut objc2::runtime::AnyObject> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return None;
        };
        let ns_view = appkit.ns_view.as_ptr() as *mut objc2::runtime::AnyObject;
        if ns_view.is_null() {
            return None;
        }
        unsafe {
            let ns_window: *mut objc2::runtime::AnyObject = objc2::msg_send![ns_view, window];
            (!ns_window.is_null()).then_some(ns_window)
        }
    }

    pub fn hide(window: &mut Window) {
        if let Some(ns_window) = ns_window(window) {
            unsafe {
                let _: () = objc2::msg_send![ns_window, orderOut: std::ptr::null::<objc2::runtime::AnyObject>()];
            }
        }
    }

    pub fn set_dark_appearance(window: &Window, dark: bool) {
        if let Some(ns_window) = ns_window(window) {
            unsafe {
                let appearance: *mut objc2::runtime::AnyObject = if dark {
                    let ns_string: *mut objc2::runtime::AnyObject = objc2::msg_send![
                        objc2::class!(NSString),
                        stringWithUTF8String: c"NSAppearanceNameDarkAqua".as_ptr()
                    ];
                    objc2::msg_send![objc2::class!(NSAppearance), appearanceNamed: ns_string]
                } else {
                    // Off means "follow the system", like qView's setAppearance:nil.
                    std::ptr::null_mut()
                };
                let _: () = objc2::msg_send![ns_window, setAppearance: appearance];
            }
        }
    }

    pub fn configure_dialog(window: &Window) {
        if let Some(ns_window) = ns_window(window) {
            unsafe {
                let _: () = objc2::msg_send![ns_window, setExcludedFromWindowsMenu: true];
                let app: *mut objc2::runtime::AnyObject =
                    objc2::msg_send![objc2::class!(NSApplication), sharedApplication];
                let _: () = objc2::msg_send![app, removeWindowsItem: ns_window];
            }
        }
    }

    /// Stop AppKit from owning the Window menu's window list.
    ///
    /// The app builds that list itself (numbered, translated, one entry per
    /// main window). When the menu title is literally "Window", GPUI registers
    /// it as `NSApp.windowsMenu` and AppKit appends its own entries after ours:
    /// the same windows show up twice, and hidden dialog windows can slip in.
    /// Dropping the association leaves the visible menu untouched.
    pub fn detach_windows_menu() {
        unsafe {
            let app: *mut objc2::runtime::AnyObject =
                objc2::msg_send![objc2::class!(NSApplication), sharedApplication];
            let nil = std::ptr::null::<objc2::runtime::AnyObject>();
            let _: () = objc2::msg_send![app, setWindowsMenu: nil];
        }
    }

    pub fn show(window: &mut Window) {
        if let Some(ns_window) = ns_window(window) {
            unsafe {
                let nil = std::ptr::null::<objc2::runtime::AnyObject>();
                let _: () = objc2::msg_send![ns_window, makeKeyAndOrderFront: nil];
            }
        }
    }

    /// Fill the screen's visible frame. Unlike `zoom:`, never toggles an
    /// already-zoomed window back to its restore size.
    pub fn maximize(window: &Window, _cx: &mut gpui_kit::App) {
        if let Some(ns_window) = ns_window(window) {
            unsafe {
                let zoomed: bool = objc2::msg_send![ns_window, isZoomed];
                if !zoomed {
                    let nil = std::ptr::null::<objc2::runtime::AnyObject>();
                    let _: () = objc2::msg_send![ns_window, zoom: nil];
                }
            }
        }
    }

    /// Set the zoomed state (maximize or restore). `zoom:` toggles, so only
    /// send it when the state actually differs.
    pub fn set_maximized(window: &Window, maximized: bool) {
        if let Some(ns_window) = ns_window(window) {
            unsafe {
                let zoomed: bool = objc2::msg_send![ns_window, isZoomed];
                if zoomed != maximized {
                    let nil = std::ptr::null::<objc2::runtime::AnyObject>();
                    let _: () = objc2::msg_send![ns_window, zoom: nil];
                }
            }
        }
    }

    /// Apply an ordinary content frame plus the maximized state. AppKit applies
    /// size and origin synchronously, so the shared sequence is enough here.
    pub fn apply_window_frame(
        window: &mut Window,
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        maximized: bool,
    ) {
        if window.is_maximized() {
            set_maximized(window, false);
        }
        let current = window.bounds().origin;
        let dx = (bounds.origin.x - current.x).as_f32();
        let dy = (bounds.origin.y - current.y).as_f32();
        window.resize(bounds.size);
        move_window_by(window, dx, dy);
        if maximized {
            set_maximized(window, true);
        }
    }

    /// NSWindowStyleMaskResizable; the guide page fixes the window size like
    /// Picview's guide window, GPUI has no runtime resizable setter.
    pub fn set_resizable(window: &Window, resizable: bool) {
        const RESIZABLE_MASK: usize = 1 << 3;
        if let Some(ns_window) = ns_window(window) {
            unsafe {
                let mask: usize = objc2::msg_send![ns_window, styleMask];
                let mask = if resizable {
                    mask | RESIZABLE_MASK
                } else {
                    mask & !RESIZABLE_MASK
                };
                let _: () = objc2::msg_send![ns_window, setStyleMask: mask];
            }
        }
    }

    /// Move the window by a logical offset. GPUI only exposes `resize`, so the
    /// frame origin goes through AppKit. The frame origin is measured from the
    /// bottom of the screen, hence the negated vertical delta.
    pub fn move_window_by(window: &Window, dx: f32, dy: f32) {
        use objc2_foundation::{NSPoint, NSRect};
        let Some(ns_window) = ns_window(window) else {
            return;
        };
        unsafe {
            let frame: NSRect = objc2::msg_send![ns_window, frame];
            let origin = NSPoint::new(
                frame.origin.x + f64::from(dx),
                frame.origin.y - f64::from(dy),
            );
            let _: () = objc2::msg_send![ns_window, setFrameOrigin: origin];
        }
    }

    /// Whether AppKit still counts the window as open. `orderOut:` (how we
    /// hide closed windows) clears both flags; a miniaturized window stays
    /// open even though it is off screen.
    pub fn is_open(window: &Window) -> bool {
        let Some(ns_window) = ns_window(window) else {
            return false;
        };
        unsafe {
            let visible: bool = objc2::msg_send![ns_window, isVisible];
            let miniaturized: bool = objc2::msg_send![ns_window, isMiniaturized];
            visible || miniaturized
        }
    }

    /// Tag the window's CAMetalLayer as Display P3 and report whether it
    /// succeeded. GPUI uploads every image and UI color as raw BGRA values and
    /// leaves the layer untagged; tagging it is what makes the compositor treat
    /// those values as wide-gamut instead of assuming sRGB and converting them
    /// a second time.
    ///
    /// Pixels are converted to P3 at decode time, so losing the tag silently
    /// turns every image oversaturated. Report the first failure and the
    /// display profile once so a GPUI upgrade that changes the layer type is
    /// easy to diagnose.
    pub fn ensure_working_color_space(window: &Window) -> bool {
        use std::sync::atomic::{AtomicBool, Ordering};

        static REPORTED: AtomicBool = AtomicBool::new(false);
        static WARNED: AtomicBool = AtomicBool::new(false);

        // Headless snapshots/tests decode into sRGB on purpose; there is no
        // tagged layer to configure and no failure to report.
        if crate::image_document::srgb_working_space() {
            return false;
        }
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return false;
        };
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return false;
        };
        let tagged = crate::platform::ensure_window_color_space(appkit.ns_view.as_ptr());
        if !tagged {
            if !WARNED.swap(true, Ordering::Relaxed) {
                crate::log_warn!(
                    "could not tag the window layer as Display P3; colors will be oversaturated"
                );
            }
            return false;
        }
        if !REPORTED.swap(true, Ordering::Relaxed) {
            // Debug-only: Core Animation maps the P3 working space into this
            // display profile, so recording it helps colour investigations.
            crate::log_debug!(
                "working colour space: Display P3 (display: {})",
                display_color_space_name(appkit.ns_view.as_ptr())
            );
        }
        true
    }

    /// Opaque NSView pointer for platform calls that must address this exact
    /// window (always-on-top), rather than whichever window happens to be key.
    pub fn window_token(window: &Window) -> Option<usize> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return None;
        };
        let pointer = appkit.ns_view.as_ptr();
        (!pointer.is_null()).then_some(pointer as usize)
    }

    /// Localized name of the screen's color space, for colour diagnostics.
    /// Returns "unknown" when AppKit gives us nothing usable.
    fn display_color_space_name(ns_view: *mut std::ffi::c_void) -> String {
        use objc2::runtime::AnyObject;

        // SAFETY: `ns_view` is a live GPUIView pointer and each message is
        // sent on the main thread; returned objects stay valid until the
        // autorelease pool drains, and the C string is copied immediately.
        unsafe {
            let view = ns_view as *mut AnyObject;
            if view.is_null() {
                return "unknown".to_owned();
            }
            let window: *mut AnyObject = objc2::msg_send![view, window];
            if window.is_null() {
                return "unknown".to_owned();
            }
            let screen: *mut AnyObject = objc2::msg_send![window, screen];
            if screen.is_null() {
                return "unknown".to_owned();
            }
            let space: *mut AnyObject = objc2::msg_send![screen, colorSpace];
            if space.is_null() {
                return "unknown".to_owned();
            }
            let name: *mut AnyObject = objc2::msg_send![space, localizedName];
            if name.is_null() {
                return "unknown".to_owned();
            }
            let utf8: *const std::ffi::c_char = objc2::msg_send![name, UTF8String];
            if utf8.is_null() {
                return "unknown".to_owned();
            }
            std::ffi::CStr::from_ptr(utf8)
                .to_string_lossy()
                .into_owned()
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use gpui_kit::Window;

    pub fn hide(window: &mut Window) {
        window.remove_window();
    }

    pub fn show(_window: &mut Window) {}

    #[cfg(not(target_os = "windows"))]
    pub fn maximize(_window: &Window, _cx: &mut gpui_kit::App) {}

    #[cfg(target_os = "windows")]
    pub fn maximize(window: &Window, _cx: &mut gpui_kit::App) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        unsafe extern "system" {
            fn ShowWindow(hwnd: isize, command: i32) -> i32;
        }
        const SW_MAXIMIZE: i32 = 3;
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return;
        };
        unsafe {
            ShowWindow(win32.hwnd.get(), SW_MAXIMIZE);
        }
    }

    /// Set the maximized state without toggling.
    #[cfg(target_os = "windows")]
    pub fn set_maximized(window: &Window, maximized: bool) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        unsafe extern "system" {
            fn IsZoomed(hwnd: isize) -> i32;
            fn ShowWindow(hwnd: isize, command: i32) -> i32;
        }
        const SW_MAXIMIZE: i32 = 3;
        const SW_RESTORE: i32 = 9;
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return;
        };
        let hwnd = win32.hwnd.get();
        unsafe {
            if (IsZoomed(hwnd) != 0) != maximized {
                ShowWindow(hwnd, if maximized { SW_MAXIMIZE } else { SW_RESTORE });
            }
        }
    }

    /// Wayland/X11 have no portable programmatic maximize request here.
    #[cfg(not(target_os = "windows"))]
    pub fn set_maximized(_window: &Window, _maximized: bool) {}

    /// Apply an ordinary content frame plus the maximized state in one
    /// synchronous step. GPUI's own resize is queued, so maximizing right after
    /// it would let the resize shrink the maximized frame; measuring the live
    /// frame and placing the outer window avoids that race.
    #[cfg(target_os = "windows")]
    pub fn apply_window_frame(
        window: &mut Window,
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        maximized: bool,
    ) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[repr(C)]
        #[derive(Default)]
        struct Rect {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }
        #[repr(C)]
        #[derive(Default)]
        struct Point {
            x: i32,
            y: i32,
        }
        unsafe extern "system" {
            fn IsZoomed(hwnd: isize) -> i32;
            fn IsIconic(hwnd: isize) -> i32;
            fn ShowWindow(hwnd: isize, command: i32) -> i32;
            fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
            fn GetClientRect(hwnd: isize, rect: *mut Rect) -> i32;
            fn ClientToScreen(hwnd: isize, point: *mut Point) -> i32;
            fn SetWindowPos(
                hwnd: isize,
                after: isize,
                x: i32,
                y: i32,
                cx: i32,
                cy: i32,
                flags: u32,
            ) -> i32;
        }
        const SW_MAXIMIZE: i32 = 3;
        const SW_RESTORE: i32 = 9;
        const SWP_NOZORDER: u32 = 0x0004;
        const SWP_NOACTIVATE: u32 = 0x0010;
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return;
        };
        let hwnd = win32.hwnd.get();
        let scale = window.scale_factor();
        let target = (
            (bounds.origin.x.as_f32() * scale).round() as i32,
            (bounds.origin.y.as_f32() * scale).round() as i32,
            (bounds.size.width.as_f32() * scale).round() as i32,
            (bounds.size.height.as_f32() * scale).round() as i32,
        );
        unsafe {
            // A minimized window reports a placeholder rect (-32000, …), so it
            // must be restored before its live frame can be measured.
            if IsZoomed(hwnd) != 0 || IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            let mut outer = Rect::default();
            let mut client = Rect::default();
            if GetWindowRect(hwnd, &mut outer) == 0 || GetClientRect(hwnd, &mut client) == 0 {
                return;
            }
            let mut client_origin = Point::default();
            if ClientToScreen(hwnd, &mut client_origin) == 0 {
                return;
            }
            let left = client_origin.x - outer.left;
            let top = client_origin.y - outer.top;
            let frame_width = (outer.right - outer.left) - (client.right - client.left);
            let frame_height = (outer.bottom - outer.top) - (client.bottom - client.top);
            let (x, y, width, height) = target;
            SetWindowPos(
                hwnd,
                0,
                x - left,
                y - top,
                width + frame_width,
                height + frame_height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            if maximized {
                ShowWindow(hwnd, SW_MAXIMIZE);
            }
        }
    }

    /// Linux has no portable programmatic maximize here; the frame is applied
    /// with the same resize/move sequence GPUI uses elsewhere.
    #[cfg(not(target_os = "windows"))]
    pub fn apply_window_frame(
        window: &mut Window,
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        maximized: bool,
    ) {
        if window.is_maximized() {
            set_maximized(window, false);
        }
        let current = window.bounds().origin;
        let dx = (bounds.origin.x - current.x).as_f32();
        let dy = (bounds.origin.y - current.y).as_f32();
        window.resize(bounds.size);
        move_window_by(window, dx, dy);
        if maximized {
            set_maximized(window, true);
        }
    }

    pub fn configure_dialog(_window: &Window) {}

    /// No-op: only AppKit maintains an automatic window list.
    pub fn detach_windows_menu() {}

    pub fn set_dark_appearance(_window: &Window, _dark: bool) {}

    #[cfg(target_os = "windows")]
    pub fn set_resizable(window: &Window, resizable: bool) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        unsafe extern "system" {
            fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
            fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
            fn SetWindowPos(
                hwnd: isize,
                after: isize,
                x: i32,
                y: i32,
                cx: i32,
                cy: i32,
                flags: u32,
            ) -> i32;
        }
        const GWL_STYLE: i32 = -16;
        const WS_THICKFRAME: isize = 0x0004_0000;
        const SWP_NOMOVE: u32 = 0x0002;
        const SWP_NOSIZE: u32 = 0x0001;
        const SWP_NOZORDER: u32 = 0x0004;
        const SWP_FRAMECHANGED: u32 = 0x0020;
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return;
        };
        let hwnd = win32.hwnd.get();
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let style = if resizable {
                style | WS_THICKFRAME
            } else {
                style & !WS_THICKFRAME
            };
            SetWindowLongPtrW(hwnd, GWL_STYLE, style);
            SetWindowPos(
                hwnd,
                0,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
        }
    }

    /// Wayland has no portable runtime resize toggle; the guide page still
    /// hides the self-drawn resize handles there.
    #[cfg(not(target_os = "windows"))]
    pub fn set_resizable(_window: &Window, _resizable: bool) {}

    /// Move the window by a logical offset. Windows' own `resize` keeps the
    /// origin (`SWP_NOMOVE`), so the frame has to be shifted explicitly.
    #[cfg(target_os = "windows")]
    pub fn move_window_by(window: &Window, dx: f32, dy: f32) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[repr(C)]
        struct Rect {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }
        unsafe extern "system" {
            fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
            fn SetWindowPos(
                hwnd: isize,
                after: isize,
                x: i32,
                y: i32,
                cx: i32,
                cy: i32,
                flags: u32,
            ) -> i32;
        }
        const SWP_NOSIZE: u32 = 0x0001;
        const SWP_NOZORDER: u32 = 0x0004;
        const SWP_NOACTIVATE: u32 = 0x0010;
        let scale = window.scale_factor();
        let dx = (dx * scale).round() as i32;
        let dy = (dy * scale).round() as i32;
        if dx == 0 && dy == 0 {
            return;
        }
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return;
        };
        let hwnd = win32.hwnd.get();
        unsafe {
            let mut rect = Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return;
            }
            SetWindowPos(
                hwnd,
                0,
                rect.left + dx,
                rect.top + dy,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// Wayland refuses client-side positioning; X11 would need its own
    /// connection, so the guide restores the saved size but not the origin.
    #[cfg(not(target_os = "windows"))]
    pub fn move_window_by(_window: &Window, _dx: f32, _dy: f32) {}

    /// GPUI's non-macOS surfaces are untagged sRGB, so there is nothing to tag.
    pub fn ensure_working_color_space(_window: &Window) -> bool {
        false
    }

    /// Non-macOS closes destroy the window, so a live handle is always open.
    pub fn is_open(_window: &Window) -> bool {
        true
    }

    /// Always-on-top keeps addressing the active window on this platform.
    pub fn window_token(_window: &Window) -> Option<usize> {
        None
    }
}

pub use platform::{
    apply_window_frame, configure_dialog as configure_dialog_window, detach_windows_menu,
    ensure_working_color_space, hide as hide_window, is_open as window_is_open,
    maximize as maximize_window, move_window_by, set_dark_appearance, set_maximized, set_resizable,
    show as show_window, window_token,
};

/// Make the native close button hide the window instead of destroying it.
/// Install once per window, during its first render.
pub fn install_hide_on_close(window: &mut Window, cx: &App) {
    #[cfg(target_os = "macos")]
    window.on_window_should_close(cx, |window, _cx| {
        hide_window(window);
        false
    });
    #[cfg(not(target_os = "macos"))]
    let _ = (window, cx);
}

/// First-frame setup for a dialog that has state to tear down when the native
/// close button is used: keep the window alive (macOS AppKit crash, see the
/// module docs), apply the dialog-specific AppKit settings, and route the
/// close button through `on_close` instead of the default hide.
pub fn install_dialog_close<T: 'static>(
    window: &mut Window,
    cx: &mut gpui_kit::Context<T>,
    on_close: impl Fn(&mut T, &mut Window, &mut gpui_kit::Context<T>) + 'static,
) {
    #[cfg(target_os = "macos")]
    {
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| on_close(this, window, cx));
            false
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (cx, on_close);
    configure_dialog_window(window);
}

/// Keep a dialog's native title in step with the UI language.
///
/// Dialog titles are set once when the window is created (unlike labels, which
/// are translated on every frame), so each dialog remembers the language it
/// last applied and only calls into the window system when it changed.
pub fn sync_dialog_title(window: &mut Window, applied_language: &mut String, key: &'static str) {
    let language = crate::i18n::language();
    if *applied_language != language {
        *applied_language = language;
        window.set_window_title(&crate::i18n::t(key));
    }
}

/// [`sync_dialog_title`] for dialogs whose title key itself can change (the
/// delete confirmation, the rename/URL prompt): both the language and the key
/// are compared before touching the native window.
pub fn sync_dialog_title_with(
    window: &mut Window,
    applied_language: &mut String,
    applied_title: &mut &'static str,
    key: &'static str,
) {
    let language = crate::i18n::language();
    if *applied_language != language || *applied_title != key {
        *applied_language = language;
        *applied_title = key;
        window.set_window_title(&crate::i18n::t(key));
    }
}

/// Close a main window: stop its work, then quit or hide according to
/// "Quit on last window closed". Windows must not be destroyed (see the
/// module docs), so a close that does not end the app hides the window.
pub fn close_main_window(window: &mut Window, cx: &mut gpui_kit::App) {
    let closing = window.window_handle().window_id();
    let closing_view = {
        let state = cx.global::<crate::app_state::AppState>();
        state
            .windows
            .window_entities
            .get(&closing)
            .copied()
            .and_then(|id| {
                state
                    .windows
                    .main_windows
                    .iter()
                    .find(|view| view.entity_id() == id)
                    .cloned()
            })
    };
    if let Some(view) = closing_view {
        view.update(cx, |main, cx| main.stop_slideshow_on_close(cx));
    }
    cx.global_mut::<crate::app_state::AppState>().save();

    #[cfg(target_os = "macos")]
    let quit = crate::app_state::state(cx).settings().quit_on_last_window
        && !other_main_window_open(window, cx);
    #[cfg(not(target_os = "macos"))]
    let quit = false;

    if quit {
        crate::settings::Preferences::flush();
        cx.quit();
    } else {
        hide_window(window);
    }
}

/// Whether a sibling window counts as another open main window.
#[cfg(target_os = "macos")]
fn is_other_open_main_window(
    closing: gpui_kit::WindowId,
    candidate: gpui_kit::WindowId,
    is_main: bool,
    is_open: bool,
) -> bool {
    candidate != closing && is_main && is_open
}

/// macOS keeps closed windows alive, so a previously hidden window would
/// still look present; ask AppKit whether each other main window is open.
#[cfg(target_os = "macos")]
fn other_main_window_open(window: &Window, cx: &mut gpui_kit::App) -> bool {
    let closing = window.window_handle().window_id();
    for handle in cx.windows() {
        // `AnyWindowHandle::update` exposes the Root wrapper, not the
        // MainWindow entity, so classify through the registry mapping instead.
        let is_main = crate::windows::is_main_window(handle, cx);
        let is_open = handle
            .update(cx, |_, window, _| platform::is_open(window))
            .unwrap_or(false);
        if is_other_open_main_window(closing, handle.window_id(), is_main, is_open) {
            return true;
        }
    }
    false
}

/// Main-window close behavior: honor "Quit on last window closed", otherwise
/// hide the AppKit window and keep it alive (see the module docs).
pub fn install_main_window_close(window: &mut Window, cx: &App) {
    #[cfg(target_os = "macos")]
    window.on_window_should_close(cx, |window, cx| {
        close_main_window(window, cx);
        false
    });
    #[cfg(not(target_os = "macos"))]
    let _ = (window, cx);
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::is_other_open_main_window;
    use gpui_kit::WindowId;

    #[test]
    fn only_another_open_main_window_keeps_the_app_alive() {
        let closing = WindowId::from(1);
        let other = WindowId::from(2);
        assert!(!is_other_open_main_window(closing, closing, true, true));
        assert!(!is_other_open_main_window(closing, other, false, true));
        assert!(!is_other_open_main_window(closing, other, true, false));
        assert!(is_other_open_main_window(closing, other, true, true));
    }
}
