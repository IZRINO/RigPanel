# 架构与扩展

RigPanel 提供控制面。**游戏播放和语音应用采集直接经 Windows 音频路径连接设备**。退出面板、撤销授权或工作进程崩溃时，基础音频须继续可用。[标准能力架构决策](adr/0003-canonical-capabilities-and-protocol-adapters.md) · [PureAural 开发记录](pureaural-development.md)

## 现状基线与架构 2.0 演进状态

在保持普通用户权限、音频零侵入（[ADR 0001](adr/0001-keep-control-off-the-audio-path.md)）、纯外部插件（[ADR 0009](adr/0009-external-only-device-plugins.md)）与单轨受限直通安全契约（[ADR 0010](adr/0010-single-scoped-direct-hid.md)）的前提下，主线按 [架构 2.0 演进蓝图](architecture-v2-blueprint.md) 分阶段演进。`0.2.0` 已退役全部随附设备插件及永久槽 `1` / `2`，并移除厂商在线预设拉取入口；当前各阶段状态如下：

### 已合入主线（含 Stage 2B）

- **`P0`（`#40`，`f8075ef`）**：`criterion` 微基准套件、EQ `PreparedEqCurve` 预计算与静帧缓存、Q2.30 `proptest` 属性测试与 `plugin test --fault-inject`。
- **`P1-B`（`#41`，`97fee70` / `069a076`）**：Blender 透明 `preview.webp` 通用导出脚本与基于现有 Manifest v3 的主页大卡片预览、有界 LRU 图片缓存及托盘隐藏时显存释放（[ADR 0014](adr/0014-3d-product-preview-and-d3d11-viewport.md)）。
- **`P1-A`（`#39`，`384afc9`）**：显式 `PlatformContext` / `DataDir` 上下文（零隐式全局环境变量）、拆分静态 `crates/plugin-package` 与运行时 `crates/plugin-luau`（`rigpanel-desktop` 与 `rigpanel-platform` 依赖树零 `mlua`）、Release/图标裁剪与测试运行器加固。
- **`P2-A`（`#43`，`f04aaa0`）**：三摘要内容寻址插件索引缓存与 O(1) `Registry::for_id`、OS 内核事件总线（`CM_Register_Notification` / `PowerRegisterSuspendResumeNotification` / `ReadDirectoryChangesW` 溢出全盘重扫兜底）、零分配原子代次 `DirectHidSession` 及多设备电量快照表。
- **`P2-B`（`#42`，`dbbb160` / `6645316`）**：独立微型 `rigpanel-worker.exe`、可替换 `WorkerSupervisor`（支持 `RGP0` / `RGP2` / `RGP3` 按需持久命名管道池）、单事务 Luau 状态重置、首次派发前持久化 `WorkerFence`（稳态零额外 `FlushFileBuffers`）、`CompareAndCommit`、`PhysicalDeviceKey` 串行化与拔出 worker 驱逐（[ADR 0012](adr/0012-dedicated-persistent-worker-and-event-bus.md)）。
- **`P3`（`#45`，`2aefe47`）**：桌面设置页与均衡器纯无头状态机抽离（`controls/state.rs`、`equalizer/state.rs`）、统一 `worker_fixture` `RGP3` 烟测与模块化 `scripts/smoke/`。
- **安装器门禁（`#27`，`052d840`）**：安装器正式签名离线快照验证门禁（`scripts/verify-installer-snapshot.py` / `scripts/smoke-installer-snapshot.ps1`）。
- **真机采集脚本（`#50` Stage 0，`adcd7ed`）**：脱敏硬件证据采集软件脚本 `scripts/collect-hardware-evidence.py`。
- **`P6-A`（`#47`，`73db51b` / `b7cbffa` / `4aa8e9d`）**：可选设置页 D3D11 PBR / Studio IBL / AgX 非预乘（Straight）BGRA 3D 视口（`[device_model]` / `[[model_hotspots]]` 契约、内存态 GLB 加载器并支持 `KHR_mesh_quantization`、阻尼轨道相机、射线热点拾取；主页零 D3D11 资源，失败或无模型时无缝回退 `preview.webp`，离开设置页或隐藏至托盘立即释放 GPU 资源）（[ADR 0014](adr/0014-3d-product-preview-and-d3d11-viewport.md)）。
- **`P4-A`（`#46` P4-A，`b8bf4d4`..`dfaef91`）**：Manifest v4 schema（支持多 Report ID 数组与 `feature_bytes` 消歧的 `[[hid_collections]]`、多模 `[[matches]]`、`[input_surface]`、`[onboard_macro]`）、五维设备身份类型、双模鼠标控制面（多匹配授权预览与受 `ReadEvidence` 守护的首页卡片遥测）、分级 `WriteBudget`（`STANDARD` 与 `V4_ONBOARD_MACRO`）、限域于 `macro.onboard` 且写前/写后对称核验的 `ReadbackRule::Normalized`、`atk-f1-extreme-demo` 与 `asus-tx75-analog-demo` 离线示例，以及合入后的 worker 真实示例集成测试（[ADR 0017](adr/0017-manifest-v4-p4a-control-plane-and-macro-readback.md)）。
- **`P4-B`（`#46` P4-B，`a791d57` / `c796813` / `d3b14ea` / `f41d9b9`）**：多集合 `DirectHid`（`feature_bytes` 与多 Report ID 消歧、≤4 集合、拒接标准键鼠 TLC）、可取消 Overlapped Interrupt-IN `DirectHidEventReader`、`hid.open(alias)` / 单事务重置 `on_report` / `sub_device_probe`、`RGP3` 异步 `ReportPush` 多路复用、零轮询 `PeripheralPushHub` 与按 `LogicalDeviceId` 隔离的 `GrantIdentity`。
- **`P6-B`（`#48`，`07b5ea5` / `655be7d` / `fe545c2` / `8bb8106`）**：`load_plugin_input_surface{,_with}`、Schema 驱动全外设无头状态机与模块化工作台 UI（多视角透明 `preview.webp`/PNG + 统一 22 px 内边距 `[0.0, 1.0]` 2D 热点多边形与纯键盘/触发器列表等价路径、8 档校准刻度 DPI 矩阵与 `X/Y` 独立轴、`mouse.remap`/`macro.onboard`、磁轴 RT/行程/死区/SOCD、64 项分组专属设置、托盘隐藏释放与恢复重载）及 `-Suite workbench` 离线烟测。
- **`P5`（`#44`，`2e8b7fa` / `9e9c44e` / `040f424` / `45cbe8f` / `45effaa`）**：多设备推送优先电量数据面（优先订阅 `PeripheralPushHub` / `on_report`，不支持主动推送设备低频自适应回退，接入 `SessionLock`/`SessionUnlock`/`PowerSuspend`/`PowerResume` 内核事件、1 拖 N 子设备与多模归并、应用设置持久化与 4 条件授权门控）及懒启动原生 Windows 10/11 任务栏多设备电量组件 `TaskbarBatteryHost`（默认关闭零线程/零窗口/零像素缓冲，零 Chromium/WebView2、零 `explorer.exe` DLL 注入、零 DeskBand COM；任务栏分层子窗口 `WS_CHILD | WS_CLIPSIBLINGS | WS_EX_LAYERED | WS_EX_NOPARENTNOTIFY` + `AttachThreadInput(..., false)` 解耦 + 独立非激活顶层多设备详情浮窗；DirectWrite `1x1` 灰度纹理 + CPU 抗锯齿矢量剪影生成严格 **预乘 BGRA**，与 GPUI `RenderImage` 非预乘 BGRA 隔离；Win10 四边非破坏性避让与渐进折叠、Win11 只读 MTA `CUIAutomation8` 观察线程与 `laid_out_classic`/`SystemTray.*`/托盘滞后防抖、全屏自动隐藏与 `TaskbarCreated` 重建自愈，并接入桌面托盘生命周期与面板跳转）（[ADR 0013](adr/0013-native-win11-taskbar-battery-widget.md)）。

### 待真机硬件验收

- **`#50` / `#43` / `#42`**：PureAural `0.5` 实机检查点（热插拔/休眠/同型号双机隔离、分协议时延实测、强杀与 `WorkerFence` 围栏回收、独立播放与采集连续性）。软件测试与夹具不等价于硬件验收。
- **`#50` / `#44`（`P5` 检查点 4）**：真实无线外设在 Windows 10 四边停靠经典任务栏与 Windows 11 XAML 任务栏下的多 DPI / 浅深色 / 自动隐藏 / 独占与无边框全屏游戏隐藏 / `explorer.exe` 重启自愈，以及 10 分钟空闲 WPR/ETW 实测（`CreateProcess = 0`、`FlushFileBuffers = 0`、内存增量 `< 1 MiB` 目标）。

### 后续演进与实机验证（已完成首批只读协议调研归档，`P4-A`、`P4-B`、`P5` 与 `P6-B` 已合入）

已完成三份脱敏静态资源与零权限 HID 描述符调研归档（均未执行物理写入或掉电实测）：[ATK Wireless Charging-S dongle（`373B:1342`）](research/atk-wireless-charging-s-dongle.md)、[ATK 8k dongle-H（`373B:11D8`）/ `ATK F1 EXTREME 2.0`（`373B:11E3`）](research/atk-wireless-mouse-8k-dongle-h.md) 与 [ASUS TX75 Analog（`0B05:1D6A`）](research/asus-tx75-analog.md)。`P4-A`（`b8bf4d4`..`dfaef91`）、`P4-B`（`f41d9b9`）、`P5`（`45effaa`）与 `P6-B`（`8bb8106`）已合入 `main`，以下演进阶段进度如下：

- **`P4`（`#46`）**：`P4-A`（[ADR 0017](adr/0017-manifest-v4-p4a-control-plane-and-macro-readback.md)）与 `P4-B`（多集合 `DirectHid` / `hid.open(alias)` + `RGP3` 异步 `on_report` + 1 拖 N `sub_device_probe` 与按 `LogicalDeviceId` 隔离的 `GrantIdentity`）已合入 `main`；`P4-C`（`CoreAudio` 拓扑绑定音频端点音量/静音）与 `P4-D`（可选 `ble-gatt`）仍待完成（[ADR 0015](adr/0015-universal-peripheral-plugin-platform.md)）。
- **`P6-C`（`#49`）**：全局 Profile、零轮询 `SetWinEventHook` 前景联动、统一 Macro IR 与三层执行后端（上游 `P4-A`、`P4-B` 与 `#48` 已合入，安装器签名快照门禁 `#27` 已交付，软件已解除阻塞待实现；硬件验收留待 `#50` 检查点 4，[ADR 0016](adr/0016-decoupled-macro-ir-and-execution-backends.md)）。

## 四层控制面

```text
1  动态交互层             GPUI Desktop / CLI
                          ├─ 主页：Manifest v3 透明 preview.webp 大卡片（零 D3D11）
                          ├─ 设置页：纯无头状态机（controls/state.rs、equalizer/state.rs）
                          │          + 可选 D3D11 PBR/IBL/AgX 3D 视口（离开/托盘隐藏即释放）
                          │ 用户意图 ↓   ↑ 能力描述、状态、结果
2  核心能力与状态引擎     rigpanel-platform（显式 PlatformContext/DataDir，纯静态 plugin-package，零 mlua）
                          ├─ 三摘要内容寻址索引缓存 + O(1) for_id + 目录变更溢出全扫兜底
                          ├─ OS 内核事件总线（CM_Register_Notification / 睡眠唤醒 / ReadDirectoryChangesW）
                          ├─ Authorization / PhysicalDeviceKey 串行化 / 多设备电量快照
                          │ 已校验的单项操作 + 当次物理绑定
3  插件宿主与协议适配层   rigpanel-plugin-host（WorkerSupervisor：RGP0 / RGP2 / RGP3）
                          ── 有界 IPC / 按需持久命名管道池 ──► 独立 rigpanel-worker.exe（plugin-luau，单事务状态重置）
                          │                                      │ 设备协议 ↔ 标准值（预派发 WorkerFence）
4  传输与系统抽象层       Windows PnP / Core Audio / 零分配原子代次 DirectHidSession（仅限已绑定目标）

独立音频路径：游戏 / 语音应用 ↔ Windows 音频 ↔ 目标设备
```

静态包解析与运行时执行已在 crate 级真实隔离：`crates/plugin-package` 只负责清单、内容指纹和静态资源预检（图像/GLB 预检由独立 feature 控制），`crates/plugin-luau` 仅由 `rigpanel-worker.exe` 及离线工具依赖；`rigpanel-desktop` 与 `rigpanel-platform` 始终保持零 `mlua`。[ADR 0012](adr/0012-dedicated-persistent-worker-and-event-bus.md)

启动和刷新时，发现进程读取物理 USB ID，仅按显式 `PlatformContext` / `DataDir` 指向的 `%LOCALAPPDATA%\RigPanel\plugins` 中已通过静态校验的外部 Manifest 匹配（无内置 `CATALOG`）。索引基于三摘要分离的内容寻址缓存构建，`Registry::for_id` 在目录未变更时 O(1) 命中；`ReadDirectoryChangesW` 报告溢出或异常时回退全盘重扫。清单、匹配和能力列表均由静态数据产生，只有获准的检查或控制 worker 才初始化设备插件的 Luau VM。发现按型号返回在线数量，有完整证据时附上由本地 PnP 节点、连接时间和系统睡眠、唤醒状态组成的连接代次。桌面按代次保留卡片读数，在证据缺失时清除对应缓存。代次限于本地管道和进程内存。

设备控制统一通过外部包的受限 HID 直通（`DirectHid`）运行，桌面在有读取许可且能绑定唯一目标时自动读回设置，阻塞操作在后台执行。桌面与 CLI 共用类型化观察和错误文案。均衡器预设仅来自已安装包的静态 `eq_presets` 资源与 `%LOCALAPPDATA%\RigPanel\presets\<plugin_id>\custom.json` 中的同 ID 本机自定义曲线；启动、刷新和进入均衡器均不访问厂商预设服务，磁盘上遗留的历史 `official.json` 忽略且原样保留，切换预设分组、点击预览以及本机保存、改名和删除均为纯本地操作（零 HID 写入）。[ADR 0011](adr/0011-grouped-plugin-presets.md)

| 事项 | 主软件负责 | 设备插件负责 / 不负责 |
| --- | --- | --- |
| 设备发现与选择 | `platform` 按三摘要索引缓存与静态清单匹配，`crates/devices` 封装 Win32 枚举与内核事件。核心按 `PhysicalDeviceKey` 区分物理目标并串行调度，拔出时驱逐对应 worker；操作目标仅由已验证的物理绑定确定。 | 声明精确 VID/PID、连接方式、接口拓扑和目标角色，并在授权检查中解释本机型证据。 |
| 能力与呈现 | 核心定义有版本的标准能力、单位和校验规则。`desktop` 通过无头状态机驱动控件、布局、2D 透明预览卡片及可选设置页 3D 视口，`cli` 用同一描述校验输入、呈现读回。 | 声明已证实的能力子集、范围、步进、枚举、静态资源（`preview.webp` / 可选 `[device_model]`）和可执行操作，返回标准值或错误。 |
| 配置与自动化 | 规划中的全局 Profile、前景规则与 Macro IR（`P6-C`）由核心拥有创建、存储、调度与退出恢复；当前仅实现本机自定义 EQ 曲线（`custom.json`）。 | 翻译本次标准补丁或命令。有证据时未来可把 Macro IR 编译为板载格式。 |
| 授权、写入与恢复 | 核心核对操作授权、保存本次快照、串行调度、核对读回并决定是否停止或回滚。宿主监督独立 `rigpanel-worker.exe` 与 `WorkerFence`。 | 在指定目标上复核接口与拓扑，编码写入、解码读回。单次事务重置可变 Luau 状态，不在持久进程间携带脚本缓存。 |
| 传输与发布 | 通用系统接口放在传输层，宿主只启动同目录的独立 `rigpanel-worker.exe`。`crates/plugin-api` 提供静态和外部包清单共用的契约。 | 型号专有的字段、换算及协议差异留在对应的 `.rgp` / `.rgp.luau` 外部包，适配器通过宿主提供的受限 HID 传输通信。 |

音效优先验证设备自身的处理和标准系统路径，并测量对目标应用的实际效果与旁路。若须增加进入音频处理图的系统模块，另行评审安装、撤销、实时安全和旁路。通用引擎和插件 worker 保持在控制路径内。[ADR 0001](adr/0001-keep-control-off-the-audio-path.md)

## 写操作生命周期

PureAural 桌面调节走单项设置的路径。未来的应用联动与 CLI 写入使用同一控制引擎。型号授权决定允许的操作。会话物理绑定指定目标设备。

1. **能力声明。** 注册表通过三摘要索引缓存加载 `%LOCALAPPDATA%\RigPanel\plugins` 中通过静态校验的外部包清单。核心共用描述和校验规则，检查标准能力、操作、选择子、单位和约束。设置写入需要已验证的读回和恢复方法。桌面在用户选择或完成有效编辑后提交单项操作；进入设置、切换预设分组、本地预览预设和保存/改名/删除本机自定义曲线均不触发设备写入。
2. **操作授权。** 外部授权按当前用户、`plugin_id`、`grant_version`、`content_sha256` 和用途核验。`inspect` 准许固定检查，`read` 准许设置读取，`adjust` 和 `onboard` 代表独立的写入范围，`background_battery` 控制后台电量读取。外部插件的确认框展示完整 ID、目标 HID 集合、操作范围和完整指纹。CLI 通过 `grant-direct` 授予授权并用 `inspect` / `settings --direct-hid` 显式调用。所有写入仍需要读取快照与验证结果的权限。宿主派发前核验，worker 按固定目录和请求指纹重读同一版本，在触及设备前再核验。提交首笔设置报文前复查包和授权。指纹覆盖规范化 Manifest、原始脚本、按路径排序的附属文件和完整分发文件字节。包字节有变化时需要重新授权。
3. **会话物理目标重验证（Session Binding）。** 在设备设置入口明确选择目标。每个事务在打开或复用受限句柄前核实同一物理 USB 节点、复合接口、HID 集合的到达代次及系统睡眠和唤醒时间（由内核事件驱动的原子代次辅助核验）。拔出、重插、休眠恢复、归属含混或代次无法证明均须重新绑定并驱逐旧 worker。物理标识限于内存和本地进程间管道。
4. **读回当前状态快照。** 核心对照设备当前值及操作依据的读数，保存当次标准值、绑定和可选比较标记。读不到、值未知或快照无法重新编码时终止。同一物理设备按 `PhysicalDeviceKey` 沿用跨进程宿主锁与 worker 锁，外加按 `plugin_id` 的授权锁。旧进程仍持锁时，后续 worker 返回忙。
5. **翻译并写入（`CompareAndCommit`）。** 核心再次核对授权、绑定和快照，状态有变化时报告冲突。在 `RGP3` 持久后端下，`CompareAndCommit` 在单次重置后的 Luau 事务内执行比较、编码与提交；写回调只能按顺序发送该项已预检报文，每帧一次并兑现有限间隔。传输完成后由核心继续核验读回。
6. **读回验证 / 失败恢复。** 同句柄读取设备当前值，按能力规则核对。对于无法证明单次改动归属的设备（如 PureAural TTGK 回复），遇到已发送而无法验证的操作时使当前绑定失效，提示核查设备，随后由用户发起新的读取。其他适配器未来要支持自动补偿，必须确认原 worker 已退出、授权仍有效、目标绑定仍有效，且能证明待恢复值由本次操作产生。

**写入超时表示结果待核实。** 丢回复、崩溃和 `CleanupPending` 都会结束本次提交。确认原 worker 退出后，先由用户发起只读核查，并在设备状态已证实后决定下一次写入。面板异常退出时，设备可能保留已经保存的设置，基础音频仍走独立路径。

会话引用由核心创建，物理设备身份由传输层证明。CLI 在同一次调用内选择目标、发起操作并核验。写入需要传输层在独立 worker 事务或进程间验证同一连接代次。

`0.2.0` 起仅支持单轨受限 HID 直通（`DirectHid`）：外部 Luau 插件通过显式授权访问唯一已绑定的 HID 集合，宿主检查授权、帧边界、调用预算和解码后值域，协议语义及读回解码由 Luau 插件负责。`hid.query` 会先发输出报告，因此直通确认包含读取可能改变目标设备状态的风险。宿主按 `PhysicalDeviceKey` / VID:PID 确认旧 worker 已退出，才允许继续访问同型号设备（`0.1.0` 随附插件、永久槽 `1`/`2` 与 `Verified` 策略已退役）。[ADR 0006](adr/0006-scoped-direct-hid-for-luau-plugins.md) · [ADR 0010](adr/0010-single-scoped-direct-hid.md)

## 应用设置与托盘

桌面宿主将用户偏好原子保存到 `%LOCALAPPDATA%\RigPanel\app-settings.json`，启动时构造显式 `PlatformContext` 并直接进入单实例窗口生命周期（不再在桌面主程序内承载 worker 入口，所有插件执行均委托同目录独立的 `rigpanel-worker.exe`）。已有窗口由当前用户会话内的单实例机制恢复。托盘与窗口共享生命周期，托盘不可用时保留可访问的主窗口。隐藏至托盘时释放有界 LRU 预览图显存；若设置页打开了可选 D3D11 3D 视口，离开设置页或隐藏至托盘会立即释放全部 D3D11 GPU 资源。

启用托盘电量后，桌面在后台检查支持标准 `power.battery` 的电池供电设备，并通过多设备电量快照表独立跟踪多台在线设备。平台仅对持有设置读取与后台电量许可、可唯一绑定的外部包目标发出电量读取（走受监督 worker 路由），并核对连接代次。桌面按同一条读数显示设备名、整数百分比和充电状态。检测到设备、授权或读数失效时撤下旧值。有线供电设备沿用普通 RigPanel 图标。启用后，由懒启动的原生 Windows 10/11 分层任务栏多设备电量组件（`TaskbarBatteryHost`，DirectWrite 灰度纹理 + CPU 抗锯齿矢量预乘 BGRA，任务栏分层子窗口条 + 独立非激活顶层多设备详情浮窗；默认关闭时零线程/零窗口/零缓冲）优先消费 `PeripheralPushHub` / `on_report` 主动推送并对非推送设备保留低频自适应回退，支持全屏自动隐藏、`TaskbarCreated` 重建自愈与点击跳转设备设置页；无线真机与 10 分钟 WPR/ETW 实测跟踪于 `#50` 检查点 4（[ADR 0013](adr/0013-native-win11-taskbar-battery-widget.md)）。

## 工作进程与能力调用

宿主通过可替换的 `WorkerSupervisor` 启动同目录的独立微型 **`rigpanel-worker.exe`**（不拉起含 GUI/DX 依赖的桌面主程序），加入宿主独占的单进程 Windows Job Object 后才发送请求。外部路由与持久管道在接收正文前复查当前 Job 的限制。Job 负责进程隔离和回收，Luau VM 的 16 MiB 堆内存上限、截止时间中断和经过审核的宿主接口共同限制脚本行为。脚本只得到当前回调的 `rigpanel.hid`、`rigpanel.err` 和 `rigpanel.dsp` 等白名单接口。当前用户拥有的文件、网络、进程和其他设备句柄位于其访问范围之外。

**持久池、单事务重置与围栏生命周期：** `RGP3` 按需为每个 `WorkerPoolKey`（单插件单进程）启动持久 worker，复用进程、Job 沙箱、预编译 Luau 字节码和同代次 `DirectHidSession`（零分配复用 `OVERLAPPED` 事件与缓冲）。**每次事务必须重置可变 Luau 状态与操作上下文**，绝不跨调用携带可变脚本缓存。每个设备 worker 在**首次派发前**写入一次持久化 `WorkerFence`（防宿主异常崩溃/强杀），稳态 `RGP3` 操作**零额外 `FlushFileBuffers`**；仅在确认 worker 进程退出后清理围栏。设备拔出或连接代次失效时，宿主驱逐对应 `PhysicalDeviceKey` 的 worker。历史内置槽位 `1` 与 `2` 已永久退役，任何健康握手、内置检查或内置控制请求在打开设备前一律拒绝。[外部 Luau 插件架构决策](adr/0004-shareable-luau-device-plugins.md) · [外部纯插件决策](adr/0009-external-only-device-plugins.md) · [独立持久 Worker 决策](adr/0012-dedicated-persistent-worker-and-event-bus.md) · [插件开发说明](plugin-development.md#可分享-luau-插件)

| 路由 | 调用单位 |
| --- | --- |
| [RGP1 平台发现与检查](../crates/plugin-host/README.md#ipc-v1) | 发现操作 `1` 使用 6 字节请求返回外部插件匹配型号的在线数量与连接证据；操作 `2`、`3`、`5` 已在 `0.2.0` 退役并拒绝。 |
| [RGP2 设置控制（兼容短命后端）](../crates/plugin-host/README.md#ipc-v2) | 外部操作 `6` 用槽 `0` 并附上 ID 和指纹，承载固定检查与设备设置控制的单次短命调用（CLI 单次调用与迁移兼容）。每次提交仅变更一个物理目标上的一项能力；操作 `4` 已退役并拒绝。 |
| [RGP3 按需持久命名管道](../crates/plugin-host/README.md#ipc-v3) | 20 字节 4 字节对齐帧头（`Hello` / `ControlExternal` / `InspectExternal` / `Shutdown` / `Error`）运行于 Overlapped 异步命名管道；单插件一进程、空闲自动回收、单事务 Luau 重置、预派发 `WorkerFence` 稳态零刷盘，承载桌面设置控制与 `CompareAndCommit`。 |
| [RGP0 离线检查与测试](../crates/plugin-host/README.md#ipc-v0-离线开发) | CLI 和桌面插件管理使用操作 `7` 和槽 `0` 上传本次包与夹具字节，worker 运行假 HID 传输（含 `--fault-inject` 与图像/GLB 资产预检）。 |

所有路由的回复正文上限为 **32 KiB**。RGP1、RGP2 和 RGP3 请求正文同样限 **32 KiB**，离线上传另限 **5 MiB**。设备调用的宿主期限为 **4 秒**，离线调用含上传为 **8 秒**。外部操作和离线 Luau 执行共用各自最长 **3400 ms** 的 worker 内预算。失败只回收本次进程，另等最多 **1 秒**确认退出。

批量读取消耗同一会话的有界时间预算。单项读取失败时保留其他读数。发现目标失效或清理尚未确认时整批停止。写入兼容性探测未通过时，已验证的读数仍可显示为只读。

核心预检整个 Profile，再编排有界次数、可取消的单项调用。GEQ、磁轴键表和宏分别可按独立频段、独立键和独立板载槽拆分，前提是该单元可单独读回和恢复且作用范围仅限该项。依赖整条曲线、整段 Macro IR 或整层键表的设备，需要在一次受限调用中容纳完整原子单元。超出容量、时间预算或原子性要求时，在首写前拒绝。

多项中的一项失败时，核心分别列出已验证、未执行和未恢复的项，并对已变更且仍满足恢复条件的项按逆序补偿。

## 当前接口与后续工作

| 现有接口（已合入主线，含 Stage 2B） | 后续工作与阻塞条件 |
| --- | --- |
| 显式 `PlatformContext` / `DataDir`、`plugin-package`（静态与资源预检）与 `plugin-luau`（运行时）物理拆分；三摘要内容寻址索引缓存与 O(1) `for_id`；OS 内核事件总线与零分配原子代次 `DirectHidSession`。[平台核心](../crates/platform/src/controls.rs) · [标准接口](../crates/plugin-api/src/settings.rs) | **待真机验证**：PureAural `0.5` 热插拔、休眠唤醒与双机物理隔离检查点（`#50` / `#43`）。 |
| 独立微型 `rigpanel-worker.exe` 与 `WorkerSupervisor`（`RGP0`/`RGP2`/`RGP3` 按需持久池、单事务 Luau 重置、预派发 `WorkerFence` 稳态零刷盘、`CompareAndCommit`、`PhysicalDeviceKey` 串行化与拔出驱逐）；`criterion` 微基准与 `--fault-inject`。[宿主说明](../crates/plugin-host/README.md) | **待真机验证**：PureAural `0.5` 分协议延迟实测、强杀围栏与独立播放/采集连续性验收（`#50` / `#42`）。 |
| 桌面无头状态机（`controls/state.rs`、`equalizer/state.rs`）、Manifest v3 透明 `preview.webp` 大卡片与有界 LRU、多设备电量快照、本机自定义 EQ 曲线（`custom.json`）、可选设置页 D3D11 PBR/IBL/AgX 3D 视口（`[device_model]` / `[[model_hotspots]]`、GLB `KHR_mesh_quantization`、回退 `preview.webp` 与离开即释放）、`P6-B` Schema 驱动全外设工作台 UI（`#48`，`8bb8106`：`load_plugin_input_surface{,_with}`、多视角 22 px 内边距 `[0.0, 1.0]` 2D 热点与纯键盘/触发器列表等价路径、8 档校准刻度 DPI 矩阵与 `X/Y` 独立轴、`mouse.remap`/`macro.onboard`、磁轴 RT/行程/死区/SOCD、64 项分组专属设置、托盘隐藏释放与恢复重载、`-Suite workbench` 烟测）、统一 `worker_fixture` `RGP3` 烟测、模块化 `scripts/smoke/`、安装器正式签名快照门禁（`#27`）与 `scripts/collect-hardware-evidence.py`。[桌面](../crates/desktop/src/panel/controls.rs) · [CLI](../crates/cli/src/main.rs) | **`P6-C`（`#49`）软件已解除阻塞**：待实现全局 Profile、零轮询 `SetWinEventHook` 前景联动与统一 Macro IR 三层执行后端；真机 2D 热点与宏联动验证留待 `#50` 检查点 4。 |
| `P5`（`#44`，`2e8b7fa`..`45effaa`）：多设备推送优先电量数据面（`PeripheralPushHub` / `on_report` + 低频自适应回退、`SessionLock`/`SessionUnlock`/`PowerSuspend`/`PowerResume` 感知、4 条件授权门控）与懒启动原生 Windows 10/11 任务栏多设备电量组件 `TaskbarBatteryHost`（DirectWrite 灰度 + CPU 矢量预乘 BGRA、Win10 四边避让、Win11 只读 MTA UIA 观察线程、全屏隐藏、`TaskbarCreated` 自愈与非激活详情浮窗）。[任务栏组件](../crates/desktop/src/taskbar_battery/mod.rs) · [电量数据面](../crates/desktop/src/panel/battery.rs) · [ADR 0013](adr/0013-native-win11-taskbar-battery-widget.md) | **待真机与系统实测**：Win10 四边停靠 / Win11 XAML 多 DPI 与浅深色任务栏、全屏隐藏、`explorer.exe` 重启自愈、无线外设推送/回退及 10 分钟空闲 WPR/ETW 实测（`#50` 检查点 4 / `#44`）。 |
| `P4-A`（`#46` P4-A，`b8bf4d4`..`dfaef91`）与 `P4-B`（`#46` P4-B，`a791d57` / `c796813` / `d3b14ea` / `f41d9b9`）：Manifest v4 schema、五维设备身份类型、双模鼠标控制面、分级 `WriteBudget`、对称 `ReadbackRule::Normalized`、两套离线示例及 worker 集成测试；多集合 `DirectHid`、`DirectHidEventReader`、`hid.open(alias)` / 单事务重置 `on_report` / `sub_device_probe`、`RGP3` 异步 `ReportPush` 多路复用、零轮询 `PeripheralPushHub` 与按 `LogicalDeviceId` 隔离的 `GrantIdentity`。[ADR 0017](adr/0017-manifest-v4-p4a-control-plane-and-macro-readback.md) | **剩余 `P4`（`#46`）范围与真机验证**：`P4-C`（`CoreAudio`）、`P4-D`（可选 `ble-gatt`）及 `#50` 检查点 3 真机读写/掉电验收。 |

新增设备、写入能力和架构演进路线见[插件开发说明](plugin-development.md)与[架构 2.0 演进蓝图](architecture-v2-blueprint.md)。
