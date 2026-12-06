![RigPanel 品牌横幅](docs/assets/banner.png)

# RigPanel

RigPanel 是面向 Windows 11 的游戏外设控制平台，使用 Rust 和 GPUI Kit。当前开发目标为 **NICEHCK PureAural**。Sony INZONE H6 Air 开发暂停，华硕天选磁轴键盘与 ATK 鼠标仍在后续范围。[GPUI Kit](https://github.com/longbridge/gpui-kit) · [PureAural 开发记录](docs/pureaural-development.md)

连接 PureAural 后打开设备设置。首次确认「允许操控设备」即可授予该设备支持的设置读取、调节和板载均衡器权限；已有读取权限时，进入设置会自动读回。面板提供音量、输出增益、功放工作模式、数字滤波、麦克风增益、左右平衡和十段参数均衡器。音乐、游戏各 4 套原厂预设在后台获取，优先显示缓存。自定义曲线可在本机创建、改名、保存和删除。

选择档位或预设会提交修改。拖动滑块时先预览，松手后提交。高级均衡器的有效输入也可停顿片刻或按 Enter 提交。确认设备读回后才算生效。H6 Air 随附 USB 音频盒仍可查询端点清单。

固件 `0.5` 的 2026-12-02 单机内置验收覆盖六项标量调节与恢复，麦克风增益按 `1.5 dB` 档位调节并保留半分贝读回精度。十段 PEQ 与独立 DAC 全局增益经 USB 断电仍保留。[内置实机验收](docs/pureaural-development.md#2026-12-02-实机验收)

2026-12-06，同固件的单机外部直通试点验证了十段 PEQ 与独立 DAC 全局增益的提交、同值跳过、断电保留、拔插后旧绑定拒绝和原值恢复。v3 只读预设编号与内置读回一致。两轮均确认完整退出 RigPanel 前后播放和采集连续。同型号双机隔离、休眠唤醒隔离、新外设免编译接入和可写专属项待实物验收。[外部直通试点](docs/pureaural-development.md#2026-12-06-里程碑-3-单机试点)

应用设置支持跟随系统、浅色和深色主题，可设置登录时启动和系统托盘行为。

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

CLI 的 `install` 授予固定检查权限，`grant-read` 单独授予设置读取。桌面「撤销控制权限」终止设置读写，保留已经授予的固定检查许可。授权保存在 `%LOCALAPPDATA%\RigPanel\grants`。设置引擎按阶段启动受监督的短命工作进程，基础音频由 Windows 和设备独立提供。

桌面「插件管理」提供 Luau 插件的导入、替换、授权与离线校验，`.rgp` 可附带设备图和均衡器预设。外部设置按项使用宿主核验协议的 `Verified` 路径，或由用户显式确认包指纹与权限的 `DirectHid` 社区直通。清单 v3 支持插件专属的开关、整数和档位。

可用 `plugin check`、`plugin test --trace`、`plugin watch` 离线调试包和夹具，用 `hid list --toml` 获取 HID 清单候选，在桌面调试输出抽屉查看诊断。「插件 → 插件源」可浏览静态 HTTPS 索引并选装插件。官方源 `IZRINO/RigPanel-Plugins` 已首发签名索引。下载后走本地导入与独立授权，已安装插件可离线使用，更新由用户确认。

构建 Windows 11 x64 安装包需要 Python 3.9 及以上版本和 Inno Setup 7.1.1。在仓库根目录运行 `powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-installer.ps1`，产物和 SHA-256 校验文件位于 `target\installer`。[Inno Setup 7.1.1](https://github.com/jrsoftware/issrc/releases/tag/is-7_1_1) · [第三方声明生成与安装验证](docs/testing.md#windows-安装器与第三方许可)

### H6 Air 原定一期验收（已暂停）

目标是在**没有索尼软件、厂商驱动和 APO** 的 Windows 11 上，支持 H6 Air 的原厂预设 EQ、自定义 EQ、动态范围、麦克风控制，以及配置文件和应用联动。空间音频及个性化声场可选。当前测试机已有厂商音频栈，尚未验证干净系统上的能力，**不能承诺已解决全机断声**。

| 从这里开始 | 内容 |
| --- | --- |
| [PureAural 开发记录](docs/pureaural-development.md) | 设置入口、代码分工及硬件验收 |
| [PureAural 网页调研](docs/research/nicehck-pureaural.md) | 网页控件、完整预设配置出处与 HID 读写证据 |
| [H6 Air 一期验收表](docs/phase-one.md) | 已暂停的一期验收标准与证据 |
| [架构与职责分工](docs/architecture.md) | 主软件管理状态、授权和恢复策略，设备插件声明能力并适配协议 |
| [插件开发说明](docs/plugin-development.md) | 标准能力、约束、双向翻译、接入步骤与测试夹具 |
| [插件开发 Wiki](https://github.com/IZRINO/RigPanel/wiki) | 从编写第一个插件到离线测试与排错 |
| [插件管理设计](docs/plugin-management-design.md) / [插件调试设计](docs/plugin-debugging-design.md) | 导入、资源、授权及调试工具的约定 |
| [官方插件源](https://github.com/IZRINO/RigPanel-Plugins) / [源仓发布指南](docs/plugin-source-publishing.md) | 已发布插件、静态索引与离线快照 |
| [功能大纲与演进路线](docs/feature-roadmap.md) | 当前 PureAural 顺序、原 H6 Air #1–#6、后续键鼠的证据门槛 |
| [测试与实机验收](docs/testing.md) | 自动化、设置读写验收和原 H6 Air 实物验收 |
| [H6 Air 证据](docs/research/h6-air.md) / [GPUI Kit 选型](docs/research/gpui.md) | 设备匹配依据、原厂能力、上游依赖和验证局限 |
| [术语表](GLOSSARY.md) / [决策记录](docs/adr) / [Issues](https://github.com/IZRINO/RigPanel/issues) | 同一份项目范围与待办 |

本项目独立开发，未获相关厂商背书；仓库不包含厂商软件、专有音效、预设数据包或签名驱动。

### 开源许可

RigPanel 源代码采用 Mozilla Public License 2.0（MPL-2.0）。[项目许可证](LICENSE) · [第三方许可声明](THIRD_PARTY_NOTICES.md)
