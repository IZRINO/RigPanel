---
status: accepted
---

# 设备与宏解耦架构、统一 Macro IR、Compile-Once Luau 宏与三层执行后端

## 一、背景与问题陈述

RigPanel `0.2.0` 与 [架构 2.0 演进蓝图](../architecture-v2-blueprint.md) 已确立五条底线：普通用户权限运行、零内核驱动与零 APO（[ADR 0001](0001-keep-control-off-the-audio-path.md)）、纯外部 Luau 设备插件（[ADR 0009](0009-external-only-device-plugins.md) / [ADR 0010](0010-single-scoped-direct-hid.md)）、`rigpanel-desktop` / `rigpanel-platform` 零 `mlua` 传递依赖、以及按需持久 `rigpanel-worker.exe` 单事务重置可变脚本状态（[ADR 0012](0012-dedicated-persistent-worker-and-event-bus.md)）。

随着外设平台按 [ADR 0015](0015-universal-peripheral-plugin-platform.md) 向鼠标与磁轴键盘扩展，RigPanel 需要同时提供稳定、低延迟的**普通宏（可视化编辑）**与 **Luau 宏（脚本化编排）**。对照 `0.2.0` 现有源码，直接在既有契约上叠加宏能力会暴露四类结构性冲突：

1. **设备与宏强耦合**：若宏规则依赖 Windows 虚拟键码（`VK_*`）或厂商私有键码，同一份脚本无法跨外设迁移，且会诱导设备插件接管标准键鼠输入路径。
2. **脚本执行与 2.0 刚性约束冲突**：若在平台核心或桌面进程嵌入 `mlua`，或通过固定周期 `on_tick()` 轮询运行宏脚本，将直接违反蓝图约束 1（Crate 级真实依赖隔离）与约束 2（持久进程 ≠ 持久可变脚本状态），并破坏空闲态低功耗目标。
3. **执行后端与反作弊边界不清**：仅靠外设板载存储无法承接跨设备联动（如鼠标侧键调节 DAC 音量或切换 PEQ 预设）及无板载宏设备的日常自动化；而在主机侧引入内核虚拟驱动或隐蔽注入以对抗游戏内核反作弊，不仅彻底背离“零内核驱动、免管理员权限”的产品定位，还会陷入不可持续的对抗与封号风险。
4. **`0.2.0` 清单与传输契约的 4 处结构性卡点**（已核验源码）：
   - `crates/plugin-api/src/manifest.rs` 的 `ExternalManifest::validate_patch` 当前无条件拒绝 `patch.selector.is_some()`（返回 `CapabilityError::ConstraintViolation`），而 `crates/plugin-api/src/lib.rs` 中既有 `Selector` 尚未包含强类型 `Profile` / `Trigger`（`CanonicalInputId`） / `MacroSlot` 语义；
   - `crates/plugin-api/src/manifest.rs` 与 `crates/plugin-api/src/custom.rs` 当前强制所有可写能力与专属设置声明 `ReadbackRule::Exact`（`crates/plugin-api/src/lib.rs` 仅定义 `Exact | Unavailable`），尚未评估板载宏/整表键位映射可能存在的固件规范化或摘要回读语义；
   - `crates/plugin-luau/src/direct.rs` 与 [docs/rigpanel.d.luau](../rigpanel.d.luau) 当前将单次写入计划上限锁定为 `SETTING_LIMIT = 32` 帧、单帧 `after_ms <= 50 ms`、单计划累计等待 `<= 500 ms`（共用 `DEVICE_BUDGET = 3400 ms`），难以覆盖大步数板载宏或整层映射表写入；
   - 现有 `plugin.encode(key, value, context)` 尚未接收强类型 `selector` 与标准 `MacroIr`，亦缺少面向用户编写宏脚本的独立 Luau 类型契约。

## 二、决定：四层解耦模型与务实执行架构

决定采用 **“统一输入本体 → 设备输入面声明 → 统一 `MacroProgram`（Compile-Once + 纯 Rust `IrRuntime`）→ 缺键优雅降级 + 三层务实执行后端”** 的四层解耦架构：

```text
[普通宏可视化编辑器]        [用户 Luau 宏脚本 *.macro.luau]
        │                             │ Compile-Once（隔离 rigpanel-worker.exe，纯计算沙盒，单事务重置）
        │                             ▼
        │                     [MacroCompiler]
        └──────────────┬──────────────┘
                       ▼ 校验并规范化（零 mlua 留在 platform/desktop）
             不可变纯数据 MacroProgram (Macro IR)
                       │
                       ▼ 触发器 CanonicalInputId ∩ 在线设备 input_surface.triggers
         [BindingResolver]（Active / Dormant 缺键灰显 / Blocked / Suspended）
                       │
                       ▼ 按规则动作 × 设备能力 × 用户偏好路由（不静默越界降级）
         [ExecutionPlanner]
          ├──► 1. OnboardFirmwareBackend（可选：GrantClass::Onboard + v4 encode + WorkerFence + CompareAndCommit）
          ├──► 2. DeviceControlBackend（只读 Raw Input / on_report 触发 → 控制面改外设能力，零 OS 注入）
          └──► 3. HostOSBackend（只读 Raw Input / on_report + 纯 Rust IrRuntime + SendInput + SetWinEventHook）
```

### 1. 第一层：统一逻辑输入本体（`CanonicalInputId`）

在平台核心层（`crates/plugin-api` / `crates/platform`）建立设备无关、OS 无关的统一逻辑输入标识 `CanonicalInputId`：

- **语义基准**：以 USB HID Usage Tables 为基础定义标准逻辑输入，涵盖：
  - 标准键盘物理键位（USB HID Usage Page `0x07`，如 `KeyA`、`Enter`、`LeftCtrl`、`F1`，独立于操作系统布局）；
  - 标准鼠标主键与滚轮（`MouseLeft`、`MouseRight`、`MouseMiddle`、`MouseBack`、`MouseForward`、`WheelUp`、`WheelDown`、`WheelLeft`、`WheelRight`）；
  - 标准媒体/消费类键（Usage Page `0x0C`，如 `MediaPlayPause`、`VolumeUp` 等）；
  - 设备扩展物理输入：`MouseAux(n)`、`DeviceAux(n)`、`EncoderCw(n)`、`EncoderCcw(n)`、`EncoderPress(n)`（承载额外侧键、狙击键、DPI 切换键、旋钮与厂商自定义扩展键）。
- **刚性禁止**：**严禁以 Windows `VK_*` 虚拟键码、DirectInput 扫描码或厂商私有键码作为宏脚本与 `MacroProgram` 的标准键名。** Windows 原生码与 `CanonicalInputId` 的转换仅允许存在于传输边界（`RawInputObserver` 与 `HostOSBackend`）以及设备插件的静态声明/事件译码边界。

### 2. 第二层：设备插件职责收口（`input_surface` 与 `onboard_macro`）

设备与宏彻底解耦。设备插件**不拥有宏库、不运行宏调度循环、不监听全局键鼠输入**，职责严格限定为三件事：

1. **静态声明输入面与板载能力（Manifest v4）**：
   - `[input_surface]`：声明设备物理触发器列表 `triggers`（每个物理按键/旋钮绑定稳定的 `CanonicalInputId`、展示标签、可重映射标志及来源通道），并可选附带挂载于透明 `preview.webp`（支持多视角）上的 **2D 归一化热点多边形（`[0.0, 1.0]`）**，直接服务于可视化改键与宏绑定；
   - `[onboard_macro]`（可选）：声明该设备 MCU 支持的板载宏能力画像（支持的动作原语子集、触发模式、最大事件步数、延时粒度与上限、板载槽位数与读回语义）。**所有具体硬件上限参数均待首款实机鼠键协议证据校准，严禁提前臆造冻结。**
2. **上报厂商私有非标准按键（`on_report`）**：对 Windows 标准 HID 栈不可见的厂商私有扩展键（如特定侧键、Fn 组合扩展键、旋钮刻度），经白名单非独占控制集合的 `on_report(ctx, report)` 译码为对应 `CanonicalInputId` 事件，经 `RGP3` 推送至平台事件总线。
3. **可选板载编译（v4 `encode`）**：在具备实机协议证据时，实现 v4 `encode(key, value, context, selector)` 将经平台校验的标准 `MacroIr` 或按键映射编译为硬件帧计划。

**刚性禁止**：**设备插件严禁拦截、独占或接管标准 USB HID 常规键鼠热路径。** 标准键鼠输入始终经 Windows 原生 HID 栈直达应用，RigPanel 仅在需要触发设备控制或主机软件宏时通过平台层只读 `Raw Input` 观察事件；面板退出或崩溃时，外设常规输入与已烧录的硬件板载宏均不受影响。

### 3. 第三层：普通宏与 Luau 宏统一收敛到 `MacroProgram`（Compile-Once + 纯 Rust `IrRuntime`）

- **统一数据表示（`MacroProgram` / Macro IR）**：
  - **普通宏**（可视化编辑器构建的标准按键序列、组合键、连点、层切换、跨设备控制动作）与 **Luau 宏**（用户编写 `*.macro.luau` 脚本，利用 Luau 语法、循环、条件参数化与函数封装生成规则）统一编译/规范化为同一份不可变、可校验、可版本化序列化的纯数据 **`MacroProgram`**（Macro IR）。
  - 校验在落盘与运行前由平台核心统一完成：检查 `ir_version`、合法 `CanonicalInputId`、成对按下/抬起约束、延时与事件总数上限、无零延时死循环、合法目标 `DeviceAction` 能力约束。
- **Compile-Once 沙盒编译模型（严守 2.0 蓝图约束 1 与约束 2）**：
  - `*.macro.luau` **绝不在 `rigpanel-desktop` 或 `rigpanel-platform` 进程中求值**（两 crate 保持零 `mlua` 依赖）。
  - 在导入、保存、重载或参数模板变更时，平台委托隔离的 `rigpanel-worker.exe` 在纯计算沙盒中执行一次 `MacroCompiler`（独占 Windows Job Object、16 MiB Luau 堆上限、严格截止时间、零 HID/文件/网络/进程/OS 接口、禁用外部 `require`、单事务重置状态），产出纯数据 `MacroProgram` 返回平台层缓存。
- **纯 Rust 事件驱动状态机（`IrRuntime`）**：
  - 运行期由 `rigpanel-platform` 内的纯 Rust **`IrRuntime`** 直接消费 `RawInputObserver` 与 `on_report` 事件，配合高精度单调时钟定时器（无忙等）执行动作序列、连点、切换与层栈状态转移。
  - **明确摒弃固定周期 `on_tick()` 轮询模型**。
  - 异常释放保底：规则停用、前台应用切换挂起、设备拔出、解绑或面板退出时，`IrRuntime` 必须自动补齐所有由其压下且尚未释放的按键抬起事件，避免主机侧卡键。
- **阶段边界与隔离约束（面向未来高阶有状态动态 Luau 宏的预留边界）**：
  - `P4`–`P6-C` 阶段**仅实现 Compile-Once 静态编译模型与纯 Rust `IrRuntime`**，不在运行期调用 Luau 回调。
  - 若未来版本确需支持依赖运行期动态分支或反馈状态的高阶有状态 Luau 宏，必须另立独立 ADR 评审，且不得突破以下四条硬边界：
    1. **禁止将 `mlua` 引入 `rigpanel-desktop` 或 `rigpanel-platform`**；
    2. **禁止破坏设备控制面 `rigpanel-worker`（`RGP3`）的单事务可变状态重置原则**——有状态宏脚本若存在，必须隔离在无任何设备句柄、无设备传输权限的独立宏沙箱进程中，与硬件控制面彻底物理解耦；
    3. **禁止回退为固定周期 `on_tick()` 轮询**，仍须为事件边沿或显式一次性定时器驱动，并施加严格单事件时间片、内存上限与熔断机制；
    4. **强杀与状态兜底由宿主掌控**：动态脚本超时或崩溃时宿主立即 `TerminateJobObject` 强杀，并由平台层 `IrRuntime` 统一执行按键释放兜底，绝不牵连设备控制、桌面 UI 或音频通路。

### 4. 第四层：`BindingResolver` 缺键优雅降级与三层务实执行后端

#### A. `BindingResolver` 规则绑定状态机（同一脚本跨设备加载）

同一套 `MacroProgram` 可在任意在线设备组合上直接加载。每当设备热插拔、三模切换或规则编辑发生时，`BindingResolver` 将规则触发器 `CanonicalInputId` 与当前在线设备的 `input_surface.triggers`（及标准键鼠观测集）求交集，为每条规则赋予确定状态：

| 规则状态 | 判定条件 | 运行行为与 UI 呈现 |
| :--- | :--- | :--- |
| **`Active`** | 触发器存在于当前在线设备的 `input_surface.triggers`（或标准键鼠观测集），所选后端满足设备能力、用户偏好与权限要求，且未被前景策略暂停。 | 正常响应触发并执行；UI 显示对应的后端徽标（`板载固件` / `设备控制` / `主机模拟`）。 |
| **`Dormant`（缺键降级）** | 当前在线设备缺少该规则声明的物理触发器（例如脚本包含 `MouseAux(4)` 但当前鼠标仅有标准侧键）。 | **绝不报错、绝不阻断整份脚本加载、不影响同一脚本内其他 `Active` 规则生效**；UI 灰显该规则并明确提示所缺逻辑按键；接入具备该按键的外设后自动重新求值恢复。 |
| **`Blocked`（条件受阻）** | 触发器存在，但因用户偏好限制（如 `OnboardOnly` 下规则含主机动作）、缺少设备授权（`GrantClass::Onboard` / `Adjust`）或超出设备板载约束而无法运行。 | 不执行且**严禁静默切换至未授权或用户禁止的后端**；UI 清晰说明受阻原因与恢复动作（授权 / 调整偏好 / 精简规则）。 |
| **`Suspended`（策略暂停）** | 命中 `SetWinEventHook` 前景应用暂停规则，或用户主动开启全局暂停。 | `IrRuntime` 安全释放进行中按键并暂停触发；前景离开目标应用或取消暂停后恢复。 |

#### B. 三层务实执行后端与 `ExecutionPlanner` 路由表

**安全定位与边界声明**：RigPanel 继续严守“零内核驱动、零 APO、普通用户权限”红线。**本项目明确放弃反作弊对抗：不做内核键鼠驱动、不做主机侧隐蔽输入注入、不与游戏内核反作弊做军备竞赛。**

`ExecutionPlanner` 根据规则动作集合、目标设备 `[onboard_macro]` 能力、已授予权限与用户执行偏好（`ExecutionPreference`）决定唯一执行后端：

1. **`OnboardFirmwareBackend`（硬件板载，可选）**：
   - 动作全为纯 HID 原语，目标设备插件声明 `[onboard_macro]` 且规则落入硬件约束，且持有 `GrantClass::Onboard`；
   - 复用既有 `GrantClass::Onboard` + v4 `encode` + 预派发持久化 `WorkerFence` + 单事务 `CompareAndCommit` 写入外设 MCU 并经读回核验；写入完成后脱离宿主软件独立运行。
2. **`DeviceControlBackend`（跨设备硬件联动）**：
   - 通过只读 `Raw Input`（按 `PhysicalDeviceKey` 严格区分多台同类物理设备，避免多只鼠标/键盘串触发）或设备 `on_report` 观察触发，仅调用既有控制面修改目标外设已授权能力（如鼠标侧键/旋钮调节 DAC 音量、切换 PEQ 预设或切换鼠标 DPI），**零 OS 键鼠输入注入**；
   - 完全复用 [架构 2.0 演进蓝图](../architecture-v2-blueprint.md#联动优先级与退出恢复规划规则) 中的“前景联动优先级、首次接管保存原值、退出按需恢复、断开/休眠/崩溃不补写”契约。
3. **`HostOSBackend`（标准软件宏执行）**：
   - 通过只读 `Raw Input`（按 `PhysicalDeviceKey` 区分来源）与可选 `on_report` 观察输入，由纯 Rust `IrRuntime` 经标准 Windows API（`SendInput`）输出普通宏与主机侧 Luau 宏；
   - 结合零轮询 `SetWinEventHook` 提供按前台应用自动切换宏集或自动暂停软件宏规则的能力；
   - **UI 诚实标识与适用声明**：UI 必须清晰标注每条规则的实际运行后端（`板载固件` / `设备控制` / `主机模拟`）；明确声明 **`HostOSBackend` 仅面向日常办公、单机游戏与允许软件宏的环境，不提供任何反作弊安全保证**。

**`ExecutionPlanner` 路由决策表**：

| 规则动作类型 | 用户偏好 (`ExecutionPreference`) | 硬件板载可行且已授权？ | 规划结果（后端 / 状态） | 补充约束 |
| :--- | :--- | :--- | :--- | :--- |
| 纯设备控制动作（调音量/切 PEQ/切 DPI 等） | `OnboardOnly` | — | `Blocked` | 跨设备控制无法烧录至单一外设固件，不静默越权执行。 |
| 纯设备控制动作 | `DeviceControlOnly` / `PreferOnboard` / `HostFallbackAllowed` | — | **`DeviceControlBackend`** | 需目标外设对应 `Adjust` / `Onboard` 授权与有效会话绑定，零 OS 输入注入。 |
| 纯 HID 原语（键鼠序列/组合/延时） | `OnboardOnly` | 是 | **`OnboardFirmwareBackend`** | 经 v4 `encode` + `WorkerFence` + `CompareAndCommit` 写入并核验。 |
| 纯 HID 原语 | `OnboardOnly` | 否（无能力/超限/未授权） | `Blocked` | **绝不回退主机模拟**，UI 展示具体超限或待授权原因。 |
| 纯 HID 原语 | `PreferOnboard` | 是 | **`OnboardFirmwareBackend`** | 若实际编译或写入失败，报告失败并停止，**绝不静默切换为 `HostOSBackend`**。 |
| 纯 HID 原语 | `PreferOnboard` | 否（无板载能力或超硬件约束） | 仅当用户显式开启主机回退时进入 **`HostOSBackend`**，否则 `Blocked` | UI 明确展示“主机模拟”徽标与非反作弊适用提示。 |
| 纯 HID 原语 | `DeviceControlOnly` | — | `Blocked` | 禁止 OS 键鼠输入注入，也不触发板载烧录。 |
| 纯 HID 原语 | `HostFallbackAllowed` | 任意 | 若未显式指定板载则路由至 **`HostOSBackend`**（或按规则显式选定板载） | 受 `SetWinEventHook` 前景应用自动切换/暂停规则约束。 |
| 混合动作（HID 原语 + 设备控制或主机层切换） | `HostFallbackAllowed` | — | **`HostOSBackend`** + **`DeviceControlBackend`** 协同 | 由 `IrRuntime` 统一编排并标为“主机模拟 + 设备控制”；其余偏好下为 `Blocked`。 |

## 三、被否决方案（Considered Options）

1. **被否决：固定周期 `on_tick()` 轮询模型**
   - 理由：按固定帧率（如 1–10 ms）轮询触发宏与脚本状态会制造持续定时器唤醒，破坏托盘空闲态低 CPU/低功耗目标（与 ETW 10 分钟空闲门禁直接冲突），同时在定时边界引入输入抖动。改用基于 `Raw Input` / `on_report` 与单调时钟事件定时器的纯 Rust 事件驱动 `IrRuntime`。
2. **被否决：将 `mlua` 嵌入 `rigpanel-platform` 或 `rigpanel-desktop`**
   - 理由：直接违反蓝图约束 1（`desktop`/`platform` 零 `mlua` 传递依赖）与约束 2（持久 Worker 单事务状态重置），会把 Luau C/C++ 运行时与脚本崩溃/内存泄漏风险带入主进程。改用 Compile-Once 模式在隔离 `rigpanel-worker.exe` 内求值一次产出纯数据 `MacroProgram`。
3. **被否决：主机侧内核虚拟驱动（KMDF / HID Minidriver）或隐蔽注入做反作弊对抗**
   - 理由：需要管理员权限安装内核代码并维护驱动签名，直接违背 RigPanel “零内核驱动、零 APO、普通用户权限”的核心原则；内核缺陷可致整机蓝屏，且与现代游戏内核反作弊的军备竞赛既不可持续也无法对玩家给出诚实的安全承诺。改采三层务实后端 + 诚实标注边界 + `SetWinEventHook` 前景自动暂停。

## 四、Manifest v4 与 `rigpanel.d.luau` 的 4 处结构性卡点演进规划

以下 4 项均作为 **Manifest v4（`P4 / #46`）规划契约** 记录，**不修改 `0.2.0` 现有 Rust 契约与 [docs/rigpanel.d.luau](../rigpanel.d.luau) 已有签名**；所有涉及真实硬件协议细节的参数均须**待首款实机鼠键协议证据校准**后再冻结：

1. **放开并强类型化 `CanonicalPatch::selector`（引入 `PatchSelector`）**：
   - `0.2.0` 现状：`crates/plugin-api/src/manifest.rs` 的 `validate_patch` 无条件拒绝 `patch.selector.is_some()`；`crates/plugin-api/src/lib.rs` 现有 `Selector` 仅含索引型枚举（`Band` / `Stage` / `Key` / `Layer` / `Slot`）。
   - v4 规划：引入强类型 `PatchSelector`，新增 `Profile`、`Trigger`（携带 `CanonicalInputId` 及可选 `profile`/`layer` 作用域）、`MacroSlot`（携带槽位与可选 `profile`），并与既有索引维度整合；仅当 Manifest v4 中对应能力显式声明支持的选择器类型与合法边界时，`validate_patch` 才放行该 `selector`。
2. **证据驱动的 `ReadbackRule` 演进规划**：
   - `0.2.0` 现状：`crates/plugin-api/src/lib.rs` 仅提供 `ReadbackRule::{Exact, Unavailable}`，`manifest.rs` 与 `custom.rs` 强制所有可写能力/专属设置使用 `Exact`。
   - v4 规划：坚持“无有效读回验证不得开放写入”红线；针对板载宏与整表按键映射在真实固件中可能出现延时量化对齐、内部规范化存储或仅返回槽位校验摘要（CRC/哈希）而非原样逐字节回吐的情况，规划按首款鼠键实机协议证据评估引入 `ReadbackRule::Normalized`（按已证实规范化规则等价比对）或 `ReadbackRule::SlotDigest`（比对设备槽位摘要与本地预期摘要）。在拿到实机证据前，不提前降低 `Exact` 要求，也不冻结具体摘要算法。
3. **`RigPanelPlannedReport` 写入计划延迟与帧数预算演进**：
   - `0.2.0` 现状：`crates/plugin-luau/src/direct.rs` 与 [docs/rigpanel.d.luau](../rigpanel.d.luau) 将单次计划限制在 `SETTING_LIMIT = 32` 帧、单帧 `after_ms <= 50 ms`、单计划总延时 `<= 500 ms`（整体 Worker 预算 `DEVICE_BUDGET = 3400 ms`）。
   - v4 规划：普通标量与 PEQ 沿用既有严紧上限；针对 `GrantClass::Onboard` 下的大步数板载宏或整表键位写入，在 v4 规划**按能力类别分级预算**或**显式分块提交机制（Chunked Commit）**，确保大事务仍受单块帧数、总耗时截止时间、`WorkerFence` 持久化围栏与读回核验约束。具体帧数上限、单帧等待上限、分块粒度与超时阈值均**待首款实机协议证据校准**。
4. **设备侧 v4 `encode` 选择器/`MacroIr` 扩展与独立用户侧 `@rigpanel/macro` 声明草案**：
   - 设备侧：`plugin.encode` 与 `plugin.read` 在 v4 可选接收第 4/第 3 参数 `selector: PatchSelector?`，当 `key` 为 `"macro.onboard"` 或键位映射能力时接收经平台校验的标准 `MacroIr` / 映射值；向后 100% 兼容 `0.2.0` v1–v3 回调签名。
   - 用户侧：新增独立于设备插件契约的 `@rigpanel/macro` 静态类型声明草案，用于 `*.macro.luau` 编辑器智能补全与 Compile-Once 静态校验。完整类型草案见 [docs/proposals/rigpanel-macro-v4.d.luau](../proposals/rigpanel-macro-v4.d.luau) 与下文附录。

## 五、路线图前置与可视化主线校准

1. **契约前置至 `P4 (#46)`**：将 `CanonicalInputId`、`PatchSelector`、`[input_surface]`、`[onboard_macro]` 画像与基础 `MacroProgram`（Macro IR）数据结构从 `P6-C` 前置整合进 `P4 (#46)`，避免首款鼠键插件接入时被迫用临时 `setting.<id>` 堆砌按键映射与宏槽位导致大规模返工。
2. **可视化改键主线收敛为 2D 预览图 + 归一化热点**：将 `P6-A (#47)` 原生 D3D11 3D 视口在蓝图与 [ADR 0014](0014-3d-product-preview-and-d3d11-viewport.md) 中明确降级为**远期可选实验项（Deferred / Optional）**；`P6-B (#48)` 可视化改键与宏映射主线直接建立在 `P1-B (#41)` 透明 `preview.webp`（支持多视角）+ 2D 归一化热点多边形绑定 `CanonicalInputId` 之上，不再被 3D 视口阻塞。
3. **`P6-C (#49)` 聚焦执行与编排闭环**：聚焦 `MacroCompiler`（`rigpanel-worker.exe` Compile-Once 求值）、纯 Rust `IrRuntime`、`BindingResolver` 缺键降级、三层执行后端、可视化普通宏编辑器、Luau 宏导入管理、`SetWinEventHook` 前景自动切换/暂停与安装器正式签名快照门禁（`#27`）。

## 六、后果与权衡（Consequences）

- **正面收益**：设备插件保持轻薄与无状态，新接入鼠键无需重写宏系统；用户编写一份普通宏或 Luau 宏即可跨多款外设通用并在缺键设备上优雅降级；`desktop`/`platform` 维持零 `mlua` 与零轮询架构洁净度；诚实的后端标识与边界声明规避反作弊军备竞赛与内核稳定性风险。
- **代价**：核心需维护 `CanonicalInputId` 与 Windows Raw Input / `SendInput` 映射表、只读 `Raw Input` 按 `PhysicalDeviceKey` 归属识别逻辑、`MacroCompiler` 纯计算沙盒入口以及 `IrRuntime` 卡键释放兜底状态机；在禁止软件宏的强反作弊竞技游戏中，不具备 `[onboard_macro]` 硬件能力的设备无法使用按键序列宏（仅支持板载或纯设备控制）。

## 附录：Manifest v4 与 `@rigpanel/macro` 契约草案摘要

完整可执行类型检查草案见独立文件 [docs/proposals/rigpanel-macro-v4.d.luau](../proposals/rigpanel-macro-v4.d.luau)（**当前为 v4 草案，未在 `0.2.0` 生效，不影响现有 [docs/rigpanel.d.luau](../rigpanel.d.luau)**）。

### 1. Manifest v4 输入面与板载宏画像概念草案（字段与上限待首款实机证据校准）

```toml
# 示例结构草案，所有具体数值上限与回读规则待首款实机鼠键协议证据校准
[input_surface]
views = [
  { id = "top", image = "assets/preview-top.webp" },
  { id = "side", image = "assets/preview-side.webp" },
]

[[input_surface.triggers]]
input = "mouse_back"        # CanonicalInputId，严禁使用 Windows VK_* 或厂商私有键码
label = "侧键后退"
remappable = true
source = "standard_hid"     # 或 "vendor_report"（由 on_report 上报的非标准键）
view = "side"
# 归一化 2D 热点多边形顶点 [[x, y], ...]，坐标范围 [0.0, 1.0]
hotspot_polygon = [[0.42, 0.36], [0.54, 0.36], [0.54, 0.48], [0.42, 0.48]]

[onboard_macro] # 可选：仅当具备实机板载写入与读回验证证据时声明
supported_ops = ["key_down", "key_up", "mouse_down", "mouse_up", "delay"]
supported_triggers = ["once_on_press", "hold_repeat"]
max_slots = 8               # 待首款实机证据校准
max_events_per_slot = 64    # 待首款实机证据校准
delay_granularity_ms = 1    # 待首款实机证据校准
max_delay_ms = 65535        # 待首款实机证据校准
readback = "exact"          # 后续按实机证据评估 "normalized" / "slot_digest"
```

### 2. 设备侧 v4 `encode` 选择器扩展摘要（向后兼容 `0.2.0`）

```luau
-- 仅用于 Manifest v4 规划草案，详见 docs/proposals/rigpanel-macro-v4.d.luau
encode: ((
    key: RigPanelSettingKeyV4,
    value: RigPanelSettingValueV4, -- 含 MacroIr / TriggerBinding 等 v4 类型
    context: RigPanelReadContext?,
    selector: PatchSelector?       -- Profile / Trigger(CanonicalInputId) / MacroSlot 等
) -> { RigPanelPlannedReportV4 })?
```

### 3. 用户侧 `*.macro.luau`（`@rigpanel/macro` Compile-Once）示例

```luau
-- 在隔离 rigpanel-worker.exe 中沙盒求值一次，产出纯数据 MacroProgram (Macro IR)
-- 运行期由纯 Rust IrRuntime 事件驱动执行，禁止 on_tick() 轮询与设备 I/O
return macro.program({
    ir_version = 1,
    name = "桌面工作流示例",
    rules = {
        -- 规则 1：跨设备硬件联动（DeviceControlBackend，零 OS 输入注入）
        macro.rule({
            id = "mouse_aux_mute_dac",
            name = "鼠标扩展键切换 DAC 静音",
            trigger = macro.input("mouse_aux:1"), -- 若当前鼠标无此物理键，自动降级为 Dormant
            trigger_mode = "once_on_press",
            preference = "device_control_only",
            actions = {
                macro.device_patch({
                    target = { category = "dac_amp" },
                    capability = "audio.device.mute",
                    value = "toggle",
                }),
            },
        }),
        -- 规则 2：标准 HID 原语序列（可按设备能力与偏好路由至板载固件或主机模拟）
        macro.rule({
            id = "quick_combo",
            name = "标准组合动作",
            trigger = macro.input("mouse_forward"),
            trigger_mode = "once_on_press",
            preference = "prefer_onboard",
            actions = {
                macro.key_down("LeftCtrl"),
                macro.key_tap("KeyC"),
                macro.delay(15),
                macro.key_up("LeftCtrl"),
            },
        }),
    },
})
```

---

本决定扩展并联动 [ADR 0001](0001-keep-control-off-the-audio-path.md)、[ADR 0003](0003-canonical-capabilities-and-protocol-adapters.md)、[ADR 0010](0010-single-scoped-direct-hid.md)、[ADR 0012](0012-dedicated-persistent-worker-and-event-bus.md)、[ADR 0014](0014-3d-product-preview-and-d3d11-viewport.md) 与 [ADR 0015](0015-universal-peripheral-plugin-platform.md)。阶段划分与验收门禁见 [架构 2.0 演进蓝图](../architecture-v2-blueprint.md)。
