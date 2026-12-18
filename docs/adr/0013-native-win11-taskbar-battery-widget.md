---
status: accepted
---

# 原生 Windows 11 任务栏多设备电量浮窗

玩家需要像主流外设驱动套件一样在 Windows 11 任务栏通知区旁直接看到无线外设的设备图标与精确电量百分比，而不是仅靠 32×32 系统托盘小图标或悬停提示。竞品基于 Electron 的实现会为几十像素的任务栏电量窗常驻数百兆内存的浏览器进程，违背 RigPanel 的轻量化约束。

决定：在桌面端实现原生 Win32 分层顶层窗口（`WS_POPUP | WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`），复用已链接的 Direct2D 与 DirectWrite 离屏绘制预乘 Alpha 位图并通过 `UpdateLayeredWindow` 提交，零浏览器引擎依赖。

- **定位与多设备**：锚定于 `Shell_TrayWnd` 内 `TrayNotifyWnd` 左侧，左边界避让 `ReBarWindow32` 任务区；支持多台已授权无线外设（鼠标、耳机、键盘等）并排或紧凑摘要呈现，点击展开轻量浮窗查看全部设备状态与快速切换入口。
- **事件驱动与游戏无打扰**：通过 `SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE)`、`WM_DPICHANGED`、`WM_DISPLAYCHANGE`、`WM_SETTINGCHANGE`（浅/深色任务栏）与 `TaskbarCreated`（Explorer 重启自愈）零轮询维护位置与外观；通过 `SHQueryUserNotificationState` 与前景全屏检测在全屏游戏期间自动隐藏，不抢焦点、不遮画面。
- **授权与数据边界**：沿用 `power.battery` 显式后台电量许可，数据来自持久 Worker 的 `on_report` 推送或自适应低频查询；授权撤销、断连或读数失效时立即撤下旧值。

代价是需处理 Windows 11 XAML 任务栏、多显示器 DPI 与自动隐藏任务栏的 Win32 边界状态；换取的是增量私有内存控制在 512 KiB 以内、空闲 CPU 接近 0%。

本决定扩展桌面托盘能力，配合 [ADR 0012](0012-dedicated-persistent-worker-and-event-bus.md) 的持久事件推送与 [架构 2.0 重构蓝图](../architecture-v2-blueprint.md#模块四原生-windows-11-任务栏设备电量组件)。
