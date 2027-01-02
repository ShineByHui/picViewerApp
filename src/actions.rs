//! All user-triggerable commands. The UI shell dispatches these from the native
//! menu, the context menu and configurable key bindings.

use std::collections::BTreeMap;

use gpui_kit::{App, KeyBinding};

gpui_kit::actions!(
    picviewer,
    [
        Quit,
        NewWindow,
        Open,
        OpenUrl,
        ReloadFile,
        CloseWindow,
        CloseAll,
        OpenContainingFolder,
        ShowFileInfo,
        MoveToTrash,
        DeletePermanently,
        RestoreFromTrash,
        Copy,
        CopyPath,
        Paste,
        Rename,
        FindFile,
        ZoomIn,
        ZoomOut,
        ResetZoom,
        OriginalSize,
        Crop,
        RotateRight,
        RotateLeft,
        Mirror,
        Flip,
        ToggleFullScreen,
        FirstFile,
        PreviousFile,
        NextFile,
        LastFile,
        RandomFile,
        SaveFrameAs,
        SaveImageAs,
        Pause,
        NextFrame,
        DecreaseSpeed,
        ResetSpeed,
        IncreaseSpeed,
        ToggleSlideshow,
        ToggleAlwaysOnTop,
        ToggleSyncView,
        ToggleSidebar,
        ToggleQuickBar,
        ToggleGallery,
        ToggleCompare,
        ToggleLoupe,
        ToggleColorPicker,
        ToggleCulling,
        Settings,
        About,
        Welcome,
        OpenLogFolder,
        OpenCrashReports,
        ClearRecents,
        OpenWithOther,
        FocusWindow0,
        FocusWindow1,
        FocusWindow2,
        FocusWindow3,
        FocusWindow4,
        FocusWindow5,
        FocusWindow6,
        FocusWindow7,
        FocusWindow8,
        FocusWindow9,
        FocusWindow10,
        FocusWindow11,
        FocusWindow12,
        FocusWindow13,
        FocusWindow14,
        FocusWindow15,
        OpenWith7,
        OpenWith6,
        OpenWith5,
        OpenWith4,
        OpenWith3,
        OpenWith2,
        OpenWith1,
        OpenWith0,
        Recent1,
        Recent2,
        Recent3,
        Recent4,
        Recent5,
        Recent6,
        Recent7,
        Recent8,
        Recent9,
        Recent10,
        RecentFolder1,
        RecentFolder2,
        RecentFolder3,
        RecentFolder4,
        RecentFolder5,
        RecentFolder6,
        RecentFolder7,
        RecentFolder8,
        RecentFolder9,
        RecentFolder10,
        HideApp,
        HideOthers,
        ShowAll,
        MinimizeWindow,
        ZoomWindow,
        BringAllToFront,
        Noop
    ]
);

macro_rules! bind_shortcut {
    ($bindings:ident, $map:ident, $cx:ident, $key:literal, $action:ty) => {
        if let Some(values) = $map.get($key) {
            for value in values {
                if !value.trim().is_empty()
                    && let Ok(binding) = KeyBinding::load(
                        value,
                        Box::new(<$action>::default()),
                        None,
                        false,
                        None,
                        $cx,
                    )
                {
                    $bindings.push(binding);
                }
            }
        }
    };
}

/// Build the global key bindings from the user's shortcut table.
pub fn build_key_bindings(map: &BTreeMap<String, Vec<String>>, cx: &App) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    bind_shortcut!(bindings, map, cx, "open", Open);
    bind_shortcut!(bindings, map, cx, "openurl", OpenUrl);
    bind_shortcut!(bindings, map, cx, "reloadfile", ReloadFile);
    bind_shortcut!(
        bindings,
        map,
        cx,
        "opencontainingfolder",
        OpenContainingFolder
    );
    bind_shortcut!(bindings, map, cx, "showfileinfo", ShowFileInfo);
    bind_shortcut!(bindings, map, cx, "undo", RestoreFromTrash);
    bind_shortcut!(bindings, map, cx, "copy", Copy);
    bind_shortcut!(bindings, map, cx, "paste", Paste);
    bind_shortcut!(bindings, map, cx, "rename", Rename);
    bind_shortcut!(bindings, map, cx, "find", FindFile);
    bind_shortcut!(bindings, map, cx, "delete", MoveToTrash);
    bind_shortcut!(bindings, map, cx, "deletepermanent", DeletePermanently);
    bind_shortcut!(bindings, map, cx, "firstfile", FirstFile);
    bind_shortcut!(bindings, map, cx, "previousfile", PreviousFile);
    bind_shortcut!(bindings, map, cx, "nextfile", NextFile);
    bind_shortcut!(bindings, map, cx, "lastfile", LastFile);
    bind_shortcut!(bindings, map, cx, "randomfile", RandomFile);
    bind_shortcut!(bindings, map, cx, "zoomin", ZoomIn);
    bind_shortcut!(bindings, map, cx, "zoomout", ZoomOut);
    bind_shortcut!(bindings, map, cx, "resetzoom", ResetZoom);
    bind_shortcut!(bindings, map, cx, "originalsize", OriginalSize);
    bind_shortcut!(bindings, map, cx, "crop", Crop);
    bind_shortcut!(bindings, map, cx, "rotateright", RotateRight);
    bind_shortcut!(bindings, map, cx, "rotateleft", RotateLeft);
    bind_shortcut!(bindings, map, cx, "mirror", Mirror);
    bind_shortcut!(bindings, map, cx, "flip", Flip);
    bind_shortcut!(bindings, map, cx, "saveframeas", SaveFrameAs);
    bind_shortcut!(bindings, map, cx, "pause", Pause);
    bind_shortcut!(bindings, map, cx, "nextframe", NextFrame);
    bind_shortcut!(bindings, map, cx, "decreasespeed", DecreaseSpeed);
    bind_shortcut!(bindings, map, cx, "resetspeed", ResetSpeed);
    bind_shortcut!(bindings, map, cx, "increasespeed", IncreaseSpeed);
    bind_shortcut!(bindings, map, cx, "slideshow", ToggleSlideshow);
    bind_shortcut!(bindings, map, cx, "options", Settings);
    bind_shortcut!(bindings, map, cx, "newwindow", NewWindow);
    bind_shortcut!(bindings, map, cx, "closewindow", CloseWindow);
    bind_shortcut!(bindings, map, cx, "closeallwindows", CloseAll);
    bind_shortcut!(bindings, map, cx, "quit", Quit);
    bindings
}
