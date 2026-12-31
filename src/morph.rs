//! iOS 27 liquid menu morph, pure math (no Windows types).
//! Springs, pulses and geometry follow the measurements in
//! raphaelsalaja.com/work/glass-menu (scripts/glass/ledger.md).
//! One main spring drives shape, position and content; short
//! pulses add the kick, the rim lens and the joining field.
//! Deliberate deviation: the ~76/32 ms iOS start latency is
//! dropped so input answers on the next frame.

use crate::ui::Rect;
use std::f32::consts::TAU;

/// build-new 103: spring response/damping/close-ratio live in
/// tuning.json (defaults 0.35 / 0.75 / 0.8 / 1.4, Apple's
/// measured values).
/// Kick pulses were measured with a 55.33 pt upward travel.
/// build-new 104: pulse tables live in tuning.json arrays
/// [amount, on, off, response, damping], defaults verbatim.
type Pulse = [f32; 5];
struct Pulses { kick: Pulse, lens: Pulse, blur: Pulse, field: Pulse }

fn pulses(opening: bool) -> Pulses {
    let tuning = crate::tuning::get();
    let a = &tuning.arrays;
    if opening {
        Pulses { kick: a.morph_open_kick, lens: a.morph_open_lens,
                 blur: a.morph_open_blur, field: a.morph_open_field }
    } else {
        Pulses { kick: a.morph_close_kick, lens: a.morph_close_lens,
                 blur: a.morph_close_blur, field: a.morph_close_field }
    }
}

/// Unit step response of a spring (response s, damping ratio).
fn step_response(t: f32, response: f32, damping: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    let w = TAU / response;
    if damping >= 0.999 {
        return 1.0 - (-w * t).exp() * (1.0 + w * t);
    }
    let wd = w * (1.0 - damping * damping).sqrt();
    1.0 - (-damping * w * t).exp() * ((wd * t).cos() + damping * w / wd * (wd * t).sin())
}

/// build-new 65: unit spring progress for small UI anims
/// (same Apple spring math as morph/page, analytic form).
pub fn spring_progress(t: f32, response: f32, damping: f32) -> f32 {
    step_response(t, response, damping)
}

fn pulse(p: Pulse, t: f32, k: f32) -> f32 {
    let [amount, on, off, response, damping] = p;
    amount * (step_response(t - on * k, response * k, damping)
        - step_response(t - off * k, response * k, damping))
}

#[derive(Clone, Copy, Default)]
struct Effects { kick: f32, lens: f32, blur: f32, field: f32 }

pub struct Geometry {
    /// Popup glass at rest, client px.
    pub target: Rect,
    /// What the popup grows out of (gear button or click spot).
    pub pivot: Rect,
    /// True when the pivot is a real glass button that joins.
    pub has_source: bool,
    pub target_radius: f32,
    /// DPI scale: measured points are multiplied by this.
    pub scale: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct Frame {
    pub popup: Rect,
    pub popup_radius: f32,
    /// Content is scaled uniformly by this around popup centre.
    pub popup_scale: f32,
    pub source: Rect,
    pub source_radius: f32,
    pub opacity: f32,
    pub content_blur: f32,
    pub lens: f32,
    pub lens_blur: f32,
    pub field: f32,
    /// Whole shape alpha: without a button to melt into, the
    /// tiny end blob fades instead of popping.
    pub alpha: f32,
}

pub struct Motion {
    x: f32,
    v: f32,
    opening: bool,
    t: f32,
    /// Slider value / 0.35: stretches every time constant.
    k: f32,
    /// Effect values left over from an interrupted phase.
    carry: Effects,
}

impl Motion {
    pub fn new(opening: bool, duration_s: f32) -> Self {
        Self {
            x: if opening { 0.0 } else { 1.0 },
            v: 0.0,
            opening,
            t: 0.0,
            k: duration_s.clamp(0.05, 1.0) / crate::tuning::get().anim_spring_response,
            carry: Effects::default(),
        }
    }

    pub fn opening(&self) -> bool {
        self.opening
    }

    /// Snap to the resting end so the last overlay frame is
    /// pixel equal to the real panel.
    pub fn finish(&mut self) {
        self.x = if self.opening { 1.0 } else { 0.0 };
        self.v = 0.0;
        self.t = 10.0 * self.k;
        self.carry = Effects::default();
    }

    pub fn progress(&self) -> f32 {
        self.x
    }

    /// build-new 37 float-button pop: scale from 0.55 with the
    /// spring overshoot carrying past 1.0, opacity clamped.
    pub fn pop_scale(&self) -> f32 {
        (crate::tuning::get().anim_pop_from_scale + (1.0 - crate::tuning::get().anim_pop_from_scale) * self.x).max(0.05)
    }
    pub fn pop_opacity(&self) -> f32 {
        self.x.clamp(0.0, 1.0)
    }

    /// Reverse (or resume) from the current position and speed.
    pub fn retarget(&mut self, opening: bool) {
        if opening == self.opening {
            return;
        }
        self.carry = self.effects();
        self.opening = opening;
        self.t = 0.0;
    }

    pub fn advance(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 0.05);
        let target = if self.opening { 1.0 } else { 0.0 };
        let (response, damping) = if self.opening {
            (crate::tuning::get().anim_spring_response * self.k, crate::tuning::get().anim_spring_open_damping)
        } else {
            (crate::tuning::get().anim_spring_response * crate::tuning::get().anim_spring_close_ratio * self.k, crate::tuning::get().anim_spring_close_damping)
        };
        let w = TAU / response;
        let steps = (dt / 0.001).ceil().max(1.0) as u32;
        let h = dt / steps as f32;
        for _ in 0..steps {
            let a = -w * w * (self.x - target) - 2.0 * damping * w * self.v;
            self.v += a * h;
            self.x += self.v * h;
        }
        self.t += dt;
    }

    pub fn settled(&self) -> bool {
        let target = if self.opening { 1.0 } else { 0.0 };
        (self.x - target).abs() < 0.002 && self.v.abs() < 0.04 && self.t > 0.3 * self.k
    }

    fn effects(&self) -> Effects {
        let p = pulses(self.opening);
        let fade = (-self.t / (crate::tuning::get().morph_carry_tau * self.k)).exp();
        Effects {
            kick: pulse(p.kick, self.t, self.k) + self.carry.kick * fade,
            lens: pulse(p.lens, self.t, self.k) + self.carry.lens * fade,
            blur: pulse(p.blur, self.t, self.k) + self.carry.blur * fade,
            field: pulse(p.field, self.t, self.k) + self.carry.field * fade,
        }
    }

    pub fn frame(&self, g: &Geometry) -> Frame {
        let (p, s) = (self.x, g.scale);
        let c = p.clamp(0.0, 1.0);
        let fx = self.effects();
        let (w, h) = (g.target.w, g.target.h);
        let s0 = (g.pivot.w.min(g.pivot.h) / 2.0) / w.max(h).max(1.0);
        let scale = (s0 + (1.0 - s0) * p).max(0.001);
        // Bounds go from (W, W) to (W, H) linearly in progress.
        let box_h = (w + (h - w) * p).max(1.0);
        let (bw, bh) = (w * scale, box_h * scale);
        let (px, py) = (g.pivot.x + g.pivot.w / 2.0, g.pivot.y + g.pivot.h / 2.0);
        let (tx, ty) = (g.target.x + w / 2.0, g.target.y + h / 2.0);
        let travel = ((ty - py) / s / crate::tuning::get().morph_travel).clamp(-2.0, 2.0);
        let cx = px + (tx - px) * p;
        let cy = py + (ty - py) * p + fx.kick * travel * s;
        let popup = Rect::new(cx - bw / 2.0, cy - bh / 2.0, bw, bh);
        let round = bw.min(bh) / 2.0;
        let popup_radius = round + (g.target_radius.min(round) - round) * c;
        // Button shrinks toward 1/4, drifts 1/4 of the way and
        // collapses before the popup lands.
        let gone = ((c - crate::tuning::get().morph_gone_start) / crate::tuning::get().morph_gone_span).clamp(0.0, 1.0);
        let shrink = if g.has_source {
            (1.0 - crate::tuning::get().morph_source_shrink * p).max(0.0) * (1.0 - gone * gone * (3.0 - 2.0 * gone))
        } else {
            0.0
        };
        let (sw, sh) = (g.pivot.w * shrink, g.pivot.h * shrink);
        let drift = crate::tuning::get().morph_source_drift;
        let (sx, sy) = (px + (tx - px) * drift * p, py + (ty - py) * drift * p);
        Frame {
            popup,
            popup_radius,
            popup_scale: scale,
            source: Rect::new(sx - sw / 2.0, sy - sh / 2.0, sw, sh),
            source_radius: sw.min(sh) / 2.0,
            opacity: c,
            content_blur: crate::tuning::get().morph_content_blur * (1.0 - c) * s,
            lens: fx.lens.abs() * s,
            lens_blur: fx.blur.max(0.0) * s,
            field: fx.field.clamp(0.0, crate::tuning::get().morph_field_cap) * s,
            alpha: if g.has_source { 1.0 } else { (c * crate::tuning::get().morph_alpha_ramp).min(1.0) },
        }
    }
}

/// build-new 45: settings page-to-page spring. Same Apple
/// parameters as the popup morph (response = Apple slider,
/// damping 0.75 entering a sub-page / 0.8 returning, return
/// response stretched by CLOSE_RATIO), but progress runs
/// 0 (old page) -> 1 (new page) and `reverse` swaps the
/// endpoints mid-flight keeping position and speed, so
/// tapping back during the slide turns around seamlessly.
pub struct PageMotion {
    x: f32,
    v: f32,
    forward: bool,
    t: f32,
    k: f32,
    /// Spring target: 1 normally; the sidebar Saved slide
    /// flips it to 0 on reversal so progress retraces the
    /// exact pose path with position/velocity untouched.
    target: f32,
    /// build-new 118: sidebar-only (response, damping)
    /// override; settings/menu page flips keep tuning.
    sidebar_spring: Option<(f32, f32)>,
}

impl PageMotion {
    pub fn new(forward: bool, duration_s: f32) -> Self {
        Self {
            x: 0.0,
            v: 0.0,
            forward,
            t: 0.0,
            k: duration_s.clamp(0.10, 1.0) / crate::tuning::get().anim_spring_response,
            target: 1.0,
            sidebar_spring: None,
        }
    }

    /// build-new 118/121: rhythm for the sidebar Saved slide
    /// only. Total duration comes straight from the tuning
    /// parameter 动画_Saved切换时长秒 (F6 slider, default
    /// 0.45 s = the 120 feel, half progress near 180 ms);
    /// response is stretched 1.55x duration with damping
    /// 0.84. The settings Apple duration no longer drives
    /// this slide (it still drives morph/settings flips).
    pub fn sidebar(forward: bool, duration_s: f32) -> Self {
        let duration = duration_s.clamp(0.25, 1.0);
        Self {
            x: 0.0,
            v: 0.0,
            forward,
            t: 0.0,
            k: duration / crate::tuning::get().anim_spring_response,
            target: 1.0,
            sidebar_spring: Some((duration * 1.55, 0.84)),
        }
    }

    /// Sidebar reversal: flip the spring target only.
    /// Progress and velocity are untouched, so the pose
    /// retraces its exact path
    /// with no jump and no brick-wall restart.
    pub fn reverse_sidebar(&mut self) {
        self.forward = !self.forward;
        self.target = 1.0 - self.target;
        self.t = 0.0;
    }

    pub fn progress(&self) -> f32 {
        self.x
    }

    #[cfg(test)]
    pub fn forward(&self) -> bool {
        self.forward
    }

    /// Swap old/new endpoints: the page that was leaving
    /// becomes the destination. Visual position is unchanged
    /// (x -> 1 - x with pages swapped) and velocity carries
    /// through negated, never a brick-wall restart.
    pub fn reverse(&mut self) {
        self.forward = !self.forward;
        self.x = 1.0 - self.x;
        self.v = -self.v;
        self.t = 0.0;
    }

    pub fn advance(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 0.05);
        let (response, damping) = if let Some(spring) = self.sidebar_spring {
            spring
        } else if self.forward {
            (crate::tuning::get().anim_spring_response * self.k, crate::tuning::get().anim_spring_open_damping)
        } else {
            (crate::tuning::get().anim_spring_response * crate::tuning::get().anim_spring_close_ratio * self.k, crate::tuning::get().anim_spring_close_damping)
        };
        let w = TAU / response;
        let steps = (dt / 0.001).ceil().max(1.0) as u32;
        let h = dt / steps as f32;
        for _ in 0..steps {
            let a = -w * w * (self.x - self.target) - 2.0 * damping * w * self.v;
            self.v += a * h;
            self.x += self.v * h;
        }
        self.t += dt;
    }

    pub fn settled(&self) -> bool {
        (self.x - self.target).abs() < 0.002 && self.v.abs() < 0.04 && self.t > 0.3 * self.k
    }

    pub fn finish(&mut self) {
        self.x = self.target;
        self.v = 0.0;
    }
}

/// build-new 120: sidebar Saved pose in physical page
/// coordinates: [folder_x, favorites_x, folder_opacity,
/// favorites_opacity]. The two real pages sit side by side
/// and slide together the full sidebar width (the pre-118
/// geometry): entering favorites, folder goes 0 -> -W while
/// favorites goes +W -> 0; returning mirrors it. Edges meet
/// exactly mid-flight, no overlap, no parallax cover.
/// Reversal retraces the same endpoint interpolation (the
/// spring target flips, progress/velocity untouched).
pub type SidebarPose = [f32; 4];

/// (from, to) endpoint poses for a fresh Saved slide.
/// Travel is exactly the sidebar width so the page edges
/// meet; page_travel_frac extremes can neither shrink the
/// slide away nor open a gap (settings page flips keep
/// their own travel semantics). Entering page opacity
/// starts at 0 off-screen and is shaped in interp from
/// page_new_start, as in build-new 117.
pub fn sidebar_pose_endpoints(
    width: f32,
    _travel_frac: f32,
    _new_start: f32,
    to_favorites: bool,
) -> (SidebarPose, SidebarPose) {
    let w = width.max(0.0);
    if to_favorites {
        ([0.0, w, 1.0, 0.0], [-w, 0.0, 0.0, 1.0])
    } else {
        ([-w, 0.0, 0.0, 1.0], [0.0, w, 1.0, 0.0])
    }
}

/// Landed pose: active page at rest fully opaque, parked
/// page hidden a full width out on its own side.
pub fn sidebar_pose_landed(
    width: f32,
    _travel_frac: f32,
    favorites_active: bool,
) -> SidebarPose {
    let w = width.max(0.0);
    if favorites_active {
        [-w, 0.0, 0.0, 1.0]
    } else {
        [0.0, w, 1.0, 0.0]
    }
}

/// Interpolate endpoint poses at spring progress `x`.
/// Offset progress is clamped to 0..=1 in the render
/// mapping only (spring state untouched, so reversal keeps
/// its travel): edges never cross the sidebar edge and the
/// two pages stay exactly adjacent. Opacity restores the
/// build-new 117 shaping on the slower 118 spring: the
/// entering page rises from page_new_start, the leaving
/// page fades by page_old_fade and out in the last stretch.
/// Endpoints are strict (active 1, parked 0).
pub fn sidebar_pose_interp(
    from: SidebarPose,
    to: SidebarPose,
    x: f32,
    to_favorites: bool,
    old_fade: f32,
    new_start: f32,
) -> SidebarPose {
    let s = x.clamp(0.0, 1.0);
    let smooth = |a: f32, b: f32, v: f32| {
        let t = ((v - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let ns = new_start.clamp(0.0, 1.0);
    let enter_op = ((ns + (1.0 - ns) * s) * smooth(0.0, 0.12, s)).clamp(0.0, 1.0);
    let leave_op = ((1.0 - old_fade.clamp(0.0, 1.0) * s * s)
        * (1.0 - smooth(0.85, 1.0, s))).clamp(0.0, 1.0);
    let lerp = |a: f32, b: f32| a + (b - a) * s;
    let (folder_op, fav_op) = if to_favorites {
        (leave_op, enter_op)
    } else {
        (enter_op, leave_op)
    };
    [lerp(from[0], to[0]), lerp(from[1], to[1]), folder_op, fav_op]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry() -> Geometry {
        Geometry {
            target: Rect::new(500.0, 100.0, 440.0, 600.0),
            pivot: Rect::new(980.0, 640.0, 44.0, 44.0),
            has_source: true,
            target_radius: 28.0,
            scale: 1.0,
        }
    }

    fn run(m: &mut Motion, seconds: f32) {
        for _ in 0..(seconds * 240.0) as u32 {
            m.advance(1.0 / 240.0);
        }
    }

    #[test]
    fn sidebar_pose_side_by_side_geometry_and_edges() {
        // Enter favorites: folder 0 -> -W, favorites +W -> 0,
        // full width even with extreme tuning.
        let (from, to) = sidebar_pose_endpoints(400.0, 0.0, 0.0, true);
        assert_eq!(from, [0.0, 400.0, 1.0, 0.0]);
        assert_eq!(to, [-400.0, 0.0, 0.0, 1.0]);
        // Return mirrors: folder -W -> 0, favorites 0 -> +W.
        let (rfrom, rto) = sidebar_pose_endpoints(400.0, 2.0, 0.45, false);
        assert_eq!(rfrom, [-400.0, 0.0, 0.0, 1.0]);
        assert_eq!(rto, [0.0, 400.0, 1.0, 0.0]);
        // Mid-flight both directions: edges exactly adjacent
        // (folder right edge == favorites left edge), no
        // overlap and no gap.
        for (f, t, dir) in [(from, to, true), (rfrom, rto, false)] {
            for i in 0..=10 {
                let x = i as f32 / 10.0;
                let pose = sidebar_pose_interp(f, t, x, dir, 0.85, 0.45);
                assert!((pose[0] + 400.0 - pose[1]).abs() < 0.01, "edges meet at {x}: {pose:?}");
            }
        }
        let mid = sidebar_pose_interp(from, to, 0.5, true, 0.85, 0.45);
        assert_eq!(mid[0], -200.0);
        assert_eq!(mid[1], 200.0);
        // 117-style fade on the slow spring: both pages
        // partly translucent mid-flight, endpoints strict.
        assert!(mid[2] > 0.5 && mid[2] < 1.0, "leaving opacity {mid:?}");
        assert!(mid[3] > 0.5 && mid[3] < 1.0, "entering opacity {mid:?}");
        assert_eq!(sidebar_pose_interp(from, to, 0.0, true, 0.85, 0.45), from);
        assert_eq!(sidebar_pose_interp(from, to, 1.0, true, 0.85, 0.45), to);
        assert_eq!(sidebar_pose_interp(rfrom, rto, 0.0, false, 0.85, 0.45), rfrom);
        assert_eq!(sidebar_pose_interp(rfrom, rto, 1.0, false, 0.85, 0.45), rto);
        // Offsets never cross the edge: overshoot and
        // undershoot render exactly as the endpoints.
        assert_eq!(sidebar_pose_interp(from, to, 1.02, true, 0.85, 0.45), to);
        assert_eq!(sidebar_pose_interp(rfrom, rto, -0.02, false, 0.85, 0.45), rfrom);
        // Landed: parked page a full width out, hidden.
        assert_eq!(sidebar_pose_landed(400.0, 1.0, true), [-400.0, 0.0, 0.0, 1.0]);
        assert_eq!(sidebar_pose_landed(400.0, 0.0, false), [0.0, 400.0, 1.0, 0.0]);
    }

    #[test]
    fn sidebar_spring_half_progress_near_180ms() {
        // build-new 121: duration is the tuning value itself.
        // Default 0.45 s keeps the 120 feel (half ~180 ms);
        // the F6 range ends scale the rhythm both ways.
        fn half_at(duration: f32) -> (f32, f32, bool) {
            let mut m = PageMotion::sidebar(true, duration);
            let mut half = None;
            let mut peak = 0.0f32;
            for i in 1..=480 {
                m.advance(1.0 / 240.0);
                peak = peak.max(m.progress());
                if half.is_none() && m.progress() >= 0.5 {
                    half = Some(i as f32 / 240.0);
                }
            }
            (half.expect("crosses half"), peak, m.settled())
        }
        let (half, peak, settled) = half_at(0.45);
        assert!((0.14..=0.22).contains(&half), "half at {half}s");
        assert!(peak > 1.0 && peak < 1.03, "peak {peak}");
        assert!(settled, "default settles within 2s");
        let (fast, _, _) = half_at(0.25);
        let (slow, _, _) = half_at(1.0);
        assert!(fast < half && half < slow,
            "scaling fast={fast} default={half} slow={slow}");
        // Out-of-range durations clamp to the F6 range.
        assert_eq!(half_at(0.01).0, fast);
        assert_eq!(half_at(9.0).0, slow);
    }

    #[test]
    fn sidebar_reverse_retraces_without_jump() {
        let mut m = PageMotion::sidebar(true, 0.45);
        for _ in 0..43 { m.advance(1.0 / 240.0); }
        let (x, v) = (m.x, m.v);
        assert!(x > 0.3 && x < 0.8 && v > 0.0);
        m.reverse_sidebar();
        // Position and velocity untouched: pose retraces.
        assert_eq!(m.x, x);
        assert_eq!(m.v, v);
        for _ in 0..480 { m.advance(1.0 / 240.0); }
        assert!(m.settled() && m.progress().abs() < 0.002);
        // Settings page motion reverse is unchanged.
        let mut p = PageMotion::new(true, 0.35);
        for _ in 0..24 { p.advance(1.0 / 240.0); }
        let (x, v) = (p.x, p.v);
        p.reverse();
        assert!((p.x - (1.0 - x)).abs() < 1e-6);
        assert!((p.v + v).abs() < 1e-6);
    }

    #[test]
    fn open_lands_exactly_on_target() {
        let g = geometry();
        let mut m = Motion::new(true, 0.35);
        run(&mut m, 1.0);
        assert!(m.settled());
        let f = m.frame(&g);
        assert!((f.popup.x - g.target.x).abs() < 1.0, "{:?}", f.popup);
        assert!((f.popup.y - g.target.y).abs() < 1.0, "{:?}", f.popup);
        assert!((f.popup.h - g.target.h).abs() < 1.5);
        assert_eq!(f.source.w, 0.0);
        assert!(f.field < 0.5 && f.lens < 0.5);
    }

    #[test]
    fn overshoots_like_apple() {
        let mut m = Motion::new(true, 0.35);
        let mut peak = 0.0f32;
        for _ in 0..240 {
            m.advance(1.0 / 240.0);
            peak = peak.max(m.progress());
        }
        assert!(peak > 1.02 && peak < 1.04, "peak {peak}");
    }

    #[test]
    fn field_and_lens_rise_during_open() {
        let g = geometry();
        let mut m = Motion::new(true, 0.35);
        run(&mut m, 0.19);
        let f = m.frame(&g);
        assert!(f.field > 15.0, "field {}", f.field);
        assert!(f.lens > 20.0 && f.lens < 40.0, "lens {}", f.lens);
    }

    #[test]
    fn pop_overshoots_then_settles() {
        let mut m = Motion::new(true, 0.35);
        let mut peak = 0.0f32;
        for _ in 0..240 { m.advance(1.0/240.0); peak = peak.max(m.pop_scale()); }
        assert!(peak > 1.005 && peak < 1.03, "peak {peak}");
        assert!(m.settled() && (m.pop_scale()-1.0).abs() < 0.01);
        m.retarget(false);
        run(&mut m, 1.5);
        assert!(m.settled() && m.pop_opacity() < 0.01);
    }

    #[test]
    fn interrupt_is_continuous() {
        let g = geometry();
        let mut m = Motion::new(true, 0.35);
        run(&mut m, 0.12);
        let before = m.frame(&g);
        m.retarget(false);
        let after = m.frame(&g);
        assert!((before.popup.x - after.popup.x).abs() < 0.5);
        assert!((before.popup.y - after.popup.y).abs() < 0.5);
        assert!((before.lens - after.lens).abs() < 0.5);
        assert!((before.field - after.field).abs() < 0.5);
        run(&mut m, 1.5);
        assert!(m.settled() && m.progress().abs() < 0.002);
    }

    #[test]
    fn page_spring_overshoots_and_settles() {
        let mut m = PageMotion::new(true, 0.35);
        let mut peak = 0.0f32;
        for _ in 0..240 {
            m.advance(1.0 / 240.0);
            peak = peak.max(m.progress());
        }
        assert!(peak > 1.02 && peak < 1.04, "peak {peak}");
        assert!(m.settled() && (m.progress() - 1.0).abs() < 0.002);
    }

    #[test]
    fn page_reverse_is_continuous() {
        let mut m = PageMotion::new(true, 0.35);
        for _ in 0..29 {
            m.advance(1.0 / 240.0);
        }
        let before = m.progress();
        assert!(before > 0.2 && before < 0.9, "mid-flight {before}");
        m.reverse();
        // Pages swapped: visual position identical, direction
        // now returning with the slower close response.
        assert!((m.progress() - (1.0 - before)).abs() < 1e-6);
        assert!(!m.forward());
        // It must first keep travelling the way it was going
        // (velocity carried), i.e. progress dips before rising.
        let mut min = m.progress();
        for _ in 0..240 {
            m.advance(1.0 / 240.0);
            min = min.min(m.progress());
        }
        assert!(min < 1.0 - before - 0.01, "velocity carried, min {min}");
        assert!(m.settled() && (m.progress() - 1.0).abs() < 0.002);
        // Reverse again from rest settles back too.
        m.reverse();
        for _ in 0..360 {
            m.advance(1.0 / 240.0);
        }
        assert!(m.forward() && m.settled());
    }
}
