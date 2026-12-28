---
status: accepted
---

# 原生 Windows 10 / 11 任务栏多设备电量浮窗

玩家希望在 Windows 10 / 11 任务栏通知区左侧直观看到多台无线外设的迷你图标与精确电量百分比，而非仅依赖 32×32 系统托盘小图标或悬停提示。基于 Electron/WebView2 的竞品方案会为小型任务栏浮窗常驻完整浏览器进程，违背 RigPanel 的轻量化约束。

决定：在桌面端使用已随 `gpui 0.3.0` 锁定在 `Cargo.lock` 中的 `windows = "0.62"`（零版本分裂）实现原生 Win32 分层顶层窗口（`WS_POPUP | WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`），复用 Direct2D / DirectWrite 离屏绘制并经 `UpdateLayeredWindow` 原子提交，零浏览器依赖、零 `explorer.exe` DLL 注入。

- **Alpha 通道契约（与 GPUI 3D 视口明确区分）**：`UpdateLayeredWindow` 要求输入 **预乘（Premultiplied）BGRA**（`AC_SRC_ALPHA`），与 [ADR 0014](0014-3d-product-preview-and-d3d11-viewport.md) 中 GPUI `RenderImage` 要求的非预乘 BGRA 严格区分，禁止混用缓冲区格式。
- **定位、多设备与自愈**：锚定 `Shell_TrayWnd` 内 `TrayNotifyWnd` 左侧并避让 `ReBarWindow32` 任务区；复用既有 `TaskbarCreated`（[tray.rs](../../crates/desktop/src/lifecycle/tray.rs)）自愈机制，通过 `SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE)`、`WM_DPICHANGED`、`WM_DISPLAYCHANGE`、`WM_SETTINGCHANGE`（浅/深色任务栏）维护几何与配色；支持多台已授权无线外设并排或紧凑摘要呈现，点击展开轻量浮窗且不抢焦点。
- **全屏游戏零干扰**：结合前景全屏检测与 `SHQueryUserNotificationState` 在独占/无边框全屏游戏期间自动隐藏，退出即恢复。
- **数据来源与回退查询边界**：沿用显式 `background_battery` 许可与“默认关闭任务栏电量”偏好。优先消费 [ADR 0015](0015-universal-peripheral-plugin-platform.md) 定义的持久 Worker `on_report` 主动推送（本能力显式依赖 Manifest v4 / `on_report` 交付）；对已授权但硬件不支持主动推送的无线设备，**显式采用低频自适应回退查询**（常规 60s / 低电或充电态 30s / 锁屏或休眠暂停），稳态下零 `CreateProcess`、零 `FlushFileBuffers`；授权撤销、断连或读数失效时立即撤下旧值。
- **资源度量口径**：不以“竞品整套内存 ÷ 新增浮窗增量”的错配倍率作为承诺；实际内存增量（目标 `< 1 MiB`，挑战目标 `< 512 KiB`）与 10 分钟空闲 CPU 必须通过 WPR/ETW 与 Process Monitor 实测核验。

代价是需维护 Windows 10 经典任务栏（`ReBarWindow32`/`TrayNotifyWnd` 及 `SHAppBarMessage(ABM_GETTASKBARPOS)` 上/下/左/右四边停靠）与 Windows 11 XAML 任务栏几何适配、多显示器 DPI 与自动隐藏任务栏的边界状态；换取的是零浏览器进程依赖、极低空闲资源占用与清晰可控的授权边界。

本决定扩展桌面托盘能力，配合 [ADR 0012](0012-dedicated-persistent-worker-and-event-bus.md) 的按需持久 Worker 与 [ADR 0015](0015-universal-peripheral-plugin-platform.md) 的 `on_report` 主动上报通道。
