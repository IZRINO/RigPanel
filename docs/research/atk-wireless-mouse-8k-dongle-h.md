# ATK Wireless mouse 8k dongle-H（373B:11D8）与 ATK F1 EXTREME 2.0 只读协议调研

取证日期 2026-12-29，环境为 Windows x64（本地只读分析，未向鼠标或接收器发送任何写入/探测报告）。本文基于本机零权限 `rigpanel-cli hid list` / `--toml` 描述符观测、`ATK HUB` 实机界面功能核对（10 页配置与「快捷指令」编辑器，仅提取型号级能力边界与固件版本，不记录个人配置值或示例宏序列）及本机已安装的 `ATK HUB 3.2.38` 只读静态资源分析，与另一台电脑上的 [ATK Wireless Charging-S dongle（373B:1342）调研](atk-wireless-charging-s-dongle.md) 互为对照，形成 `373B:11D8` + `ATK F1 EXTREME 2.0` 分阶段接入与 Manifest v4（`#46`）/ 任务栏电量（`#44`）设计输入。

> [!IMPORTANT]
> 本次调研**严格只读**：未执行任何 HID `WriteFile`/`ReadFile`/`Feature` 探测，未运行、修改或停止 `ATK HUB` 及其后台服务，未复制任何厂商二进制、截图或专有资产入仓。下文协议帧、操作码与能力范围均为 **静态逆向事实**、**零权限描述符观测** 或 **厂商界面型号级功能核对**；RigPanel 自身的 `(cid, mid)` 在线读回、物理写入验证、Flash 掉电持久化及实际时序仍标记为**待实机授权验证**。

## 产品识别与 `373B:1342` 差异对照

经本机 `ATK HUB` 界面型号/固件核对、双模 USB PnP 型号查询与 `ATK HUB 3.2.38` 静态表（`resources/main/app.asar::static/filter-Bz5CiMmb.js`）交叉证实：
- **无线接收器**：`373B:11D8`（十进制 `14139:4568`，USB PnP `BusDesc = Wireless mouse 8k dongle-H`），界面观察接收器固件版本 **`V3.01`**。
- **已配对鼠标本体（有线直连）**：**`ATK F1 EXTREME 2.0`**（有线 PID **`373B:11E3`** / 十进制 `14139:4579`，USB PnP `BusDesc = ATK F1 EXTREME 2.0`，`mouseCidMid = "1,7"`，`sensor = PAW3950Ultra`，`firmwareMark = "f1"`，`is54H20: true`，`upgradeTogether: true`，`deviceFeatures: { BottomButton: false, DpiRgb: false }`），界面观察鼠标固件版本 **`V3.00`**。2026-12-29 已实测采集有线直连 `373B:11E3` 的零权限 Windows HID 描述符，全部 `9` 个可读顶级集合与 `373B:11D8` 逐字节一致。

| 对比维度 | `373B:11D8`（本机，本文） | `373B:1342`（另一台电脑） | 接入影响 |
| --- | --- | --- | --- |
| 产品名称 | `Wireless mouse 8k dongle-H` | `ATK Wireless Charging-S dongle` | 均为 `0x373B` Compx/Nordic 1-to-1 无线接收器 |
| WebHID 过滤标识 | `0xFF04:0x0002`（`receiver: true`） | `0xFF04:0x0002`（`receiver: true`） | 同属 `CompxDongleFilters` |
| `IF1 / 0xFF02:0x0002` 集合 | **唯一**（`17 B`, ID `[0x08]`，`集合数量=1`） | 存在两条（`17 B / 0x08` 与 `42 B / 0x0D`） | **`373B:11D8` 可直接以 Manifest v3 无歧义匹配** |
| LCD 屏幕通道（`0x0D` / `42 B`） | 无（无 `ScreenImageUpload`） | 有（`lcdType: 1`, `bootSlot: 3`, `sleepSlot: 4`） | 无需屏幕通道隔离逻辑 |
| 接收器灯效字段 | **`singleRgb: true`** | 完整 RGB / 速度 / 亮度 / 休眠 | 改用 `0x14`/`0x15` 四档模式，不走 `0x18`/`0x19` |
| `is54H20` 标志 | `true`（`upgradeTogether: true`） | 未设置 | **仅影响固件升级器分支，零控制面协议分叉** |
| `IF1 / 0xFF06:0x0002`（`49 B`） | 不存在 | 存在（静态无引用） | — |
| `IF2 / 0x0001:0006` 键盘集合 | `ID=[0x09]`，`Feature=121 B [0x09, 0x0C]（可能不全）` | `ID=[0x00]`（无编号），无上述 Feature | 均属 OS 独占热路径，严禁插件接管 |

## `ATK F1 EXTREME 2.0` 完整功能矩阵与位级 EEPROM 编解码（`PAW3950Ultra`）

本机 10 页 `ATK HUB` 界面展示的能力裁剪与 `filter-Bz5CiMmb.js` 中 `373B:11E3` 的 `deviceFeatures: { BottomButton: false, DpiRgb: false }` 完全吻合。所有 EEPROM 记录均携带尾随 `85` 补码校验字节 `crc = (0x55 - sum(record_bytes)) & 0xFF`（每帧 17 B，首字节 Report ID `0x08`，整帧尾字节为 `(0x55 - sum(frame[0..15])) & 0xFF`）。

### 1. 硬件配置域总表

| 配置域 | EEPROM / 命令 | 字段与范围 / 枚举（型号级） | 编码要点与 UI 对齐 |
| --- | --- | --- | --- |
| **改键设置（5 键，无底键）** | `key0..key4`（`96, 100, 104, 108, 112`），每槽 `4 B` | `[keyClass, val1, val2, crc]`；默认左/右/中/后退/前进 | `[T.BottomButton]: false`，无底键；`key0` 左 `[1,1,0]`→`mouse_left`、`key1` 右 `[1,2,0]`→`mouse_right`、`key2` 中 `[1,4,0]`→`mouse_middle`、`key3` `side1` 后退 `[1,8,0]`→`mouse_back`、`key4` `side2` 前进 `[1,16,0]`→`mouse_forward`（`keymap-i18n-keys` 证实 `back=8`, `forward=16`） |
| **快捷指令 / 板载宏** | 基址 `0x0300`（`768`），步距 `384 B`，12 活跃 / 16 预留槽位 | 每槽最多 `70` 步 `5 B` `_e` 动作（满载写 `39` 帧 / 读 `36` 帧）；4 种触发：`button.val2` = `254`（按住循环）、`253`（循环至此键再次按下）、`255`（循环至任意键按下）、固定 `N` 次 | 界面支持插入/录制**键盘按键**（含修饰键）与**鼠标按键**，每步区分`按下`/`抬起`并附整数 `ms` 延时（末步允许 `0 ms`，与静态 `d={}` 规则一致）；宏名称仅存客户端本地、不写 EEPROM |
| **DPI 设置（`PAW3950Ultra`）** | 成对 `8 B` 块：`12, 20, 28, 36`（最多 8 档，默认 4 档可增删） | 范围 `10–42000`，支持 X/Y 独立；分段步进：`10–10000` 步进 `10`、`10050–30000` 步进 `50`、`30100–42000` 步进 `100` | `[T.DpiRgb]: false`，隐藏鼠标本体 DPI 灯效配置；位级公式见下节 |
| **轮询率** | `tt` 10 B 块首址 `0`：`reportRate(0..1)`、`maxDpi(2..3)`、`currentDpi(4..5)`、`bhop(6..7)`、`buttonOperationMode(8..9)` | 7 档：`125=8`、`250=4`、`500=2`、`1000=1`、`2000=16`、`4000=32`、`8000=64` Hz | 经 `0x07` / `0x08` 读写，每项随 `1 B` `0x55 - val` 校验 |
| **传感器采样率** | `gt` 6 B 块首址 `181`：`sensorSleepEnabled(181..182)`、`sensorSleepTime(183..184)`、`sensorModel(185..186)` | 3 档：`0 = 基础模式 (Base)`、`1 = ATK 绝鲨竞技固件 (Athletics)`、`2 = ATK 绝鲨竞技固件 MAX (AthleticsMax)` | 界面未暴露 `AthleticsMax13K`（`3`） |
| **按键防抖 / 修正 / 休眠** | `dt` 10 B 块首址 `169`：`stabilizationTime(169..170)`、`motionSync(171..172)`、`closeLedTime(173..174)`、`linearCorrection(175..176)`、`rippleControl(177..178)` | 防抖 `0, 1, 2, 4, 8, 15, 20 ms`；移动同步/直线修正/波纹修正 `0/1`；休眠时间单位 `10 s`/格（`30s, 1m, 2m, 3m, 5m, 20m, 25m, 30m`） | 休眠时间写入时同步更新 `dt`（`173`）与 `gt`（`181..184`） |
| **LOD 静默高度** | `rt` 2 B 块首址 `10`：`silentHeight(10..11)` | `3 = 0.7mm`、`1 = 1mm`、`2 = 2mm` | — |
| **超远距离模式** | 非 EEPROM 命令 `0x16` / `0x17` | `0`（关）/ `1`（开） | — |
| **接收器灯效（`singleRgb`）** | 非 EEPROM 命令 `0x14` / `0x15`（`qe` 类） | `0 = 关闭`、`1 = 轮询率灯效`、`2 = 电量梯度灯效`、`3 = 低压灯效` | 写入 `dataValidLen = 10`，模式字节位于载荷偏移 `5`（`baseOffset`） |
| **传感器旋转** | `yt` 4 B 块首址 `189`：`angle(189..190)`、`angleSwitch(191..192)` | 开关 `0/1`；角度 `-30°..+30°`，步进 `1°` | **8 位补码存 `u8`**：写 `e < 0 ? e + 256 : e`；读 `t > 30 ? t - 256 : t`（`useDevice-CBIM0Bf7.js` `VelotaSensorAngle` 证实） |
| **BHOP 滚轮防误触** | `tt` 块内 `bhop(6..7)` | 单位 `10 ms`；`0` = 关闭，`10..100` 对应 `100..1000 ms` | 读取 `e = 10 * bhop`，`enable = e > 0 ? 1 : 0` |
| **板载配置管理** | 非 EEPROM 命令 `0x0E`（`GetCurrentConfig`）/ `0x0F`（`SetCurrentConfig`） | `4` 套板载配置（`板载配置 1–4`） | 写入 `dataValidLen = 1`，配置索引位于载荷偏移 `5`（`baseOffset`） |

### 2. `PAW3950Ultra` DPI 位级编解码公式

依据 `static/filter-Bz5CiMmb.js`（函数 `he` / `me` 及常量 `we = 10000`、`Me = 30000`、`ye = 10050`、`ve = 3`）：

- **编码**（单轴逻辑值 `v` → 10-bit `code` 与 2-bit 轴标志 `flags`）：
  - `10 <= v <= 10000`（步进 `10`）：`code = v / 10 - 1`，`flags = 0`；
  - `10050 <= v <= 30000`（步进 `50`）：`code = (v - 10050) / 50`，`flags = 0b10`（X 置 `0x02`，Y 置 `0x20`）；
  - `30100 <= v <= 42000`（步进 `100`）：`code = (v / 2 - 10050) / 50`，`flags = 0b11`（X 置 `0x03`，Y 置 `0x30`）；
  - 打包字段：`xDpi = code_x & 0xFF`，`yDpi = code_y & 0xFF`，`dpiEx = ((code_y >> 8) & 3) << 6 | ((code_x >> 8) & 3) << 2 | flags_x | flags_y`。
- **解码**：
  - `code_x = xDpi | ((dpiEx & 0x0C) >> 2) << 8`，`code_y = yDpi | ((dpiEx & 0xC0) >> 6) << 8`；
  - `x = (dpiEx & 0x02 ? 50 * code_x + 10050 : 10 * (code_x + 1)) * (dpiEx & 0x01 ? 2 : 1)`；
  - `y = (dpiEx & 0x20 ? 50 * code_y + 10050 : 10 * (code_y + 1)) * (dpiEx & 0x10 ? 2 : 1)`。

### 3. 对 Manifest v4 与宏架构的额外意义 & 明确排除项

- **首批 `[onboard_macro]` 鼠标候选**：不同于无 WebHID 板载宏协议的 [ASUS TX75（`0B05:1D6A`）](asus-tx75-analog.md)，`ATK F1 EXTREME 2.0`（`373B:11D8`）的 4 种触发模式、按键+延时步模型与 EEPROM 槽位完整对齐，是 `#46` 分级/分块写入（`> 32` 帧）与 `ReadbackRule::Normalized`（滚轮双帧拆分、最小延时规范化、本地宏名不落板）的首批真实鼠标候选。
- **明确排除项**：厂商界面同页展示的「Windows 滚轮设置」「Windows 指针速度」明确仅联动 Windows 系统设置而不写入鼠标硬件，RigPanel 严守非破坏性系统红线，**不纳入设备能力**；「续航计算」为前端估算值、「AI」宏生成与云配置属厂商云端/AI 辅助功能，固件升级不在控制面范围内，均不纳入。

## 同族 `is54H20` 接收器与 19 款鼠标静态参考

`ATK HUB 3.2.38` 的 `static/filter-Bz5CiMmb.js` 共收录 `179` 条 `0x373B` 条目（含 `39` 条 `receiver: true`）。

- **同族孪生接收器（静态参考，未实测描述符，禁止纳入匹配）**：`373B:12CC`（十进制 `4812`，UTF-8 字节偏移 `158788`），字段与 `373B:11D8` 完全一致（`Wireless mouse 8k dongle-H`、`singleRgb: true`、`firmwareMark: "dongle"`、`is54H20: true`、`upgradeTogether: true`）。
- **同族 19 款 `is54H20: true` 鼠标（静态参考，覆盖两种完全不同的 DPI EEPROM 布局）**：

### `PAW3950Ultra`（8 款，传统成对 `8 B` DPI 地址 `12, 20, 28, 36`）

| VID:PID（十进制） | 名称 | `mouseCidMid` |
| --- | --- | --- |
| `373B:11A6`（`4518`） | `ATK Duckbill Ultra` | `1,2` |
| `373B:1230`（`4656`） | `ATK Duckbill EXTREME` | `1,25` |
| `373B:11CC`（`4556`） | `ATK ZERO EX` | `1,4` |
| `373B:11E5`（`4581`） | `ATK X1 EXTREME 2.0` | `1,9` |
| `373B:120B`（`4619`） | `ATK X1 EXTREME GT` | `1,22` |
| `373B:11E3`（`4579`） | `ATK F1 EXTREME 2.0`（**本机已确认配对型号**） | `1,7` |
| `373B:11F0`（`4592`） | `ATK F1 LEVIATAN 2.0` | `1,13` |
| `373B:120D`（`4621`） | `ATK Ghost EXTREME` | `1,23` |

### `PAW3955MASTER`（11 款，单档 `6 B` DPI 地址 `6912..6954` + 动态灵敏度 `6960/6964` + 中心点 `6984/6992` + 快速触发防抖 `6988`）

| VID:PID（十进制） | 名称 | `mouseCidMid` |
| --- | --- | --- |
| `373B:1289`（`4745`） | `ATK ZERO EX +` | `1,47` |
| `373B:1391`（`5009`） | `Mouse` | `1,95` |
| `373B:129B`（`4763`） | `ATK F1 V3 EXTREME +` | `1,58` |
| `373B:129D`（`4765`） | `ATK F1 V3 LEVIATAN +` | `1,60` |
| `373B:1285`（`4741`） | `ATK X1 EXTREME 2.0 +` | `1,45` |
| `373B:128A`（`4746`） | `ATK Ghost EXTREME +` | `1,48` |
| `373B:127C`（`4732`） | `ATK X1 Air +` | `1,42` |
| `373B:12FB`（`4859`） | `Mouse` | `1,86` |
| `373B:12F9`（`4857`） | `Mouse` | `1,84` |
| `373B:1363`（`4963`） | `Mouse` | `1,92` |
| `373B:1266`（`4710`） | `ATK PHANTOM EXTREME` | `1,30` |

> [!WARNING]
> 本机 `373B:11D8` 当前配对鼠标虽已通过 `ATK HUB` 界面确认为 `ATK F1 EXTREME 2.0`（`mouseCidMid = "1,7"`、`PAW3950Ultra`），但 `373B:11D8` 硬件本身未静态绑定单一鼠标型号。由于同族还覆盖 `PAW3955MASTER`（其 DPI EEPROM 地址与记录长度完全不同），插件运行期**仍必须先经授权执行只读 `0x10`（`GetMouseCIDMID`）强制核验 `(cid, mid) == (1, 7)` 后再执行传感器相关读取或写入，严禁跳过校验或换配其他传感器族鼠标时盲写 DPI EEPROM**。

## Windows 只读 HID 描述符观测（`373B:11D8` 与有线 `373B:11E3`）

2026-12-29 分别在本机无线接收器（`373B:11D8`）与有线直连鼠标（`373B:11E3`，`BusDesc = ATK F1 EXTREME 2.0`，`Status = OK`）状态下执行 `rigpanel-cli hid list`（`desired_access=0, share=0`，零报告 I/O）。**两者均枚举出完全相同的 `9` 个可读顶级集合（TLC），报告长度、报告 ID 与不完整标记逐字节一致**：

| Conn / IF | UsagePage:Usage | Input (B / IDs) | Output (B / IDs) | Feature (B / IDs) | 集合数 | 角色与证据状态 |
| --- | --- | --- | --- | --- | --- | --- |
| `usb/0` | `0001:0002` | `8` / `[0x00]` | `0` | `0` | `1` | 标准鼠标热路径（OS 独占，严禁插件接管） |
| `usb/1` | `0001:0002` | `8` / `[0x0B]` | `0` | `0` | `1` | 辅助鼠标输入集合（OS 管理，协议脚本无引用，严禁接管） |
| `usb/1` | `0001:0080` | `2` / `[0x03]` | `0` | `0` | `1` | 标准系统控制（单向，OS 管理） |
| `usb/1` | `000C:0001` | `3` / `[0x05]` | `0` | `0` | `1` | 标准消费类控制（单向，OS 管理） |
| `usb/1` | **`FF02:0002`** | **`17` / `[0x08]`** | **`17` / `[0x08]`** | `0` | **`1`** | **唯一主控制与遥测通道**（双模均可生成无歧义候选片段） |
| `usb/1` | `FF03:0000` | `8` / `[0x02]` | `0` | `0` | `1` | 单向未知集合（静态无引用，严禁试写） |
| `usb/1` | `FF04:0002` | `0` | `0` | `8` / `[0x06]` | `1` | WebHID 过滤器标记 / 仅 Feature 集合（常规 `rs` 控制器不调用 Feature I/O，载荷未核实，严禁试写） |
| `usb/1` | `FF05:0000` | `8` / `[0x10]` | `0` | `0` | `1` | 单向未知集合（静态无引用，严禁试写） |
| `usb/2` | `0001:0006` | `9` / `[0x09]` | `2` / `[0x09]` | `121` / `[0x09, 0x0C]`（可能不全） | `1` | 标准键盘接口（板载快捷键/宏输出，OS 独占，严禁接管；触发 Windows `hid.dll` 跨方向报告 ID 保守不完整告警；静态未在 `filter-Bz5CiMmb.js` 中引用 `0x09`/`0x0C`/`121 B`） |

`rigpanel-cli hid list --toml` 对 `IF1 / 0xFF02:0x0002` 直接输出的无歧义候选片段（`373B:11D8` 与 `373B:11E3`）：

```toml
# 无线接收器（373B:11D8），集合数量 = 1
[match]
vid = 0x373B
pid = 0x11D8
connection = "usb"

[hid]
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08
```

```toml
# 有线直连（373B:11E3），集合数量 = 1
[match]
vid = 0x373B
pid = 0x11E3
connection = "usb"

[hid]
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08
```

## 协议复用与差异点（基于 `ATK HUB 3.2.38`）

1. **主控帧与 EEPROM 布局复用**：`0xFF02:0x0002`（Report ID `0x08`，17 字节，`(0x55 - sum) & 0xFF` 校验和，`Pe` 操作码、`Re.Address` EEPROM 布局及记录级 `0x55 - sum` 补码校验）均复用 [atk-wireless-charging-s-dongle.md](atk-wireless-charging-s-dongle.md) 已记录的 Compx 协议定义。
2. **`is54H20: true` 的精确边界**：
   - 在 `static/filter-Bz5CiMmb.js` 中，`is54H20` 共出现 `22` 次，**全部位于设备过滤表区间**（字符偏移 `128520..158131`，首次 `vendorId:14139` 出现于 `106086`），在 `es`/`rs` 运行期 HID 控制协议代码中 **0 次出现**。
   - 在 `static/useDevice-CBIM0Bf7.js` 中出现 `7` 次（如 UTF-8 字节偏移 `2023690`），**仅用于固件升级器分支选择**（`t.is54H20 ? new gle : new fle` 及固件包解析 `oue(n, is54H20)`），该能力不在 RigPanel 控制面范围内。
3. **`singleRgb: true` 接收器灯效协议**：
   - `rs.getDongleLightConfig()` / `setDongleLightConfig()`（偏移 `85270`）检测到 `custom.singleRgb === true` 时，不走完整 RGB 指令 `0x18`/`0x19`，而是调用 `_getSimpleDongleLightConfig()` / `_setSimpleDongleLightConfig()`，使用操作码 **`0x15`（`Get4KRGBMode`）** 与 **`0x14`（`Set4KRGBMode`）**（`qe` 类，偏移 `36038`/`36098`）。
   - 4 档模式：`0 = Off`、`1 = ConnectReportRate`、`2 = BatteryLight`、`3 = LowBatteryLight`；写入时 `dataValidLen = 10`，模式字节位于 `baseOffset`（载荷偏移 `5`）。
4. **电量上报与轮询机制复核（`ATK HUB 3.2.38`）**：
   - `es.handleInputReport`（偏移 `75935`）仍仅分发 `0x0A`（`ReportMouseStatus`）的 `dpi`、`report`、`configFile` 三位，**继续忽略 bit 6 `batteryLevel (0x40)`**；
   - `dist-electron/main/index.js` 的 `shouldRefreshBattery`（偏移 `2562159`）仍使用「光标移动 + `60 s` 节流」触发 `tray-tooltip:refresh` 主动查询 `0x04`。因此物理设备是否可靠主动推送 `0x0A` bit 6 仍**未核实**。

## 分阶段接入策略

### 阶段 1：Manifest v3 零核心改动只读候选包

得益于 `373B:11D8` 的 `IF1 / 0xFF02:0x0002` **唯一**，可先在不修改 `crates/` 核心契约的前提下，构建面向 `373B:11D8` + `ATK F1 EXTREME 2.0`（运行期强制核验 `(cid, mid) == (1, 7)`）的纯外部 Manifest v3 只读候选包完成前期实机摸底：

- 声明能力：`device.firmware_version`（`0x1D` 接收器固件 `V3.01` / `0x12` 鼠标固件 `V3.00`）、`power.battery`（先经 `0x03` 在线门控，确认在线后查询 `0x04`）。
- 声明只读 `[[settings]]`（v3 上限 `8` 项）：在线状态、`(cid, mid)` 型号标识（`0x10`）、当前板载配置索引（`0x0E`）、当前轮询率、当前活动 DPI 档与数值（`PAW3950Ultra` 解码）、LOD、按键防抖 / 休眠时间、接收器 4K RGB 模式（`0x15`）等只读观察项（零 EEPROM 写入）。
- 验证路径：先通过假 HID 夹具、`rigpanel-cli plugin check` 与 `plugin test --fault-inject`，再由操作员在本机交互式终端显式输入授权，完成只读 `inspect` / `settings --direct-hid` 实测，核对真实回包、`0x55` 校验与固件版本格式。

### 阶段 2：Manifest v4（`#46`）与任务栏电量（`#44`）约束

- **双模统一与二级身份识别**：将 `373B:11D8`（2.4G）与 `373B:11E3`（有线，2026-12-29 已补齐 Windows HID 描述符，全部 `9` 集合与 `11D8` 逐字节一致）合并为同一 `LogicalDeviceId`；运行期仍经 `0x10` 只读探测 `(cid, mid)` 动态分派 `PAW3950Ultra` 等传感器族，并保留 `PhysicalDeviceKey` 串行互斥与 `SessionBinding` 连接代次。
- **完整鼠标能力、输入面与板载宏**：落地标准 `mouse.*` 能力（8 档 `PAW3950Ultra` DPI 含 X/Y 独立、7 档轮询率、传感器模式、防抖、休眠、LOD、旋转角度 8 位补码、BHOP、4 套板载配置）、5 键 `[input_surface]`（含多视角 2D 归一化热点，排除底键）、`[onboard_macro]`（12 槽位 × 70 步分块提交与 `ReadbackRule::Normalized` 读回），并在接收器能力模型中显式区分 `singleRgb`（`0x14`/`0x15`）与完整 RGB（`0x18`/`0x19`）。
- **任务栏电量回退**：保持 `0x03` 在线探测门控的低频自适应 `0x04` 轮询回退（常规 `60 s` / 低电或充电态 `30 s` / 锁屏或休眠暂停），离线或超时时立即撤下旧值，绝不伪造 `100%`。

## 脱敏证据位置锚点

所有文件均为本机 `ATK HUB 3.2.38` 安装目录内的相对路径（**不含用户路径**）；偏移量为 `0` 起始 UTF-8 字节偏移。

| 相对文件（含容器） | 字节大小 | SHA-256 | 关键符号 / 字节偏移 |
| --- | --- | --- | --- |
| `resources/app.asar` | — | `3f73b9427bc5fae0ad3100b012c878b6e74adf8abaf3be1edb8026c6470f75fa` | 应用主进程 ASAR 容器（`ATK-HUB 3.2.38`） |
| `resources/app.asar::dist-electron/main/index.js` | `2,608,499` | `b0551fd29c7e80fb20f52f1988ca3812753b606d13f477fe5cd8eeb3a1c08b83` | `shouldRefreshBattery` @ `2562159` |
| `resources/main/app.asar` | — | `6967e9c435285a9269b2a80e485ea6acd3a34904b8cd60291196ef1388c53f60` | 前端渲染 ASAR 容器 |
| `resources/main/app.asar::static/filter-Bz5CiMmb.js` | `160,651` | `a51c72ba05e9c4b5846cec24fc7952720f813f783550463e85c47850563ca55c` | `he` / `me`（`PAW3950Ultra` DPI 编解码）@ `1625` / `2669`；常量 `we/Me/ye=10050/ve` @ `14327`；`Pe` @ `14446`；`GetBatteryLevel` @ `14587`；`GetMouseCIDMID` @ `15087`；`GetCurrentConfig` / `SetCurrentConfig` @ `32613` / `32677`；`Get4KRGBMode`/`Set4KRGBMode`（`qe`）@ `36038`/`36098`；`ReportMouseStatus`（`Qe`）@ `36812`；`tt`（`reportRate`/`bhop`）@ `38519`；`rt`（`silentHeight`）@ `39551`；`dt`（`stabilizationTime`）@ `45159`；`gt`（`sensorSleepEnabled`/`sensorModel`）@ `46494`；`yt`（`angle`/`angleSwitch`）@ `60511`；`GetWirelessMouseOnline` @ `64142`；`es.inputReportListener` @ `75229`；`es.handleInputReport` @ `75935`；`rs.getDongleLightConfig` @ `85270`；`getMacro`/`setMacro` @ `92964`/`93981`；`PID 4579`（`0x11E3` `ATK F1 EXTREME 2.0`）@ `130930`；`PID 4568`（`0x11D8`）@ `157322`；`PID 4812`（`0x12CC`）@ `158788`；`PID 4930`（`0x1342`）@ `159528` |
| `resources/main/app.asar::static/useDevice-CBIM0Bf7.js` | `6,016,040` | `b0877f311b04e536776a4c09ac32221174755d2d1ff0f79ed3fa41bde329431c` | `createUpgrade`（`is54H20 ? new gle : new fle`）@ `2023690`；`singleRgb` UI 选项分支 @ `3537281`；`VelotaSensorAngle` / `t > 30 ? t - 256 : t` @ `5875945` / `5876284` |
| `resources/main/app.asar::static/bootstrap-SMX5BQ9B.js` | `140,594` | `82ad516b834a87a90707e806f9494bd6446d3906866e4f1fbf8cfe2ac27efe39` | `tray-battery:should-refresh` @ `113037`；`data-reporting` @ `123781` |
| `resources/main/app.asar::static/base-hid-device-CX2GtNyE.js` | `6,854` | `2b42a2c0c655c2d49ac54532af3cccd4524666452a4c065f1c36ea305983b5a6` | 顺序队列互斥、超时与 3 次重试基类（与 `3.2.37` 同字节） |
| `resources/main/app.asar::static/mouse-skins-Bif9M5QU.js` | `11,620` | `e74294d0e268ed57601d058ab617b353677f80adbc3d8aeafb02e7e68d66bf8c` | 传感器 DPI 表（`PAW3950Ultra` 分段步进 @ `1966`；`PAW3955MASTER` @ `2136`） |
| `resources/main/app.asar::static/utils-BEIHTVez.js` | `2,258` | `71189a4c702fa868badaa408b635adb4311f9100125d6fcf209c860d19d0af97` | `deviceFeatures` 枚举（`FastTrigger` @ `752`） |
| `resources/main/app.asar::static/keymap-i18n-keys-DDqJBrlZ.js` | `5,115` | `987b94a06447e4ac7203325d5e0fbfc01a98cd23993a0dae6825e94f4a772c4e` | `connectType` / `batteryCharge` 枚举（与 `3.2.37` 同字节） |
