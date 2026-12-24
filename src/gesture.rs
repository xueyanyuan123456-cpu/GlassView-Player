//! Pure mouse-gesture classification and small formatting helpers.
//!
//! Kept free of Win32 types so the conflict-prone rules (click vs
//! double-click vs hold) are unit-testable on any host:
//! - Left short click: seek back (delayed by the system double-click
//!   time so a second click can turn it into fullscreen instead).
//! - Left double click: fullscreen toggle.
//! - Middle click / Space: pause toggle.
//! - Right short click: seek forward.
//! - Right hold (>= HOLD_THRESHOLD_MS): hold-speed while held, restore
//!   on release. No context menu this stage, so no menu conflict.
//! - Dragging beyond MOVE_TOLERANCE_PX cancels click actions.

/// Press duration at/after which a right-button press becomes a hold.
pub const HOLD_THRESHOLD_MS: u64 = 400;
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
    SeekBack,
    SeekForward,
    TogglePause,
    /// Right button held long enough: hold-speed is (or was) active.
    HoldSpeed,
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
        Button::Left => Gesture::SeekBack,
        Button::Middle => Gesture::TogglePause,
        Button::Right => {
            if press.duration_ms >= HOLD_THRESHOLD_MS {
                Gesture::HoldSpeed
            } else {
                Gesture::SeekForward
            }
        }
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
    fn left_short_click_seeks_back() {
        assert_eq!(classify(press(Button::Left, 80, 0, 0)), Gesture::SeekBack);
    }

    #[test]
    fn right_short_click_seeks_forward() {
        assert_eq!(
            classify(press(Button::Right, HOLD_THRESHOLD_MS - 1, 0, 0)),
            Gesture::SeekForward
        );
    }

    #[test]
    fn right_hold_is_hold_speed() {
        assert_eq!(
            classify(press(Button::Right, HOLD_THRESHOLD_MS, 0, 0)),
            Gesture::HoldSpeed
        );
        assert_eq!(classify(press(Button::Right, 5000, 2, -2)), Gesture::HoldSpeed);
    }

    #[test]
    fn middle_click_pauses() {
        assert_eq!(classify(press(Button::Middle, 100, 0, 0)), Gesture::TogglePause);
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
