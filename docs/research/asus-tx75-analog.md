# ASUS TX75 Analog Gaming Keyboard（`0B05:1D6A`）WebHID 协议调研

取证日期 2026-12-25。华硕天选 TX75 磁轴键盘（内部型号代号 `r701` / `R701`，官方网页配置平台为 ASUS Gear Link，公开访问无登录或人机验证拦截）。本文仅记录型号级公开静态前端证据与本机只读 HID 描述符核对结论，**未执行任何设备写入、探针或抓包**。[Gear Link 中文入口](https://gearlink.asus.com.cn/zh-cn)

> [!NOTE]
> 本文所有协议帧、操作码、参数范围与读回逻辑均来自 Gear Link `1.00.20` 公开前端脚本的静态分析；物理设备上的实际写入确认、Flash 断电保留、无线接收器上报延迟及 `IF4` 用途均仍处于**待真机验证**状态，不能将静态 JS 证据等价为硬件实测通过。

## 型号与多模 VID:PID

在 Gear Link 的公开白名单 [hid-whitelist.json][wl] 与各型号 `manifest.json` 中，天选 TX75（`R701`）对应以下三个十进制 PID（统一厂商 ID `0x0B05` / `2821`）：

| 模式 / 清单标注 | USB VID:PID（十进制） | Gear Link `hidPattern` | `connectionType` | `SUPPORT_DEVICES` 注册与备注 |
| --- | --- | --- | --- | --- |
| 有线模式（`R701_USB`） | `0B05:1D68`（`2821:7528`） | `"1"`（`COMMON`） | `"USB"` | 已注册；`eventUsagePage=0xFFC0`，`controlUsagePage=0xFF00`，前端以 `controlReportId=0` 初始化 `WebHID-DeviceService`（待有线实物描述符核实）。 |
| 未注模式（`7529`） | `0B05:1D69`（`2821:7529`） | `"3"`（`NOT_DEFINED`） | 未声明 | 清单存在 `1.00.20` 包且 `caps` 与 TX75 相同，但其 `CYeLsnDg.js` 的 `SUPPORT_DEVICES` 未收录 `7529`，亦无 `R701_BT` / 蓝牙枚举项；**模式归属未验证**，不得臆断为蓝牙或升级口。 |
| 2.4G 无线接收器（`R701_WIRELESS`） | `0B05:1D6A`（`2821:7530`） | `"1"`（`COMMON`） | `"RF_MODE"` | 已注册；`controlUsagePage=0xFF00`、`controlUsage=1`、`eventUsagePage=0xFFC0`、`showDongleVersion=true`，前端以 `controlReportId=2` 初始化 `WebHID-DeviceService`（与本机只读描述符吻合）。 |

核对说明：
- 十进制 `7546` 实际为 `0x1D7A`（`ROG HARPE II EXTREME EDITION 20` 鼠标），`7534` 为 `0x1D6E`（`ROG KITHARA` 耳机），均与 TX75 无关；TX75 的 `0x1D6A` 对应十进制 **`7530`**。
- 前端同族代号还列出 `R702`（`7667`、`ASUS TX75 CORE GAMING KEYBOARD`）、`R703`（`7671`）与 `R704`（`7669`），各自使用独立子类，仅共用基类 `Rs`，本文结论不直接外推至这些型号。
- 三个 `R701` 清单均声明同一组磁轴物理默认值：`version: "1.00.20"`、`productNumber: "r701"`、`deviceType: "02"`（Keyboard）、`brandTheme: "asus"`、`hasSideLight: true`、`hasPowerInfo: true`、`isMagneticAxis: true`、`magKeyUnit: 0.01`。[7528 清单][m7528] · [7529 清单][m7529] · [7530 清单][m7530]

## Windows 只读 HID 控制集合与 WebHID 筛选

### WebHID 筛选规则

Gear Link 公开脚本 `devices-aWS6qY5a.js` 使用固定筛选策略：
- 仅请求 `vendorId = 0x0B05`（`2821`）及白名单 `productId`；
- 对键盘类（`deviceType = "02"`），控制集合候选为 `usage = 0x0001` 且 `usagePage ∈ {0xFF00, 0xFF01, 0xFF02}`（十进制 `65280–65282`），事件集合候选为 `usage = 0x0001` 且 `usagePage ∈ {0xFFC0, 0xFFC1, 0xFFC2}`（十进制 `65472–65474`）；
- `hidPattern = "1"`（`COMMON`）要求控制集合与事件集合数量相等并按枚举顺序配对为 `controlDevice` 与 `eventDevice`；
- 在 `SUPPORT_DEVICES` 中，`R701_WIRELESS`（`7530`）进一步限定 `controlUsagePage = 0xFF00`、`controlUsage = 1`、`eventUsagePage = 0xFFC0`。[核心筛选模块][devices-js] · [协议分块][c8-js]

### 本机只读 HID 描述符对照（`0B05:1D6A`）

依据板载只读审计 `#22`（`rigpanel-cli hid list`，零权限描述符句柄 `desired_access=0, share=0`，零报告 I/O）结果，本机 `0B05:1D6A` 枚举出以下集合（`IF1` 未出现在可读 HID 输出中）：

| USB 接口 | `UsagePage:Usage` | Input（字节 / ID） | Output（字节 / ID） | 方向特征 | Gear Link 静态映射与状态 |
| --- | --- | --- | --- | --- | --- |
| `IF0` | `0001:0006` | `9 B` / `[01]` | `2 B` / `[01]` | 双向 | 标准键盘 Boot/HID 集合（含灯指示），**OS 独占热路径，严禁插件接管**。 |
| `IF0` | `0001:0006` | `20 B` / `[02]` | `0` | 单向输入 | 标准全键无冲/扩展键输入，**OS 独占热路径**。 |
| `IF2` | `FF00:0001` | `64 B` / `[02]` | **`65 B`** / `[02]` | 双向（**非对称长度**） | **主控制集合**：对应 `controlUsagePage=0xFF00`、`controlUsage=1`、`controlReportId=2`。`sendReport(2, 64 B payload)` 在线缆/Win32 报告含 1 B Report ID 共 `65 B` 输出；输入报告为 `64 B`（含 1 B ID）。 |
| `IF2` | `FF01:0001` | `64 B` / `[03]` | `64 B` / `[03]` | 双向 | 在键盘通用候选页列表内，但 `R701_WIRELESS` 未选用；用途**未验证**，禁止盲写。 |
| `IF2` | `FF02:0001` | `64 B` / `[01]` | `64 B` / `[01]` | 双向 | 在键盘通用候选页列表内，且长度吻合 `controlReportId=1` 时的 `63 B` 负载（+1 B ID = `64 B`），但 `R701` 无 Omni 声明；用途**未验证**，禁止盲写。 |
| `IF3` | `0001:0080` | `2 B` / `[02]` | `0` | 单向输入 | 系统控制（电源/休眠）标准集合，OS 拥有。 |
| `IF3` | `000C:0001` | `4 B` / `[01]` | `0` | 单向输入 | Consumer 媒体键标准集合，OS 拥有。 |
| `IF3` | `FFC0:0001` | `21 B` / `[04]` | `0` | 单向输入 | **主事件推送集合**：对应 `eventUsagePage=0xFFC0`，承载电量、充电、连接态、档位、DKS/Mod-Tap 与按键行程等主动上报。 |
| `IF3` | `FFC1:0001` | `21 B` / `[05]` | `0` | 单向输入 | 位于通用事件候选页内，但 `R701_WIRELESS` 仅指定 `0xFFC0`；用途**未验证**。 |
| `IF3` | `FFC2:0001` | `21 B` / `[03]` | `0` | 单向输入 | 位于通用事件候选页内，但 `R701_WIRELESS` 仅指定 `0xFFC0`；用途**未验证**。 |
| `IF4` | `FF00:00FF` | `64 B` / `[05]` | **`65 B`** / `[05]` | 双向（**非对称长度**） | Gear Link 筛选要求 `usage = 0x0001`，不匹配 `0x00FF`；用途**未验证**，禁止盲写。 |

> [!WARNING]
> 本机 `0B05:1D6A` 存在两处关键描述符特征：（1）`IF2/FF00:0001` 与 `IF4/FF00:00FF` 同属 `UsagePage=0xFF00`，且均呈现 **Input `64 B` / Output `65 B` 非对称长度**，必须同时校验 `(interface, usage_page, usage, input_report_id, output_report_id, input_bytes, output_bytes)` 才能唯一锁定 `IF2/FF00:0001`；（2）`IF3/FFC0:0001` 为纯输入集合（`Output=0`），原生平台须支持独立的只读中断上报句柄。

## 协议帧格式与传输调度

Gear Link 内部为 TX75 提供两条独立通道：`c8-pjeHc.js` 中的 **`WebHID-DeviceService`（类 `Ge`）** 负责直接 WebHID 控制，而 `DTdjnPdc.js`（类 `ze`，本机端口 `8000–8099`）与 `MacroService-BhoiImWa.js`（本机端口 `8800–8820`）面向华硕本地伴生服务 WebSocket。**RigPanel 不依赖任何厂商本地服务**，以下协议分析聚焦纯 WebHID 路径。[协议分块][c8-js] · [本地服务分块][dt-js] · [宏服务分块][macro-js]

### 报告 ID、非对称长度与包头

- **初始化报告 ID 分配**：`ws.initialize` 按连接方式传入 `controlReportId`：常规 USB 为 `0`，Omni 接收器主通道为 `1`（子设备通过 `0xA0 0x00` 扫描返回各自的 `reportId` 与 `notifyReportId`），非 Omni 无线（含 `R701_WIRELESS` `0B05:1D6A`）为 **`2`**。
- **负载长度规则**：`makeCommand` / `makeCommand2` 按 `controlReportId === 1 ? 63 : 64` 分配 `Uint8Array`（WebHID `sendReport(reportId, payload)` 不在数组首字节重复放置 Report ID，因此 `controlReportId = 2` 时 Win32 实际写出 `1 + 64 = 65 B`，与 `#22` 的 `Output=65 B` 吻合；若连接类型为 `B.Bluetooth`，发送前进一步截断为 `20 B`）。
- **两种请求头布局**（小端序，未填充字节补 `0x00`）：
  - `makeCommand(cmd, key, index, payload)`：`[cmd, key, index_lo, index_hi, ...payload]`，或五参数重载 `[cmd, key, byte2, byte3, ...payload]`。
  - `makeCommand2(cmd, key, addrU32, payload)`：`[cmd, key, u32_b0, u32_b1, u32_b2, u32_b3, ...payload]`（用于大地址分片指令）。
- **校验和与错误帧**：常规控制指令（`0x12`、`0x25`、`0x50`、`0x51`、`0x80`、`0x71` 等）**无通用帧尾校验和**（仅高级灯效另设 `0x25 0x37` `verifyLayerChecksum`，OLED 图传另有批次校验和）。固件通用拒绝/失败标记为首两字节 **`0xFF 0xAA`**（单命令超时内部合成错误帧亦以 `0xFF 0xAA` 标识，`byte[3..5]` 均为 `0x03`；写异常合成 `0xFF`）。

### 响应匹配、队列、超时与分包节奏

- **串行单命令队列（`commandQueue`）**：严格一次一笔，`responseHandlers` 键为 `${reportId}_${cmdHex}_${keyHex}`。
  - 常规命令校验响应前两字节等于请求 `[cmd, key]`；部分 V2 读写命令额外指定 `matchBytePositions` 以防并发/乱序串包：
    - `Et = [4, 5]`（V2 按键读取：核对回显的 16 位固件键码）
    - `ti = [4, 5, 6, 7]`（`setActuation`、`setDeadZone` 写入确认）
    - `si = [2, 3]`（`setKeyTrigger` Normal / Toggle）
    - `by = [2, 3, 11]`（`setKeyTrigger` DKS）
    - `ni = [2, 3, 4]`（`setKeyTrigger` Mod-Tap）
  - **超时与重试**：`WRITE_TIMEOUT_MS = 10,000 ms`；单命令响应超时在 USB 模式为 `500 ms`，无线模式（`B.Wireless`，含 `0B05:1D6A`）为 **`1,000 ms`**；最多重试 `3` 次。
- **批命令队列（`batchCommandQueue`）**：`executeBatchCommand` 单批超时 `3,000 ms`（方法默认参数 `2,000 ms`），最多重试 `3` 次；逐帧 `await sendReportWithTimeout` 发送，若回应 `byte[6..7] == [0xFF, 0xAA]` 则标记整包需重送。
- **分包与帧间节流**：
  - RT 全局键列表（`0x51 0x5B` / `0x25 0x23`）与分键轮询率列表（`0x80 key+1`）：**每包最多 8 个键**（每个固件键码占 `u16` 小端 `2 B`）。
  - DKS 四段触发位置（`0x51 0x23`）：固定拆为 **4 帧**（`g = 1..4`）。
  - Mod-Tap（`0x51 0x24`）：Hold 与 Tap 拆为 **2 帧**（`0` / `1`）。
  - 彩虹/涟漪灯效与侧灯彩虹：拆为 **3 帧**（`index = 2, 1, 0`）。
  - 在另一通用控制器 `sendExclusiveBatch` 中支持 `packetPacing: { everyN, delayMs }`，但 `WebHID-DeviceService`（`Ge`）对 TX75 常规设置采用逐帧等待 `sendReport` 完成与命令队列应答，未硬编码固定 `20 ms` 间隔。

## 能力、参数范围与操作码

### 磁轴核心参数缩放规则

`preload` 与 `manifest.json` 共同声明 `magKeyUnit = 0.01`（`Scale = 100`，即 `1` 单位 = `0.01 mm`）：

| 参数 | 物理范围（mm） | 物理默认值（mm） | 协议整数范围（`u16`/`u8`） | 说明 |
| --- | --- | --- | --- | --- |
| 触发行程（Actuation Point, AP） | `0.10–3.40` | `2.00` | `10–340`（`u16` 小端） | 步进 `0.01 mm`；DKS `endingPoint` 在 `setKeyTrigger` 中硬编码为 `350`（`3.50 mm`）。 |
| 上/下死区（Top/Bottom Dead Zone, DZ） | `0.00–1.00` | `0.20` / `0.20` | `0–100`（`u8` 单字节） | **注意字节序**：写入与 V2 读回中 `bottom` 在 `top` 之前。 |
| Rapid Trigger（RT）灵敏度 / 按下 / 抬起 | `0.01–2.00` | `0.20` | `1–200`（`u16` 小端） | 支持统一灵敏度或独立 Press/Release，及 Continuous 连续触发标志。 |

### 控制操作码总表（`WebHID-DeviceService` 类 `Rs`）

`DzTwydab.js` 证实 TX75 界面优先调用 **`V2` 读取命令**（`getActuationV2`、`getDeadZoneV2`、`getKeyTriggerV2`、`getRapidTriggerPerKeySettingsV2`），均带 `Et = [4, 5]` 键码匹配以防回包错位。[行为编排分块][dz-js] · [协议分块][c8-js]

| 能力域 | 读取操作码 `(cmd, key)` | 写入操作码 `(cmd, key)` | 关键字段与选项 |
| --- | --- | --- | --- |
| 设备基础信息 / 固件 | `0x12, 0x00`（`BasicInfo`） | — | `b[4..7]` 有线固件版本；`b[8]` 档案数 `profileCount`；`b[9]` 当前灯效；`b[10]` 当前档案索引；`b[11..14]` 无线固件版本；`b[15]` 当前侧灯。无线读到 `b[8] === 0` 会重试。 |
| 电源 / 电量 / 休眠 | `0x12, 0x01`（`CurrentPower`） | `0x51, 0x38`（休眠时间） / `0x51, 0x39`（省电） / `0x51, 0x3A`（低电阈值） | 读回 `b[5]` 电量（%）、`b[6]` 休眠档位（`255`=永不；枚举含 `3/5/10` 分钟等）、`b[7]` 省电（`0`=关/`1`=关灯/`2`=降亮度）、`b[8]` 充电中（`1`）、`b[9]` 低电阈值（默认 `20%`）、`b[10]` 副电量。 |
| 触发行程（AP） | `0x25, 0xA4`（逐键 V2） / `0x25, 0xA5`（全局 V2）；V1 为 `0x04`/`0x05` | `0x51, 0x4F`（逐键） / `0x51, 0x50`（全局） | V2 返回 `r[7]<<8\|r[6]`（`0.01 mm`/单位）；写入带 `matchBytePositions = [4,5,6,7]`。 |
| 死区（DZ） | `0x25, 0xA9`（逐键 V2） / `0x25, 0xAA`（全局 V2）；V1 为 `0x09`/`0x0A` | `0x51, 0x59`（逐键） / `0x51, 0x58`（全局） | 写入负载 `[..., bottom, top]`；V2 读回 `key=r[5]<<8\|r[4]`、`bottom=r[6]`、`top=r[7]`；带 `matchBytePositions = [4,5,6,7]`。 |
| Rapid Trigger（RT） | `0x25, 0x00`（总开关）、`0x25, 0x22`（全局参数）、`0x25, 0x23`（全局键列表 8 键/包）、`0x25, 0xA6`（逐键 V2） | `0x51, 0x5C`（总开关）、`0x51, 0x5A`（全局参数）、`0x51, 0x5B`（全局键列表 8 键/包）、`0x51, 0x54`（逐键） | 逐键 V2：`indep=(o[3]<<8\|o[2])===1`、`press=o[7]<<8\|o[6]`、`release=o[9]<<8\|o[8]`、`continuous=o[10]===1`、`enable=o[11]===1`。写入 `0x51, 0x54` 时 `index = indep ? 1 : 0`。 |
| SpeedTap（SOCD） | `0x25, 0x01`（开关）、`0x25, 0x08`（配对，读取最多 3 组 `u16` 键对） | `0x51, 0x55`（设键对+使能）、`0x51, 0x56`（重置）、`0x51, 0x57`（总开关） | 预设默认 `KeyA` + `KeyD`（禁用态），`0` 与 `65535` 视为空槽。 |
| 高级触发（Normal / Toggle / DKS / Mod-Tap） | `0x25, 0xA2`（V2） / `0x25, 0x02`（V1）；DKS 详情 `0x25, 0x29` | `0x51, 0x21`（Normal）、`0x51, 0x22`（Toggle）、`0x51, 0x23`（DKS ×4 帧）、`0x51, 0x24`（Mod-Tap ×2 帧） | DKS 每段 `1 B` 压缩 4 个 2-bit 触发位（`[6:7]/[4:5]/[2:3]/[0:1]`）与目标 `u16` 键码；Mod-Tap `duration` 默认 `200 ms`（`u16`），`Hold=0` / `Tap=1` 分帧下发。 |
| 模拟参数重置 | — | `0x51, 0x52`（`index = Oe` 类型 `0..6`） | 支持按 AP/RT/DZ/组合/轮询率/SpeedTap 与 `layer` 字段定向重置。 |
| 轮询率 | `0x12, 0x15`（索引）、`0x25, 0x24`（模式）、`0x25, 0x25`（逐键） | `0x51, 0x31`（设索引）、`0x80, 0x20/0x22/0x24`（模式+键集）+ **`0x80, 0x25`（保存）** | 协议枚举定义 `0..6` = `125/250/500/1000/2000/4000/8000 Hz`；**TX75 UI 仅暴露 `1000 Hz`（`3`）与 `8000 Hz`（`6`）**（游戏模式事件也会在二者间切换）。 |
| 键位重映射 / 层 / 键码表 | `0x25, 0x0D`（`getKeyBinding`） | `0x51, 0x20`（普通键）、`0x71, 0x01`（拨轮/拨杆） | 使用华硕内部 16 位固件键码表 `Qe`（`623` 项，覆盖键盘、鼠标按键/滚轮、媒体键、`MacroKey=4080`、`CombinationKey=4081` 及 `Fn_*` 组合键），**非 Windows `VK_*`**。 |
| 板载配置档案（Profile） | 来自 `0x12, 0x00` `b[8]` / `b[10]` | `0x51, 0x00`（切档）、`0x50, 0x55`（**保存当前档**）、`0x50, 0x40`（重置当前/全部）、`0x50, 0x60`（重置改键）、`0x50, 0x61`（重置灯效） | `preload` 内置 **6 套默认档案**（`"1".."6"`，对应不同默认灯效与独立按键/磁轴/性能配置）；具体实机 `b[8]` 返回值待实物确认。 |
| 主灯效 / 侧灯 | `0x25, 0x0E`（主灯 1–3 帧）、`0x25, 0x1E`（侧灯 1–3 帧） | `0x51, 0x2C`（主灯）、`0x51, 0x2E`（侧灯）、`0x80, 0x14`（重置灯效） | 主灯 `D` 共 12 种（`Static=0`..`Analog=11`）；侧灯 `ve` 共 5 种（`Wave=0`..`Rainbow=4`）；速度 3/5 档，亮度与 RGB 分色打包。 |
| 多功能拨轮 / 旋钮（Lever） | `0x22, 0x01`（当前档）、`0x25, 0x0B`（启用状态）、`0x25, 0x0C`（键位） | `0x71, 0x00`（启用）、`0x71, 0x01`（绑键）、`0x71, 0x02`（切档） | `R701` 子类 `ii` 返回 `customLeverIndex() = 5`，枚举 6 模式（音量/媒体/亮度/AP/RT/自定义）。 |
| 校准与实时通知 | — | `0x80, 0x27`（校准 V2，`index=1`）、`0x51, 0x51`（DKS 通知）、`0x51, 0x61`（行程通知） | 校准与高频行程流仅应在显式调试/校准页开启，避免常驻占用带宽。 |
| 去抖 / 杂项 | `0x25, 0x3A`（WT 模式） | `0x6C, 0x00`（去抖时间）、`0x51, 0x42`（Demo）、`0x51, 0x63`（WT 模式）、`0x80, 0x28`（左半 Fn） | `Rs` 基类提供，是否对 `R701` 物理生效待真机验证。 |

### `IF3`（`0xFFC0:0x0001`）主动推送事件

`setupServiceEventHandler` 在事件集合 `inputreport` 上按首字节 `i[0]` 分发以下主动通知（支持纯推送电池与状态变更）：

| 事件头 `i[0]` | 子码 `i[1]<<8\|i[2]` | 载荷与语义 |
| --- | --- | --- |
| `0x81`（`129`） | `0x0200`（`512`） | 充电状态变更：`isCharging = i[3]===1`，`lowPowerMode = i[3]===2`。 |
| `0x81`（`129`） | `0x0201`（`513`） | **电量百分比主动推送**：`currentPower = i[3]`（待真机核验触发周期与休眠唤醒表现）。 |
| `0x81`（`129`） | `0x0202`（`514`） | 省电模式开关：`isPowerSaving = i[3]===1`。 |
| `0x81`（`129`） | `0x0300`（`768`） | 无线连接状态：`i[3]!==0`（`1`=2.4G、`2`=BT）。 |
| `0x81`（`129`） | `0x0500`（`1280`） | 自主模式/插拔状态变更（前端 1 s 节流）。 |
| `0x70`（`112`） | — | `a[0]` 位 `0x20` 触发飞宏录制备臂（10 s 超时）、灯效变更、硬件重置、`SwitchProfile 0..6`。 |
| `0x73`（`115`） | — | DKS 触发事件（`i[2]<<8\|i[1]` 键码、`i[3]` 阶段索引）。 |
| `0x74`（`116`） | — | Mod-Tap 触发事件。 |
| `0x78`（`120`） | — | SpeedTap 开关变更（`i[3]===1`）。 |
| `0x7E`（`126`） | — | 实时按键行程值（`i[4]<<8\|i[3]`，仅显式开启 `0x51 0x61` 后上报）。 |
| `0x82`（`130`） | — | 游戏模式变更（前端联动切换 `8000 Hz` / `1000 Hz`）。 |
| `0x91`（`145`） / `0x92`（`146`） | — | 拨轮模式切换 / 亮度变更（`i[3]`）。 |

### 板载宏格式与 WebHID 边界

**关键结论：Gear Link `1.00.20` 的纯 WebHID 类 `Rs`（`c8-pjeHc.js`）未实现任何板载宏内容上传或读回指令。**
- WebHID 侧仅保留宏绑定键码 `[l.MacroKey] = 4080`（`0x0FF0`）与按键触发的 FlyMacro（飞宏）备臂事件（`FLY_MACRO_ARM_TIMEOUT = 10,000 ms`）。
- 宏文件编辑、保存与下发全部经由独立本机 WebSocket 伴生服务完成：
  - `MacroService-BhoiImWa.js`（端口 `8800–8820`）管理 `.GMAC` 宏文件，每步 schema 为 `{ Step: number, Action: "Press" | "Release", Keycode: number, Key: string, Delay: number }`；导出常量 `U = 600,000`（10 分钟最大时长）、`O = 65,535`（`u16` 最大延时/持续 ms）与 `W = 50`（**在本分块内仅定义并导出为 `c`，未见到引用点，具体含义未验证**）。
  - `DTdjnPdc.js`（端口 `8000–8099`）通过 `class_id = "60120000"` 读取宏列表、`"30020001"`（`setMacroType1`）将宏绑定至键位。
- 因此，目前**无公开 WebHID 证据**证实 TX75 固件宏槽位数、单槽最大步数、延时粒度或板载宏读回协议；若未来需支持 TX75 `[onboard_macro]`，必须另行获取合规协议证据。

## 读回语义与 Flash 持久化

下表严格区分**静态 JS 已证实流程**与**尚未真机验证的物理行为**：

| 操作路径 | 前端静态流程 | 对应读回规则评估 | Flash 提交指令 | 未验证物理项（禁止假设通过） |
| --- | --- | --- | --- | --- |
| AP / DZ（`setDeviceAPDZ`） | 逐键写入 `0x51 0x4F`/`0x59` → **立即调用 `getActuationV2`/`getDeadZoneV2` 做精确相等比对** → 不符键集合**重试 1 次** → 调用 `setProfile(SetCurrentProfile)`。 | **`Exact`**（纯整数 `0.01 mm` 单位精确相等） | `0x50, 0x55, 0x00, 0x00` | 提交 `0x50 0x55` 后**前端未再执行二次读回**；断电保留与写中断行为待真机验证。 |
| RT 逐键（`setDeviceRTPerKey`） | 逐键写入 `0x51 0x54` → **立即调用 `getRapidTriggerPerKeySettingsV2` 精确比对**（`enable`、`continuous`、`independentSensitivity`、`press`/`release` 或 `sensitivity`）→ 不符键重试 1 次 → 调用 `0x50 0x55`。 | **`Exact`** | `0x50, 0x55, 0x00, 0x00` | 同上；且单键/全键同时提交时的实际 Flash 写入耗时与 8 kHz 无线下超时裕量待测。 |
| SpeedTap / 轮询率 / 灯效 / 侧灯 / 拨轮 / `setKeyTrigger` | 写入指令后直接调用 `0x50 0x55`（分键轮询率另调用 `0x80 0x25` `savePollingRateSettings`），**未见写后立即读回比对**。 | 具备独立读取命令（`0x25 0x01/0x08`、`0x12 0x15`、`0x25 0x0E/0x1E`、`0x25 0xA2`），RigPanel 仍可强制 `Exact` 读回。 | `0x50, 0x55`（或 `0x80, 0x25`） | `0x50 0x55` 返回 ACK 是否代表 Flash 落盘完成（还是异步缓冲），以及 `DKS` 硬编码 `endingPoint=350` 读回是否回显 `350` 还是物理上限 `340`，**均待真机验证**。 |
| 高级灯效图层 | 可选调用 `0x25 0x37` `verifyLayerChecksum(crc)` 返回布尔值（`b[4]===1`）。 | 类似 `SlotDigest` 形态，但**仅限灯效图层**，不适用于磁轴或宏。 | — | 不得将灯效校验和推广为通用 `SlotDigest` 证据。 |
| 板载宏内容 | 无 WebHID 直传实现。 | 未证实（禁止开放板载宏写入）。 | 未证实 | 槽位数、步数上限、延时量化及读回语义全部未证实。 |

## 证据锚点

全部锚点取自 2026-12-25 只读获取的 Gear Link 公开资源；偏移量为原始 UTF-8 字节偏移（从 0 起算）。

| 公开资源 | 字节数 | SHA-256 | 关键符号 / 偏移（示例） |
| --- | --- | --- | --- |
| [中文入口 HTML](https://gearlink.asus.com.cn/zh-cn) | `52,208` | `0e4d74cf48af417f41e13bca668146d79a3b5cccc1d1f8f79e7cf3bd9d4c8305` | 模块预加载清单（引用 `devices-aWS6qY5a.js`、`MacroService-BhoiImWa.js`） |
| [hid-whitelist.json][wl] | `885` | `58687b25a53a1782e371efb2b5701389e80a8c3ba00b03eb87f1e535850cad8b` | 含 `"7528"`、`"7529"`、`"7530"`（`0x1D68–0x1D6A`） |
| [devices-aWS6qY5a.js][devices-js] | `10,164` | `4a7fa03553a02e37b2a39672af8edf066cad57c97c92eb5846ffcfca31b7fd03` | `VID=2821`、键盘控制页 `65280–65282` / 事件页 `65472–65474`、`hidPattern` 分派 |
| [logger.client-QV5MOkZK.js][logger-js] | `230,805` | `18fe75dce63ab2bd6e82aa995ac8983170d49a6d16dd231a474930b8105f3696` | `deviceType.KEYBOARD="02"` @ `96806`，`connectionType.RF_MODE` @ `97012`，`hidPattern` @ `97218` |
| [7528 manifest.json][m7528] | `596` | `c556f2cb9e3ee00e1d89ad8ae4a711b8a4e81b3b452e48ce4051a0b0f7bd6bbe` | `R701_USB`，`connectionType: "USB"`，`hidPattern: "1"` |
| [7529 manifest.json][m7529] | `573` | `a8934f5721512f96e412d369c847293e22cd0397293e552709a1676417927140` | `7529`，`hidPattern: "3"`（无 `connectionType`） |
| [7530 manifest.json][m7530] | `600` | `10082b537159d3d8b465da9b2715515384c9067b54b29a51bb977278e9538fe1` | `R701_WIRELESS`，`connectionType: "RF_MODE"`，`hidPattern: "1"` |
| [7530 preload JS][preload7530] | `6,568` | `9c6c372d2da81e3a0be48dfaa43a63f589a1cd6afa8423f52629425c0ac8845b` | `magKeyUnit:.01`、6 套默认档案、拨轮与轮询率枚举 |
| [7530 main JS][main7530] | `361,432` | `7254e45e75664837b43ee1dac7afe4f42187e5067f9791f6a6178cd81f2ae14d` | `class_id` 本地服务包装、`getMacroList`、`DKS`/`ModTap` 界面绑定 |
| [7530 c8-pjeHc.js][c8-js] | `829,294` | `41361f586c6f359a204019b543b1e1bf7f41bcf1f2ef79dce11a9d5e96f9d468` | `Fd`（`magKeyUnit` 换算）@ `319444`；`R701_USB/WIRELESS` 枚举 @ `362985`；`SUPPORT_DEVICES[R701*]` @ `380903`；`executeBatchCommand` @ `730606`；`makeCommand` @ `732259`；`Qe` 键码表 @ `737050`；`setProfile` @ `758000`；`changeProfile` @ `758408`；`setupServiceEventHandler` @ `759200`；`setLightingEffect` @ `767168`（另含 `Rs` 实现）；`setSideLightEffect` @ `769404`；`getKeyBinding` @ `775510`；`getPowerInfo` @ `785705`；`setPollingRate` @ `789371`；`getKeyTriggerV2` @ `790970`；`setKeyTrigger` @ `792559`；`getActuationV2` @ `795242`；`getRapidTriggerPerKeySettingsV2` @ `798257`；`getDeadZoneV2` @ `799633`；`savePollingRateSettings` @ `802156`；`class ii` @ `810845`；`initWirelessDevice` @ `820857` |
| [7530 DzTwydab.js][dz-js] | `447,423` | `b7b1ea9ecf66a588ac42e01635246d743a44ce39b631e7d679b166835e3ff0b2` | `$()` 调 `SetCurrentProfile` @ `315798`；`setDeviceAPDZ`（读回+重试+提交）@ `330146`；`setDeviceRTPerKey` @ `331296`；`Hz1000/Hz8000` 下拉 @ `442613` |
| [7530 DTdjnPdc.js][dt-js] | `101,391` | `2e91d22a0816ed026d0f50bd0650bc2fe00a67cfa34cf848841b1d987245a163` | `changeProfileType1`（`50150001`）@ `38558`；`getMacroFileList`（`60120000`）@ `45230`；`setMacroType1`（`30020001`）@ `46831` |
| [MacroService-BhoiImWa.js][macro-js] | `10,903` | `33ade41a8e1908b3789b1409d1a82cc46e1f1f5b0afc33c1be8a945d691d83c4` | `U=6e5, O=65535, W=50` @ `616`；`.GMAC` 解析 @ `1983`；端口 `8800–8820` @ `3989` |
| [7529 CYeLsnDg.js][c29-js] | `831,057` | `239ae6f00e8b4a0d6c25cddba152ebd6acf2928be1f728d6ca1c130bec66eded` | `_s=7529` 且 `SUPPORT_DEVICES` 不含 `7529`、无 `R701_BT` 项 |
| [7528 main JS][main7528] | `361,432` | `bedce784e38e8c494c095a2e3d5bd50353de040a900f0b1d18792de3bf6c8225` | 与 `7530 main JS` 字节数相同，仅按 PID 与分块哈希打包差异 |

## 对 Manifest v4（`#46` / ADR 0015 & ADR 0016）的约束建议

结合本调研与本地描述符事实 `#22`，TX75 为 Manifest v4 提供了首批真实的磁轴键盘协议约束：

1. **多集合消歧与非对称报告规格**：`0B05:1D6A` 证明仅靠 `(interface, usage_page, usage)` 或 `UsagePage=0xFF00` 不足以免歧义锁定控制集合，必须支持按 **`(interface, usage_page, usage, input_report_id, output_report_id, input_bytes, output_bytes)`** 精确匹配，并允许 **Input `64 B` / Output `65 B` 非对称报告长度**以及独立纯输入事件集合（`IF3/FFC0:0001`，`Output=0`）。`IF0` 标准键盘集合持续保持 OS 独占，严禁插件声明或拦截。
2. **`LogicalDeviceId` 多模合并与未验证 PID 隔离**：`0B05:1D68`（USB）与 `0B05:1D6A`（2.4G `RF_MODE`）共享同一产品代号 `r701` 与相同能力模型，须通过多 `[[match]]` 合并为同一 `LogicalDeviceId`；`0B05:1D69`（`7529`）在模式归属未验证前**禁止纳入匹配列表**。同时注意 `controlReportId` 随有线（`0`）与无线（`2`）变化，传输层应允许按匹配规则携带或探测报告 ID。
3. **强类型 `PatchSelector` 落地维度**：TX75 实际同时存在 `Profile`（6 档切换/保存/重置）、`Trigger(CanonicalInputId, profile?)`（逐键 AP、DZ、RT、重映射、DKS、Mod-Tap、Toggle、分键轮询率）及多键组合选择（SpeedTap 最多 3 对键）；支持 **`PatchSelector::Trigger` 绑定 `CanonicalInputId`** 后，插件即可将统一逻辑键名翻译为华硕内部 16 位 `Qe` 键码，彻底避免 `setting.<id>` 堆砌与 `VK_*` 泄漏。
4. **分块与写计划预算（超越 32 帧上限）**：虽然单键 AP/DZ/RT 仅 1–2 帧，但全键批量改写（75% 配列约 80+ 键 × 每键 1–3 帧 + `0x50 0x55` 提交）以及 `DKS`（4 帧）、`RT Global`（每 8 键 1 帧）明显超过 `0.2.0` 的 `32` 帧单计划上限；v4 须为 `GrantClass::Onboard` 整表/多键提交提供受预算与 `WorkerFence` 约束的分块提交（Chunked Commit），并为无线模式预留 `≥ 1,000 ms` 单帧响应超时（对比 USB `500 ms`）。
5. **读回规则与 `0x50 0x55` 两阶段验证**：TX75 的 AP/DZ/RT/轮询率/SpeedTap/触发模式**均具备精确读回命令**，当前应继续坚持 **`ReadbackRule::Exact`**（而非放宽为 `Normalized` 或 `SlotDigest`）。同时，因为原厂网页仅在 `0x50 0x55` 提交**前**做读回校验，RigPanel 应坚持「写入 → 读回 → `0x50 0x55` 提交 → 提交后有界再读回（待真机确认 ACK 与落盘时序）」。
6. **主动上报通道（`on_report`）与电源遥测（`#44`）**：`IF3/FFC0:0001` 提供了真实的 `0x81 0x0201` 电量百分比推送、`0x81 0x0200` 充电态推送、`0x81 0x0300` 在线态推送与 `0x70`/`0x78`/`0x91` 档位推送，直接支撑 v4 的白名单只读 `on_report` 队列与 `#44` 任务栏电量事件驱动更新；同时在真机验证推送频率与休眠行为前，仍应保留 `0x12 0x01` 低频自适应回退查询，且**默认不启用** `0x51 0x61` 高频按键行程流。
7. **宏边界诚实标注**：由于 Gear Link 未提供 WebHID 板载宏上传协议，TX75 首版 v4 插件**不得声明 `[onboard_macro]`**；其常规改键与跨设备联动应由 `[input_surface]`（结合 2D 多视角 `preview.webp` 归一化热点）与 `DeviceControlBackend` / `HostOSBackend` 承接，保持 ADR 0016 的诚实执行边界。
8. **字节序与响应匹配原语**：协议大量使用小端 `u16` 与 `u32` 编码、非零偏移 `matchBytePositions`（如 `[4,5]` / `[4,5,6,7]` / `[2,3,11]`）以及 `0xFF 0xAA` 通用拒绝帧；`rigpanel-luau` / `DirectHid` 的 `try_query` 与匹配闭包完全兼容此类校验，建议在 v4 夹具与测试指南中补充「无线 1 s 超时 + `0xFF 0xAA` 拒绝 + `matchBytePositions` 丢弃无关回包」标准用例。

[wl]: https://gearlink.asus.com.cn/external-configs/hid-whitelist.json
[devices-js]: https://gearlink.asus.com.cn/assets/devices-aWS6qY5a.js
[logger-js]: https://gearlink.asus.com.cn/assets/logger.client-QV5MOkZK.js
[m7528]: https://gearlink.asus.com.cn/view/7528/manifest.json
[m7529]: https://gearlink.asus.com.cn/view/7529/manifest.json
[m7530]: https://gearlink.asus.com.cn/view/7530/manifest.json
[preload7530]: https://gearlink.asus.com.cn/view/7530/preload-1.00.20-7530-1792052116-44f2c9.js
[main7530]: https://gearlink.asus.com.cn/view/7530/main-1.00.20-7530-1792052116-44f2c9.js
[c8-js]: https://gearlink.asus.com.cn/view/7530/chunk-1.00.20-7530-1792052116-44f2c9-c8-pjeHc.js
[dz-js]: https://gearlink.asus.com.cn/view/7530/chunk-1.00.20-7530-1792052116-44f2c9-DzTwydab.js
[dt-js]: https://gearlink.asus.com.cn/view/7530/chunk-1.00.20-7530-1792052116-44f2c9-DTdjnPdc.js
[macro-js]: https://gearlink.asus.com.cn/assets/MacroService-BhoiImWa.js
[c29-js]: https://gearlink.asus.com.cn/view/7529/chunk-1.00.20-7529-1792052116-429e5f-CYeLsnDg.js
[main7528]: https://gearlink.asus.com.cn/view/7528/main-1.00.20-7528-1792052116-fc63e2.js
