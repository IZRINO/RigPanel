---
status: accepted
---

# 证据驱动的全外设通用插件平台（Manifest v4、五维身份与多传输引擎）

`0.2.0` 的 `rigpanel-plugin-api` 已包含 `DeviceCategory::{Mouse, Keyboard}` 与 `PowerSource::Battery` / `power.battery`，但清单 v1–v3 仍受限于 9 项标准能力与 8 项专属设置上限、单一 USB `VID:PID`、单 HID 控制集合及纯同步请求-响应模型，尚无法承接多挡 DPI/按键映射鼠标、磁轴键盘、三模无线外设与 1 拖 N 无线接收器。

同时，审计复核指出两项必须避免的过度设计风险：
- 在尚未拿到至少一款真实鼠标和一款磁轴键盘的合规协议证据前，凭想象一次性冻结覆盖所有品类的庞大 v4 词表极易导致抽象返工；
- Windows 独占标准鼠标与键盘 HID 顶层集合（TLC），且 `DirectHidSession` 存在独立的 32 帧排空预算（`MAX_DRAIN = 32`）；厂商控制集合并不必然以 8 kHz 发包，不能拍脑袋统一将驱动队列设为 512 缓冲区；BLE GATT 的 WinRT 线程模型与断连监督超时（通常 5–20 秒）也与 USB `< 1 ms` 热插拔语义不同。

决定：采用**“真实外设证据驱动、先固化基础身份与传输底座、再按证据扩充品类词表”**的向后兼容 Manifest v4 方案（100% 兼容既有 v1–v3 外部包）。

1. **放宽容量边界、前置输入面/宏契约与四项结构演进**：
   - 将单包上限提升至 64 项标准能力、64 项专属设置、16 个分组、32 个枚举项，扩展可选 `[device_model]` / `[[model_hotspots]]`（供远期可选 3D 视口使用），并**前置整合解耦输入与宏核心契约**（详见 [ADR 0016](0016-decoupled-macro-ir-and-execution-backends.md)）：
     - **`[input_surface]`（输入面声明）**：静态声明物理触发器 `triggers` 并绑定至设备无关、OS 无关的 `CanonicalInputId`（以 USB HID Usage 为基础，含 `MouseAux(n)`/`DeviceAux(n)`/`EncoderCw(n)` 等，严禁使用 `VK_*` 或厂商私有键码），支持挂载于透明 `preview.webp`（多视角）上的 2D 归一化热点多边形用于可视化改键；
     - **`[onboard_macro]`（可选板载宏画像）**与基础 **`MacroProgram`（Macro IR）**：声明支持的 HID 动作原语、触发模式、槽位数、最大步数与延时粒度（具体硬件参数**待首款实机鼠键协议证据校准**），防止首款鼠键接入时用临时 `setting.<id>` 堆砌按键映射与宏槽位；
   - **提前规划修补 `0.2.0` 的 4 处结构性卡点**（不修改 `0.2.0` 既有代码与 [docs/rigpanel.d.luau](../rigpanel.d.luau)，草案见 [docs/proposals/rigpanel-macro-v4.d.luau](../proposals/rigpanel-macro-v4.d.luau)）：
     1. **强类型 `PatchSelector`**：放开 `crates/plugin-api/src/manifest.rs` 中 `validate_patch` 无条件拒绝 `patch.selector.is_some()` 的限制，引入强类型 `PatchSelector`（覆盖 `Profile`、`Trigger`（绑定 `CanonicalInputId`）、`MacroSlot` 及既有索引维度），仅对 Manifest v4 显式声明支持该选择器的能力放行；
     2. **证据驱动 `ReadbackRule` 演进**：记录 `0.2.0` 对全部可写能力与专属设置强制 `ReadbackRule::Exact` 的约束；针对板载宏/整表键位映射可能存在固件时间粒度量化、序列规范化或仅提供槽位摘要的场景，按首款鼠键实机协议证据评估引入 `Normalized` 或 `SlotDigest` 语义（绝不取消读回验证）；
     3. **`RigPanelPlannedReport` 写入计划预算演进**：`0.2.0` 将单次计划限制在 32 帧、单帧 `after_ms <= 50 ms` 与单计划总延时 `<= 500 ms`（`crates/plugin-luau/src/direct.rs`）；v4 规划面向 `GrantClass::Onboard` 大步数板载宏/整表写入的按能力分级预算或分块提交机制（分块大小、间隔与超时均**待首款实机协议证据校准**）；
     4. **v4 `encode` 选择器与 `MacroIr` 接口**：设备侧 `plugin.encode` / `plugin.read` 可选接收 `selector: PatchSelector?` 与标准 `OnboardMacroIr` / `TriggerBindingValue`，100% 向后兼容 `0.2.0` 回调签名；
   - `mouse.*`、`keyboard.*`、`lighting.*`、`macro.*`、`audio.*`、`power.*`、`device.*` 的标准能力定义分批落地：**先以首批真实鼠标/磁轴键盘（及脱敏协议记录）的最小必需集合反向校验 schema**，再扩展次级能力，禁止仅靠猜测定义不可读回或无恢复语义的写能力。
2. **五维设备身份模型与 1 拖 N 接收器隔离**：
   - 明确解耦五类标识并纳入 [GLOSSARY.md](../../GLOSSARY.md)：
     - `LogicalDeviceId`：同一物理外设在有线 USB / 2.4G 接收器 / BLE 之间切换时共享的产品卡片与 Profile 身份（由多 `[[match]]` 与已验证设备 UID 映射）；
     - `PhysicalDeviceKey`：物理设备或 1 拖 N 接收器的写操作串行互斥键（不同插件匹配同一物理设备或同一接收器下多个子设备共享底层物理总线串行调度）；
     - `SessionBinding`：单次有效物理连接与拓扑/电源代次证明；
     - `WorkerPoolKey`：按需持久 Worker 的执行环境复用键；
     - `GrantIdentity`：按当前用户、`plugin_id`、`grant_version`、`content_sha256` 与操作范围绑定的授权记录。
   - 1 拖 N 接收器下的每个逻辑子设备独立呈现、独立授权、独立绑定，严禁串机与默认设备回退。
3. **白名单多传输引擎与证据驱动缓冲策略**：
   - **DirectHid 扩展**：支持单包最多 4 个显式白名单非系统独占控制集合（`hid.open(alias)`）与非阻塞 Overlapped Interrupt-IN 主动上报（`on_report(ctx, report)` 经 `RGP3` 推送电量/DPI 遥测及厂商私有非标准按键事件至平台事件总线）；HID 输入缓冲队列容量与排空预算按集合角色与实测报告速率分级配置，不全局硬编码 512 缓冲区；**设备插件严禁拦截或接管标准 USB HID 常规键鼠热路径**；
   - **CoreAudio 传输**：复用 `windows = "0.62"`，仅开放经物理拓扑证明归属目标设备的端点音量与静音控制（`IMMDeviceEnumerator` / `IAudioEndpointVolume`），严禁打开/捕获/转发音频流，严禁回退系统默认音频端点（严守 [ADR 0001](0001-keep-control-off-the-audio-path.md)）；
   - **BleGatt 传输**：在 `crates/devices` 作为可选 feature（`ble-gatt`）提供，复用 `windows = "0.62"` WinRT GATT API（独立 MTA 线程 `RoInitialize(RO_INIT_MULTITHREADED)`），仅允许清单白名单 Service/Characteristic UUID（含标准 Battery Service `0x180F`），并单独建模 BLE 连接监督超时与离线判据，不复用 USB 即时拔出假设。
4. **Schema 驱动模块化工作台与解耦核心自动化**：
   - 桌面端建立在纯无头业务状态机之上，按能力域动态装配模块化面板（近期以透明 `preview.webp` 多视角 + 2D 归一化热点多边形承接可视化改键，音频/均衡器、鼠标、磁轴键盘、灯光、电源、宏与专属设置模块化组合；D3D11 3D 视口按 [ADR 0014](0014-3d-product-preview-and-d3d11-viewport.md) 降级为远期可选实验项）；
   - 平台核心统一拥有 Profile、`SetWinEventHook` 零轮询前景应用联动、以及 [ADR 0016](0016-decoupled-macro-ir-and-execution-backends.md) 定义的解耦宏体系：`MacroCompiler`（`rigpanel-worker` Compile-Once 求值 `*.macro.luau`）、纯 Rust 事件驱动 `IrRuntime`、`BindingResolver`（缺键 `Dormant` 优雅降级）与三层务实执行后端（`OnboardFirmwareBackend` / `DeviceControlBackend` / `HostOSBackend`），严守零内核驱动、零 APO、不做反作弊对抗与诚实标注执行后端的边界。

代价是 Manifest v4 的完整词表、板载宏回读语义与分块写入预算推进节奏将受真实外设协议取证进度约束，不可一步到位拍板；换取的是每一项标准能力与传输参数都有真实硬件语义支撑，避免脱离实际硬件协议的过度抽象与大规模返工。

本决定扩展 [ADR 0003](0003-canonical-capabilities-and-protocol-adapters.md)、[ADR 0005](0005-plugin-specific-device-settings.md) 与 [ADR 0009](0009-external-only-device-plugins.md)，配合 [ADR 0012](0012-dedicated-persistent-worker-and-event-bus.md)、[ADR 0013](0013-native-win11-taskbar-battery-widget.md)、[ADR 0014](0014-3d-product-preview-and-d3d11-viewport.md) 与 [ADR 0016](0016-decoupled-macro-ir-and-execution-backends.md)。
