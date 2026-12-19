---
status: accepted
---

# 证据驱动的全外设通用插件平台（Manifest v4、五维身份与多传输引擎）

`0.2.0` 的 `rigpanel-plugin-api` 已包含 `DeviceCategory::{Mouse, Keyboard}` 与 `PowerSource::Battery` / `power.battery`，但清单 v1–v3 仍受限于 9 项标准能力与 8 项专属设置上限、单一 USB `VID:PID`、单 HID 控制集合及纯同步请求-响应模型，尚无法承接多挡 DPI/按键映射鼠标、磁轴键盘、三模无线外设与 1 拖 N 无线接收器。

同时，审计复核指出两项必须避免的过度设计风险：
- 在尚未拿到至少一款真实鼠标和一款磁轴键盘的合规协议证据前，凭想象一次性冻结覆盖所有品类的庞大 v4 词表极易导致抽象返工；
- Windows 独占标准鼠标与键盘 HID 顶层集合（TLC），且 `DirectHidSession` 存在独立的 32 帧排空预算（`MAX_DRAIN = 32`）；厂商控制集合并不必然以 8 kHz 发包，不能拍脑袋统一将驱动队列设为 512 缓冲区；BLE GATT 的 WinRT 线程模型与断连监督超时（通常 5–20 秒）也与 USB `< 1 ms` 热插拔语义不同。

决定：采用**“真实外设证据驱动、先固化基础身份与传输底座、再按证据扩充品类词表”**的向后兼容 Manifest v4 方案（100% 兼容既有 v1–v3 外部包）。

1. **放宽容量边界与证据驱动的标准词表演进**：
   - 将单包上限提升至 64 项标准能力、64 项专属设置、16 个分组、32 个枚举项，并扩展可选 `[device_model]` / `[[model_hotspots]]` 与版本化 `MacroIr`；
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
   - **DirectHid 扩展**：支持单包最多 4 个显式白名单非系统独占控制集合（`hid.open(alias)`）与非阻塞 Overlapped Interrupt-IN 主动上报（`on_report(ctx, report)` 经 `RGP3` 推送至平台事件总线）；HID 输入缓冲队列容量与排空预算按集合角色与实测报告速率分级配置，不全局硬编码 512 缓冲区；
   - **CoreAudio 传输**：复用 `windows = "0.62"`，仅开放经物理拓扑证明归属目标设备的端点音量与静音控制（`IMMDeviceEnumerator` / `IAudioEndpointVolume`），严禁打开/捕获/转发音频流，严禁回退系统默认音频端点（严守 [ADR 0001](0001-keep-control-off-the-audio-path.md)）；
   - **BleGatt 传输**：在 `crates/devices` 作为可选 feature（`ble-gatt`）提供，复用 `windows = "0.62"` WinRT GATT API（独立 MTA 线程 `RoInitialize(RO_INIT_MULTITHREADED)`），仅允许清单白名单 Service/Characteristic UUID（含标准 Battery Service `0x180F`），并单独建模 BLE 连接监督超时与离线判据，不复用 USB 即时拔出假设。
4. **Schema 驱动模块化工作台与核心自动化**：
   - 桌面端建立在纯无头业务状态机之上，按能力域动态装配模块化面板（3D 概览、音频/均衡器、鼠标、磁轴键盘、灯光、电源、宏与专属设置），核心统一拥有 Profile、`SetWinEventHook` 零轮询前景应用联动与板载 Macro IR 编译预检（严禁常驻低级键钩与主机侧后台自动宏注入）。

代价是 Manifest v4 的完整词表推进节奏将受真实外设协议取证进度约束，不可一步到位拍板；换取的是每一项标准能力与传输参数都有真实硬件语义支撑，避免脱离实际硬件协议的过度抽象与大规模返工。

本决定扩展 [ADR 0003](0003-canonical-capabilities-and-protocol-adapters.md)、[ADR 0005](0005-plugin-specific-device-settings.md) 与 [ADR 0009](0009-external-only-device-plugins.md)，配合 [ADR 0012](0012-dedicated-persistent-worker-and-event-bus.md)、[ADR 0013](0013-native-win11-taskbar-battery-widget.md) 与 [ADR 0014](0014-3d-product-preview-and-d3d11-viewport.md)。
