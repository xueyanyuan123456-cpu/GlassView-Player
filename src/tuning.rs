//! build-new 103: tuning backdoor. Core glass/animation
//! constants live in `data/config/tuning.json`, generated on
//! first start with a Chinese note beside every value. The
//! defaults below are exactly the build-new 102 hard-coded
//! values, so an untouched file changes nothing. Loaded once
//! at startup into a plain struct; the render/animation paths
//! only read fields (no file IO, no name lookup), and the
//! glass shader receives them through its uniform buffer.
//! Restart to apply edits. A missing/wrong-typed value falls
//! back to its default, an out-of-range value is clamped;
//! either way a line goes to the app log and startup proceeds.

use std::path::Path;
use std::sync::OnceLock;

macro_rules! tuning_fields {
    ($($field:ident : $key:literal, $note:literal, $def:expr, $min:expr, $max:expr);+ $(;)?) => {
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Tuning {
            $(pub $field: f32,)+
        }

        impl Default for Tuning {
            fn default() -> Self {
                Self { $($field: $def,)+ }
            }
        }

        struct Param {
            key: &'static str,
            note: &'static str,
            def: f32,
            min: f32,
            max: f32,
            set: fn(&mut Tuning, f32),
            #[allow(dead_code)] // read by tests
            get: fn(&Tuning) -> f32,
        }

        const PARAMS: &[Param] = &[
            $(Param {
                key: $key,
                note: $note,
                def: $def,
                min: $min,
                max: $max,
                set: |t, v| t.$field = v,
                get: |t| t.$field,
            },)+
        ];
    };
}

tuning_fields! {
    // ---- glass material (glass.hlsl shade_look) ----
    glass_band_px: "玻璃_透镜带宽px", "边缘透镜带宽度(逻辑像素,随缩放放大):越大折射弯折的边缘范围越宽。范围0~200,默认40", 40.0, 0.0, 200.0;
    glass_band_frac: "玻璃_透镜带宽上限比例", "透镜带宽最多占面板短边的比例:小胶囊不被透镜吃满。范围0.05~1,默认0.5", 0.5, 0.05, 1.0;
    glass_bend: "玻璃_折射弯曲强度", "边缘把画面往里弯折的强度系数(再乘设置里的边缘折射滑杆):越大边缘错位越明显。范围0~3,默认0.6", 0.6, 0.0, 3.0;
    glass_bend_curve: "玻璃_折射弯曲曲线指数", "弯折随靠近边缘增长的曲线指数:越大弯折越集中在最外圈。范围0.5~4,默认2", 2.0, 0.5, 4.0;
    glass_rim_clear: "玻璃_边缘清晰衰减", "磨砂在边缘变清晰的程度:1为边缘完全清晰,0为全程同等磨砂。范围0~1,默认0.75", 0.75, 0.0, 1.0;
    glass_frost_knee: "玻璃_磨砂拐点", "磨砂滑杆到此值时模糊拉满,超过再叠一圈额外模糊。范围0.05~1,默认0.6", 0.6, 0.05, 1.0;
    glass_dispersion_spread: "玻璃_色散偏移系数", "红蓝通道分离距离系数(再乘设置里的边缘色散滑杆):0无红黄边,越大色边越宽。范围0~2,默认0.45", 0.45, 0.0, 2.0;
    glass_vibrancy: "玻璃_鲜艳度", "玻璃内画面饱和度倍率:1为原色,越大越鲜艳,色边也越扎眼。范围0~3,默认1.35", 1.35, 0.0, 3.0;
    glass_dim: "玻璃_亮背景压暗强度", "深色底浓度拉满时把亮背景压暗的强度:保证白字可读。范围0~1,默认0.52", 0.52, 0.0, 1.0;
    glass_dim_lo: "玻璃_压暗起始亮度", "背景亮度超过此值才开始压暗(0黑1白)。范围0~1,默认0.3", 0.3, 0.0, 1.0;
    glass_lift: "玻璃_暗处抬升", "深色底浓度拉满时暗背景的微抬升量。范围0~0.5,默认0.035", 0.035, 0.0, 0.5;
    glass_tint_strength: "玻璃_染色强度", "深色染色混入比例系数(再乘深色底浓度)。范围0~1,默认0.22", 0.22, 0.0, 1.0;
    glass_tint_r: "玻璃_染色红", "染色颜色红色分量0~1,默认约#17181C的红。范围0~1", 0.0902, 0.0, 1.0;
    glass_tint_g: "玻璃_染色绿", "染色颜色绿色分量0~1,默认约#17181C的绿。范围0~1", 0.0941, 0.0, 1.0;
    glass_tint_b: "玻璃_染色蓝", "染色颜色蓝色分量0~1,默认约#17181C的蓝。范围0~1", 0.1098, 0.0, 1.0;
    glass_edge_darken: "玻璃_边缘压暗", "最外圈边缘压暗量:给玻璃轮廓。范围0~1,默认0.1", 0.1, 0.0, 1.0;
    glass_light_x: "玻璃_光源方向X", "边缘高光光源方向横分量:负为光从左来。范围-2~2,默认-0.6", -0.6, -2.0, 2.0;
    glass_light_y: "玻璃_光源方向Y", "边缘高光光源方向纵分量:负为光从上来。范围-2~2,默认-0.8", -0.8, -2.0, 2.0;
    glass_lit_base: "玻璃_基础光", "边缘高光的基础亮度。范围0~2,默认0.25", 0.25, 0.0, 2.0;
    glass_lit_main: "玻璃_主光强度", "朝向光源一侧边缘高光强度。范围0~2,默认0.75", 0.75, 0.0, 2.0;
    glass_lit_back: "玻璃_背光强度", "背向光源一侧边缘高光强度。范围0~2,默认0.45", 0.45, 0.0, 2.0;
    glass_rim_strength: "玻璃_高光强度", "边缘高光线本身的亮度。范围0~2,默认0.75", 0.75, 0.0, 2.0;
    glass_rim_width: "玻璃_高光宽度系数", "高光线衰减系数:越大线越细。范围0.1~10,默认2", 2.0, 0.1, 10.0;
    glass_rim_offset: "玻璃_高光偏移", "高光线相对边缘的位置偏移(px)。范围-2~3,默认0.8", 0.8, -2.0, 3.0;
    glass_inner_glow: "玻璃_内侧辉光", "边缘内侧一层淡淡辉光强度。范围0~1,默认0.08", 0.08, 0.0, 1.0;
    glass_magnifier_dispersion: "玻璃_放大镜色散系数", "放大镜边缘红蓝分离系数:0无色边。范围0~2,默认0.18", 0.18, 0.0, 2.0;
    glass_ring_radius: "玻璃_磨砂圈半径纹素", "磨砂超过拐点时额外模糊圈的采样半径。范围0~30,默认7", 7.0, 0.0, 30.0;
    glass_under_offset: "玻璃_压暗采样偏移纹素", "判断背景亮度时十字采样的偏移距离。范围0~50,默认10", 10.0, 0.0, 50.0;
    // ---- animation basics ----
    anim_control_bar_ms: "动画_控制栏时长ms", "底部控制栏升起/落下时长(毫秒)。范围10~2000,默认220", 220.0, 10.0, 2000.0;
    anim_sidebar_ms: "动画_侧边栏时长ms", "侧边栏滑入/滑出时长(毫秒):改大明显变慢,改小变快。范围10~2000,默认320", 320.0, 10.0, 2000.0;
    anim_ease_a: "动画_缓动系数一", "通用缓动三次曲线 f=a*u+b*u^2+c*u^3 的a(默认3,-3,1为强ease-out,三系数和应为1)。范围-10~10", 3.0, -10.0, 10.0;
    anim_ease_b: "动画_缓动系数二", "通用缓动三次曲线的b。范围-10~10,默认-3", -3.0, -10.0, 10.0;
    anim_ease_c: "动画_缓动系数三", "通用缓动三次曲线的c。范围-10~10,默认1", 1.0, -10.0, 10.0;
    anim_spring_response: "动画_液态弹簧response秒", "液态morph弹簧基准response(秒),与设置Apple时长滑杆联动缩放。范围0.05~2,默认0.35", 0.35, 0.05, 2.0;
    anim_spring_open_damping: "动画_液态弹簧开damping", "液态morph打开时弹簧阻尼比:越小越弹。范围0.05~1.5,默认0.75", 0.75, 0.05, 1.5;
    anim_spring_close_damping: "动画_液态弹簧关damping", "液态morph关闭时弹簧阻尼比。范围0.05~1.5,默认0.8", 0.8, 0.05, 1.5;
    anim_spring_close_ratio: "动画_液态弹簧关比", "关闭response/打开response:越大关得越慢。范围0.2~4,默认1.4", 1.4, 0.2, 4.0;
    anim_pop_from_scale: "动画_浮钮弹出起始缩放", "星标/齿轮浮钮弹出起始缩放比例。范围0.05~1,默认0.55", 0.55, 0.05, 1.0;
    // ---- animation feel ----
    anim_scroll_base_ms: "动画_滚动基础时长ms", "列表滚动时长公式:基础+距离*系数,封顶上限(毫秒)。范围0~2000,默认150", 150.0, 0.0, 2000.0;
    anim_scroll_per_px: "动画_滚动距离系数", "滚动每多1px多花的毫秒数。范围0~2,默认0.12", 0.12, 0.0, 2.0;
    anim_scroll_max_ms: "动画_滚动时长上限ms", "滚动时长封顶(毫秒)。范围10~5000,默认300", 300.0, 10.0, 5000.0;
    anim_wheel_step_px: "动画_滚轮每格距离px", "滚轮一格列表滚动的逻辑像素。范围1~1000,默认72", 72.0, 1.0, 1000.0;
    anim_center_ms: "动画_亮框滑动时长ms", "当前行居中/亮框滑动时长(毫秒)。范围10~3000,默认360", 360.0, 10.0, 3000.0;
    anim_press_response: "动画_按钮按下response秒", "按钮按下压缩弹簧response。范围0.02~2,默认0.22", 0.22, 0.02, 2.0;
    anim_press_damping: "动画_按钮按下damping", "按钮按下弹簧阻尼比。范围0.05~1.5,默认0.9", 0.9, 0.05, 1.5;
    anim_press_depth: "动画_按钮按下压深", "按钮按下缩放压深:0.08即压到92%。范围0~0.5,默认0.08", 0.08, 0.0, 0.5;
    anim_release_response: "动画_按钮松手response秒", "按钮松手回弹弹簧response。范围0.02~2,默认0.32", 0.32, 0.02, 2.0;
    anim_release_damping: "动画_按钮松手damping", "按钮松手回弹阻尼比:越小回弹越明显。范围0.05~1.5,默认0.55", 0.55, 0.05, 1.5;
    anim_icon_response: "动画_播放图标response秒", "播放/暂停图标切换弹簧response。范围0.02~2,默认0.28", 0.28, 0.02, 2.0;
    anim_icon_damping: "动画_播放图标damping", "播放/暂停图标切换阻尼比。范围0.05~1.5,默认0.82", 0.82, 0.05, 1.5;
    anim_toggle_s: "动画_开关圆点时长秒", "设置开关圆点滑动时长(秒)。范围0.01~3,默认0.24", 0.24, 0.01, 3.0;
    anim_sort_s: "动画_排序滑动时长秒", "侧边栏排序重排滑动总时长(秒)。范围0.01~5,默认0.5", 0.5, 0.01, 5.0;
    anim_sort_response: "动画_排序response秒", "排序滑动弹簧response。范围0.02~2,默认0.38", 0.38, 0.02, 2.0;
    anim_sort_damping: "动画_排序damping", "排序滑动阻尼比。范围0.05~1.5,默认0.85", 0.85, 0.05, 1.5;
    anim_thumb_fade_s: "动画_缩略图淡入时长秒", "缩略图载入淡入时长(秒)。范围0.01~5,默认0.36", 0.36, 0.01, 5.0;
    anim_star_delay_s: "动画_星标延迟秒", "收藏黄星弹出延迟(秒)。范围0~2,默认0.06", 0.06, 0.0, 2.0;
    anim_star_response: "动画_星标response秒", "收藏黄星弹出弹簧response。范围0.02~2,默认0.42", 0.42, 0.02, 2.0;
    anim_star_damping: "动画_星标damping", "收藏黄星弹出阻尼比:越小越弹。范围0.05~1.5,默认0.48", 0.48, 0.05, 1.5;
    anim_star_s: "动画_星标时长秒", "收藏星标动画采样总时长(秒)。范围0.05~5,默认0.65", 0.65, 0.05, 5.0;
    anim_bubble_s: "动画_取消收藏气泡时长秒", "取消收藏玻璃气泡总时长(秒)。范围0.1~5,默认1.15", 1.15, 0.1, 5.0;
    anim_bubble_grow: "动画_气泡涨幅倍率", "气泡最大涨到外圈的倍率。范围0.5~3,默认1.18", 1.18, 0.5, 3.0;
    anim_bubble_start: "动画_气泡起始比例", "气泡起始半径/星星半径。范围0~1,默认0.05", 0.05, 0.0, 1.0;
    anim_bubble_response: "动画_气泡response秒", "气泡收缩回外圈的弹簧response。范围0.02~2,默认0.38", 0.38, 0.02, 2.0;
    anim_bubble_damping: "动画_气泡damping", "气泡收缩弹簧阻尼比。范围0.05~1.5,默认0.55", 0.55, 0.05, 1.5;
    anim_pin_strength: "动画_pin弹跳强度", "中键pin/取消pin弹跳幅度倍率:1为现行,0为不动。范围0~3,默认1", 1.0, 0.0, 3.0;
    anim_pin_time_scale: "动画_pin时长倍率", "pin弹跳时间倍率:越大越慢。范围0.2~4,默认1", 1.0, 0.2, 4.0;
    anim_magnifier_open_response: "动画_放大镜开response秒", "放大镜打开弹簧response。范围0.02~2,默认0.42", 0.42, 0.02, 2.0;
    anim_magnifier_open_damping: "动画_放大镜开damping", "放大镜打开阻尼比。范围0.05~1.5,默认0.68", 0.68, 0.05, 1.5;
    anim_magnifier_close_response: "动画_放大镜关response秒", "放大镜关闭弹簧response。范围0.02~2,默认0.3", 0.3, 0.02, 2.0;
    anim_magnifier_close_damping: "动画_放大镜关damping", "放大镜关闭阻尼比。范围0.05~1.5,默认1", 1.0, 0.05, 1.5;
    anim_magnifier_follow_response: "动画_放大镜跟随response秒", "放大镜开合进度弹簧response。范围0.02~2,默认0.45", 0.45, 0.02, 2.0;
    anim_magnifier_follow_damping: "动画_放大镜跟随damping", "放大镜开合进度阻尼比。范围0.05~1.5,默认0.85", 0.85, 0.05, 1.5;
    anim_float_zoom_step: "动画_浮钮缩放每格倍率", "星标/齿轮滚轮缩放每格倍率。范围1~2,默认1.1", 1.1, 1.0, 2.0;
    anim_float_zoom_tau_s: "动画_浮钮缩放趋近秒", "浮钮缩放趋近目标的时间常数(秒):越小跟手越紧。范围0.001~1,默认0.045", 0.045, 0.001, 1.0;
    anim_speed_ramp_steps: "动画_倍速斜坡步数", "长按倍速斜坡步数(整数)。范围1~100,默认12", 12.0, 1.0, 100.0;
    anim_speed_ramp_step_ms: "动画_倍速斜坡步距ms", "长按倍速斜坡每步毫秒。范围1~200,默认8", 8.0, 1.0, 200.0;
    anim_caret_blink_ms: "动画_光标闪烁ms", "搜索/命名胶囊光标闪烁半周期(毫秒)。范围50~5000,默认530", 530.0, 50.0, 5000.0;
    anim_dust_max_particles: "动画_灭霸粒子上限", "消散粒子数量上限:越大粒子越细越吃性能。范围1000~1000000,默认120000", 120000.0, 1000.0, 1000000.0;
    anim_dust_sweep_s: "动画_灭霸扫掠延迟秒", "消散从左到右扫掠的总延迟(秒,随消散时长缩放)。范围0~2,默认0.2", 0.2, 0.0, 2.0;
    anim_dust_life_s: "动画_灭霸粒子寿命秒", "单个粒子运动寿命(秒,随消散时长缩放)。范围0.01~3,默认0.28", 0.28, 0.01, 3.0;
    anim_dust_drift_x0: "动画_灭霸飘移横基px", "粒子横向飘移基础距离(px)。范围-500~500,默认30", 30.0, -500.0, 500.0;
    anim_dust_drift_x1: "动画_灭霸飘移横幅px", "粒子横向飘移随机幅度(px)。范围0~500,默认90", 90.0, 0.0, 500.0;
    anim_dust_drift_y0: "动画_灭霸飘移纵基px", "粒子纵向飘移基础距离(px,负为向上)。范围-500~500,默认-70", -70.0, -500.0, 500.0;
    anim_dust_drift_y1: "动画_灭霸飘移纵幅px", "粒子纵向飘移随机幅度(px)。范围0~500,默认90", 90.0, 0.0, 500.0;
    anim_dust_rise_px: "动画_灭霸上飘px", "粒子随时间额外上飘距离(px)。范围-500~500,默认40", 40.0, -500.0, 500.0;
    anim_dust_wobble_px: "动画_灭霸抖动幅度px", "粒子抖动幅度(px)。范围0~100,默认7", 7.0, 0.0, 100.0
}

static TUNING: OnceLock<Tuning> = OnceLock::new();

/// The loaded tuning (defaults until `init` runs, e.g. tests).
pub fn get() -> &'static Tuning {
    TUNING.get_or_init(Tuning::default)
}

impl Tuning {
    /// Glass shader uniform block appended after `look` in the
    /// cbuffer; must match glass.hlsl tune0..tune6 order.
    pub fn glass_uniform(&self) -> [[f32; 4]; 7] {
        [
            [self.glass_band_px, self.glass_band_frac, self.glass_bend, self.glass_bend_curve],
            [self.glass_rim_clear, self.glass_frost_knee, self.glass_dispersion_spread, self.glass_vibrancy],
            [self.glass_dim, self.glass_dim_lo, self.glass_lift, self.glass_tint_strength],
            [self.glass_tint_r, self.glass_tint_g, self.glass_tint_b, self.glass_edge_darken],
            [self.glass_light_x, self.glass_light_y, self.glass_lit_base, self.glass_lit_main],
            [self.glass_lit_back, self.glass_rim_strength, self.glass_rim_width, self.glass_rim_offset],
            [self.glass_inner_glow, self.glass_magnifier_dispersion, self.glass_ring_radius, self.glass_under_offset],
        ]
    }

    /// Dust shader uniform block appended after `pad`.
    pub fn dust_uniform(&self) -> [[f32; 4]; 2] {
        [
            [self.anim_dust_sweep_s, self.anim_dust_life_s, self.anim_dust_drift_x0, self.anim_dust_drift_x1],
            [self.anim_dust_drift_y0, self.anim_dust_drift_y1, self.anim_dust_rise_px, self.anim_dust_wobble_px],
        ]
    }
}

fn fmt_value(v: f32) -> String {
    if v == v.trunc() && v.abs() < 1e7 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// The default file text, generated from PARAMS so the file
/// and the code defaults can never drift apart.
pub fn default_file_text() -> String {
    let mut out = String::from(
        "{\n  \"_说明\": \"GlassView-Player 调试参数后门(build-new 103)。改数字后重启播放器生效;不改与102版完全一致。写错的值自动回退默认并记日志,删掉本文件下次启动重新生成。\",\n",
    );
    for (i, p) in PARAMS.iter().enumerate() {
        let comma = if i + 1 == PARAMS.len() { "" } else { "," };
        out += &format!(
            "  \"_说明_{}\": {},\n  \"{}\": {}{}\n",
            p.key,
            serde_json::to_string(p.note).unwrap_or_else(|_| "\"\"".into()),
            p.key,
            fmt_value(p.def),
            comma
        );
    }
    out += "}\n";
    out
}

/// Apply a parsed JSON object over the defaults, per item.
/// Returns human-readable warnings for the app log.
pub fn apply_json(value: &serde_json::Value) -> (Tuning, Vec<String>) {
    let mut tuning = Tuning::default();
    let mut warnings = Vec::new();
    let Some(obj) = value.as_object() else {
        warnings.push("tuning.json: 根节点不是对象,全部使用默认".into());
        return (tuning, warnings);
    };
    for p in PARAMS {
        match obj.get(p.key) {
            None => {} // missing: default, silently (old file)
            Some(v) => match v.as_f64() {
                Some(n) if n.is_finite() => {
                    let clamped = (n as f32).clamp(p.min, p.max);
                    if clamped != n as f32 {
                        warnings.push(format!(
                            "tuning.json: {}={} 超出范围[{}~{}],钳制为{}",
                            p.key, n, p.min, p.max, clamped
                        ));
                    }
                    (p.set)(&mut tuning, clamped);
                }
                _ => warnings.push(format!(
                    "tuning.json: {} 不是数字,回退默认{}",
                    p.key,
                    fmt_value(p.def)
                )),
            },
        }
    }
    for key in obj.keys() {
        if !key.starts_with('_') && !PARAMS.iter().any(|p| p.key == key) {
            warnings.push(format!("tuning.json: 未知参数 {key},已忽略"));
        }
    }
    (tuning, warnings)
}

/// Load (generating on first start) and install the tuning.
/// Returns warnings for the caller to log; never fails startup.
pub fn init(path: &Path) -> Vec<String> {
    let mut warnings = Vec::new();
    let tuning = match std::fs::read_to_string(path) {
        Ok(text) => {
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            match serde_json::from_str::<serde_json::Value>(text) {
                Ok(value) => {
                    let (t, w) = apply_json(&value);
                    warnings.extend(w);
                    t
                }
                Err(e) => {
                    warnings.push(format!(
                        "tuning.json: 解析失败({e}),全部使用默认,原文件未改动"
                    ));
                    Tuning::default()
                }
            }
        }
        Err(_) => {
            // First start (or deleted): generate the default
            // file atomically; failure just means defaults.
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, default_file_text()).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
            Tuning::default()
        }
    };
    let _ = TUNING.set(tuning);
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_roundtrip_through_generated_file() {
        let text = default_file_text();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let (tuning, warnings) = apply_json(&value);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(tuning, Tuning::default());
        // Every param carries its Chinese note.
        for p in PARAMS {
            assert!(value.get(format!("_说明_{}", p.key)).is_some(), "{}", p.key);
            assert_eq!((p.get)(&tuning), p.def);
        }
    }

    #[test]
    fn bad_values_fall_back_and_clamp_per_item() {
        let value = serde_json::json!({
            "玻璃_色散偏移系数": 0,
            "动画_侧边栏时长ms": 99999,
            "动画_光标闪烁ms": "快",
            "不存在的参数": 1
        });
        let (tuning, warnings) = apply_json(&value);
        assert_eq!(tuning.glass_dispersion_spread, 0.0);
        assert_eq!(tuning.anim_sidebar_ms, 2000.0); // clamped
        assert_eq!(tuning.anim_caret_blink_ms, 530.0); // default
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        // Untouched params stay at the 102 defaults.
        assert_eq!(tuning.glass_vibrancy, 1.35);
    }

    #[test]
    fn non_object_root_uses_defaults() {
        let (tuning, warnings) = apply_json(&serde_json::json!([1, 2]));
        assert_eq!(tuning, Tuning::default());
        assert_eq!(warnings.len(), 1);
    }
}
