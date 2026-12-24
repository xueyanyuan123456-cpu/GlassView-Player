# GlassView-Player

Portable Windows video player: Rust shell + libmpv 0.42, liquid glass UI, DirectComposition native animations at 240Hz.

> 状态：第一阶段（地基）完成，待审查后推送。需求记录于 2026-12-24。
>
> 内核定死 libmpv 0.42.0，不自动更新；以后想更新由维护者手动更新。`amf_frc` 插帧在设置里做开关，默认关。锁定信息见 [docs/libmpv-0.42.md](docs/libmpv-0.42.md)。

## 定位

- Rust 编写的外壳 + libmpv 0.42.0 播放核心（`libmpv-2.dll` 随程序同目录分发，版本锁定）
- 不 fork mpv：在自有仓库开发外壳，核心作为现成零件使用，升级时替换 DLL

## 初步需求

- **界面**：液态玻璃风格
- **动画**：全原生动画（DirectComposition），匹配 240Hz 高刷屏幕，不用定时器近似
- **右侧侧边栏**：类似 PotPlayer，显示当前播放文件所在文件夹内的所有视频；可自行调整排序；可关闭
- **长按鼠标右键**：加速播放；倍速可在设置中调整
- **单击鼠标左/右键**：快退/快进，秒数可在设置中调整
- **完全便携**：不主动写入注册表和 C 盘；一切新生成文件（配置、缓存、日志、播放记录）存放在软件自身根目录下
- **体积**：不苛求，别太大即可（完整版 libmpv 约 100 MB 量级）

## 开发与发布流程（约定）

1. 先在开发环境内验证基本功能正常
2. 再推送到本仓库，由 GitHub Actions 编译 Windows 版
3. 打包为便携 zip 发布，用户下载解压即用
4. 240Hz 动画手感与显卡实际表现由用户在实机上验证，反馈后迭代下一版
