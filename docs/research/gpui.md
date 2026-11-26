# GPUI Kit：Windows 桌面入口

核实日期：2026-11-26。这里记录 UI 依赖的选择，不作为设备兼容认证。

## 固定哪个包

- 用户指定的 [longbridge/gpui-kit](https://github.com/longbridge/gpui-kit) 是实际的上游仓库。[crates.io 发布记录](https://crates.io/crates/gpui-kit/0.11.0) 将 `gpui-kit` 指向同一仓库。核实时最新非撤回正式版是 **0.11.0**（11 月 23 日发布）。
- 桌面端精确依赖 `gpui-kit = "=0.11.0"`，使用默认 GPUI 后端，启用 `component`、`assets`，不启用 X11、WebView、语法高亮或语音输入。不要把包替换成名字相近的其他工具包，也不要单独追 Zed 的 `main`。上游[清单](https://github.com/longbridge/gpui-kit/blob/v0.11.0/crates/kit/Cargo.toml)和[工作区清单](https://github.com/longbridge/gpui-kit/blob/v0.11.0/Cargo.toml)分别说明可选组件与该版锁定的 `gpui-pre = "=0.3.14"`；[贡献指南](https://github.com/longbridge/gpui-kit/blob/v0.11.0/CONTRIBUTING.md#gpui-and-gpui-kit)解释了不同快照不保证 API 兼容。
- 升级时一起更新包约束与仓库的 `Cargo.lock`，再跑 Windows 构建、打开窗口、验证插件交互。不要只改锁，把不匹配的 GPUI 核心或组件塞进依赖树。

## 构建与边界

从仓库根目录执行 `cargo build --locked -p rigpanel-desktop`、`cargo run --locked -p rigpanel-desktop`。使用 x64 MSVC Rust、Visual Studio 的「使用 C++ 的桌面开发」和 Windows SDK；本机实编工具链为 Rust 1.99.1、MSVC、Windows SDK 10.0.26100.0。此记录不是项目最低 Rust 版本，也不代表其他 Windows 11 版本已测试。需要安装构建环境时参考[上游 Windows 说明](https://github.com/longbridge/gpui-kit/blob/v0.11.0/CONTRIBUTING.md#system-dependencies)，不必在已配好环境的机器上运行自动安装脚本。

桌面入口按[同版本的官方最小示例](https://github.com/longbridge/gpui-kit/blob/v0.11.0/examples/hello_world/src/main.rs)初始化组件、内嵌图标并创建原生窗口。启动先区分独立 worker 和界面；只有界面进程初始化 GPUI。设备扫描、安装记录写入和子进程等待都在后台执行。刷新不等同于授权；匹配与安装状态分开，当前只读初始化版不提供 EQ、动态范围控制、麦克风调节或空间音效的假开关。

## 原生界面核对

在 Windows 11 x64，用实际 GPUI Kit 窗口和内存里的测试设备通过 Windows UI Automation 验证了：启动显示待选插件 → 点击安装 → 读取并显示测试返回值 → 移除 → 刷新仍为未安装。无匹配和扫描失败是两个不同状态，前者不提供安装按钮。状态文本使用上游的 [`Label`](https://github.com/longbridge/gpui-kit/blob/v0.11.0/crates/component/src/label.rs)，不是只有画面、无法被屏幕阅读器发现的普通文本。

同日也在一台 Windows 11 26H2 x64 机器上用正式桌面二进制和真实 H6 Air USB 盒重复了完整流程。把 `LOCALAPPDATA` 仅对子进程指向独立临时目录：启动显示型号和「安装插件」；授权前无「读取状态」；安装后可读取 1 个播放、1 个录音端点；移除后临时授权文件消失，刷新再次显示「安装插件」。没有动默认输出、原厂驱动或用户已有授权。

这验证的是发现、授权和端点枚举，不证明能够出声、Sony 音效已实现、长期运行稳定、已解决系统断声，或兼容所有 Windows 11 版本。
