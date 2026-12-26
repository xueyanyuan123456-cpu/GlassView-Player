# GlassView-Player

[English](README.md) · **简体中文**

一块会放视频的液态玻璃：便携 Windows 播放器，Rust 外壳 + 带补丁的 libmpv 0.42.0，DirectComposition 原生动画，为高刷屏设计（240Hz 友好）。

当前版本：**build-new 46**（倍速重构分支）。

## 下载

- 最新便携包：[build-new 46 发布页](https://github.com/xueyanyuan123456-cpu/GlassView-Player/releases/tag/build-new-46)
- 直达下载：[GlassView-Player-build-new-46-portable.zip](https://github.com/xueyanyuan123456-cpu/GlassView-Player/releases/download/build-new-46/GlassView-Player-build-new-46-portable.zip)

解压到任意文件夹，双击 `GlassView-Player.exe` 即可。包内含 exe、115 个 DLL（含自制补丁版 `libmpv-2.dll`）和空 `data/`，共 117 项，DLL 必须与 exe 同目录。

未签名程序，Windows SmartScreen / 浏览器可能提示危险，确认来源为本仓库后选择保留/仍要运行。

升级：关闭播放器后覆盖 exe（或整包解压覆盖），保留自己的 `data/`（设置/收藏/断点进度都在里面）。

## 特性

- **液态玻璃 UI**：深色半透明玻璃，backdrop 真采样模糊、边缘折射、色散、rim 光；深色底浓度、磨砂、折射、色散、渲染分辨率（50%–100%）在设置「玻璃外观」实时调整，0% 为零底色全通透
- **倍速斜坡**：自制补丁 libmpv（时钟分段计时 + `audio-buffer=0.03`），长按 → 平滑爬升倍速（上限 3x），松开平滑回落，无跳帧顿挫
- **三模式弹窗动画**：普通（上滑淡入）、消散（粒子化灰/拼合）、Apple（液态玻璃生长、弹簧、可打断）；设置一级↔二级同为 Apple 弹簧双页滑动
- **全玻璃控件**：进度点、开关滑块、设置滑杆圆点与面板共用同一玻璃着色器，透出并折射底下画面
- **侧边栏**：当前文件夹全部视频、内存缩略图（原比例、零写盘）、排序、拖宽、收藏夹、右边缘唤醒、中键自动滚动
- **星标与齿轮**：独立悬浮可拖动、滚轮缩放、位置记忆，弹出动画速度为其他 Apple 动画的 2 倍
- **字幕 / 音轨**：设置里切换字幕开关、字幕轨道（内置 + 同名外挂自动加载）、音轨
- **玻璃放大镜**：视频区中键开关，圆形/正方形，大小 160–1600（滚轮调大小），倍率 1.5–4.0x，折射风格与 UI 一致
- **AMD 插帧**：菜单/设置 `amf_frc` 开关（默认关，个别视频可能卡）
- **完全便携**：配置、收藏、日志（封顶 1MB）、断点续播全在软件目录 `data/` 内，不写注册表/C 盘；缩略图与文件夹扫描只放内存
- **其它**：顺序/单循环播放、窗口位置大小记忆、音量上限 130、F5 数据覆盖层、设置数字项中键输入、支持 20 种视频扩展名（含 `.m4s`）

## 操作

- 拖文件 / Ctrl+O 打开；左键单击/空格 播放暂停；双击/F 全屏；右键菜单；Esc 关闭弹窗/退出全屏
- ←/→ 短按快退/快进（秒数可调），长按 → 倍速、松开恢复
- 视频区中键：开关放大镜（开启时滚轮调镜头大小，关闭时滚轮调音量）；侧边栏中键：自动滚动
- Tab/L 侧边栏；S 设置；M 静音；Ctrl+D 收藏当前视频；F5 数据覆盖层
- 拖动窗口只在界面上方 20% 区域

## 内核说明

- libmpv 固定 0.42.0，不自动更新；本分支使用带补丁的自制 `libmpv-2.dll`（补丁见 `mpv-patches/0001-speed-rework.patch`），依赖 DLL 随包同目录分发
- 玻璃设计参考 modern_glass_zh（ModernGlass/ModernZ 思路，LGPL-2.1），着色器为 HLSL 重写并保留署名

---

由 **xue** 与 **Muse** 一起打造 · build-new 46
