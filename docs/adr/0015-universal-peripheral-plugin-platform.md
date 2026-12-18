---
status: accepted
---

# 全外设通用插件平台（Manifest v4、多传输与主动推送）

`0.2.0` 的外部插件清单 v1–v3 仅允许至多 9 项标准能力与 8 项专属设置、单一 USB VID/PID 与单一 HID 集合、同步请求-响应模式及音频专用词表，无法承接鼠标（多档 X/Y DPI、8 kHz 回报率、按键重映射）、磁轴键盘（每键触发行程、Rapid Trigger、SOCD、多层键表）、全功能耳机（Core Audio 端点、EQ/DRC/侧音/AGC）以及有线/2.4G/蓝牙三模与 1 拖 N 无线接收器外设。

决定：引入向后兼容 v1–v3 的 **Manifest v4** 与多传输统一控制契约。

1. **放宽能力边界并补齐跨品类标准词表**：单包上限提升至 64 项标准能力、64 项插件专属设置、16 个分组、32 个枚举项；核心标准词表系统性覆盖 `audio.*`、`mouse.*`、`keyboard.*`、`macro.*`、`lighting.*`、`power.*` 与 `device.*`，并支持可选的 `model_hotspots`（3D 模型节点与能力/按键绑定）。
2. **多连接统一设备身份与 1 拖 N 接收器**：允许单包声明多个 `[[match]]`（有线 USB、2.4G 无线接收器、BLE GATT）及逻辑子设备标识（接收器配对槽位 / 设备 UID）。同一物理外设切换有线与无线模式时复用同一张产品卡片与本地 Profile，多台配对设备在单接收器下各自独立呈现与绑定，严守零串机与零默认设备回退。
3. **多传输白名单后端与主动上报通道**：宿主在原有 `DirectHid`（扩展为支持多 HID 集合声明及异步 Interrupt-IN `on_report` 推送订阅）之外，按需提供独立授权的 `CoreAudio`（已证明归属的音频端点音量/静音，永不切默认设备、不侵入音频流）与 `BleGatt` 传输抽象；新增 `read_batch` 批量读取钩子减少冗余往返。
4. **Schema 驱动模块化工作台**：桌面端根据插件声明的能力域动态装配模块化页面（3D 交互概览、音频与均衡器、鼠标性能与按键、键盘与磁轴、统一宏编辑器、灯光、电源与专属设置），核心统一拥有 Profile、零轮询前景进程应用联动（`SetWinEventHook`）与 Macro IR 编译校验。

代价是 `plugin-api`、传输层与桌面动态控件集需要系统性演进，且每新增一类传输与可写能力仍须独立评审最小权限并补充离线夹具与真机证据；换取的是任何耳机、鼠标、键盘等外设均可免编译通过可分享 `.rgp` 插件接入，实现真正的第三方通用外设驱动平台。

本决定扩展 [ADR 0003](0003-canonical-capabilities-and-protocol-adapters.md)、[ADR 0005](0005-plugin-specific-device-settings.md) 与 [ADR 0009](0009-external-only-device-plugins.md)，兼容旧版 v1–v3 外部包。详细实施切片见 [架构 2.0 重构蓝图](../architecture-v2-blueprint.md)。
