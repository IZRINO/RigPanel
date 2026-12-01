![RigPanel 品牌横幅](docs/assets/banner.png)

# RigPanel

RigPanel 是面向 Windows 11 的游戏外设控制平台，使用 Rust 和 GPUI Kit。当前开发目标为 **NICEHCK PureAural**。Sony INZONE H6 Air 开发暂停，华硕天选磁轴键盘与 ATK 鼠标仍在后续范围。[GPUI Kit](https://github.com/longbridge/gpui-kit) · [PureAural 开发记录](docs/pureaural-development.md)

连接 PureAural 后，点击「安装插件」，再打开「设备设置」。面板提供设备音量、输出增益、功放工作模式、数字滤波、麦克风增益、左右平衡、音乐与游戏预设，以及十段参数均衡器。点击「刷新官方预设」可获取 8 套原厂曲线。自定义曲线可在本机创建、改名、保存和删除。

设备读取、标量调节和板载 EQ 分别授权，应用设置需主动点击。当前样机固件 `0.5` 已验收全部七项读取。设置写入、断电保留和基础音频连续性仍待硬件验收。H6 Air 随附 USB 音频盒仍可查询端点清单。

### 运行

需要 Windows 11 x64、Rust MSVC 工具链、Visual Studio 的「使用 C++ 的桌面开发」和 Windows SDK。已验证环境为 Rust 1.99.1，桌面依赖 `gpui-kit = 0.11.0`。从仓库根目录运行，不需要管理员权限：

```powershell
cargo run --locked -p rigpanel-desktop
```

命令行可检查固件版本并读取全部设置：

```powershell
cargo run --locked -p rigpanel-cli -- scan
cargo run --locked -p rigpanel-cli -- install nicehck.pureaural
cargo run --locked -p rigpanel-cli -- inspect nicehck.pureaural
cargo run --locked -p rigpanel-cli -- grant-read nicehck.pureaural
cargo run --locked -p rigpanel-cli -- settings nicehck.pureaural
cargo run --locked -p rigpanel-cli -- remove nicehck.pureaural
```

「安装」为当前用户授权使用**随应用提供的插件**。授权保存在 `%LOCALAPPDATA%\RigPanel\grants`。设置引擎按阶段启动受监督的短命工作进程，基础音频由 Windows 和设备独立提供。

构建 Windows 11 x64 安装包：安装 [Inno Setup 7.1.1](https://github.com/jrsoftware/issrc/releases/tag/is-7_1_1) 后在仓库根目录运行 `powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-installer.ps1`，产物和 SHA-256 校验文件位于 `target\installer`。

### H6 Air 原定一期验收（已暂停）

目标是在**没有索尼软件、厂商驱动和 APO** 的 Windows 11 上，支持 H6 Air 的原厂预设 EQ、自定义 EQ、动态范围、麦克风控制，以及配置文件和应用联动。空间音频及个性化声场可选。当前测试机已有厂商音频栈，尚未验证干净系统上的能力，**不能承诺已解决全机断声**。

| 从这里开始 | 内容 |
| --- | --- |
| [PureAural 开发记录](docs/pureaural-development.md) | 设置入口、代码分工及硬件验收 |
| [PureAural 网页调研](docs/research/nicehck-pureaural.md) | 网页控件、完整预设配置出处与 HID 读写证据 |
| [H6 Air 一期验收表](docs/phase-one.md) | 已暂停的一期验收标准与证据 |
| [架构与职责分工](docs/architecture.md) | 主软件管理状态、授权和恢复策略，设备插件声明能力并适配协议 |
| [插件开发说明](docs/plugin-development.md) | 标准能力、约束、双向翻译、接入步骤与测试夹具 |
| [功能大纲与演进路线](docs/feature-roadmap.md) | 当前 PureAural 顺序、原 H6 Air #1–#6、后续键鼠的证据门槛 |
| [测试与实机验收](docs/testing.md) | 自动化、设置读写验收和原 H6 Air 实物验收 |
| [H6 Air 证据](docs/research/h6-air.md) / [GPUI Kit 选型](docs/research/gpui.md) | 设备匹配依据、原厂能力、上游依赖和验证局限 |
| [术语表](GLOSSARY.md) / [决策记录](docs/adr) / [Issues](https://github.com/IZRINO/RigPanel/issues) | 同一份项目范围与待办 |

本项目独立开发，未获相关厂商背书；仓库不包含厂商软件、专有音效、预设数据包或签名驱动。
