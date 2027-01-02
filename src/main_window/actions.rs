use super::{InteractiveElement, MainWindow};
use crate::action_scope::ActionClass;
use crate::actions::{
    Copy, CopyPath, Crop, DecreaseSpeed, DeletePermanently, FindFile, FirstFile, Flip,
    IncreaseSpeed, LastFile, Mirror, MoveToTrash, NextFile, NextFrame, OpenContainingFolder,
    OpenUrl, OpenWith0, OpenWith1, OpenWith2, OpenWith3, OpenWith4, OpenWith5, OpenWith6,
    OpenWith7, OpenWithOther, OriginalSize, Paste, Pause, PreviousFile, RandomFile, ReloadFile,
    Rename, ResetSpeed, ResetZoom, RestoreFromTrash, RotateLeft, RotateRight, SaveFrameAs,
    SaveImageAs, ShowFileInfo, ToggleAlwaysOnTop, ToggleColorPicker, ToggleCompare, ToggleCulling,
    ToggleGallery, ToggleLoupe, ToggleQuickBar, ToggleSidebar, ToggleSlideshow, ToggleSyncView,
    ZoomIn, ZoomOut,
};
use crate::image_document::ImageTransform;
use gpui_kit::Context;

impl MainWindow {
    pub(super) fn attach_actions(
        mut root: gpui_kit::Stateful<gpui_kit::Div>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        root = root
            .on_action(cx.listener(|this, _: &ReloadFile, _window, cx| {
                this.reload_file(cx);
            }))
            .on_action(cx.listener(|this, _: &RestoreFromTrash, _window, cx| {
                this.undo_delete(cx);
            }))
            .on_action(cx.listener(|this, _: &Copy, _window, cx| {
                this.copy_current(cx);
            }))
            .on_action(cx.listener(|this, _: &RotateRight, _window, cx| {
                if this.action_allowed(ActionClass::Document) {
                    this.apply_transform(ImageTransform::Rotate90, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Crop, window, cx| {
                this.start_crop(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RotateLeft, _window, cx| {
                if this.action_allowed(ActionClass::Document) {
                    this.apply_transform(ImageTransform::Rotate270, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Mirror, _window, cx| {
                if this.action_allowed(ActionClass::Document) {
                    this.apply_transform(ImageTransform::Mirror, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Flip, _window, cx| {
                if this.action_allowed(ActionClass::Document) {
                    this.apply_transform(ImageTransform::Flip, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Pause, _window, cx| {
                if this.action_allowed(ActionClass::Document) {
                    this.toggle_animation_pause(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextFrame, _window, cx| {
                if this.action_allowed(ActionClass::Document) {
                    this.next_animation_frame(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DecreaseSpeed, _window, cx| {
                if this.action_allowed(ActionClass::Document) {
                    this.set_animation_speed(this.playback.animation_speed - 25, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ResetSpeed, _window, cx| {
                if this.action_allowed(ActionClass::Document) {
                    this.set_animation_speed(100, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &IncreaseSpeed, _window, cx| {
                if this.action_allowed(ActionClass::Document) {
                    this.set_animation_speed(this.playback.animation_speed + 25, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSlideshow, _window, cx| {
                if this.action_allowed(ActionClass::Navigation) {
                    this.toggle_slideshow(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleAlwaysOnTop, window, cx| {
                this.toggle_always_on_top(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSyncView, _window, cx| {
                this.toggle_sync_view(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _window, cx| {
                this.toggle_sidebar(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleQuickBar, _window, cx| {
                this.toggle_quick_bar(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleGallery, _window, cx| {
                this.toggle_gallery(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleCompare, window, cx| {
                this.toggle_compare(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleLoupe, _window, cx| {
                this.toggle_loupe(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleColorPicker, _window, cx| {
                this.toggle_color_picker(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleCulling, _window, cx| {
                this.toggle_culling(cx);
            }))
            .on_action(cx.listener(|this, _: &SaveImageAs, _window, cx| {
                this.save_image_as(cx);
            }))
            .on_action(cx.listener(|this, _: &SaveFrameAs, _window, cx| {
                this.save_frame_as(cx);
            }))
            .on_action(cx.listener(|this, _: &Paste, _window, cx| {
                this.paste_from_clipboard(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenContainingFolder, _window, _cx| {
                this.reveal_in_finder();
            }))
            .on_action(cx.listener(|this, _: &CopyPath, _window, cx| {
                this.copy_current_path(cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| {
                this.zoom_in(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| {
                this.zoom_out(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ResetZoom, window, cx| {
                this.reset_zoom(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OriginalSize, window, cx| {
                this.original_size(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FirstFile, _window, cx| {
                if this.action_allowed(ActionClass::Navigation) {
                    this.stop_slideshow(cx);
                    this.go_first(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PreviousFile, _window, cx| {
                if this.action_allowed(ActionClass::Navigation) {
                    this.stop_slideshow(cx);
                    this.step_file(-1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextFile, _window, cx| {
                if this.action_allowed(ActionClass::Navigation) {
                    this.stop_slideshow(cx);
                    this.step_file(1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &LastFile, _window, cx| {
                if this.action_allowed(ActionClass::Navigation) {
                    this.stop_slideshow(cx);
                    this.go_last(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RandomFile, _window, cx| {
                if this.action_allowed(ActionClass::Navigation) {
                    this.stop_slideshow(cx);
                    this.go_random(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ShowFileInfo, _window, cx| {
                this.show_file_info(cx);
            }))
            .on_action(cx.listener(|this, _: &Rename, _window, cx| {
                this.rename_file(cx);
            }))
            .on_action(cx.listener(|this, _: &FindFile, window, cx| {
                this.open_finder(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenUrl, _window, cx| {
                this.open_url_dialog(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWithOther, _window, cx| {
                this.open_with(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith0, _window, cx| {
                this.open_with_index(0, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith1, _window, cx| {
                this.open_with_index(1, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith2, _window, cx| {
                this.open_with_index(2, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith3, _window, cx| {
                this.open_with_index(3, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith4, _window, cx| {
                this.open_with_index(4, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith5, _window, cx| {
                this.open_with_index(5, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith6, _window, cx| {
                this.open_with_index(6, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith7, _window, cx| {
                this.open_with_index(7, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveToTrash, _window, cx| {
                this.delete_file(false, cx);
            }))
            .on_action(cx.listener(|this, _: &DeletePermanently, _window, cx| {
                this.delete_file(true, cx);
            }));
        root
    }
}
