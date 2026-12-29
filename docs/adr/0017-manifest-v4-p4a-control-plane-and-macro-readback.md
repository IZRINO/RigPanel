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
   - `OnboardMacroIr::validate_against` 同时核验原始事件数与将 `KeyTap`/`MouseClick` 展开为按下+抬起双步、合并相邻/零延时后的硬件步数上限及合并延时上限。
   - `MacroHidAction::{MouseDown, MouseUp, MouseClick}` 仅接受 5 个标准鼠标按键（`mouse_left`/`mouse_right`/`mouse_middle`/`mouse_back`/`mouse_forward`），拒绝滚轮方向输入。
4. **双模鼠标发现、会话授权与读证边界**：
   - 插件源索引与包清单复用统一的 `validate_external_matches`，阻止 `schema_version < 4` 携带任何 v4 匹配字段。
   - 桌面与 CLI 在线发现及直通授权预览统一识别当前唯一在线的 USB 匹配项，授权界面完整列出全部 `VID:PID` 与连接方式。
   - 主会话读取在 `mouse.dpi.active` 确认有效档位且清单声明可读 `mouse.dpi.stage` 时，仅按需补读该唯一活动档；鼠标与键盘首页卡片遥测一律绑定四维 `ReadEvidence`，双轴 `x != y` 如实呈现，且缺失/未命中活动档时绝不伪造首档。
5. **类型声明兼容性修订与示例改键边界**：
   - 本决策修订 [ADR 0015](0015-universal-peripheral-plugin-platform.md) 与 [ADR 0016](0016-decoupled-macro-ir-and-execution-backends.md) 中关于 `0.2.0` 冻结期的说明：允许在 `docs/rigpanel.d.luau` 中以向后兼容的方式补充尾部可选 `selector?: RigPanelPatchSelector` 参数及 v4 类型别名，不破坏既有 v1–v3 脚本签名。
   - 离线示例 `atk-f1-extreme-demo` 的 `mouse.remap` 在读取宏槽绑定（`class == 6`）时强制核验 `val2 == 254`（`hold_repeat`），若设备槽位使用当前尚未建模的 `253`/`255`/`N` 重复模式，返回 `invalid_response` 而非在后续写入时静默覆盖。
6. **与实机验收门禁解耦**：
   - `P4-A` 与离线 `atk-f1-extreme-demo` 夹具仅覆盖软件契约、状态机与协议编解码回归。真实硬件的在线读回、写后时序、休眠唤醒与掉电 Flash 持久化仍由 `#50` 实机门禁独立验收；`CoreAudio`、`ble-gatt` 与 `RGP3` 异步 `on_report` 分别留待 `P4-B/C/D`。

## 关联记录

- [ADR 0015](0015-universal-peripheral-plugin-platform.md)：证据驱动的全外设通用插件平台
- [ADR 0016](0016-decoupled-macro-ir-and-execution-backends.md)：设备与宏解耦架构、统一 Macro IR 与三层执行后端
