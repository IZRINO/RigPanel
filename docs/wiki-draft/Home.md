# RigPanel 插件开发指南

外部 Luau 插件描述一款外设并把设备协议翻译成 RigPanel 的标准能力，例如固件版本、设备音量或输出增益。插件可以是单个 `.rgp.luau` 文件，也可以是含设备图和 EQ 预设的 `.rgp` 包。 [项目架构](https://github.com/IZRINO/RigPanel/blob/main/docs/architecture.md)

## 插件在控制面做什么

| 层 | 职责 |
| --- | --- |
| 交互层 | 桌面和 CLI 展示标准能力、当前值和操作结果。 |
| 核心能力与状态引擎 | 验证标准值和授权，持有会话物理绑定，管理写前快照、写后读回和恢复。 |
| 插件宿主与协议适配 | 宿主监督短命 worker。Luau 回调解析设备读数、预编码设置报文。 |
| 传输与系统抽象 | Windows PnP、Core Audio 和 HID 负责枚举与传输。设备操作限定在已验证的目标。 |

播放和采集直接走 Windows 音频路径，RigPanel 的四层控制面在这条路径之外。宿主用单进程 Windows Job Object 监督和回收 worker，Luau 沙箱限定可用接口、内存和执行时间。设备发现和导入只解析静态包数据。主动校验、离线测试和获授权的实机操作才启动脚本。 [控制面与 worker](https://github.com/IZRINO/RigPanel/blob/main/docs/architecture.md) · [沙箱实现](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/runtime.rs)

## 当前支持范围

| 状态 | 你可以做什么 |
| --- | --- |
| 当前支持 · 新型号开发 | 为任意新型号写插件。在桌面静态导入 `.rgp.luau` 或 `.rgp`，也可让 CLI 发现放入插件目录的外部包。用桌面或 CLI 的 `RGP0` worker 校验模块、运行离线 HID 夹具。 |
| 当前支持 · 包内资源 | 在 `.rgp` 中声明静态 PNG 或 WebP 设备图，以及符合标准 PEQ 能力的预设。预设可预览，应用到设备仍受实机策略和操作授权约束。 |
| 当前支持 · 可信实机策略 | 外部插件的真机 HID 访问限内置可信策略覆盖的型号、HID 集合和能力。目前只有 NICEHCK PureAural 的 `device.firmware_version`、`audio.device.volume` 和 `audio.output.gain`。固件版本可读，音量和输出增益写入须核实固件为 `0.5`。 |
| 里程碑 3 · 社区直通 | 规划在用户明确授权后，让外部插件免编译访问唯一绑定的 HID 集合。试点包括 PureAural `0.5` 的外部完整 PEQ。 [ADR 0006](https://github.com/IZRINO/RigPanel/blob/main/docs/adr/0006-scoped-direct-hid-for-luau-plugins.md) |
| 里程碑 3 · 插件专属控件 | 规划由插件声明厂商专属设置，由桌面生成相应控件。 [ADR 0005](https://github.com/IZRINO/RigPanel/blob/main/docs/adr/0005-plugin-specific-device-settings.md) |

实机访问须通过目标绑定和操作授权。发布时分别列出离线模拟、实机控制、基本播放和采集的验收范围。 [外部实机策略](https://github.com/IZRINO/RigPanel/blob/main/plugins/nicehck-pureaural/src/shareable.rs) · [里程碑](https://github.com/IZRINO/RigPanel/blob/main/docs/plugin-management-design.md) · [验收指南](https://github.com/IZRINO/RigPanel/blob/main/docs/testing.md)

## 从哪里开始

- 创建单文件插件并跑通第一条模拟查询。[10 分钟快速入门](Quickstart-First-Plugin)
- 查清单字段、添加设备图和预设、生成 `.rgp`。[清单、资源与打包](Manifest-and-Packaging)
- 实现回调，核对 HID 帧和沙箱预算。[Luau API 与沙箱](Luau-API-and-Sandbox)
- 编写写入和异常回归夹具，核对指纹和诊断错误。[离线测试与排错](Testing-and-Troubleshooting)
