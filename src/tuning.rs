//! build-new 103/104: tuning backdoor. Glass/animation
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

macro_rules! tuning_fields {
    ($($field:ident : $key:literal, $note:literal, $def:expr, $min:expr, $max:expr);+ $(;)?) => {
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Tuning {
            $(pub $field: f32,)+
            pub arrays: Arrays,
        }

        impl Default for Tuning {
            fn default() -> Self {
                Self { $($field: $def,)+ arrays: Arrays::default() }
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
    anim_saved_s: "动画_Saved切换时长秒", "侧边栏Saved收藏夹/普通文件夹双页同滑切换总时长(秒):F6面板拖动后下一次切换生效,设置Apple时长不再决定此速度。范围0.25~1,默认0.45", 0.45, 0.25, 1.0;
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
    anim_dust_wobble_px: "动画_灭霸抖动幅度px", "粒子抖动幅度(px)。范围0~100,默认7", 7.0, 0.0, 100.0;
    // ---- build-new 104: remaining glass ----
    glass_luma_r: "玻璃_亮度权重红", "判断背景亮度时红色权重(三权重和约1)。范围0~1,默认0.2126", 0.2126, 0.0, 1.0;
    glass_luma_g: "玻璃_亮度权重绿", "判断背景亮度时绿色权重。范围0~1,默认0.7152", 0.7152, 0.0, 1.0;
    glass_luma_b: "玻璃_亮度权重蓝", "判断背景亮度时蓝色权重。范围0~1,默认0.0722", 0.0722, 0.0, 1.0;
    glass_aa_width: "玻璃_边缘抗锯齿宽", "玻璃轮廓抗锯齿过渡宽度(px):越大边缘越糊。范围0.05~4,默认0.5", 0.5, 0.05, 4.0;
    glass_ring_samples: "玻璃_磨砂圈采样数", "磨砂额外模糊圈采样点数(整数,越大越吃性能)。范围1~16,默认8", 8.0, 1.0, 16.0;
    glass_content_samples: "玻璃_内容模糊采样数", "morph/翻页内容模糊采样点数(整数)。范围1~16,默认8", 8.0, 1.0, 16.0;
    // ---- morph ----
    morph_neck_k: "morph_脖子场系数", "液态脖子连接场强度系数:越大脖子越粗越早连上。范围0~5,默认1.6", 1.6, 0.0, 5.0;
    morph_neck_smooth: "morph_脖子融合系数", "脖子平滑融合量系数。范围0~2,默认0.25", 0.25, 0.0, 2.0;
    morph_content_band: "morph_内容弯曲带宽比例", "morph内容近边缘弯曲带占短边比例。范围0~1,默认0.45", 0.45, 0.0, 1.0;
    morph_knob_stroke_w: "morph_圆点描边宽", "morph中开关圆点描边宽度(逻辑px)。范围0~5,默认1.05", 1.05, 0.0, 5.0;
    morph_knob_stroke_a: "morph_圆点描边白", "morph中开关圆点描边白色不透明度。范围0~1,默认0.55", 0.55, 0.0, 1.0;
    morph_travel: "morph_位移标定pt", "kick脉冲位移标定距离(pt,负为向上)。范围-300~300,默认-55.33", -55.33, -300.0, 300.0;
    morph_carry_tau: "morph_残留衰减秒", "动画打断反向时残留效果衰减时间常数(秒)。范围0.001~1,默认0.04", 0.04, 0.001, 1.0;
    morph_content_blur: "morph_内容模糊px", "morph内容初始模糊量(px,随进度消失)。范围0~30,默认4", 4.0, 0.0, 30.0;
    morph_field_cap: "morph_脖子场上限", "脖子场强度上限(px)。范围0~100,默认20", 20.0, 0.0, 100.0;
    morph_source_shrink: "morph_源按钮收缩", "源按钮收缩比例:1为完全缩没。范围0~1,默认0.75", 0.75, 0.0, 1.0;
    morph_source_drift: "morph_源按钮漂移比例", "源按钮向弹窗漂移的路程比例。范围0~1,默认0.25", 0.25, 0.0, 1.0;
    morph_alpha_ramp: "morph_无源淡入倍率", "无源按钮时整形淡入速度倍率。范围0.1~20,默认5", 5.0, 0.1, 20.0;
    morph_gone_start: "morph_源消失起点", "源按钮开始消失的进度。范围0~1,默认0.5", 0.5, 0.0, 1.0;
    morph_gone_span: "morph_源消失跨度", "源按钮消失过程的进度跨度。范围0.01~1,默认0.45", 0.45, 0.01, 1.0;
    // ---- keyframe scalars ----
    key_star_seconds: "关键帧_收藏总时长秒", "收藏星标动画总时长(秒)。范围0.05~5,默认1.25", 1.25, 0.05, 5.0;
    key_bubble_phase_s: "关键帧_气泡涨大阶段秒", "气泡先涨大阶段时长(秒,随气泡总时长缩放)。范围0.01~3,默认0.55", 0.55, 0.01, 3.0;
    key_pin_dur_s: "关键帧_pin总时长秒", "pin弹跳总时长基数(秒,再乘pin时长倍率)。范围0.05~5,默认0.65", 0.65, 0.05, 5.0;
    // ---- page transition ----
    page_old_fade: "翻页_旧页淡出量", "设置翻页旧页淡出强度:1为完全淡没。范围0~1,默认0.85", 0.85, 0.0, 1.0;
    page_new_start: "翻页_新页起始不透明度", "设置翻页新页起始不透明度。范围0~1,默认0.45", 0.45, 0.0, 1.0;
    page_blur_px: "翻页_模糊px", "设置翻页内容模糊量(px,随缩放)。范围0~30,默认5", 5.0, 0.0, 30.0;
    page_travel_frac: "翻页_行程比例", "设置翻页滑动行程占面板宽比例。范围0~2,默认1", 1.0, 0.0, 2.0;
    // ---- dust remaining ----
    dust_cell_min: "灭霸_最小粒子px", "消散粒子最小边长(px):越小粒子越细。范围0.5~20,默认2", 2.0, 0.5, 20.0;
    dust_shrink: "灭霸_粒子收缩量", "粒子飞行中收缩比例。范围0~1,默认0.6", 0.6, 0.0, 1.0;
    dust_fade_start: "灭霸_淡出起点", "消散淡出开始的进度。范围0~1,默认0.35", 0.35, 0.0, 1.0;
    dust_handoff_ms: "灭霸_汇聚交接ms", "汇聚末尾粒子淡出与真面板交接时长(毫秒)。范围0~2000,默认120", 120.0, 0.0, 2000.0;
    dust_wobble_freq_x: "灭霸_抖动频率横", "粒子横向抖动频率。范围0~50,默认7", 7.0, 0.0, 50.0;
    dust_wobble_freq_y: "灭霸_抖动频率纵", "粒子纵向抖动频率。范围0~50,默认6", 6.0, 0.0, 50.0;
    dust_ragged_s: "灭霸_扫掠毛边秒", "扫掠边缘随机毛边时间(秒)。范围0~1,默认0.06", 0.06, 0.0, 1.0;
    dust_assemble_fade: "灭霸_汇聚淡入跨度", "汇聚时粒子淡入的进度跨度。范围0.01~1,默认0.4", 0.4, 0.01, 1.0;
    // ---- behaviour ----
    beh_thumb_settle_ms: "行为_缩略图冻结ms", "滚动停稳后才恢复缩略图/行高结算的延时(毫秒)。范围0~5000,默认180", 180.0, 0.0, 5000.0;
    beh_autoscroll_dead_px: "行为_自动滚动死区px", "中键自动滚动死区半径(逻辑px)。范围0~200,默认14", 14.0, 0.0, 200.0;
    beh_autoscroll_lin: "行为_自动滚动线性系数", "自动滚动速度线性系数。范围0~100,默认8", 8.0, 0.0, 100.0;
    beh_autoscroll_quad: "行为_自动滚动二次系数", "自动滚动速度二次系数:拉得越远加速越猛。范围0~5,默认0.08", 0.08, 0.0, 5.0;
    beh_autoscroll_max: "行为_自动滚动速度上限", "自动滚动速度上限(px/秒)。范围10~20000,默认2400", 2400.0, 10.0, 20000.0;
    beh_autoscroll_tau_s: "行为_自动滚动惯性秒", "自动滚动速度趋近时间常数(秒):越大惯性越强。范围0.001~2,默认0.09", 0.09, 0.001, 2.0;
    beh_cursor_hide_ms: "行为_光标隐藏延时ms", "小眼睛模式光标静止隐藏延时(毫秒)。范围0~10000,默认500", 500.0, 0.0, 10000.0;
    beh_sidebar_apron_px: "行为_侧边栏宽限px", "侧边栏展开后鼠标离开的宽限距离(逻辑px)。范围0~200,默认14", 14.0, 0.0, 200.0;
    beh_edge_wake_px: "行为_右边缘唤醒px", "右边缘唤醒侧边栏的感应带宽(逻辑px)。范围1~200,默认16", 16.0, 1.0, 200.0;
    beh_control_rise_px: "行为_控制栏升降px", "控制栏隐藏时下沉距离(逻辑px)。范围0~200,默认28", 28.0, 0.0, 200.0;
    beh_hold_ms: "行为_长按判定ms", "右方向键长按倍速判定延时(毫秒)。范围10~5000,默认400", 400.0, 10.0, 5000.0;
    beh_sidebar_grace_ms: "行为_侧边栏开启宽限ms", "手动开启侧边栏后不自动收起的宽限(毫秒)。范围0~30000,默认2000", 2000.0, 0.0, 30000.0;
    // ---- build-new 107: shared highlight frame ----
    hl_fill: "玻璃_亮框白填充", "侧边栏当前行亮框与右键菜单悬停玻璃共用的白色填充浓度:0为纯玻璃只靠描边,越大越醒目。范围0~0.3,默认0.02", 0.02, 0.0, 0.3;
    hl_stroke: "玻璃_亮框描边白", "侧边栏亮框与菜单悬停玻璃共用的白色描边不透明度。范围0~1,默认0.55", 0.55, 0.0, 1.0
}

/// build-new 105: live snapshot behind a lock so the F6 panel
/// can adjust values at runtime. get() returns a copy (Tuning
/// is Copy); every reader sees one whole consistent snapshot,
/// never a torn half-old/half-new mix.
static TUNING: std::sync::RwLock<Option<Tuning>> = std::sync::RwLock::new(None);
/// Where persist() writes back, and the unknown keys seen at
/// init (preserved verbatim on every write-back).
static TUNING_PATH: std::sync::Mutex<Option<std::path::PathBuf>> =
    std::sync::Mutex::new(None);
static TUNING_UNKNOWN: std::sync::Mutex<Option<serde_json::Map<String, serde_json::Value>>> =
    std::sync::Mutex::new(None);

/// The live tuning snapshot (defaults until `init` runs).
pub fn get() -> Tuning {
    TUNING.read().unwrap().unwrap_or_default()
}

/// build-new 105: set one parameter live, clamped to the same
/// range tuning.json accepts. Returns the clamped value.
pub fn set_live(key: &str, value: f32) -> Option<f32> {
    let param = PARAMS.iter().find(|p| p.key == key)?;
    let v = value.clamp(param.min, param.max);
    let mut guard = TUNING.write().unwrap();
    let mut t = guard.unwrap_or_default();
    (param.set)(&mut t, v);
    *guard = Some(t);
    Some(v)
}

/// build-new 105: one F6 panel slider. Range/default come from
/// PARAMS so panel and tuning.json can never disagree.
pub struct PanelParam {
    pub key: &'static str,
    pub label: &'static str,
    pub decimals: usize,
}

/// The 23 most useful parameters, priority order.
pub const PANEL: &[PanelParam] = &[
    PanelParam { key: "玻璃_色散偏移系数", label: "色散偏移", decimals: 2 },
    PanelParam { key: "玻璃_鲜艳度", label: "鲜艳度", decimals: 2 },
    PanelParam { key: "玻璃_透镜带宽px", label: "透镜带宽", decimals: 0 },
    PanelParam { key: "玻璃_折射弯曲强度", label: "折射弯曲", decimals: 2 },
    PanelParam { key: "玻璃_高光强度", label: "高光强度", decimals: 2 },
    PanelParam { key: "玻璃_染色强度", label: "染色强度", decimals: 2 },
    PanelParam { key: "玻璃_亮背景压暗强度", label: "压暗强度", decimals: 2 },
    PanelParam { key: "玻璃_边缘压暗", label: "边缘压暗", decimals: 2 },
    PanelParam { key: "玻璃_放大镜色散系数", label: "放大镜色散", decimals: 2 },
    PanelParam { key: "动画_侧边栏时长ms", label: "侧边栏时长", decimals: 0 },
    PanelParam { key: "动画_Saved切换时长秒", label: "Saved切换时长", decimals: 2 },
    PanelParam { key: "动画_滚动时长上限ms", label: "滚动时长上限", decimals: 0 },
    PanelParam { key: "动画_液态弹簧response秒", label: "弹簧response", decimals: 2 },
    PanelParam { key: "动画_液态弹簧开damping", label: "开damping", decimals: 2 },
    PanelParam { key: "动画_液态弹簧关damping", label: "关damping", decimals: 2 },
    PanelParam { key: "动画_取消收藏气泡时长秒", label: "气泡时长", decimals: 2 },
    PanelParam { key: "动画_排序滑动时长秒", label: "排序时长", decimals: 2 },
    PanelParam { key: "动画_按钮松手damping", label: "按钮回弹", decimals: 2 },
    PanelParam { key: "动画_星标damping", label: "星标弹簧", decimals: 2 },
    PanelParam { key: "动画_灭霸粒子上限", label: "灭霸粒子量", decimals: 0 },
    PanelParam { key: "动画_光标闪烁ms", label: "光标闪烁", decimals: 0 },
    PanelParam { key: "玻璃_亮框白填充", label: "亮框白填充", decimals: 3 },
    PanelParam { key: "玻璃_亮框描边白", label: "亮框描边白", decimals: 2 },
];

/// (min, max, default) for a panel key.
pub fn panel_range(key: &str) -> Option<(f32, f32, f32)> {
    PARAMS.iter().find(|p| p.key == key).map(|p| (p.min, p.max, p.def))
}

pub fn panel_value(key: &str) -> f32 {
    match PARAMS.iter().find(|p| p.key == key) {
        Some(p) => (p.get)(&get()),
        None => 0.0,
    }
}

/// build-new 106: one panel parameter back to its shipped
/// default, live (double-click a slider row). Other
/// parameters untouched. Caller persists. Returns the
/// default now in effect.
pub fn reset_one(key: &str) -> Option<f32> {
    let param = PARAMS.iter().find(|p| p.key == key)?;
    let mut guard = TUNING.write().unwrap();
    let mut t = guard.unwrap_or_default();
    (param.set)(&mut t, param.def);
    *guard = Some(t);
    Some(param.def)
}

/// Panel "恢复默认": the 23 panel parameters back to the
/// shipped defaults, live. Caller persists.
pub fn reset_panel() {
    let mut guard = TUNING.write().unwrap();
    let mut t = guard.unwrap_or_default();
    for pp in PANEL {
        if let Some(p) = PARAMS.iter().find(|p| p.key == pp.key) {
            (p.set)(&mut t, p.def);
        }
    }
    *guard = Some(t);
}

/// Write the whole live snapshot back to tuning.json (atomic,
/// unknown keys and every other parameter preserved). Same
/// render path as init's merge upgrade.
pub fn persist() -> bool {
    let Some(path) = TUNING_PATH.lock().unwrap().clone() else { return false };
    let unknown = TUNING_UNKNOWN.lock().unwrap().clone().unwrap_or_default();
    write_atomic(&path, &render_file(&get(), &unknown));
    true
}

macro_rules! tuning_arrays {
    ($($field:ident : $key:literal, $note:literal, [$($def:expr),+], $min:expr, $max:expr);+ $(;)?) => {
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Arrays {
            $(pub $field: [f32; [$( $def ),+].len()],)+
        }
        impl Default for Arrays {
            fn default() -> Self {
                Self { $($field: [$($def),+],)+ }
            }
        }
        struct ArrayParam {
            key: &'static str,
            note: &'static str,
            def: &'static [f32],
            min: f32,
            max: f32,
            set: fn(&mut Tuning, &[f32]),
            get: fn(&Tuning) -> Vec<f32>,
        }
        const ARRAY_PARAMS: &[ArrayParam] = &[
            $(ArrayParam {
                key: $key, note: $note, def: &[$($def),+], min: $min, max: $max,
                set: |t, v| t.arrays.$field.copy_from_slice(v),
                get: |t| t.arrays.$field.to_vec(),
            },)+
        ];
    };
}

// Array params (build-new 104): pulse tables and keyframe
// tables. Keyframe arrays are flat [time, value, time, value]
// pairs; offset channels store deltas from the resting offset.
tuning_arrays! {
    morph_open_kick: "morph_开_kick脉冲", "打开kick脉冲[幅度pt,开始秒,结束秒,response秒,damping]。每位范围-500~500", [-38.05, 0.0067, 0.0878, 0.34, 0.699], -500.0, 500.0;
    morph_open_lens: "morph_开_lens脉冲", "打开透镜脉冲[幅度pt,开始秒,结束秒,response秒,damping]。每位范围-500~500", [-67.74, 0.0, 0.0872, 0.421, 0.999], -500.0, 500.0;
    morph_open_blur: "morph_开_blur脉冲", "打开模糊脉冲[幅度px,开始秒,结束秒,response秒,damping]。每位范围-500~500", [4.78, 0.0, 0.0896, 0.311, 0.825], -500.0, 500.0;
    morph_open_field: "morph_开_field脉冲", "打开脖子场脉冲[幅度,开始秒,结束秒,response秒,damping]。每位范围-20000~20000", [10000.0, 0.0041, 0.0049, 0.663, 0.852], -20000.0, 20000.0;
    morph_close_kick: "morph_关_kick脉冲", "关闭kick脉冲[幅度pt,开始秒,结束秒,response秒,damping]。每位范围-500~500", [-89.74, 0.0, 0.0372, 0.328, 0.855], -500.0, 500.0;
    morph_close_lens: "morph_关_lens脉冲", "关闭透镜脉冲[幅度pt,开始秒,结束秒,response秒,damping]。每位范围-500~500", [-8.53, 0.0077, 0.0853, 0.281, 0.993], -500.0, 500.0;
    morph_close_blur: "morph_关_blur脉冲", "关闭模糊脉冲[幅度px,开始秒,结束秒,response秒,damping]。每位范围-500~500", [4.82, 0.0, 0.0834, 0.312, 0.821], -500.0, 500.0;
    morph_close_field: "morph_关_field脉冲", "关闭脖子场脉冲[幅度,开始秒,结束秒,response秒,damping]。每位范围-20000~20000", [374.82, 0.0, 0.0104, 0.441, 0.978], -20000.0, 20000.0;
    key_bubble_opacity: "关键帧_气泡不透明度", "气泡不透明度关键帧[秒,值,秒,值...](时间随气泡总时长缩放)。每位范围0~5", [0.0, 0.0, 0.08, 0.80, 0.95, 0.80, 1.15, 1.0], 0.0, 5.0;
    key_wobble_scale: "关键帧_星星抖动缩放", "取消收藏黄星抖动缩放[秒,倍率...]。每位范围0~5", [0.0, 1.0, 0.18, 1.06, 0.36, 0.97, 0.54, 1.05, 0.72, 0.92, 0.92, 0.70], 0.0, 5.0;
    key_wobble_x: "关键帧_星星抖动横移", "取消收藏黄星横移[秒,偏移px...]。每位范围-100~100", [0.0, 0.0, 0.16, -2.0, 0.32, 2.0, 0.48, -1.5, 0.64, 1.0, 0.80, 0.0], -100.0, 100.0;
    key_yellow_fade: "关键帧_黄星淡出", "取消收藏黄星淡出[秒,不透明度...]。每位范围0~5", [0.0, 1.0, 0.45, 1.0, 0.92, 0.0], 0.0, 5.0;
    key_white_fade: "关键帧_白星淡入", "取消收藏白星淡入[秒,不透明度...]。每位范围0~5", [0.0, 0.0, 0.70, 0.0, 0.78, 1.0], 0.0, 5.0;
    key_fav_on_fade: "关键帧_收藏黄星淡入", "收藏时黄星淡入[秒,不透明度...]。每位范围0~5", [0.0, 0.0, 0.06, 0.0, 0.12, 1.0], 0.0, 5.0;
    key_fav_off_scale: "关键帧_收藏白星收缩", "收藏时白星收缩[秒,倍率...]。每位范围0~5", [0.0, 1.0, 0.10, 0.2], 0.0, 5.0;
    key_fav_off_fade: "关键帧_收藏白星淡出", "收藏时白星淡出[秒,不透明度...]。每位范围0~5", [0.0, 1.0, 0.10, 0.0], 0.0, 5.0;
    key_ring_fade: "关键帧_收藏光圈淡入淡出", "收藏光圈[秒,不透明度...]。每位范围0~5", [0.0, 0.0, 0.08, 0.0, 0.10, 1.0, 0.28, 0.8, 0.52, 0.0], 0.0, 5.0;
    key_pin_on_kx: "关键帧_pin横缩放", "pin压扁弹起横向缩放[秒,倍率...]。每位范围0~5", [0.0, 1.0, 0.12, 1.18, 0.24, 0.92, 0.34, 1.06, 0.46, 0.99, 0.58, 1.0], 0.0, 5.0;
    key_pin_on_ky: "关键帧_pin纵缩放", "pin压扁弹起纵向缩放[秒,倍率...]。每位范围0~5", [0.0, 1.0, 0.12, 0.76, 0.22, 1.24, 0.32, 0.93, 0.43, 1.04, 0.55, 1.0], 0.0, 5.0;
    key_pin_on_dy: "关键帧_pin纵移", "pin纵移[秒,偏移px...]。每位范围-200~200", [0.0, 0.0, 0.12, 3.0, 0.22, -8.0, 0.32, 2.0, 0.43, -1.0, 0.55, 0.0], -200.0, 200.0;
    key_pin_off_kx: "关键帧_取消pin横缩放", "取消pin横向缩放[秒,倍率...]。每位范围0~5", [0.0, 1.0, 0.14, 1.07, 0.30, 0.97, 0.46, 1.02, 0.60, 1.0], 0.0, 5.0;
    key_pin_off_ky: "关键帧_取消pin纵缩放", "取消pin纵向缩放[秒,倍率...]。每位范围0~5", [0.0, 1.0, 0.14, 0.94, 0.30, 1.05, 0.46, 0.99, 0.60, 1.0], 0.0, 5.0;
    key_pin_off_dx: "关键帧_取消pin横移", "取消pin横移[秒,偏移px...]。每位范围-200~200", [0.0, 0.0, 0.10, -4.0, 0.22, 4.0, 0.34, -2.5, 0.46, 1.2, 0.58, 0.0], -200.0, 200.0;
    key_pin_off_dy: "关键帧_取消pin纵移", "取消pin纵移[秒,偏移px...]。每位范围-200~200", [0.0, 0.0, 0.16, -4.0, 0.34, 1.5, 0.50, 0.0], -200.0, 200.0
}

impl Tuning {
    /// Glass shader uniform block appended after `look`;
    /// must match glass.hlsl tune0..tune8 order.
    pub fn glass_uniform(&self) -> [[f32; 4]; 9] {
        [
            [self.glass_band_px, self.glass_band_frac, self.glass_bend, self.glass_bend_curve],
            [self.glass_rim_clear, self.glass_frost_knee, self.glass_dispersion_spread, self.glass_vibrancy],
            [self.glass_dim, self.glass_dim_lo, self.glass_lift, self.glass_tint_strength],
            [self.glass_tint_r, self.glass_tint_g, self.glass_tint_b, self.glass_edge_darken],
            [self.glass_light_x, self.glass_light_y, self.glass_lit_base, self.glass_lit_main],
            [self.glass_lit_back, self.glass_rim_strength, self.glass_rim_width, self.glass_rim_offset],
            [self.glass_inner_glow, self.glass_magnifier_dispersion, self.glass_ring_radius, self.glass_under_offset],
            [self.glass_luma_r, self.glass_luma_g, self.glass_luma_b, self.glass_aa_width],
            [self.glass_ring_samples, self.glass_content_samples,
             self.morph_neck_k, self.morph_neck_smooth],
        ]
    }

    /// Morph/page shader extras (second cbuffer tail).
    pub fn morph_uniform(&self) -> [[f32; 4]; 2] {
        [
            [self.morph_content_band, self.morph_knob_stroke_w,
             self.morph_knob_stroke_a, self.page_old_fade],
            [self.page_new_start, 0.0, 0.0, 0.0],
        ]
    }

    /// Dust shader uniform block appended after `pad`.
    pub fn dust_uniform(&self) -> [[f32; 4]; 4] {
        [
            [self.anim_dust_sweep_s, self.anim_dust_life_s, self.anim_dust_drift_x0, self.anim_dust_drift_x1],
            [self.anim_dust_drift_y0, self.anim_dust_drift_y1, self.anim_dust_rise_px, self.anim_dust_wobble_px],
            [self.dust_shrink, self.dust_ragged_s, self.dust_assemble_fade,
             self.dust_handoff_ms / 1000.0],
            [self.dust_wobble_freq_x, self.dust_wobble_freq_y,
             self.dust_fade_start, 0.0],
        ]
    }
}

/// Flat [t, v, t, v] keyframe array -> pairs, times scaled.
pub fn key_pairs(flat: &[f32], time_scale: f32) -> Vec<(f32, f32)> {
    flat.chunks_exact(2).map(|c| (c[0] * time_scale, c[1])).collect()
}

fn fmt_value(v: f32) -> String {
    if v == v.trunc() && v.abs() < 1e7 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

const BASICS: &[&str] = &[
    "动画_控制栏时长ms", "动画_侧边栏时长ms", "动画_Saved切换时长秒",
    "动画_缓动系数一",
    "动画_缓动系数二", "动画_缓动系数三", "动画_液态弹簧response秒",
    "动画_液态弹簧开damping", "动画_液态弹簧关damping",
    "动画_液态弹簧关比", "动画_浮钮弹出起始缩放",
];

fn group_of(key: &str) -> &'static str {
    if key.starts_with("玻璃_") { "玻璃材质" }
    else if BASICS.contains(&key) { "动画基础" }
    else if key.starts_with("动画_") { "动画手感" }
    else if key.starts_with("morph_") { "液态morph" }
    else if key.starts_with("关键帧_") { "关键帧" }
    else if key.starts_with("翻页_") { "设置翻页" }
    else if key.starts_with("灭霸_") { "灭霸消散" }
    else { "行为" }
}

const GROUPS: &[&str] = &[
    "玻璃材质", "动画基础", "动画手感", "液态morph",
    "关键帧", "设置翻页", "灭霸消散", "行为",
];

/// Render the tuning file: grouped sections with blank lines,
/// note above each value (build-new 104 readability). Unknown
/// user keys are preserved verbatim in a trailing section.
pub fn render_file(
    tuning: &Tuning,
    unknown: &serde_json::Map<String, serde_json::Value>,
) -> String {
    let mut out = String::from(
        "{\n  \"_说明\": \"GlassView-Player 调试参数后门(build-new 121)。F6面板可实时调23项并自动写回本文件;其余改数字后重启播放器生效;不改与原版完全一致。写错的值自动回退默认并记日志,删掉本文件下次启动重新生成。数组参数按说明里的顺序逐位对应。\",\n  \"_版本\": 121,\n",
    );
    // Collect (group, note, key, rendered value) in table order.
    let mut rows: Vec<(&str, &str, &str, String)> = Vec::new();
    for p in PARAMS {
        rows.push((group_of(p.key), p.note, p.key, fmt_value((p.get)(tuning))));
    }
    for p in ARRAY_PARAMS {
        let vals: Vec<String> = (p.get)(tuning).iter().map(|v| fmt_value(*v)).collect();
        rows.push((group_of(p.key), p.note, p.key, format!("[{}]", vals.join(", "))));
    }
    let total = rows.len() + unknown.len();
    let mut done = 0usize;
    for group in GROUPS {
        let mine: Vec<_> = rows.iter().filter(|r| r.0 == *group).collect();
        if mine.is_empty() { continue; }
        out += &format!(
            "\n  \"_分组_{group}\": \"========== {group} ==========\",\n"
        );
        for (_, note, key, value) in mine {
            done += 1;
            let comma = if done == total { "" } else { "," };
            out += &format!(
                "\n  \"_说明_{key}\": {},\n  \"{key}\": {value}{comma}\n",
                serde_json::to_string(note).unwrap_or_else(|_| "\"\"".into())
            );
        }
    }
    if !unknown.is_empty() {
        out += "\n  \"_分组_保留\": \"========== 未知参数(原样保留) ==========\",\n";
        for (key, value) in unknown {
            done += 1;
            let comma = if done == total { "" } else { "," };
            out += &format!(
                "\n  {}: {}{comma}\n",
                serde_json::to_string(key).unwrap_or_default(),
                serde_json::to_string(value).unwrap_or_else(|_| "null".into())
            );
        }
    }
    out += "}\n";
    out
}

pub fn default_file_text() -> String {
    render_file(&Tuning::default(), &serde_json::Map::new())
}

/// Apply a parsed JSON object over the defaults, per item.
/// Arrays are validated per element: short arrays pad with
/// defaults, long ones truncate, bad elements fall back alone.
/// Returns (tuning, warnings, unknown keys preserved verbatim).
pub fn apply_json(
    value: &serde_json::Value,
) -> (Tuning, Vec<String>, serde_json::Map<String, serde_json::Value>) {
    let mut tuning = Tuning::default();
    let mut warnings = Vec::new();
    let mut unknown = serde_json::Map::new();
    let Some(obj) = value.as_object() else {
        warnings.push("tuning.json: 根节点不是对象,全部使用默认".into());
        return (tuning, warnings, unknown);
    };
    for p in PARAMS {
        match obj.get(p.key) {
            None => {}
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
                    p.key, fmt_value(p.def)
                )),
            },
        }
    }
    for p in ARRAY_PARAMS {
        let Some(v) = obj.get(p.key) else { continue };
        let Some(arr) = v.as_array() else {
            warnings.push(format!("tuning.json: {} 不是数组,回退默认", p.key));
            continue;
        };
        let mut vals: Vec<f32> = p.def.to_vec();
        if arr.len() != p.def.len() {
            warnings.push(format!(
                "tuning.json: {} 长度{}与默认{}不符,缺的补默认/多的截断",
                p.key, arr.len(), p.def.len()
            ));
        }
        for (i, item) in arr.iter().take(p.def.len()).enumerate() {
            match item.as_f64() {
                Some(n) if n.is_finite() => {
                    let clamped = (n as f32).clamp(p.min, p.max);
                    if clamped != n as f32 {
                        warnings.push(format!(
                            "tuning.json: {}[{}]={} 超出范围[{}~{}],钳制为{}",
                            p.key, i, n, p.min, p.max, clamped
                        ));
                    }
                    vals[i] = clamped;
                }
                _ => warnings.push(format!(
                    "tuning.json: {}[{}] 不是数字,回退默认{}",
                    p.key, i, fmt_value(p.def[i])
                )),
            }
        }
        (p.set)(&mut tuning, &vals);
    }
    for (key, value) in obj {
        if !key.starts_with('_')
            && !PARAMS.iter().any(|p| p.key == key)
            && !ARRAY_PARAMS.iter().any(|p| p.key == key)
        {
            warnings.push(format!("tuning.json: 未知参数 {key},原样保留"));
            unknown.insert(key.clone(), value.clone());
        }
    }
    (tuning, warnings, unknown)
}

fn write_atomic(path: &Path, text: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// Load (generating on first start) and install the tuning.
/// An older-format file is merge-upgraded in place: user
/// values and unknown keys preserved, new params added, new
/// grouped layout applied (old file kept as tuning.json.bak).
/// Returns warnings for the caller to log; never fails startup.
pub fn init(path: &Path) -> Vec<String> {
    let mut warnings = Vec::new();
    let (tuning, unknown) = match std::fs::read_to_string(path) {
        Ok(text) => {
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            match serde_json::from_str::<serde_json::Value>(text) {
                Ok(value) => {
                    let (t, w, unknown) = apply_json(&value);
                    warnings.extend(w);
                    let version = value.get("_版本").and_then(|v| v.as_f64());
                    let complete = PARAMS.iter().all(|p| value.get(p.key).is_some())
                        && ARRAY_PARAMS.iter().all(|p| value.get(p.key).is_some());
                    if version != Some(121.0) || !complete {
                        let bak = path.with_extension("json.bak");
                        let _ = std::fs::copy(path, &bak);
                        write_atomic(path, &render_file(&t, &unknown));
                        warnings.push(
                            "tuning.json: 已合并升级到121版式(保留已改值,旧文件备份为tuning.json.bak)".into(),
                        );
                    }
                    (t, unknown)
                }
                Err(e) => {
                    warnings.push(format!(
                        "tuning.json: 解析失败({e}),全部使用默认,原文件未改动"
                    ));
                    (Tuning::default(), serde_json::Map::new())
                }
            }
        }
        Err(_) => {
            write_atomic(path, &default_file_text());
            (Tuning::default(), serde_json::Map::new())
        }
    };
    *TUNING.write().unwrap() = Some(tuning);
    *TUNING_PATH.lock().unwrap() = Some(path.to_path_buf());
    *TUNING_UNKNOWN.lock().unwrap() = Some(unknown);
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_roundtrip_through_generated_file() {
        let text = default_file_text();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let (tuning, warnings, unknown) = apply_json(&value);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(unknown.is_empty());
        assert_eq!(tuning, Tuning::default());
        for p in PARAMS {
            assert!(value.get(format!("_说明_{}", p.key)).is_some(), "{}", p.key);
            assert_eq!((p.get)(&tuning), p.def);
        }
        for p in ARRAY_PARAMS {
            assert!(value.get(format!("_说明_{}", p.key)).is_some(), "{}", p.key);
            assert_eq!((p.get)(&tuning), p.def.to_vec());
        }
        // Grouped layout: section headers and blank lines.
        assert!(text.contains("_分组_玻璃材质"));
        assert!(text.contains("_分组_关键帧"));
        assert!(text.contains("\n\n"));
    }

    #[test]
    fn bad_values_fall_back_and_clamp_per_item() {
        let value = serde_json::json!({
            "玻璃_色散偏移系数": 0,
            "动画_侧边栏时长ms": 99999,
            "动画_Saved切换时长秒": 9,
            "动画_光标闪烁ms": "快",
            "不存在的参数": 1
        });
        let (tuning, warnings, unknown) = apply_json(&value);
        assert_eq!(tuning.glass_dispersion_spread, 0.0);
        assert_eq!(tuning.anim_sidebar_ms, 2000.0);
        assert_eq!(tuning.anim_saved_s, 1.0); // clamped
        assert_eq!(tuning.anim_caret_blink_ms, 530.0);
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert_eq!(unknown.get("不存在的参数"), Some(&serde_json::json!(1)));
        assert_eq!(tuning.glass_vibrancy, 1.35);
    }

    #[test]
    fn array_per_element_fallback_pad_truncate() {
        let value = serde_json::json!({
            "morph_开_kick脉冲": [-10, "坏", 0.09],
            "关键帧_气泡不透明度": [0, 0, 0.1, 0.5, 0.9, 0.5, 1.15, 1, 99, 99]
        });
        let (tuning, warnings, _) = apply_json(&value);
        assert_eq!(tuning.arrays.morph_open_kick[0], -10.0);
        assert_eq!(tuning.arrays.morph_open_kick[1], 0.0067); // bad -> default
        assert_eq!(tuning.arrays.morph_open_kick[2], 0.09);
        assert_eq!(tuning.arrays.morph_open_kick[3], 0.34); // padded
        assert_eq!(tuning.arrays.key_bubble_opacity.len(), 8); // truncated
        assert!(!warnings.is_empty());
    }

    #[test]
    fn merge_upgrade_preserves_user_values() {
        // A 103-style file: one user edit, one unknown key.
        let old = serde_json::json!({
            "_说明": "old",
            "玻璃_色散偏移系数": 0,
            "动画_侧边栏时长ms": 1000,
            "我的备注": "别删"
        });
        let (tuning, _, unknown) = apply_json(&old);
        let text = render_file(&tuning, &unknown);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["玻璃_色散偏移系数"], serde_json::json!(0));
        assert_eq!(value["动画_侧边栏时长ms"], serde_json::json!(1000));
        assert_eq!(value["我的备注"], serde_json::json!("别删"));
        assert_eq!(value["_版本"], serde_json::json!(121));
        // New 104 params present with defaults.
        assert!(value.get("morph_开_kick脉冲").is_some());
        assert!(value.get("行为_长按判定ms").is_some());
        // build-new 121: missing Saved duration fills default.
        assert_eq!(value["动画_Saved切换时长秒"], serde_json::json!(0.45));
        assert_eq!(tuning.anim_saved_s, 0.45);
        let (again, warnings, _) = apply_json(&value);
        assert_eq!(again.glass_dispersion_spread, 0.0);
        assert_eq!(again.anim_sidebar_ms, 1000.0);
        assert_eq!(warnings.len(), 1, "{warnings:?}"); // unknown key note
    }

    #[test]
    fn panel_params_exist_and_clamp() {
        assert_eq!(PANEL.len(), 23);
        // build-new 121: Saved duration slider, right after
        // the sidebar slide duration, 2 decimals.
        let saved = PANEL.iter().position(|p| p.key == "动画_Saved切换时长秒")
            .expect("saved panel param");
        assert_eq!(PANEL[saved - 1].key, "动画_侧边栏时长ms");
        assert_eq!(PANEL[saved].label, "Saved切换时长");
        assert_eq!(PANEL[saved].decimals, 2);
        assert_eq!(panel_range("动画_Saved切换时长秒"), Some((0.25, 1.0, 0.45)));
        assert_eq!(Tuning::default().anim_saved_s, 0.45);
        for pp in PANEL {
            let (min, max, def) = panel_range(pp.key).expect(pp.key);
            assert!(min <= def && def <= max, "{}", pp.key);
        }
        // Live set clamps to the tuning.json range; reset restores.
        assert_eq!(set_live("玻璃_色散偏移系数", 99.0), Some(2.0));
        assert_eq!(panel_value("玻璃_色散偏移系数"), 2.0);
        assert_eq!(set_live("不存在", 1.0), None);
        // Saved duration clamps to its F6 range and resets.
        assert_eq!(set_live("动画_Saved切换时长秒", 9.0), Some(1.0));
        assert_eq!(set_live("动画_Saved切换时长秒", 0.01), Some(0.25));
        assert_eq!(reset_one("动画_Saved切换时长秒"), Some(0.45));
        // build-new 106: single reset restores only that one.
        assert_eq!(set_live("动画_侧边栏时长ms", 1000.0), Some(1000.0));
        assert_eq!(reset_one("玻璃_色散偏移系数"), Some(0.45));
        assert_eq!(panel_value("玻璃_色散偏移系数"), 0.45);
        assert_eq!(panel_value("动画_侧边栏时长ms"), 1000.0);
        assert_eq!(reset_one("不存在"), None);
        assert_eq!(set_live("动画_Saved切换时长秒", 0.8), Some(0.8));
        reset_panel();
        assert_eq!(panel_value("玻璃_色散偏移系数"), 0.45);
        assert_eq!(panel_value("动画_侧边栏时长ms"), 320.0);
        assert_eq!(panel_value("动画_Saved切换时长秒"), 0.45);
    }

    #[test]
    fn non_object_root_uses_defaults() {
        let (tuning, warnings, _) = apply_json(&serde_json::json!([1, 2]));
        assert_eq!(tuning, Tuning::default());
        assert_eq!(warnings.len(), 1);
    }
}
