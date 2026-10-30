//! All user-triggerable commands. The UI shell dispatches these from the native
//! menu, the context menu and configurable key bindings. Image operations are
//! intentionally left as stubs in this first stage.

use std::collections::BTreeMap;

use gpui_kit::{KeyBinding, Keystroke};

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
        Paste,
        Rename,
        ZoomIn,
        ZoomOut,
        ResetZoom,
        OriginalSize,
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
        Settings,
        About,
        CheckForUpdates,
        Welcome,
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
    ($bindings:ident, $map:ident, $key:literal, $action:ty) => {
        if let Some(values) = $map.get($key) {
            for value in values {
                if !value.trim().is_empty() && Keystroke::parse(value).is_ok() {
                    $bindings.push(KeyBinding::new(value, <$action>::default(), None));
                }
            }
        }
    };
}

/// Build the global key bindings from the user's shortcut table.
pub fn build_key_bindings(map: &BTreeMap<String, Vec<String>>) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    bind_shortcut!(bindings, map, "open", Open);
    bind_shortcut!(bindings, map, "openurl", OpenUrl);
    bind_shortcut!(bindings, map, "reloadfile", ReloadFile);
    bind_shortcut!(bindings, map, "opencontainingfolder", OpenContainingFolder);
    bind_shortcut!(bindings, map, "showfileinfo", ShowFileInfo);
    bind_shortcut!(bindings, map, "undo", RestoreFromTrash);
    bind_shortcut!(bindings, map, "copy", Copy);
    bind_shortcut!(bindings, map, "paste", Paste);
    bind_shortcut!(bindings, map, "rename", Rename);
    bind_shortcut!(bindings, map, "delete", MoveToTrash);
    bind_shortcut!(bindings, map, "deletepermanent", DeletePermanently);
    bind_shortcut!(bindings, map, "firstfile", FirstFile);
    bind_shortcut!(bindings, map, "previousfile", PreviousFile);
    bind_shortcut!(bindings, map, "nextfile", NextFile);
    bind_shortcut!(bindings, map, "lastfile", LastFile);
    bind_shortcut!(bindings, map, "randomfile", RandomFile);
    bind_shortcut!(bindings, map, "zoomin", ZoomIn);
    bind_shortcut!(bindings, map, "zoomout", ZoomOut);
    bind_shortcut!(bindings, map, "resetzoom", ResetZoom);
    bind_shortcut!(bindings, map, "originalsize", OriginalSize);
    bind_shortcut!(bindings, map, "rotateright", RotateRight);
    bind_shortcut!(bindings, map, "rotateleft", RotateLeft);
    bind_shortcut!(bindings, map, "mirror", Mirror);
    bind_shortcut!(bindings, map, "flip", Flip);
    bind_shortcut!(bindings, map, "saveframeas", SaveFrameAs);
    bind_shortcut!(bindings, map, "pause", Pause);
    bind_shortcut!(bindings, map, "nextframe", NextFrame);
    bind_shortcut!(bindings, map, "decreasespeed", DecreaseSpeed);
    bind_shortcut!(bindings, map, "resetspeed", ResetSpeed);
    bind_shortcut!(bindings, map, "increasespeed", IncreaseSpeed);
    bind_shortcut!(bindings, map, "slideshow", ToggleSlideshow);
    bind_shortcut!(bindings, map, "options", Settings);
    bind_shortcut!(bindings, map, "newwindow", NewWindow);
    bind_shortcut!(bindings, map, "closewindow", CloseWindow);
    bind_shortcut!(bindings, map, "closeallwindows", CloseAll);
    bind_shortcut!(bindings, map, "quit", Quit);
    bindings
}
