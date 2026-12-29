<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/logo-mark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/logo-mark-light.svg">
    <img alt="RigPanel" src="assets/brand/logo-mark-light.svg" width="68" />
  </picture>

  <h1>RigPanel</h1>

  <p>面向 Windows 10 / 11 的轻量级外设控制面板，基于 Rust 与 GPUI Kit 构建。<br />脱离音频通路、无厂商驱动、通过受限 Luau 插件扩展硬件支持。</p>

  <p>
    <a href="https://github.com/IZRINO/RigPanel/releases"><img alt="Release" src="https://img.shields.io/github/v/release/IZRINO/RigPanel?include_prereleases&style=flat-square&color=2f7cf6" /></a>
    <a href="https://github.com/IZRINO/RigPanel/actions/workflows/windows.yml"><img alt="Windows CI" src="https://github.com/IZRINO/RigPanel/actions/workflows/windows.yml/badge.svg" /></a>
    <img alt="Platform" src="https://img.shields.io/badge/platform-Windows%2010%20%2F%2011%20x64-181b20?style=flat-square" />
    <img alt="Rust" src="https://img.shields.io/badge/rust-1.100.1-181b20?style=flat-square" />
    <a href="LICENSE"><img alt="License: MPL-2.0" src="https://img.shields.io/badge/license-MPL--2.0-22b573?style=flat-square" /></a>
  </p>

  <p>
    <a href="https://github.com/IZRINO/RigPanel/releases">下载安装包</a> ·
    <a href="#核心特性">核心特性</a> ·
    <a href="#架构概览">架构概览</a> ·
    <a href="#快速开始">快速开始</a> ·
    <a href="#插件开发">插件开发</a> ·
    <a href="https://github.com/IZRINO/RigPanel/wiki">Wiki</a> ·
    <a href="https://github.com/IZRINO/RigPanel-Plugins">官方插件源</a>
  </p>
</div>

<p align="center">
  <img alt="RigPanel 横幅" src="docs/assets/banner.png" />
</p>

> [!NOTE]
> 当前公开版本为 `v0.1.0` 预览版。`main` 已完成 `0.2.0` 随附插件与厂商在线预设退役并升级至 `gpui-kit 1.0.0`，现按 **架构 2.0 演进路线**（`P0` 基准与故障注入 → `P1` 工程底座与 Manifest v3 透明建模预览图 → `P2` 内容索引缓存、独立轻量按需 Worker 与内核事件总线 → `P3` 状态机抽离与音频页收口 → `P4` 证据驱动 Manifest v4 与多传输 → `P5` Windows 10/11 任务栏多设备电量 → `P6` 分阶段 D3D11 3D 视口、Schema 工作台与 Profile/宏，配合分阶段真机验证）推进，蓝图见 [架构 2.0 演进蓝图](docs/architecture-v2-blueprint.md)。

## 为什么做 RigPanel

大多数外设配套软件在 Windows 上都存在同样的设计问题：每新增一款设备就要常驻一套重型套件，甚至向系统注入内核驱动或 APO。一旦升级异常或进程崩溃，直接牵连整机音频输出。

我构建 RigPanel 的初衷，是用一套克制、可审查的控制面替代这些厂商套件。整个项目围绕三条硬约束展开：

1. **脱离音频通路（Off the audio path）** — 基础播放与采集完全交由 Windows 原生音频栈和硬件本身。RigPanel 只在需要修改配置时与设备通信，进程退出或异常中断不影响声音输出。
2. **显式授权与短命隔离** — 发现设备不触发任何读写。首次操作须经当前用户明确授权，实际 HID I/O 运行在受 Windows Job Object 监管的短命子进程中；所有写入均以设备实际读回（read-after-write）为准。
3. **宿主与协议解耦** — 宿主只负责状态机、权限边界与通用 UI，设备协议与换算规则下沉到独立的 Luau 插件包（`.rgp` / `.rgp.luau`），通过签名静态索引分发，接入新硬件无需重编译主程序。

## 核心特性

- **原生桌面性能**：基于 Rust 与 [GPUI Kit](https://github.com/longbridge/gpui-kit)（`1.0.0`）构建，支持跟随系统、浅色与深色主题、开机自启与系统托盘驻留。
- **非管理员运行**：全流程在普通 Windows 用户权限下完成，授权记录独立保存在 `%LOCALAPPDATA%\RigPanel\grants`。
- **完整参数均衡器**：支持 10 段 PEQ 曲线编辑、独立 DAC 全局增益、随包合成示例预设与同 `plugin_id` 本机自定义曲线（`custom.json`），支持断网本地预览、新建、改名与删除（零 HID 写入），以及断电保留验证；启动和刷新不访问厂商预设服务，遗留 `official.json` 缓存忽略并原样留盘。
- **精确硬件反馈**：滑块拖动本地预览、松手提交；档位、预设与 PEQ 数值须经设备读回确认后才更新为当前状态。
- **Luau 插件与签名源**：支持 `.rgp` 包内附带设备图像、均衡器预设及清单 v3 插件专属控件（开关、整数、档位）；桌面内置静态 HTTPS 插件源浏览与 Ed25519 验签，已安装插件可完全离线运行。
- **离线开发与诊断**：CLI 内置 `hid list --toml`、`plugin check`、`plugin test --trace`、`plugin watch` 等离线工具，配合假 HID 夹具与桌面调试抽屉完成免实物回归。

## 设备支持

RigPanel 只声明具备实机验证证据的功能。

| 设备 | 目标固件 / 接口 | 当前状态 | 已验证能力 |
| --- | --- | --- | --- |
| **NICEHCK PureAural** | USB-C · 固件 `0.5` | `0.2.0` 外部包层 1 离线验证通过 | `0.1.0` 实物验收覆盖音量、输出增益、功放模式、数字滤波、麦克风增益（`1.5 dB` 步进 / `0.5 dB` 读回）、左右平衡、10 段 PEQ 与独立 DAC 全局增益（[历史内置验收](docs/pureaural-development.md#2026-12-02-实机验收) · [直通试点](docs/pureaural-development.md#2026-12-06-里程碑-3-单机试点)）；`0.2.0` 候选外部包已通过离线编解码、随包合成预设与本地自建曲线验收，正式包实物切换验收待完成 |
| 华硕天选 TX75 磁轴键盘（`0B05:1D6A`） / `ATK F1 EXTREME 2.0`（`373B:11D8` 接收器 / `373B:11E3` 有线） / ATK Charging-S（`373B:1342`） | HID | 双模只读调研完备 / 已解锁 `P4`（待实机验证） | `ATK F1 EXTREME 2.0` 双模（`373B:11D8` 与 `373B:11E3` 全部 9 集合一致）只读描述符与静态调研均已完备，已解锁 `P4 / #46` 推进 Manifest v4 底座；`373B:1342`（Charging-S）与 `0B05:1D6A` 已完成脱敏静态与零权限描述符调研（[F1 EXTREME 2.0 / 8k dongle-H](docs/research/atk-wireless-mouse-8k-dongle-h.md) · [Charging-S](docs/research/atk-wireless-charging-s-dongle.md) · [TX75](docs/research/asus-tx75-analog.md)）；**均未进行 RigPanel 授权物理读写或断电持久化验收** |

> 待补齐的实机验证项：同型号双机隔离、休眠唤醒隔离、新外设免编译接入及可写专属设置。完整记录见 [PureAural 开发记录](docs/pureaural-development.md)。

## 架构概览

RigPanel 将控制面与音频面彻底隔离，所有设备探测、读取、写入与离线调试均通过固定 IPC 协议（`RGP0` / `RGP1` / `RGP2`）委托给受监督的短命 worker 执行：

```mermaid
flowchart TB
  subgraph Control["RigPanel 控制面（普通用户权限）"]
    UI["rigpanel-desktop (GPUI)"]
    CLI["rigpanel-cli"]
    PLAT["rigpanel-platform<br/>状态机 · 授权 · 物理绑定 · 本地预设 · 插件源"]
    UI --> PLAT
    CLI --> PLAT
    PLAT -->|"RGP0 / RGP1 / RGP2"| WK["Supervised Worker (Job Object)"]
    WK --> LUAU["rigpanel-plugin-luau<br/>Luau 沙箱 · Scoped DirectHid"]
  end

  LUAU -->|"Scoped HID I/O"| HW["USB / HID 外设"]
  WIN["Windows 原生音频栈<br/>(播放 / 采集独立运行)"] <-->|"不经过 RigPanel"| HW
```

### Workspace 结构

| Crate | 包名 | 职责 |
| --- | --- | --- |
| `crates/desktop` | `rigpanel-desktop` | GPUI 桌面客户端、设备设置、PEQ 编辑器与插件管理界面 |
| `crates/cli` | `rigpanel-cli` | 设备扫描、授权管理、只读检查与离线插件校验 / 调试 CLI |
| `crates/platform` | `rigpanel-platform` | 控制引擎、授权持久化、会话物理绑定、本地预设存储与插件源同步 |
| `crates/devices` | `rigpanel-devices` | Win32 PnP / HID 设备枚举与底层系统传输封装 |
| `crates/plugin-api` | `rigpanel-plugin-api` | 静态与外部清单共享的能力契约、标准设置类型与值域校验 |
| `crates/plugin-host` | `rigpanel-plugin-host` | worker 进程监管（Job Object）及 `RGP0` / `RGP1` / `RGP2` IPC 协议 |
| `crates/plugin-luau` | `rigpanel-plugin-luau` | Luau 沙箱运行时、`.rgp` 资源加载与受限 HID 直通封装 |
| `crates/presentation` | `rigpanel-presentation` | 桌面端与 CLI 共用的读数格式化与展示辅助逻辑 |

## 快速开始

### 1. 安装预编译版本

从 [GitHub Releases](https://github.com/IZRINO/RigPanel/releases) 下载 Windows 10（2004 / Build 19041+）/ Windows 11 x64 安装包（`*-setup.exe`），并使用同页提供的 `SHA256SUMS.txt` 核对文件完整性。

### 2. 从源码构建与运行

环境要求：Windows 10（2004 / Build 19041+）/ Windows 11 x64、Rust MSVC 工具链（已验证 `1.100.1`）、Visual Studio「使用 C++ 的桌面开发」工作负载及 Windows SDK。无需管理员权限：

```powershell
# 启动桌面客户端
cargo run --locked -p rigpanel-desktop
```

<details>
<summary><strong>CLI 常用命令（设备扫描、直通授权与只读检查）</strong></summary>

```powershell
cargo run --locked -p rigpanel-cli -- scan
cargo run --locked -p rigpanel-cli -- grant-direct <插件 ID> --sha256 <完整指纹> --allow inspect,read
cargo run --locked -p rigpanel-cli -- inspect <插件 ID> --direct-hid --sha256 <完整指纹>
cargo run --locked -p rigpanel-cli -- settings <插件 ID> --direct-hid --sha256 <完整指纹>
cargo run --locked -p rigpanel-cli -- remove <插件 ID>
```

`0.2.0` 已退役随附插件与 `install` / `grant-read` 命令：先将 `.rgp` 或 `.rgp.luau` 包导入 `%LOCALAPPDATA%\RigPanel\plugins\`（或通过桌面端导入），`scan` 查看匹配状态与完整 `content_sha256`，CLI `grant-direct` 按逗号分隔权限（`inspect`、`read`、`adjust`、`onboard`）授予 `DirectHid` 权限（`background_battery` 后台电量许可由桌面端确认框独立授予）；在桌面端或 CLI 撤销权限时可保留或一并撤回既有许可。

</details>

<details>
<summary><strong>构建 Windows 安装包</strong></summary>

需要 Python 3.9+ 与 [Inno Setup 7.1.1](https://github.com/jrsoftware/issrc/releases/tag/is-7_1_1)：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-installer.ps1
```

安装包与 `SHA256SUMS.txt` 输出至 `target\installer`。第三方声明校验与安装门禁见 [测试指南](docs/testing.md#windows-安装器与第三方许可)。

</details>

## 插件开发

`0.2.0` 外部插件统一经由用户显式确认完整包指纹、目标 HID 集合与操作权限的受限 HID 直通（`DirectHid`）运行，已安装插件与包内预设均可完全离线工作。示例包与夹具位于 `plugins/examples/`，`nicehck.pureaural` 候选包位于 `plugins/nicehck-pureaural/candidate/`。

- **接口探测**：运行 `rigpanel-cli hid list --toml` 枚举本机 HID 接口并生成清单片段。
- **离线验证**：使用 `plugin check`、`plugin test --trace`、`plugin watch` 配合假 HID 夹具完成静态校验、报文追踪与热重载，在桌面「调试输出」抽屉查看诊断摘要。
- **分发与选装**：通过桌面端 **插件 → 插件源** 浏览签名索引。官方插件源维护在 [IZRINO/RigPanel-Plugins](https://github.com/IZRINO/RigPanel-Plugins)，下载后仍须经本地导入与独立授权。

完整入门步骤与 Luau API 参考见 [GitHub Wiki](https://github.com/IZRINO/RigPanel/wiki) 与 [插件开发说明](docs/plugin-development.md)。

## 文档导航

| 主题 | 文档 |
| --- | --- |
| **架构与决策** | [架构 2.0 演进蓝图](docs/architecture-v2-blueprint.md) · [架构与职责分工](docs/architecture.md) · [视觉与设计规范](DESIGN.md) · [术语表](GLOSSARY.md) · [ADR 决策记录](docs/adr) |
| **插件与分发** | [插件开发 Wiki](https://github.com/IZRINO/RigPanel/wiki) · [插件开发说明](docs/plugin-development.md) · [源仓发布指南](docs/plugin-source-publishing.md) |
| **测试与设备证据** | [测试与实机验收](docs/testing.md) · [PureAural 开发记录](docs/pureaural-development.md) · [PureAural 调研](docs/research/nicehck-pureaural.md) · [ATK F1 EXTREME 2.0 / 8k dongle-H（`373B:11D8`）调研](docs/research/atk-wireless-mouse-8k-dongle-h.md) · [ATK Charging-S（`373B:1342`）调研](docs/research/atk-wireless-charging-s-dongle.md) · [ASUS TX75（`0B05:1D6A`）调研](docs/research/asus-tx75-analog.md) |

## 免责声明与许可

RigPanel 为独立开源项目，与文中提及的硬件厂商无任何关联或背书。仓库不包含厂商软件、专有音效、原厂预设数据包或签名驱动。

源代码基于 [Mozilla Public License 2.0 (MPL-2.0)](LICENSE) 开源，第三方依赖许可声明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
