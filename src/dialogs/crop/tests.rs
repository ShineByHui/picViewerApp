//! Unit tests for the crop window's selection, history and phase logic.

use super::save::{disk_changed, overwrite_format};
use super::*;

#[test]
fn review_phase_covers_review_and_saving_stages() {
    assert!(!CropPhase::Editing.is_review());
    assert!(!CropPhase::Applying.is_review());
    assert!(CropPhase::Review.is_review());
    assert!(CropPhase::PreparingOverwrite.is_review());
}

fn snapshot_at(x: f32) -> SelectionSnapshot {
    SelectionSnapshot {
        rect: RectF {
            x,
            y: 0.0,
            w: 100.0,
            h: 50.0,
        },
        ratio: CropRatio::Freeform,
    }
}

#[test]
fn selection_history_undoes_and_redoes_whole_states() {
    let mut history = SelectionHistory::default();
    let first = snapshot_at(0.0);
    let second = snapshot_at(10.0);

    history.record(first);
    assert_eq!(
        history.undo(second),
        Some(first),
        "undo returns the state from before the change"
    );
    assert_eq!(
        history.redo(first),
        Some(second),
        "redo restores the state undo left behind"
    );
}

#[test]
fn a_new_edit_drops_the_redo_branch() {
    let mut history = SelectionHistory::default();
    let a = snapshot_at(0.0);
    let b = snapshot_at(10.0);
    let c = snapshot_at(20.0);

    history.record(a);
    assert_eq!(history.undo(b), Some(a));
    // Editing after an undo makes the undone state unreachable again.
    history.record(c);
    assert_eq!(history.redo(b), None);
}

#[test]
fn recording_the_same_state_twice_does_not_add_a_step() {
    let mut history = SelectionHistory::default();
    let a = snapshot_at(0.0);
    let b = snapshot_at(5.0);

    history.record(a);
    history.record(a);
    assert_eq!(history.undo(b), Some(a));
    assert_eq!(
        history.undo(b),
        None,
        "the duplicate record must not survive"
    );
}

#[test]
fn consecutive_nudges_collapse_into_one_history_step() {
    let mut selection = CropSelection::default();
    selection.start(1000, 500);
    let initial = selection.snapshot();
    let mut history = SelectionHistory::default();

    // Holding the right arrow: a repeat every ~30 ms for a second. Only the
    // first press may record, so the run is one undo.
    let start = Instant::now();
    let mut last = None;
    for press in 0..30 {
        let now = start + Duration::from_millis(press * 30);
        if nudge_starts_step(last, now) {
            history.record(selection.snapshot());
        }
        last = Some(now);
        selection.nudge(1.0, 0.0, 1000.0, 500.0);
    }
    let moved = selection.snapshot();
    assert_ne!(
        moved.rect, initial.rect,
        "the run should move the selection"
    );

    assert_eq!(history.undo(moved), Some(initial));
    assert_eq!(
        history.undo(initial),
        None,
        "the 29 later repeats must not be separate steps"
    );
}

#[test]
fn a_pause_ends_the_nudge_run() {
    let mut selection = CropSelection::default();
    selection.start(1000, 500);
    let initial = selection.snapshot();
    let mut history = SelectionHistory::default();
    let start = Instant::now();

    // First run: three quick presses.
    let mut last = None;
    for press in 0..3 {
        let now = start + Duration::from_millis(press * 30);
        if nudge_starts_step(last, now) {
            history.record(selection.snapshot());
        }
        last = Some(now);
        selection.nudge(1.0, 0.0, 1000.0, 500.0);
    }
    let after_first_run = selection.snapshot();

    // After a pause the next press opens a new step.
    let later = start + Duration::from_millis(1200);
    assert!(nudge_starts_step(last, later));
    history.record(selection.snapshot());
    selection.nudge(1.0, 0.0, 1000.0, 500.0);
    let after_second_run = selection.snapshot();
    assert_ne!(after_second_run.rect, after_first_run.rect);

    assert_eq!(history.undo(after_second_run), Some(after_first_run));
    assert_eq!(history.undo(after_first_run), Some(initial));
}

#[test]
fn a_click_that_never_moves_is_not_a_history_step() {
    let mut history = SelectionHistory::default();
    let before = snapshot_at(0.0);
    // pointer_up leaves the rect untouched, so the drag must not be recorded.
    assert!(!history.record_if_changed(before, before));
    assert_eq!(
        history.undo(before),
        None,
        "a plain click must not leave a step that undo would consume"
    );
}

#[test]
fn a_drag_that_moves_the_rect_adds_exactly_one_step() {
    let mut history = SelectionHistory::default();
    let before = snapshot_at(0.0);
    let mut moved = before;
    moved.rect.x = 12.0;
    assert!(history.record_if_changed(before, moved));
    assert_eq!(history.undo(moved), Some(before));
    assert_eq!(history.undo(before), None);
}

#[test]
fn a_command_that_changes_nothing_keeps_the_redo_branch() {
    // Clicking the ratio preset that is already active: the rectangle stays
    // put, so there is no step — and the redo the previous undo armed must
    // survive, or ⇧⌘Z would jump somewhere the user never went.
    let mut history = SelectionHistory::default();
    let initial = snapshot_at(0.0);
    let mut edited = initial;
    edited.rect.x = 10.0;

    history.record(initial);
    assert_eq!(history.undo(edited), Some(initial), "undo arms the redo");

    assert!(
        !history.record_if_changed(initial, initial),
        "a no-op command must not add a step"
    );
    assert_eq!(
        history.redo(initial),
        Some(edited),
        "the redo branch must survive a no-op command"
    );
}

#[test]
fn a_drag_through_pointer_events_records_the_previous_rect() {
    let mut selection = CropSelection::default();
    selection.start(1000, 500);
    let before = selection.snapshot();
    let mut history = SelectionHistory::default();

    selection.pointer_down(500.0, 250.0, 1.0, 1000.0, 500.0, None);
    selection.pointer_move(600.0, 320.0, 1000.0, 500.0);
    selection.pointer_up();
    history.record_if_changed(before, selection.snapshot());

    assert_ne!(selection.rect, before.rect, "the drag should move the rect");
    assert_eq!(history.undo(selection.snapshot()), Some(before));
}

#[test]
fn history_drops_the_oldest_steps_at_the_limit() {
    let mut history = SelectionHistory::default();
    for step in 0..HISTORY_LIMIT + 8 {
        history.record(snapshot_at(step as f32));
    }
    let mut undone = 0;
    while history.undo(snapshot_at(-1.0)).is_some() {
        undone += 1;
    }
    assert_eq!(undone, HISTORY_LIMIT);
}

#[test]
fn ratio_changes_keep_the_selection_centered_and_inside_the_image() {
    let mut selection = CropSelection::default();
    selection.start(1000, 500);
    selection.set_ratio(CropRatio::OneOne, 1000.0, 500.0, 800.0, 400.0);
    assert!((selection.rect.w - selection.rect.h).abs() < 0.01);
    assert!(selection.rect.x >= 0.0 && selection.rect.right() <= 1000.0);
}

#[test]
fn screen_ratio_uses_the_display_size() {
    let mut selection = CropSelection::default();
    selection.start(1000, 500);
    selection.set_ratio(CropRatio::Screen, 1000.0, 500.0, 800.0, 400.0);
    assert!((selection.rect.w / selection.rect.h - 2.0).abs() < 0.01);
}

#[test]
fn screen_ratio_without_a_display_falls_back_to_freeform() {
    let mut selection = CropSelection::default();
    selection.start(1000, 500);
    selection.set_ratio(CropRatio::Screen, 1000.0, 500.0, 0.0, 0.0);
    assert_eq!(selection.ratio, CropRatio::Freeform);
}

#[test]
fn dragging_a_corner_resizes_and_clamps() {
    let mut selection = CropSelection::default();
    selection.start(1000, 500);
    selection.rect = RectF {
        x: 100.0,
        y: 100.0,
        w: 400.0,
        h: 200.0,
    };
    selection.pointer_down(500.0, 300.0, 1.0, 1000.0, 500.0, None);
    selection.pointer_move(2000.0, 2000.0, 1000.0, 500.0);
    assert!(selection.rect.right() <= 1000.0);
    assert!(selection.rect.bottom() <= 500.0);
    assert!(selection.rect.w >= MIN_CROP_PX && selection.rect.h >= MIN_CROP_PX);
}

#[test]
fn dragging_a_side_handle_at_the_edge_keeps_the_locked_ratio() {
    let mut selection = CropSelection::default();
    selection.start(1000, 500);
    selection.set_ratio(CropRatio::OneOne, 1000.0, 500.0, 800.0, 400.0);
    let (_, cy) = selection.rect.center();
    selection.pointer_down(selection.rect.x, cy, 1.0, 1000.0, 500.0, Some(1.0));
    selection.pointer_move(0.0, cy, 1000.0, 500.0);

    assert!((selection.rect.w / selection.rect.h - 1.0).abs() < 0.01);
    assert!(selection.rect.x >= 0.0 && selection.rect.right() <= 1000.0 + 0.01);
    assert!(selection.rect.y >= 0.0 && selection.rect.bottom() <= 500.0 + 0.01);
}

#[test]
fn clicking_empty_space_keeps_the_previous_selection() {
    let mut selection = CropSelection::default();
    selection.start(1000, 500);
    let before = selection.rect;
    // Outside the frame and its 9px hit tolerance: starts a new selection.
    selection.pointer_down(20.0, 20.0, 1.0, 1000.0, 500.0, None);
    selection.pointer_up();
    assert_eq!(selection.rect, before);
    assert!(selection.area().is_some());
}

#[test]
fn nudging_moves_the_selection_and_stops_at_the_image_edge() {
    let mut selection = CropSelection::default();
    selection.start(1000, 500);
    let before = selection.rect;
    selection.nudge(-5000.0, 0.0, 1000.0, 500.0);
    assert_eq!(selection.rect.x, 0.0);
    assert_eq!((selection.rect.w, selection.rect.h), (before.w, before.h));
    selection.nudge(5.0, -3.0, 1000.0, 500.0);
    assert_eq!(selection.rect.x, 5.0);
    assert_eq!(selection.rect.y, before.y - 3.0);
}

#[test]
fn select_all_fills_the_image_or_respects_a_locked_ratio() {
    let mut selection = CropSelection::default();
    selection.start(1000, 500);
    selection.select_all(1000.0, 500.0, None);
    assert_eq!(
        (
            selection.rect.x,
            selection.rect.y,
            selection.rect.w,
            selection.rect.h
        ),
        (0.0, 0.0, 1000.0, 500.0)
    );
    selection.select_all(1000.0, 500.0, Some(1.0));
    assert!((selection.rect.w - selection.rect.h).abs() < 0.01);
    assert!((selection.rect.x - 250.0).abs() < 0.01);
}

#[test]
fn overwrite_formats_exclude_webp() {
    use std::path::Path;

    assert_eq!(
        overwrite_format(Path::new("a.png")),
        Some(image::ImageFormat::Png)
    );
    assert_eq!(
        overwrite_format(Path::new("a.JPG")),
        Some(image::ImageFormat::Jpeg)
    );
    assert_eq!(
        overwrite_format(Path::new("a.jpeg")),
        Some(image::ImageFormat::Jpeg)
    );
    assert_eq!(overwrite_format(Path::new("a.webp")), None);
    assert_eq!(overwrite_format(Path::new("a.gif")), None);
}

#[test]
fn disk_change_detection_tracks_size_and_mtime() {
    let dir = std::env::temp_dir().join(format!(
        "picviewer-crop-disk-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("photo.png");
    std::fs::write(&path, b"one").unwrap();
    let metadata = std::fs::metadata(&path).unwrap();
    let size = metadata.len();
    let modified = metadata.modified().ok();

    assert!(!disk_changed(Some(&metadata), size, modified));

    std::fs::write(&path, b"changed-longer").unwrap();
    let metadata = std::fs::metadata(&path).unwrap();
    assert!(disk_changed(Some(&metadata), size, modified));
    assert!(disk_changed(None, size, modified));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn preview_upgrades_only_when_the_proxy_is_too_small() {
    // A 48MP proxy still covers a 1000x700 preview at 2x backing scale.
    assert!(!needs_full_decode((1000.0, 700.0), 2.0, (6000, 4200), 0.5));
    // Wanting more pixels than the proxy holds triggers the upgrade.
    assert!(needs_full_decode((2000.0, 1400.0), 2.0, (6000, 4200), 0.5));
    // A tiny proxy always needs the full decode.
    assert!(needs_full_decode((500.0, 350.0), 1.0, (6000, 4200), 0.05));
}

#[test]
fn ratios_compute_expected_values() {
    assert_eq!(
        CropRatio::FourThree.value(100.0, 50.0, 50.0, 50.0),
        Some(4.0 / 3.0)
    );
    assert_eq!(CropRatio::Image.value(100.0, 50.0, 10.0, 10.0), Some(2.0));
    assert_eq!(CropRatio::Freeform.value(1.0, 1.0, 1.0, 1.0), None);
}
