#![allow(dead_code)] // tokens consumed by the glass UI stage
//! Motion tokens for the DirectComposition UI.
//!
//! Rules carried over from the design-engineering skills
//! (emil-design-eng / animate / apple-design), translated to DComp:
//! - Animate transform + opacity only; they run on the compositor thread
//!   and stay smooth at the display refresh rate (240 Hz here).
//! - Entrances/exits use a strong ease-out; never ease-in on UI.
//! - Nothing enters from scale(0); start at 0.95 + opacity 0.
//! - Drawers (the right sidebar) slide along the axis they live on and
//!   exit the way they entered; motion is interruptible and retargets
//!   from the current presentation value.
//! - Keyboard-initiated actions do not animate.

/// Strong ease-out for UI entrances/exits (cubic-bezier control points).
pub const EASE_OUT: [f32; 4] = [0.23, 1.0, 0.32, 1.0];
/// Strong ease-in-out for on-screen movement/morphing.
pub const EASE_IN_OUT: [f32; 4] = [0.77, 0.0, 0.175, 1.0];
/// iOS-like drawer curve for the sidebar.
pub const EASE_DRAWER: [f32; 4] = [0.32, 0.72, 0.0, 1.0];

pub const PRESS_MS: u32 = 140;
pub const HOVER_MS: u32 = 160;
pub const POPOVER_MS: u32 = 280; // build-new 18: slightly slower per user
pub const CONTROL_BAR_MS: u32 = 220;
pub const SIDEBAR_MS: u32 = 320;

/// Entrance starting scale (never 0).
pub const ENTER_FROM_SCALE: f32 = 0.95;
/// Press feedback scale.
pub const PRESS_SCALE: f32 = 0.97;
