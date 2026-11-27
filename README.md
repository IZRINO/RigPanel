# RigPanel

RigPanel 是面向 Windows 11 的游戏外设控制平台，使用 Rust 和 [GPUI Kit](https://github.com/longbridge/gpui-kit)。第一期只做 **Sony INZONE H6 Air**。华硕天选磁轴键盘与 ATK 鼠标在后续范围内，当前不会为它们推荐未经验证的插件。

**当前是可运行的初始化版，不是 INZONE Hub 完整替代品。** 通过 USB Type-C 音频盒连接后，桌面启动会列出匹配的本地插件。扫描不安装；点击「安装插件」后才能「读取状态」，可随时移除。在已装索尼驱动的样机上，该检查列出了同一只音频盒下的 1 个播放和 1 个录音端点。仅插 3.5 mm 时不会猜测耳机型号。能枚举端点不代表能正常出声。

### 运行

需要 Windows 11 x64、Rust MSVC 工具链、Visual Studio 的「使用 C++ 的桌面开发」和 Windows SDK。已验证环境为 Rust 1.99.1，桌面依赖 `gpui-kit = 0.11.0`。从仓库根目录运行，不需要管理员权限：

```powershell
cargo run --locked -p rigpanel-desktop
```

也可使用相同后台的命令行工具。`scan` 不产生授权文件，下面后三条分别对应用户明确选择的安装、检查和移除：

```powershell
cargo run --locked -p rigpanel-cli -- scan
cargo run --locked -p rigpanel-cli -- install sony.inzone-h6-air
cargo run --locked -p rigpanel-cli -- inspect sony.inzone-h6-air
cargo run --locked -p rigpanel-cli -- remove sony.inzone-h6-air
```

此版本的「安装」只为当前用户授权**随应用提供的插件**，不会下载可执行文件、安装系统驱动或改默认声卡。授权保存在 `%LOCALAPPDATA%\RigPanel\grants`。一次操作对应一个可回收的工作进程；没有常驻系统服务、音频转发、录音、上传或自动重启服务。

### 第一期做到什么才算完成

目标是在**没有索尼软件、厂商驱动和 APO** 的 Windows 11 上，支持 H6 Air 的原厂预设 EQ、自定义 EQ、动态范围、麦克风控制，以及配置文件和应用联动。空间音频及个性化声场可选。当前测试机已有厂商音频栈，尚未验证干净系统上的能力，**不能承诺已解决全机断声**。

| 从这里开始 | 内容 |
| --- | --- |
| [一期验收表](docs/phase-one.md) | 对照原厂功能区分已完成、待验证、未实现与可选项 |
| [架构与职责分工](docs/architecture.md) | 主软件管理状态、授权和恢复；设备插件只声明能力并适配协议；区分只读现状与写入设计 |
| [插件开发说明](docs/plugin-development.md) | 标准能力、约束、双向翻译、接入步骤与测试夹具 |
| [功能大纲与演进路线](docs/feature-roadmap.md) | 一期 #1–#6 的分工，后续 ATK 鼠标、华硕天选磁轴键盘的证据门槛 |
| [测试与实机验收](docs/testing.md) | 本地命令、无索尼软件验证、断声与恢复场景 |
| [H6 Air 证据](docs/research/h6-air.md) / [GPUI Kit 选型](docs/research/gpui.md) | 设备匹配依据、原厂能力、上游依赖和验证局限 |
| [术语表](GLOSSARY.md) / [决策记录](docs/adr) / [Issues](https://github.com/IZRINO/RigPanel/issues) | 同一份项目范围与待办 |

本项目独立开发，未获相关厂商背书；仓库不包含厂商软件、专有音效、预设数据包或签名驱动。
