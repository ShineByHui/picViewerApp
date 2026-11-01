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
                let name = if dark {
                    c"NSAppearanceNameDarkAqua".as_ptr()
                } else {
                    c"NSAppearanceNameAqua".as_ptr()
                };
                let ns_string: *mut objc2::runtime::AnyObject =
                    objc2::msg_send![objc2::class!(NSString), stringWithUTF8String: name];
                let appearance: *mut objc2::runtime::AnyObject =
                    objc2::msg_send![objc2::class!(NSAppearance), appearanceNamed: ns_string];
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

    pub fn show(window: &mut Window) {
        if let Some(ns_window) = ns_window(window) {
            unsafe {
                let nil = std::ptr::null::<objc2::runtime::AnyObject>();
                let _: () = objc2::msg_send![ns_window, makeKeyAndOrderFront: nil];
            }
        }
    }

    /// Tag the window's CAMetalLayer as Display P3 and report whether it
    /// succeeded. GPUI uploads every image and UI color as raw BGRA values and
    /// leaves the layer untagged; tagging it is what makes the compositor treat
    /// those values as wide-gamut instead of assuming sRGB and converting them
    /// a second time.
    pub fn ensure_working_color_space(window: &Window) -> bool {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};

        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return false;
        };
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return false;
        };
        let ns_view = appkit.ns_view.as_ptr() as *mut objc2::runtime::AnyObject;
        if ns_view.is_null() {
            return false;
        }
        unsafe {
            let layer: *mut objc2::runtime::AnyObject = objc2::msg_send![ns_view, layer];
            if layer.is_null() {
                return false;
            }
            let ns_space: *mut objc2::runtime::AnyObject =
                objc2::msg_send![objc2::class!(NSColorSpace), displayP3ColorSpace];
            if ns_space.is_null() {
                return false;
            }
            let space: *mut objc2::runtime::AnyObject = objc2::msg_send![ns_space, CGColorSpace];
            if space.is_null() {
                return false;
            }
            let current: *mut objc2::runtime::AnyObject = objc2::msg_send![layer, colorspace];
            if current != space {
                let _: () = objc2::msg_send![layer, setColorspace: space];
            }
            true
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

    pub fn configure_dialog(_window: &Window) {}

    pub fn set_dark_appearance(_window: &Window, _dark: bool) {}

    /// GPUI's non-macOS surfaces are untagged sRGB, so there is nothing to tag.
    pub fn ensure_working_color_space(_window: &Window) -> bool {
        false
    }
}

pub use platform::{
    configure_dialog as configure_dialog_window, ensure_working_color_space, hide as hide_window,
    set_dark_appearance, show as show_window,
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

/// Main-window close behavior: honor "Quit on last window closed", otherwise
/// hide the AppKit window and keep it alive (see the module docs).
pub fn install_main_window_close(window: &mut Window, cx: &App) {
    #[cfg(target_os = "macos")]
    window.on_window_should_close(cx, |window, cx| {
        let windows = cx
            .global::<crate::app_state::AppState>()
            .main_windows
            .clone();
        for view in windows {
            view.update(cx, |main, cx| main.stop_slideshow_on_close(cx));
        }
        if crate::app_state::state(cx).settings().quit_on_last_window {
            cx.global_mut::<crate::app_state::AppState>().save();
            crate::settings::Preferences::flush();
            cx.quit();
        } else {
            cx.global_mut::<crate::app_state::AppState>().save();
            hide_window(window);
        }
        false
    });
    #[cfg(not(target_os = "macos"))]
    let _ = (window, cx);
}
