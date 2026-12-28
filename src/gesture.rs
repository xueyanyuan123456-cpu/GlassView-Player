//! Pure mouse-gesture classification and small formatting helpers.
//!
//! Kept free of Win32 types so the conflict-prone rules (click vs
//! double-click vs hold) are unit-testable on any host:
//! Mouse (user rules, build #7 feedback):
//! - Left click on video: play/pause toggle, immediately on release.
//! - Left double click: fullscreen toggle; the first click's pause
//!   toggle is undone so playback state does not flip twice.
//! - Right click on video: context menu.
//! - Middle click on video: magnifier toggle (build-new 16;
//!   sidebar middle-click autoscroll is handled before this).
//! - Space: pause toggle.
//! - Dragging beyond MOVE_TOLERANCE_PX moves the window instead
//!   (windowed) and cancels the click.
//!
//! Keyboard:
//! - Right arrow short press: seek forward; held >= HOLD_THRESHOLD_MS:
//!   hold-speed while held, restore previous speed on release.
//! - Left arrow: seek back.

/// Hold duration at/after which a right-arrow press becomes hold-speed.
// build-new 104: hold threshold in tuning.json (行为_长按判定ms).
/// Movement (px, either axis) beyond which a press is a drag, not a click.
pub const MOVE_TOLERANCE_PX: i32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Press {
    pub button: Button,
    pub duration_ms: u64,
    pub dx: i32,
    pub dy: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    TogglePause,
    ToggleMagnifier,
    ContextMenu,
    /// Dragged too far or otherwise not a click: do nothing.
    Ignored,
}

impl Press {
    pub fn moved_too_far(&self) -> bool {
        self.dx.abs() > MOVE_TOLERANCE_PX || self.dy.abs() > MOVE_TOLERANCE_PX
    }
}

/// Classify a completed press (button released).
pub fn classify(press: Press) -> Gesture {
    if press.moved_too_far() {
        return Gesture::Ignored;
    }
    match press.button {
        Button::Left => Gesture::TogglePause,
        Button::Middle => Gesture::ToggleMagnifier,
        Button::Right => Gesture::ContextMenu,
    }
}

/// Whether a second left press counts as a double click, given the gap
/// since the first press started and the distance between press points.
/// `double_click_ms` comes from the OS (GetDoubleClickTime) so the feel
/// matches the rest of Windows.
pub fn is_double_click(gap_ms: u64, dx: i32, dy: i32, double_click_ms: u64) -> bool {
    gap_ms <= double_click_ms && dx.abs() <= MOVE_TOLERANCE_PX * 2 && dy.abs() <= MOVE_TOLERANCE_PX * 2
}

/// Seconds -> "1:02:03" / "2:03" for title and OSD.
pub fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "0:00".to_string();
    }
    let total = seconds as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Volume on mpv's 0..=130 scale, clamped.
pub fn clamp_volume(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 130.0)
    } else {
        100.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(button: Button, duration_ms: u64, dx: i32, dy: i32) -> Press {
        Press { button, duration_ms, dx, dy }
    }

    #[test]
    fn left_click_toggles_pause() {
        assert_eq!(classify(press(Button::Left, 80, 0, 0)), Gesture::TogglePause);
    }

    #[test]
    fn right_click_opens_context_menu() {
        assert_eq!(classify(press(Button::Right, 80, 0, 0)), Gesture::ContextMenu);
        // Even a long right press is the menu now; hold-speed moved
        // to the right-arrow key.
        assert_eq!(classify(press(Button::Right, 5000, 0, 0)), Gesture::ContextMenu);
    }



    #[test]
    fn middle_click_toggles_magnifier() {
        assert_eq!(classify(press(Button::Middle, 100, 0, 0)), Gesture::ToggleMagnifier);
    }

    #[test]
    fn drag_cancels_click() {
        assert_eq!(
            classify(press(Button::Left, 80, MOVE_TOLERANCE_PX + 1, 0)),
            Gesture::Ignored
        );
        assert_eq!(classify(press(Button::Right, 80, 0, -50)), Gesture::Ignored);
    }

    #[test]
    fn double_click_window_and_distance() {
        assert!(is_double_click(300, 0, 0, 500));
        assert!(!is_double_click(501, 0, 0, 500));
        assert!(!is_double_click(300, 100, 0, 500));
    }

    #[test]
    fn time_formatting() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65.9), "1:05");
        assert_eq!(format_time(3723.0), "1:02:03");
        assert_eq!(format_time(-5.0), "0:00");
        assert_eq!(format_time(f64::NAN), "0:00");
    }

    #[test]
    fn volume_clamp() {
        assert_eq!(clamp_volume(-1.0), 0.0);
        assert_eq!(clamp_volume(200.0), 130.0);
        assert_eq!(clamp_volume(f64::INFINITY), 100.0);
    }
}
