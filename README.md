# GlassView-Player

Portable Windows video player: Rust shell + patched libmpv 0.42.0, liquid glass UI, DirectComposition native animations (240Hz-friendly).

> 当前版本：**build-new 18**（倍速重构分支）。完整便携包：`GlassView-Player.exe` + 115 个 DLL（含自制补丁版 `libmpv-2.dll`）+ 空 `data/`，共 117 项，解压即用。

## 下载

- 最新版：[Releases](https://github.com/xueyanyuan123456-cpu/GlassView-Player/releases/latest) 下载 `GlassView-Player-build-new-18-portable.zip`
- 解压到任意文件夹，双击 `GlassView-Player.exe` 即可；不要把 exe 单独拷走，DLL 必须与 exe 同目录
- 未签名程序，Windows SmartScreen / 浏览器可能提示危险，确认来源为本仓库后选择保留/仍要运行
- 升级：关闭播放器后用新版 exe 覆盖即可，保留自己的 `data/`（设置/收藏/进度都在里面）

## 特性

- **液态玻璃 UI**：深色玻璃 + backdrop 模糊采样、边缘折射/色散/rim 光，透明度（深色底浓度）、磨砂、折射、色散、渲染分辨率（50%–100%）均可在设置「玻璃外观」实时调整，0% 为零底色
- **倍速重构**：自制补丁 libmpv（多段时钟分段计时 + `audio-buffer=0.03`），长按 → 约 96ms 速度斜坡无级爬升至设定倍速（上限 3x），松开平滑回落，按下/松开无跳帧顿挫
- **侧边栏**：当前文件夹全部视频、内存缩略图（原比例、零写盘）、排序、拖宽、收藏夹、右边缘弹出、中键自动滚动；收藏夹在侧边栏关闭时可临时例外弹出一次
- **字幕 / 音轨**：设置二级菜单切换字幕开关、字幕轨道（内置 + 同名外挂自动加载）、音轨
- **玻璃放大镜**：视频区中键开关，圆形/正方形、大小滑块（可调非常大）+ 滚轮无极调大小、放大倍率 1.5–4.0x，边缘折射色散与 UI 同风格
- **控制条**：收藏夹药丸、倍速药丸、自动隐藏小眼睛（与侧边栏/右上角窗口按钮互相独立触发）、侧边栏蓝色开关；悬停不自动关闭
- **动画**：设置/二级菜单/右键菜单打开关闭均有 DComp 合成器动画（280ms，可中断）
- **完全便携**：配置、收藏、日志（封顶 1MB）、断点续播全在软件目录 `data/` 内，不写注册表/C 盘；缩略图与文件夹扫描缓存只放内存
- **其它**：顺序播放/单视频循环、多实例（自动降缓存上限）、窗口位置大小记忆、`amf_frc` AMD 插帧开关（默认关）、F5 数据覆盖层、设置数字项中键手动输入

## 操作

- 拖文件 / Ctrl+O 打开；左键单击/空格 播放暂停；双击/F 全屏；右键菜单；Esc 关闭弹窗/退出全屏
- ←/→ 短按快退/快进（秒数可调），长按 → 倍速、松开恢复
- 视频区中键：开关放大镜（开启时滚轮调镜头大小，关闭时滚轮调音量）；侧边栏中键：自动滚动
- Tab/L 侧边栏开关；S 设置；M 静音；Ctrl+D 收藏当前视频；F5 数据覆盖层
- 拖动窗口只在界面上方 20% 区域

## 内核说明

- libmpv 固定 0.42.0，不自动更新；倍速重构分支使用带补丁的自制 DLL（补丁见 `mpv-patches/0001-speed-rework.patch`），依赖 DLL 随包同目录分发
- 玻璃设计参考 modern_glass_zh（ModernGlass/ModernZ 思路，LGPL-2.1），着色器为 HLSL 重写并保留署名
