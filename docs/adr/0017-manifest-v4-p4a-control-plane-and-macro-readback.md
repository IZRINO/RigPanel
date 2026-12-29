---
status: accepted
---

# Manifest v4 P4-A 控制面切片、板载宏分级预算与对称规范化回读

## 背景与证据

依据 [ADR 0015](0015-universal-peripheral-plugin-platform.md) 与 [ADR 0016](0016-decoupled-macro-ir-and-execution-backends.md)，Manifest v4 的完整词表、板载宏回读规则及写入帧预算须等待首款真实外设脱敏协议证据后再冻结。现已取得两份基于 `ATK HUB` 静态分析与零权限 Windows HID 描述符观测的脱敏研究档案：

- [ATK Wireless Charging-S dongle（373B:1342）调研](../research/atk-wireless-charging-s-dongle.md)
- [ATK Wireless mouse 8k dongle-H（373B:11D8）与 ATK F1 EXTREME 2.0 调研](../research/atk-wireless-mouse-8k-dongle-h.md)

上述证据确认了以下事实：
1. 同一型号存在无线接收器（`373B:11D8`）与有线直连（`373B:11E3`）双模 USB 入口，且主控通道（`IF1 / 0xFF02:0x0002 / 17 B / ID 0x08`）必须按五维集合键隔离于 LCD 屏幕或未知厂商集合；
2. 无线接收器属 1-to-1 动态配对形态，同系 `is54H20` 鼠标包含 `PAW3950Ultra` 与 `PAW3955MASTER` 两种不兼容的 DPI EEPROM 布局，插件运行期在传感器/EEPROM 读取与写入前均须核验在线态与 `(cid, mid)`；
3. 单槽满载 70 步板载宏（`31 B` 固定头 + `1 B` 步数 + `70 × 5 B` `_e` 大端延时记录 + `1 B` `0x55` 补码校验和 = `383 B`）按 `10 B`/帧分块写入需 `39` 帧，超出 `0.2.0` 的 `32` 帧单计划上限，且固件回读会展开 `KeyTap`/`MouseClick` 并合并零/连续延时，不保留宏名与紧凑原语形态；
4. 改键（`mouse.remap` / `keyboard.remap`）目前未证实任何需要放宽逐字节比对的硬件规范化行为。

## 决定

在 `P4-A` 范围内锁定以下契约与预算边界（不影响既有 v1–v3 外部包及 `nicehck.pureaural.rgp`）：

1. **分级写入计划预算（`WriteBudget`）**：
   - Manifest v1–v3 及所有非 `macro.onboard` 的 v4 能力继续沿用 `STANDARD`（单计划最多 `32` 帧、单帧 `after_ms <= 50 ms`、累计等待 `<= 500 ms`、单会话 `64` 查询 / `96` 输出 / `512` 输入）。
   - 仅当 Manifest v4 为 `macro.onboard` 声明 `GrantClass::Onboard` 写入权限时，启用 `V4_ONBOARD_MACRO` 分级预算（单计划最多 `64` 帧、单帧 `after_ms <= 50 ms`、累计等待 `<= 1200 ms`，会话累计 I/O 池单调放宽至 `128` 查询 / `192` 输出 / `1024` 输入，确保连续读取与写入不会下溢剩余额度）。
2. **`ReadbackRule::Normalized` 严格限域与写前/写后对称核验**：
   - 现阶段仅允许 `CapabilityId::MacroOnboard`（及其 `[onboard_macro].readback`）声明 `ReadbackRule::Normalized`；`mouse.remap`、`keyboard.remap` 与全部其他可写能力及专属设置强制保持 `ReadbackRule::Exact`。
   - 写前预期比较（`prepare_direct_setting_write`、`direct_commit`、`exchange_apply`）、`AlreadySet` 判定与写后读回核验必须**对称地**经由清单声明的 `ReadbackRule` 调用 `readback_matches`，确保连续两次提交未展开 `KeyTap`/`MouseClick` 宏 IR 时不会因固件返回展开态而误报 `ExternalChange` 或 `UnsafeWrite`。
3. **展开步数预检与标准鼠标按键边界**：
   - `OnboardMacroIr::validate_against` 将原始 IR 事件数上限设为 `2 * MAX_ONBOARD_MACRO_EVENTS`（`1024`），同时严格核验将 `KeyTap`/`MouseClick` 展开为按下+抬起双步、合并相邻/零延时后的硬件步数（`expanded_steps <= max_events_per_slot`）及合并延时上限（`<= max_delay_ms`），确保 36–70 步含延时宏在写前预检与写后读回（如 95/139 条展开 IR 事件）均能通过校验，而超过 `max_events_per_slot` 的展开步数仍被严格拒绝。
   - `MacroHidAction::{MouseDown, MouseUp, MouseClick}` 仅接受 5 个标准鼠标按键（`mouse_left`/`mouse_right`/`mouse_middle`/`mouse_back`/`mouse_forward`），拒绝滚轮方向输入。
4. **双模鼠标发现、会话授权与读证边界**：
   - 插件源索引与包清单复用统一的 `validate_external_matches`，阻止 `schema_version < 4` 携带任何 v4 匹配字段。
   - 桌面与 CLI 在线发现及直通授权预览统一识别当前唯一在线的 USB 匹配项，授权界面完整列出全部 `VID:PID` 与连接方式。
   - 主会话读取在 `mouse.dpi.active` 确认有效档位且清单声明可读 `mouse.dpi.stage` 时，仅按需补读该唯一活动档；鼠标与键盘首页卡片遥测一律绑定四维 `ReadEvidence`，双轴 `x != y` 如实呈现，且缺失/未命中活动档时绝不伪造首档。
   - 按 `#46` 范围划分，`P4-A` 不修改桌面设置页 UI 渲染（`crates/desktop/src/panel/controls/scalars.rs`，延后至 `#48`）；`P4-A` 的桌面改动严格限定于多匹配授权预览（`crates/desktop/src/panel/direct_consent.rs`）与受 `ReadEvidence` 守护的首页卡片遥测（`crates/desktop/src/panel/cards/telemetry.rs`）。
5. **类型声明兼容性修订与离线示例边界**：
   - 本决策修订 [ADR 0015](0015-universal-peripheral-plugin-platform.md) 与 [ADR 0016](0016-decoupled-macro-ir-and-execution-backends.md) 中关于 `0.2.0` 冻结期的说明：允许在 `docs/rigpanel.d.luau` 中以向后兼容的方式补充尾部可选 `selector?: RigPanelPatchSelector` 参数及 v4 类型别名，不破坏既有 v1–v3 脚本签名。
   - 离线鼠标示例 `atk-f1-extreme-demo` 的边界：DPI 档位按 `4 B` 步长排布于 `12..40`（覆盖 8 档并保持 `44..75` LED EEPROM 区域不变）；`mouse.remap` 读取宏槽绑定（`class == 6`）时强制核验 `val2 == 254`（`hold_repeat`），未建模的 `253`/`255`/`N` 重复模式返回 `invalid_response` 而非在后续写入时静默覆盖；`mouse.remap` 的 `encode` 拒绝自映射（`input == selector.input`），以 `passthrough` 作为 `ReadbackRule::Exact` 下的规范默认值；`macro.onboard` 拒绝前导纯延时与 `kind == 0x00` 异常编码；`[input_surface]` 提供双视角（`top` + `side`）静态 PNG 预览图。
   - 离线磁轴键盘示例 `asus-tx75-analog-demo`（依据 [ASUS TX75 Analog（0B05:1D6A）调研](../research/asus-tx75-analog.md)）的边界：声明双模 `0B05:1D6A`（2.4G 接收器，`control_report_id = 2`）与 `0B05:1D68`（USB，`control_report_id = 0`），排除未验证的 `0B05:1D69`；控制集合使用非对称 `64 B` 输入 / `65 B` 输出（`IF2 / 0xFF00:0x0001 / ID 0x02`）；另声明只读 `event_push` 集合（`IF3 / 0xFFC0:0x0001 / 21 B 输入 / 输出 0 / ID 0x04`）与双视角 `[input_surface]`；因无公开 WebHID 板载宏协议证据，不声明 `[onboard_macro]`；严格拒绝 `0xFF 0xAA` 固件错误帧。
6. **分阶段边界与 `#46` 跟踪映射**：
   - **`P4-A`（当前切片）**：Manifest v4 模式（含多 Report ID 数组与 `feature_bytes` 消歧的 `[[hid_collections]]`、多模 `[[matches]]`、`[input_surface]`、`[onboard_macro]`）、五维设备身份数据类型、双模单卡控制面、分级 `WriteBudget`、对称 `ReadbackRule::Normalized`，以及鼠标（`atk-f1-extreme-demo`）与磁轴键盘（`asus-tx75-analog-demo`）两套离线示例。
   - **`P4-B`**：`crates/devices/` 多集合 `DirectHid` 运行时（`hid.open(alias)`、`feature_bytes`/多 Report ID Win32 匹配）、经 `RGP3` 的异步 Overlapped Interrupt-IN `on_report` 主动上报通道，以及 1 拖 N 接收器运行期 `sub_device_probe` 与按 `LogicalDeviceId` 隔离的 `GrantIdentity`。
   - **`P4-C`**：`CoreAudio` 拓扑绑定音频端点音量与静音（`windows 0.62`）。
   - **`P4-D`**：独立 MTA WinRT 线程下的可选 `ble-gatt` 特性。
   - **`#48`**：桌面设置页 v4 UI 渲染与 2D 热点工作台。
   - **`#50`**：真机硬件验收（Checkpoint 3；涵盖真实硬件在线读回、写后时序、休眠唤醒与掉电 Flash 持久化）。

## 关联记录

- [ADR 0015](0015-universal-peripheral-plugin-platform.md)：证据驱动的全外设通用插件平台
- [ADR 0016](0016-decoupled-macro-ir-and-execution-backends.md)：设备与宏解耦架构、统一 Macro IR 与三层执行后端
