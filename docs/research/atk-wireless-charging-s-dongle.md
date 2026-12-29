# ATK Wireless Charging-S dongle（373B:1342）与 Compx 鼠标协议调研

取证日期 2026-12-25，环境为 Windows 11 x64（本地只读分析，未向鼠标或接收器发送任何写入/探测报告）。本文基于本机已安装的 `ATK HUB 3.2.37` 只读静态资源分析，结合 `#22` 的本机只读 `rigpanel-cli hid list` 描述符观测及公开开源资料（`Fan4Metal/mouse_tray`）交叉核对，形成后续 Manifest v4（`#46`）与任务栏电量浮窗（`#44`）的设计输入。

> [!IMPORTANT]
> 本次调研**严格只读**：未执行任何 HID `WriteFile`/`ReadFile`/`Feature` 探测，未运行、修改或停止 `ATK HUB` 及其后台服务，未复制任何厂商二进制或专有资产入仓。下文所有协议帧与能力范围均为 **静态逆向事实** 或 **公开资料交叉印证**；配对鼠标实机型号、回读保真度、Flash 掉电持久化与实际线速/时序均标记为**待实机授权验证**。

## 产品识别与多模 VID:PID

在 `ATK HUB 3.2.37` 的 `CompxDongleFilters` 设备表中，`373B:1342`（十进制 `vendorId: 14139, productId: 4930`）明确识别为 **`ATK Wireless Charging-S dongle`**，即带 LCD 屏幕与无线充电底座功能的 Compx/Nordic 无线接收器（非单一鼠标本体）：

| 项 | 值（静态证据） | 备注 |
| --- | --- | --- |
| VID:PID | `373B:1342`（`14139:4930`） | `0x373B` 为 Compx / ATK 系列常见 VID；接收器条目 `receiver: true` |
| 型号名 | `ATK Wireless Charging-S dongle` | `firmwareMark: "dongle"` |
| WebHID 过滤标识 | `usagePage: 0xFF04 (65284)`, `usage: 0x0002` | 见下文 Windows 多集合歧义分析 |
| 屏幕特征 | `deviceFeatures: { ScreenImageUpload: true }` | `screenImage: { lcdType: 1, bootSlot: 3, sleepSlot: 4 }` |
| 方案商 / 控制器 | `COMPX`（`rs` 继承 `es`） | 与 `static/filter-4e8J6azG.js`（`0xFF05:0x0001` 另一 NK 分支）不同 |

### 同系邻近 PID 与多模表情况（仅作静态参考）

`filter-BBP-ukXM.js` 的 `CompxNormalFilters` 与 `CompxDongleFilters` 共收录 `179` 条 `0x373B` 条目（含 `31` 条 `receiver: true`），其中与 `0x1342`（`4930`）相邻或同属无线充电系列的条目如下：

| VID:PID（十进制） | 类型 | 名称 | `mouseCidMid` / 关键字段 | 与 `373B:1342` 的关系 |
| --- | --- | --- | --- | --- |
| `373B:12C6`（`14139:4806`） | 鼠标 | `ATK A9 Wireless Charging` | `1,71` / `PAW3955MASTER` / `upgradeTogether: true` | 同系无线充电鼠标；**未静态绑定 `4930`** |
| `373B:12DA`（`14139:4826`） | 接收器 | `ATK Wireless Charging dongle` | 无 `ScreenImageUpload` | 无屏前代/兄弟充电接收器 |
| `373B:1340`（`14139:4928`） | 鼠标 | `ATK A9 MAG` | `2,134` / `PAW3955MASTER` / `upgradeTogether: true` | 相邻 PID；**未静态绑定 `4930`** |
| `373B:1341`（`14139:4929`） | 鼠标 | `ATK X1 MAG` | `2,135` / `PAW3955MASTER` / `upgradeTogether: true` | 相邻 PID；**未静态绑定 `4930`** |
| `373B:1342`（`14139:4930`） | 接收器 | `ATK Wireless Charging-S dongle` | `ScreenImageUpload: true` / `lcdType: 1` | 本机实测枚举到的接收器 |

- **当前实际配对鼠标型号未核实**：`ATK HUB` 静态表不将 `4930` 硬绑定至某一鼠标 PID，而是在运行时通过 `0x08` 控制通道发送 `GetMouseCIDMID`（操作码 `0x10`），以回报的 `(cid, mid)` 索引 `CompxFiltersCustomMap["cid,mid"]` 动态识别鼠标型号与传感器参数。
- **连接模式枚举与 BLE 缺失**：`keymap-i18n-keys` 定义的 `connectType` 枚举覆盖 `dongle1K(0)`、`dongle4K(1)`、`wired1K(2)`、`wired8K(3)`、`dongle2K(4)`、`dongle8K(5)`、`wired2K(6)`、`wired4K(7)`、`nearlink(8)`；`filter-BBP-ukXM.js` 设备表中**未收录任何 BLE VID:PID**（BLE 模式若存在，不经由该 Compx USB HID 表驱动）。
- **其他相关接收器**：表中同时存在 `ATK Mouse 1K/8K Dongle`、`Wireless mouse 8k dongle-H/L/M`、`NANO dongle`、`TOWER dongle` 等（均为 `0xFF04:0x0002` 过滤、`receiver: true`）；部分条目带 `is54H20: true`、`singleRgb: true`、`noDongleRGB: true`、`upgradeTogether: true`。另一只本机实测接收器 `373B:11D8`（`Wireless mouse 8k dongle-H`，`singleRgb: true`、`is54H20: true`、无 LCD `0x0D` 通道且 `IF1/FF02:0002` 唯一，本机配对鼠标已确认为 `ATK F1 EXTREME 2.0` / `373B:11E3` / `PAW3950Ultra`）已另立专项调研，见 [atk-wireless-mouse-8k-dongle-h.md](atk-wireless-mouse-8k-dongle-h.md)。另有 `13652`（`0x3554`）的 `49` 条旧系/恢复模式条目（含 `16` 条 `0xFF02:0x0002` 恢复模式）。

## Windows 只读 HID 集合与歧义消解

据 `#22` 的只读 `rigpanel-cli hid list`（`desired_access=0, share=0`）观测及 `#63`（`hid-tool`）补充的 Feature 描述符只读枚举，`373B:1342` 在 Windows 上共暴露 `9` 个可读顶级集合（另 `IF0` 标准鼠标集合未出现在可读列表，推测位于 `4` 个系统独占打开失败句柄之中，**未核实**）：

| Conn / IF | UsagePage:Usage | Input (B / IDs) | Output (B / IDs) | `ATK HUB 3.2.37` 中的角色与证据状态 |
| --- | --- | --- | --- | --- |
| `usb/1` | **`FF02:0002`** | **`17` / `[08]`** | **`17` / `[08]`** | **主控制与遥测通道**（已证实）：`es.transferForResult(..., 8)` 读写 `16 B` 负载 + `1 B` Report ID `0x08` = `17 B`；承载全部鼠标/接收器配置、电量、配对、宏与 `0x0A` 状态通知。 |
| `usb/1` | **`FF02:0002`** | **`42` / `[0D]`** | **`42` / `[0D]`** | **接收器 LCD 屏幕传图通道**（已证实）：`Xt` / `$t` 读写 `41 B` 负载 + `1 B` Report ID `0x0D` = `42 B`；仅用于 `320×172` RGB565 开机/休眠槽位读写。 |
| `usb/1` | `FF04:0002` | `0` | `0` | **WebHID 过滤器标记 / 仅 Feature 集合**（描述符已证实，`Feature=8 B, ID=[0x06], ids_complete=true`，见 `#63`）：`CompxDongleFilters` 与 `CompxNormalFilters` 均以 `usagePage: 0xFF04, usage: 0x0002` 作为 `navigator.hid.requestDevice` 过滤键；但 `rs` 控制器常规控制完全不调用 `sendFeatureReport`/`receiveFeatureReport`（仅未启用的 `ts` 基类含 `synchronous` 回退分支）。其 `Feature` 报告协议载荷与用途仍**未核实**，严禁试写。 |
| `usb/1` | `FF06:0002` | `49` / `[09]` | `49` / `[09]` | **未知 / 未使用**（静态无引用）：遍历 `resources/app.asar` 与 `resources/main/app.asar` 全部 JS 未检出 `65286`、`0xFF06`、`reportId === 9` 或 `48/49` 字节校验。角色**未核实**，严禁试写。 |
| `usb/1` | `FF03:0000` | `8` / `[02]` | `0` | **单向未知集合**（静态无引用）：未在 `filter-BBP-ukXM.js` 检出 `65283` / `0xFF03` 或 `ID 0x02` 处理逻辑。严禁试写。 |
| `usb/1` | `FF05:0000` | `8` / `[10]` | `0` | **单向未知集合**（静态无引用）：注：`filter-4e8J6azG.js` 使用的 `0xFF05:0x0001` 属于其他 NK 设备/显示器分支，与本集合 `0xFF05:0x0000`（`8 B / ID 0x10`）无静态关联。严禁试写。 |
| `usb/1` | `0001:0080` | `2` / `[03]` | `0` | 标准系统控制（单向，OS 管理）。 |
| `usb/1` | `000C:0001` | `3` / `[05]` | `0` | 标准消费类控制（单向，OS 管理）。 |
| `usb/2` | `0001:0006` | `9` / `[00]` | `2` / `[00]` | 标准无编号 HID 键盘接口（供板载快捷键/宏输出，严禁设备插件接管）。 |

### `IF1` 双 `0xFF02:0002` 集合的歧义消解机制

`ATK HUB 3.2.37`（WebHID）依靠 **Report ID `0x0D`（13）** 明确隔离两条同 `(IF=1, UsagePage=0xFF02, Usage=0x0002)` 集合：

1. **屏幕通道 `Xt.withSession()`**：遍历 `device.collections`（并在找不到时通过 `navigator.hid.getDevices()` 筛选同 VID/PID 的设备），要求集合同时包含 `outputReports` 中的 `reportId === 13` **且** `inputReports` 中的 `reportId === 13`；发送调用 `sendReport(13, frame.slice(1))`，接收监听严格判定 `e.reportId === 13 && e.data.byteLength === 41`（含 Report ID 合计 `42 B`）。
2. **主控通道 `es.inputReportListener()`**：明确执行 `if (13 !== e.reportId) super.inputReportListener(e)`，直接忽略 `0x0D` 报告，其余报告进入 `handleInputReport` 并按首负载字节 `data[0]`（命令 ID）分发；发送侧固定调用 `transferForResultAsync(payload16, 8)`（Report ID `0x08`，合计 `17 B`）。
3. **WebHID 与原生 Win32 的关键差异**：Chromium WebHID 会把同属 `MI_01` 接口的集合合并展示于 `HIDDevice.collections` 之下；而原生 Win32 `SetupDi` / `CreateFile` 会为两条 `0xFF02:0002` 暴露**两个独立 TLC 句柄**。因此 RigPanel 原生层**绝不能**仅按 `(interface, usage_page, usage)` 匹配集合，也**不能**照搬 `reportId !== 13` 的宽泛接收逻辑——必须按 `(interface, usage_page, usage, input_report_ids, output_report_ids, input_bytes, output_bytes)` 精确区分 `0x08 / 17 B` 与 `0x0D / 42 B`，且仅在需要传图时打开 `0x0D` 集合。

## 协议帧格式、校验与时序

### 1. 主控制与遥测通道（`0xFF02:0x0002`，Report ID `0x08`，17 字节）

每帧在 Windows 总线上共 `17` 字节（`1 B` Report ID `0x08` + `16 B` `Ge` 载荷）：

| 含 ID 偏移 | 载荷偏移 | 字段 | 大小 / 端序 | 说明 |
| --- | --- | --- | --- | --- |
| `0` | — | `reportId` | `1 B` | 固定 `0x08` |
| `1` | `0` | `commandId` | `1 B` | 请求/响应操作码（响应原样回显，匹配 `pendingTransfers`） |
| `2` | `1` | `commandStatus` | `1 B` | 状态码：`0x00=Success`, `0x01=Fail`, `0x02=EEPROMError`, `0xFF=NotSupport` |
| `3..4` | `2..3` | `eepromAddress` | `2 B` **大端** | `DataView.getUint16(2)`（无 `littleEndian` 标志），供 `0x07`/`0x08` 访问 |
| `5` | `4` | `dataValidLen` | `1 B` | 有效载荷长度（`0..10`） |
| `6..15` | `5..14` | `data[0..9]` | `10 B` | 命令数据区（`baseOffset = 5`）；各字段端序**不统一**，见下表 |
| `16` | `15` | `checkSum` | `1 B` | `(0x55 - (0x08 + sum(payload[0..14]))) & 0xFF`，即全部 17 字节求和模 `256` 等于 `0x55` |

> [!NOTE]
> **公开资料交叉印证**：`Fan4Metal/mouse_tray`（`nordic52.py`）对 `0x373B` / `0xFF02:0x0002` Nordic 52840 系列的记录同样为双向 `17 B`、首字节 Report ID `0x08`、校验和模 `256` 等于 `0x55`、子命令 `0x04` 读取电量与充电状态，与上述静态代码完全吻合。

#### 主要操作码（`Pe` 枚举）

| 操作码 | 名称 | 方向 / 用途与载荷要点 |
| --- | --- | --- |
| `0x01` | `DownLoadData` | 下发 4 字节随机挑战，读回 `cid`（`+4`）、`mid`（`+5`）、`deviceType`（`+6`，即连接模式枚举） |
| `0x02` | `DownLoadDriverStatus` | 枚举保留（`rs` 中未调用） |
| `0x03` | `GetWirelessMouseOnline` | 查在线状态：`mouseStatus`（`+0`，`1`=在线）、`rfId3..rfId1`（`+1..+3`）；超时预算 `300 ms` |
| `0x04` | `GetBatteryLevel` | `batteryLevel`（`+0`，0–100%）、`batteryCharge`（`+1`，`0=discharging`, `1=charging`）、`batteryVoltage`（`+2..+3`，**大端** `uint16`） |
| `0x05` | `SetWirelessDonglePair` | 接收器发起配对：`dataValidLen=2`，载荷 `(cid, mid)` |
| `0x06` | `GetWirelessDonglePairResult` | 查配对进度：`pairStatus`（`+0`）、`pairLeftTime`（`+1`，剩余秒数） |
| `0x07` | `SetEEPROM` | 写入鼠标 EEPROM（单帧最多 `10 B` 有效载荷） |
| `0x08` | `GetEEPROM` | 读取鼠标 EEPROM（单帧最多 `10 B` 有效载荷） |
| `0x09` | `RestoreFactory` | 恢复出厂（随后 `resetDevice()` 会再执行 `_resetMacro()` 清空全部 `16` 个宏槽位） |
| `0x0A` | `ReportMouseStatus` | **设备主动上报**（无请求触发）：`+0` 位掩码（见下节） |
| `0x0D` | `EnterUSBUpgradeMode` | 进入固件升级模式（本调研范围外，不实施） |
| `0x0E` / `0x0F` | `GetCurrentConfig` / `SetCurrentConfig` | 读取/切换板载配置文件编号 |
| `0x10` | `GetMouseCIDMID` | 读 `cid`（`+0`）、`mid`（`+1`）、`uniqueId`（`+6..+9`，4 字节，构成设备唯一标识） |
| `0x12` | `GetMouseVersion` | 读鼠标固件版本（`+0`.`+1` 十六进制格式）与能力位（`+2`，bit 0 = `TURN_AROUND_AND_FPS13K`） |
| `0x13` | `DongleExitPair` | 枚举定义退出配对，但 `rs.exitPairing()` 实现为空操作直接返回成功 |
| `0x14` / `0x15` | `Set4KRGBMode` / `Get4KRGBMode` | 简版接收器灯效模式（`singleRgb`：`0=Off, 1=ConnectReportRate, 2=BatteryLight, 3=LowBatteryLight`） |
| `0x16` / `0x17` | `SetFarDistanceMode` / `GetFarDistanceMode` | 远距离无线模式 |
| `0x18` / `0x19` | `SetDongleLightMode` / `GetDongleLightMode` | 接收器 RGB 模式/颜色/速度/亮度/休眠（`0→1min, 1→5min, 2→10min`） |
| `0x1D` | `GetDongleVersion` | 读接收器固件版本（`+0`.`+1` 十六进制格式） |
| `0x5A` / `0x5B` | `ReportMouseUpgradeErrorStatus` / `Status` | 固件升级事件上报（`SIZE=3, baseOffset=2`） |

#### EEPROM 记录级补码校验

除整帧尾部 `checkSum` 外，鼠标 EEPROM 中每项字段还携带独立的 **85 补码校验字节**（`crc = (0x55 - sum(record_bytes)) & 0xFF`，非标准 CRC-8/16）：
- 单字节字段（`reportRate`、`maxDpi`、`currentDpi`、`bhop`、`buttonOperationMode`、`silentHeight`、`stabilizationTime`、`motionSync`、`closeLedTime`、`linearCorrection`、`rippleControl`、`sensorSleepEnabled`、`sensorSleepTime`、`sensorModel`、`leftDebounce`、`rightDebounce`、`angle`、`angleSwitch`、`rollingDelay` 等）：紧随 1 字节 `0x55 - value`。
- 多字节记录：`dpi`（3B+1B）、`dpiColor`（3B+1B）、`button`（3B+1B）、`paw3955Dpi`（5B+1B）、`dynamicSensitivityPoints`（3B+1B）、`turnAround`（4B+1B，**小端** `uint16`）、`decorationLight`（6B+1B）、`keyShortcuts` 与 `macro`（`[count, ...entries]` + 1B）。

#### 帧间间隔、超时与重试

- **顺序单请求模型**：`es` 继承 `base-hid-device`，按 `commandId`（`payload[0]`）匹配回包，`TIMEOUT_MS = 3000 ms`、`MAX_RETRIES = 3`；`GetWirelessMouseOnline`（`0x03`）收紧为 `deadline = +300 ms` 且不重试。
- **任务级节流**：`_runTasksWithProgress` 在全量读取 `getDeviceData` 中使用 `delayMs = 10 ms`，在批量写入 `setCustomConfig` 中使用 `delayMs = 50 ms`；单次 `setMacro` / `setMouseDpiValues` 内部循环直接 `await transferForResult` 逐帧等待设备回包后再发下一帧（无额外固定帧间 `sleep`）。

### 2. 电量主动上报（`on_report`）与轮询机制

这是一个对 `#44` 至关重要的静态核查发现：

- 协议层 `Qe`（`ReportMouseStatus`，`commandId = 0x0A`）的位掩码**确实定义了电量变更位**：bit 0 `dpi`（`0x01`）、bit 1 `report`（`0x02`）、bit 2 `configFile`（`0x04`）、bit 3 `dpiIndicatorLight`（`0x08`）、bit 4 `logoIndicatorLight`（`0x10`）、bit 5 `lampWithIndicatorLight`（`0x20`）、**bit 6 `batteryLevel`（`0x40`）**。
- **但 `ATK HUB 3.2.37` 的 `es.handleInputReport` 并未派发电量事件**：代码中只检查并转发 `a.dpi`、`a.report`、`a.configFile` 三项，忽略了 `a.batteryLevel`！即使 `bootstrap` 注册了 `data-reporting` 的 `xn.Battery` 分支（触发后也会再调用一次 `getMouseInfo()` 主动查 `0x04`），`es` 层并未触发它。
- **实际电量刷新机制是受限轮询**：主进程 `shouldRefreshBattery` 检查「鼠标光标是否发生移动」**且**距上次刷新至少 `60_000 ms`（`60 s`）后，才向渲染进程发送 `tray-tooltip:refresh` 调用 `getMouseInfo()`（先发 `0x01`，再发 `0x04` 读电量/充电态/电压）。
- **结论与待核实项**：接收器固件是否真的会在电量变化时主动推送 `0x0A`（bit 6 置位），或推送频率如何，在只读条件下**未核实**；在完成授权实机抓包前，不能假设该设备具备可靠的 `batteryLevel` 主动推送。

### 3. 接收器 LCD 屏幕通道（`0xFF02:0x0002`，Report ID `0x0D`，42 字节）

仅针对 `ScreenImageUpload: true` 的接收器（如 `373B:1342`），固定 `320×172` RGB565（`110_080 B`）：
- 帧格式：`byte[0] = 0x0D`、`byte[1] = cmd`、`byte[2] = 0x27`（读取信息 `0x0E` 响应允许 `0x28`）、`byte[41] = (0x55 - sum(byte[0..40])) & 0xFF`；多字节地址/尺寸字段为**大端**。
- 关键命令：`0x0E`（查询屏幕宽高与属性）、`0x36`（读槽位起始 Flash 地址表，8 槽位 × 4B，须 `4096 B` 对齐且校验不重叠）、`0x30`（Flash 回读，每帧最多 `32 B`，超时 `500 ms`，最多重试 `3` 次）、`0x09`（准备上传/擦除，`lcdType=1`、`slot=3/4`，超时 `15 s`）、`0x0A`（分块写入 `32 B`，`byte[4] = len | (isLast ? 0x80 : 0)`，超时 `200 ms`，配合 `1 ms` 节流，最多重试 `5` 次）。

### 4. 1-to-N 与配对语义

`0x08` 帧头**不存在目标子设备槽位或索引字节**。配对流程由 `SetWirelessDonglePair`（`0x05`，携带 `cid, mid`）、`GetWirelessDonglePairResult`（`0x06`）与 `GetWirelessMouseOnline`（`0x03`，返回 `mouseStatus` 与 3 字节 `rfId`）构成，属于典型的 **1-to-1 活跃配对接收器**（当前同一时刻只映射一只在线鼠标，动态型号由 `0x10` `cid, mid, uniqueId` 决定）。注：`uniqueId` 属设备级唯一标识，严禁写入公开证据或提交仓库。

## 能力、范围与板载数据格式

### 鼠标性能与传感器参数

| 能力 | EEPROM 地址（十进制） | 协议编码与范围（静态证据） | 备注 |
| --- | --- | --- | --- |
| 轮询率（`reportRate`） | `0`（+CRC `1`） | 位值：`125Hz=8, 250Hz=4, 500Hz=2, 1000Hz=1, 2000Hz=16, 4000Hz=32, 8000Hz=64` | 实际可用挡位受鼠标/接收器型号与有线/无线模式约束 |
| DPI 挡位与当前挡 | `maxDpi=2`, `currentDpi=4`（各+CRC） | UI 最多 **8 挡**（`dpi1..dpi8`） | 经典传感器按成对 `8 B` 写（`12, 20, 28, 36`）；`PAW3955MASTER` 单挡 `6 B`（`6912..6954`） |
| DPI 范围与 X/Y 独立 | 见上 | 按传感器不同：`PAW3320` 200–4000、`PAW3311` 200–15000、`PAW3315` 200–16000、`PAW3395SE` 200–18000、`CORE26K` 50–26000（步进 50）、`PAW3395/Ultra` 100–30000（步进 50）、`PAW3950/DM` 50–36000（步进 50）、`PAW3950Ultra` 10–42000（分段步进 10/50/100）、`PAW3955MASTER` 1–50000（分段步进 1/2） | X/Y 独立支持 `PAW3395` 及以上 6 款传感器 |
| DPI 指示灯颜色 | `44, 52, 60, 68`（各 8B） | 每挡 `R, G, B, crc`（4 B × 8 挡） | — |
| 静默高度（LOD） | `10`（+CRC `11`） | `1 = 1mm`, `2 = 2mm`, `3 = 0.7mm` | `0.7mm` 仅对 `PAW3950`/`PAW3950DM` 等部分传感器开放 |
| 按键防抖（`stabilizationTime`） | `169`（+CRC `170`） | UI 选项：`0, 1, 2, 4, 8, 15, 20 ms`（部分机型从 `1 ms` 起） | 另支持 `fastTriggerDebounce`（地址 `6988`，左右独立 `0..20 ms`，默认 `1 ms`） |
| Motion Sync | `171`（+CRC `172`） | `0/1` | — |
| 直线修正（Angle Snap） | `175`（+CRC `176`） | `0/1` | `linearCorrection` |
| 波纹修正（Ripple Control） | `177`（+CRC `178`） | `0/1` | `rippleControl` |
| 休眠时间（`closeLedTime` / `sensorSleep`） | `173`（+CRC `174`）及 `181..184` | 协议单位 **`10 s`/格**（`raw * 10` 秒）；UI 选项：`30s, 1m, 2m, 3m, 5m, 20m, 25m, 30m` | `setMouseSleepTime` 同时写 `dt`（`173`）与 `gt`（`181..184`） |
| 传感器性能模式（`sensorModel`） | `185`（+CRC `186`） | `Base(0)`, `Athletics(1)`, `AthleticsMax(2)`, `AthleticsMax13K(3)` | 需结合固件版本与 `TURN_AROUND_AND_FPS13K` 能力位 |
| 传感器旋转角度（`angle`） | `189`（4B：`angle, crc, enable, crc`） | UI 范围 **`-30°..+30°`**，步进 `1°` | 编码映射待实机复核（UI 读取时 `>30` 转负角） |
| 滚动延迟（`rollingDelay`） | `227`（+CRC） | `uint8` | UI 范围待实机复核 |
| BHOP 跳延迟 / 按键开关 | `6`（+CRC `7`）/ `8`（+CRC `9`） | `bhop` 以 `10 ms`/格编码；`buttonOperationMode` bit 0/1 为左右快速触发，bit 7 为 DPI 切换开关 | 受型号 `cid,mid` 与固件版本门控 |
| 远距离模式 | 命令 `0x16`/`0x17` | `0/1` | 非 EEPROM `0x07`/`0x08` 路径 |
| 一键转身（`turnAround`） | `195`（5B，小端 `uint16`） | `direction ∈ {0,1}`, `count ∈ [100, 6000]`, `duration ∈ [100, 1000]` | 需能力位支持且按键唯一绑定 |
| 传感器中心点（V1/V2） | `6984` / `6992` | `[-100, 100]` | V2 使用有符号 `int8` X/Y |
| 动态灵敏度（`PAW3955MASTER`） | `6960`（开关/模式）, `6964`（20B 控制点） | 5 个控制点 × 4B（ratio `uint16` 小端，`10..600` 对应 `0.1..6.0×`；speed `0..250`） | 按 `5` 帧 × `4 B` 读写 |
| 灯光（DPI 灯 / 装饰灯 / 接收器灯） | `76` / `160` / 命令 `0x14,0x18` | DPI 灯（常亮/呼吸，3 档亮度/速度）；装饰灯（6B+CRC）；接收器灯（`singleRgb` 或完整 RGB） | 不同型号按 `deviceFeatures` 裁剪 |

### 按键重映射与 `CanonicalInputId` 映射建议

`rs` 默认映射 `6` 个物理按键（`Re.Address` 预留 `key0..key15` 共 `16` 个槽位，每槽位 `4 B` = `[keyClass, val1, val2, crc]`）：

| 索引 | EEPROM 地址 | `ATK` 逻辑名 | 默认 `[class, val1, val2]` | 对应 `CanonicalInputId`（`#46` 草案） |
| --- | --- | --- | --- | --- |
| `0` | `96` | `left` | `[1, 1, 0]` | `mouse_left` |
| `1` | `100` | `right` | `[1, 2, 0]` | `mouse_right` |
| `2` | `104` | `center` | `[1, 4, 0]` | `mouse_middle` |
| `3` | `108` | `side1` | `[1, 8, 0]` | `mouse_back` |
| `4` | `112` | `side2` | `[1, 16, 0]` | `mouse_forward` |
| `5` | `116` | `bottom` | `[2, 1, 0]`（DPI Cycle） | `mouse_aux:0`（DPI 切换底键） |

`ButtonKeyClass` 支持 `Close(0)`、`Mouse(1)`、`Dpi(2)`、`RollSideToSide(3)`、`FirepowerKey(4)`、`ShortcutKey(5)`、`Macro(6)`、`ReportRate(7)`、`Chandeliers(8)`、`ConfigFile(9)`、`DpiLock(10)`、`Wheel(11)`、`TurnAround(12)`。
其中 `ShortcutKey` 存储在 `keyShortcuts0..5`（`256..416`，步距 `32 B`，最多 `6` 条 `3 B` `Le` 动作 + count + crc = `20 B`，分 **2 帧 × `10 B`** 读写）。

### 板载宏格式与容量限制

- **槽位与地址**：`Re.Address` 预留 `macro0..macro15` 共 **`16` 槽位**（基址 `768 = 0x0300`，槽位步距 **`384 B`**），`getMacro()` / `setMacro()` 当前只读写 `macro0..macro11`（**`12` 槽位**），而 `_resetMacro()` 会清空全部 `16` 个槽位。
- **槽位布局**：前 `31 B` 固定头（`[8, 2×8, 255×22]`）→ 偏移 `+31` 为 `macroCount`（`getMacro` 校验 `1 <= count <= 70`）→ `macroCount` 条 **`5 B` `_e` 动作** → 尾部 `1 B` 校验和 `(0x55 - sum([count, ...entries])) & 0xFF`。`31 + 1 + 70×5 + 1 = 383 B ≤ 384 B`。
- **动作原语（`_e`，5 B）**：
  - `byte 0`：高 2 位状态（`0x80=Down`, `0x40=Up`, `0x00=Scroll`），低 3 位键类型（`0=Modify` 位掩码, `1=GeneralKey` HID `0x07`, `2=MediaKey`, `3=PowerKey`, `4=MouseKey`, `5=MoveXY`, `6=Scroll`）；
  - `byte 1..2`：`value1`, `value2`（滚轮动作在 `setMacro` 中会拆为 **2 条** `_e` 记录）；
  - `byte 3..4`：`delay`（**大端 `uint16`**，`0..65535 ms`；因 `mouse-skins` 中 `d={}` 为空，非末步最小延时 `>= 1 ms`，末步可为 `0` 或 `1 ms`）。
- **触发播放模式（`button.val2`）**：`StopImmediately(254)`、`RepeatUntilNextKeyPress(253)`、`RepeatUntilNextAnyKeyPress(255)`，或固定循环次数（`n - 3`）。
- **分块帧数**：`SetEEPROM` / `GetEEPROM` 单帧最大 `10 B`；读取满载 `70` 步宏需 `1`（读长度）+ `35`（`350/10`）= **`36` 帧**；写入满载宏需 `ceil(383 / 10) = ` **`39` 帧**（注意 `setMacro` 代码以 `h.byteLength / 10` 为循环边界且未显式向上补零对齐，最后一帧实际切片长度为 `3 B`）。

## 读回语义与 Flash 持久化（静态事实 vs 待实测）

| 维系项 | 静态分析结论（`ATK HUB 3.2.37`） | 实机待验证项 |
| --- | --- | --- |
| 标量与 DPI/按键读回 | 均有对应 `GetEEPROM`（`0x08`）或查询命令可逐字段读回；带 `0x55 - sum` 补码校验 | 写入后立即读回是否总反映最新值、是否需写后延迟，以及 `0x00` vs `0x02 EEPROMError` 的真实触发条件 |
| 板载宏读回 | `getMacro` 可读回完整 `macroCount` 与全部 `5 B` `_e` 步；但**滚轮拆双帧、末步/最小延时补 `1 ms`、未保存宏名（名称存浏览器 `localStorage`）** | 属于**规范化回读**（`Normalized`）候选：需实机验证写入→读回是否逐字段等价、断电后是否保留 |
| Flash 持久化 | 写入经 `SetEEPROM`（`0x07`）逐块下发，无独立 `COMMIT_TO_FLASH` 命令；`ATK HUB` 依赖 `0x07` 应答即视为完成 | 掉电/拔插 10 秒后各项设置、按键、宏、配置文件是否完整保留 |
| 接收器睡眠 / 离线 | `GetWirelessMouseOnline`（`0x03`）返回在线态与 `rfId`；鼠标休眠时无线读写可能超时或返回旧值 | 休眠/唤醒瞬态下 `0x04` 电量、`0x03` 在线态与 `0x0A` 推送行为 |
| LCD 屏幕通道 | `0x09`（准备/擦除，超时 `15 s`）+ `0x0A`（`32 B` 分块）+ `0x30`（回读） | 跨出核心鼠键控制范围，当前不纳入首批插件必需能力 |

## 证据位置锚点

所有文件均为本机 `ATK HUB` 安装目录内的相对路径（**不含用户路径**）；偏移量为 `0` 起始 UTF-8 字节偏移。

| 相对文件（含容器） | 字节大小 | SHA-256 | 关键符号 / 字节偏移 |
| --- | --- | --- | --- |
| `resources/app.asar` | — | `a0302fba3b35845f08ce2cbdbce6e5bac64ce848b0b7846188be0a841513fc08` | 应用主进程 ASAR 容器 |
| `resources/app.asar::dist-electron/main/index.js` | `2,607,518` | `c1a3844abe2753064965d8014a994fab923e7b222fca523f4edc0da4d2fd623d` | `shouldRefreshBattery` @ `2561758`（`60 s` + 光标移动门控） |
| `resources/main/app.asar` | — | `6def5d4f521c557ed15fde4f0c5cb077540257f7ea9da64b88a7cccc6d4f1583` | 前端渲染 ASAR 容器 |
| `resources/main/app.asar::static/filter-BBP-ukXM.js` | `159,777` | `5f8ef418e1b12c02147bf4c3584c1b473a1735468c00d9199cf652831ff2e2df` | `Pe` @ `14420`；`Re.Address` @ `15833`；`Re.ReportRate` @ `20284`；`Re.ButtonKeyClass` @ `20588`；`Ge`（16B+`0x55`）@ `30919`；`Xe`（电量）@ `32040`；`ze`（CID/MID）@ `32748`；`Qe`（`0x0A`）@ `36460`；`tt` @ `37650`；`st`（LOD）@ `39529`；`it`/`ot`（DPI）@ `41127`/`41787`；`dt`（防抖/Sync/休眠/修正）@ `45137`；`lt`/`ct`/`ht`（按键/快捷/宏）@ `47413`/`48529`/`49111`；`Ft`/`Kt`/`Bt`（在线/配对）@ `64082`/`64421`/`64673`；`$t`/`Xt`（`0x0D` 42B 屏）@ `68008`/`68905`；`es`（`0x08` 忽略 `0x0D`）@ `75132`；`rs` @ `78711`；`getMacro`/`setMacro` @ `92987`/`94004`；PID `4806`/`4928`/`4929`/`4826`/`4930` @ `146800`/`147643`/`148050`/`158519`/`158654` |
| `resources/main/app.asar::static/base-hid-device-CX2GtNyE.js` | `6,854` | `2b42a2c0c655c2d49ac54532af3cccd4524666452a4c065f1c36ea305983b5a6` | `promiseRun` @ `5322`（互斥锁、超时、3 次重试） |
| `resources/main/app.asar::static/mouse-skins-C0tLjpjf.js` | `11,620` | `3ab6525bbc69ef0bbe6fd4c3261e68d974cb361b0cace51bf919a7f20d562a1b` | 传感器 DPI 表 @ `2409`；`d={}` 最小宏延时默认 `0` |
| `resources/main/app.asar::static/utils-d2hqrcpq.js` | `2,135` | `c849c8a577a401736dab146e770c94d2780b9a21f9e22c94373c3ccab0454f79` | `deviceFeatures` 枚举 @ `430` |
| `resources/main/app.asar::static/keymap-i18n-keys-DDqJBrlZ.js` | `5,115` | `987b94a06447e4ac7203325d5e0fbfc01a98cd23993a0dae6825e94f4a772c4e` | `connectType` @ `111`；`batteryCharge` @ `535` |
| `resources/main/app.asar::static/bootstrap-DDwZpgjO.js` | `139,473` | `d9c070f2a40f2ecefc9149fd96e511a3173646599bf15666c1d4fdcce1a33530` | `tray-battery:should-refresh` @ `112074`；`data-reporting` @ `122803` |
| `resources/main/app.asar::static/useDevice-DQmTSTNT.js` | `6,230,722` | `a9ca68fd06ef207c2c961e90f66bc1867521c75e331b2c4e9757c8934adee0ff` | UI 范围校验（防抖 `a8e`、休眠 `i8e`、LOD `1/2/3`、角度 `±30°`）及 `ScreenImageUpload`（`P4e`） |

公开交叉参考：[`Fan4Metal/mouse_tray`](https://github.com/Fan4Metal/mouse_tray)（`nordic52.py` 证实 `0x373B` / `0xFF02:0x0002`、`17 B`、ID `0x08`、`0x55` 求和校验及 `0x04` 电量查询）。

## 对 Manifest v4（`#46`）与任务栏电量（`#44`）的约束结论

### 对 `#46`（Manifest v4 / ADR 0015 & ADR 0016）的硬性输入

1. **五维集合匹配键（阻塞级）**：`373B:1342` 证明 `(interface, usage_page, usage)` **不唯一**（`IF1` 下同时存在 `0xFF02:0002` `17B/0x08` 与 `42B/0x0D`）。v4 `DirectHid` 集合白名单必须支持按 `(interface, usage_page, usage, input_bytes, output_bytes, feature_bytes, input_report_ids, output_report_ids)` 消歧，并允许单包按别名声明多条集合（主控 `0x08`、可选屏幕 `0x0D`）；`0xFF04:0x0002` 已由 `#63` 的零访问描述符枚举证实为 `Input=0 B, Output=0 B, Feature=8 B, ID=[0x06]`（`ids_complete=true`），但其协议载荷仍未核实，纳入白名单前需先取证。
2. **动态身份与接收器模型**：`373B:1342` 是 **1-to-1 活跃配对接收器**，同一 PID 会动态对应不同 `(cid, mid)` 鼠标型号（如 `PAW3955MASTER` 与 `PAW3395SE` 的 DPI 编码/上限完全不同）。Manifest v4 的 `LogicalDeviceId` 映射需支持「**接收器 VID:PID + 运行时只读探测 `(cid, mid)`**」二级识别（且保留 `PhysicalDeviceKey` 串行互斥与 `SessionBinding` 连接代次），避免写错 DPI 编码或误判能力。
3. **写计划预算必须放宽（`32` 帧 → 按能力分块）**：`0.2.0` 的 `SETTING_LIMIT = 32` 帧上限无法容纳该鼠标的**单槽满载 `70` 步板载宏**（写入需 `39` 帧、读取需 `36` 帧，更不用说 `320×172` 屏幕 `3440` 帧），验证了 ADR 0015 规划「按能力分级预算 / 分块提交」的必要性；同时须支持**混合端序编码助手**（帧头地址/电量电压/宏延时/屏幕地址为**大端**，而 `PAW3955`、`turnAround`、`dynamicSensitivityPoints` 为**小端**）以及 `0x55 - sum` 补码校验和。
4. **回读规则演进（`Normalized` 证据）**：`getMacro` 的滚轮双帧拆分、最小延时 `1 ms` 补齐以及缺失宏名，说明板载宏确实不能强行要求字节级未规范化的 `Exact` 比对，需为 v4 评估 `Normalized` 回读语义（仍保留逐字段校验，不取消读回）。
5. **输入面契约**：默认 `6` 键（`left/right/center/side1/side2/bottom`）可直接映射 `mouse_left/right/middle/back/forward` 与 `mouse_aux:0`；`key0..key15` 预留可扩展额外侧键，且标准键鼠热路径（`IF0` 鼠标、`IF2` `0001:0006` 键盘）严格保留给 OS，不被设备插件接管。
6. **严禁触碰未知集合**：`0xFF06:0002`（`49B/0x09`）、`0xFF03:0000`（`8B/0x02`）、`0xFF05:0000`（`8B/0x10`）在厂商客户端无静态引用，Manifest v4 评审与插件准入应拒绝无证据声明这些集合的写权限。

### 对 `#44`（Win11 任务栏电量浮窗 / ADR 0013）的硬性输入

1. **不可假设 `0x0A` 电量推送一定可靠**：虽然协议位图含 `batteryLevel (0x40)`，但 **`ATK HUB 3.2.37` 本身并不消费该推送位**，而是依赖「光标移动 + `60 s` 节流」主动轮询 `0x04`。这直接验证了 ADR 0013 的双轨设计：必须保留**显式低频自适应回退查询**（常规 `60 s` / 低电或充电态 `30 s` / 锁屏或休眠暂停），待授权实机核实 `0x0A` bit 6 后再启用 `on_report` 加速。
2. **离线与休眠防抖**：查询 `0x04` 前须结合 `GetWirelessMouseOnline`（`0x03`，`300 ms` 超时预算）判定在线态与 `rfId`；鼠标断开或休眠时立即撤下旧电量或标为休眠，**切勿**像 `ss.createBattery` 异常回退逻辑那样伪造默认 `100%`。
3. **充电态与电压信号**：`0x04` 原生返回 `batteryLevel (0..100)`、`batteryCharge (0/1)` 与 `batteryVoltage`（大端 `uint16`，物理单位待实机确认），足够支撑任务栏浮窗的百分比与充电图标；有线充电直连下需留意 `noShowPower` 策略差异，以实机为准。
4. **稳态开销**：配合按需持久 `rigpanel-worker`（`RGP3`），每 `60 s` 单次 `0x03` + `0x04` 仅 `2` 帧 `17 B` HID 往返，稳态 `CreateProcess = 0`、`FlushFileBuffers = 0`，满足 ADR 0013 资源边界。
