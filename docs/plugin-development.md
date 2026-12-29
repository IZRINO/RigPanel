# 插件开发说明

本文说明 RigPanel `0.2.0` 的外部 Luau 设备插件接口和用法。`0.2.0` 已退役 `0.1.0` 的随附设备适配器、永久槽 `1`/`2`、`Verified` 分路及厂商在线预设拉取；所有设备控制均由 `.rgp` / `.rgp.luau` 外部包经单轨受限 HID 直通（`DirectHid`）承载，包内 `eq_presets` 与本机 `custom.json` 离线运行。其余设备域、Profile 和联动仍在规划。[架构](architecture.md) · [架构 2.0 演进蓝图](architecture-v2-blueprint.md) · [PureAural 开发记录](pureaural-development.md)

## 三条原则

1. **声明即界面（Manifest-Driven UI）。** 主软件定义能力的含义、单位、控件和命令。插件只声明本设备经验证的子集和约束；未声明的项不生成控件。未知参数不是“采用通用默认值”。
2. **无状态协议翻译（Stateless Codec）。** 相同的标准输入与设备约束产生相同的协议操作；设备回复解码成标准值。一次调用内可以持有句柄、缓冲区，但不记住上一次的设备、Profile、快照或授权。实际 I/O 在受监督的 worker 内进行；插件不是宏播放器、进程监听器或音频处理器。
3. **零默认设备回退。** 发现回答“有这种型号吗”，写入必须回答“是刚才选中的这一台、这个接口吗”。遇到两台无法区分、拔插、目的端点不明或权限失败就停止；不尝试系统默认声卡、第一只鼠标或同一接收器下的其他设备。

## 标准能力模型（Canonical Capability Schema）

标准模型由主软件定义，插件引用，不为每家厂商复制一份。区分四件事：**描述**列出可以表达的值，**补丁**指定期望值，**命令**请求一次动作，**读回**才说明观察到的状态。型号的清单不能充当物理目标，Profile 里的值不能充当读回。

```rust
// 概念结构，不是 IPC 帧。随附描述实际使用静态引用，只读型号目前只有一条匹配规则。
struct CapabilityManifest {
    plugin_id: PluginId, schema_version: u16, grant_version: u16,
    matches: Vec<MatchRule>, capabilities: Vec<CapabilityDescriptor>,
}
struct CapabilityDescriptor {
    id: CapabilityId, scope: TargetRole, value: ValueSpec,
    access: Map<Operation, GrantClass>, atomic_unit: AtomicUnit,
    readback: ReadbackRule, evidence: EvidenceRef,
}
enum ValueSpec {
    Bool, Integer { unit: Unit, min: i64, max: i64, step: i64 },
    Choice(BoundedEnum), Record(TypedFields), List { item: Box<ValueSpec>, max_items: u16 },
}
enum Operation { Read, Write, Invoke }
enum GrantClass { Inspect, Adjust, Onboard, SampleMic }
struct CanonicalPatch   { capability: CapabilityId, selector: Option<Selector>, value: Value }
struct CanonicalCommand { capability: CapabilityId, action: ActionId, args: TypedArgs }
struct ObservedState    { capability: CapabilityId, selector: Option<Selector>, result: Observation }
enum Observation { Known(Value), Unknown(Reason), Unavailable(Reason) }
```

`MatchRule` 描述精确 VID/PID、连接模式、物理父子关系与目标接口/集合角色；依赖固件或接收器配对时也须限定。`selector` 只能是核心认识且在约束内的频段、档位、键、层或槽，不能是端点路径或厂商命令。`Value` 必须符合对应的 `ValueSpec`，不是任意 JSON。

`scope` 指作用在哪种目标上，不是目标的地址。`atomic_unit` 指一旦改动必须一起快照、验证和恢复的最小完整设置。`readback` 声明如何比较：精确相等，或按有实测依据的量化规则；没有可核验的读回就不能声明设置写入。`schema_version` 标识标准语义，`grant_version` 标识授权范围，两者均不是 IPC 版本。

### 当前检查与设置接口

- [`ExternalManifest`](../crates/plugin-api/src/manifest.rs) 承载全部外部包能力描述。[共用校验器](../crates/plugin-api/src/schema.rs)先查描述，再按原值检查布尔、整数步进、枚举、有界列表和完整记录；不做类型转换或修正。`validate_patch` 对未声明的能力、未声明的写操作直接拒绝；即使通过数据校验也不产生授权。`CanonicalCommand` 目前没有执行入口。
- `0.2.0` 仅通过外部包加载设备检查与设置能力；历史 `0.1.0` H6 Air `audio.endpoint_inventory` 与 PureAural 随附入口已随槽 `1`/`2` 退役。[PureAural 开发记录](pureaural-development.md)
- `0.2.0` 使用 `RGP1` 操作 `1` 执行平台发现，固定检查与设置控制统一经 `RGP2` 外部操作 `6` 执行；`RGP1` 操作 `2`、`3`、`5` 及 `RGP2` 操作 `4` 已退役并拒绝。`RGP1` 检查正文编解码仅用于同一可执行文件的宿主与 worker。编码为 `{"version":1,"report":{"total":…,"observations":[…]}}`，标准值带类型标签、记录键有确定顺序。两端检查能力和值，接收时先验 **32 KiB** 上限。仅接受本编码器产生的紧凑表示（允许 JSON 外层空白），未知字段、重复键、错能力、无效值或非规范结构均拒绝。最多列前 16 只且保留总数。[检查正文](../crates/platform/src/inspect_wire.rs) · [worker 协议](../crates/plugin-host/README.md)
- 设置控制使用 `RGP2` 外部操作 `6`。`SessionBinding` 由平台明确建立，只在当前宿主内存保留。适配器可提供比较标记，例如 PureAural 用设备的 PEQ 预设编号核对预检、提交和读回，同时可将该编号作为只读专属设置呈现；主程序预设库仅读取包内 `eq_presets` 与本机 `custom.json`。

### 能力域

下表是核心词汇，不是三款外设的功能表。每款设备只选有证据的行及字段；枚举、维度和步进不能由品牌、另一型号或 Windows 控件反推。

| 域与能力 ID 示例 | 标准值 / 行为 | 声明时必须交代 |
| --- | --- | --- |
| `audio.output.volume`、`audio.output.mute`；`audio.mic.volume`、`audio.mic.mute` | 播放或采集端点的归一化音量（整数千分比），软件静音为布尔值。 | 端点方向、可读写项、量化精度；软件静音不是实体开关状态。 |
| `audio.eq.preset`、`audio.eq.geq`、`audio.eq.peq` | 预设为主程序管理的曲线。GEQ 是频率与增益。现有 PEQ 类型包含十段峰值滤波、整数 Hz、百分之一 dB 与百分之一 Q，以及整数 dB 的全局增益。 | 固定/可变中心频率、频段数、增益/频率/Q 的范围与步进、滤波类型、整条曲线或独立频段。 |
| `audio.drc` | 按证据描述启用、离散档位或可调参数；有阈值时注明单位及量程。 | 不凭空添加压缩比、阈值、档名。参数回读不能替代对目标应用的输入/输出测量。 |
| `audio.mic.sidetone`、`audio.mic.agc`、`audio.mic.test` | 侧音只到本盒；AGC 描述启用或经验证的调节项；测试是主动开始/停止的命令，不是 Profile 属性。 | 测试须单独同意、限时、可停止，只返回电平等摘要，不保存原始音频；回听另行明确选择。不得绕过实体静音或误开其他麦克风。 |
| `mouse.dpi.stage`、`mouse.dpi.active` | 按档设置 X/Y DPI（整数），活动档单列。 | 档数、档索引、各轴范围和步进、是否只能联动两轴。不能把分别设置的 X/Y 静默合并。 |
| `mouse.polling_rate`、`mouse.lod`、`mouse.debounce`、`mouse.remap` | 回报率 Hz（v4 整数 `hertz` `125..=8000` 或带可选 `hz` 后缀的数值枚举，最多 32 项）；静默高度（LOD）为有出处的 `choice`；防抖为时长 ms（v4 整数 `millisecond` `0..=50` 或带可选 `ms` 后缀的数值枚举）；改键为 `trigger_binding`（`selector = "trigger"`）。 | 列出允许的速率、单位、枚举、可映射键及动作；没有距离换算依据就不显示毫米。 |
| `mouse.motion_sync`、`mouse.angle_snap`、`mouse.ripple_control`、`mouse.sensor_angle`、`mouse.sensor_mode`、`mouse.bhop_delay` | v4 传感器与运动控制：`motion_sync` / `angle_snap` / `ripple_control` 为 `bool`；`sensor_angle` 为 `integer`（`unit = "degree"`，`-30..=30`）；`sensor_mode` 为 `choice`（1–32 项非空唯一字符串）；`bhop_delay` 为 `integer`（`unit = "millisecond"`，`0..=1000`）或十进制毫秒 `choice`（可带 `ms` 后缀，`0..=1000`，数值唯一、1–32 项）。 | 仅按型号级实测证据逐项声明；角度、模式与防误跳延时不得跨型号或跨传感器假设通用。 |
| `keyboard.remap`、`keyboard.layer` | `(层, 键) → 标准动作`，层的选择/内容按声明区分。 | 层数、键集合、保留键、作用域以及一键或整层提交。 |
| `keyboard.actuation`、`keyboard.rapid_trigger`、`keyboard.dead_zone`、`keyboard.socd`、`keyboard.polling_rate` | 磁轴触发行程为 `integer`（`unit = "micrometer"`，`100..=4000`）；Rapid Trigger（RT）为 `rapid_trigger` 记录（`enabled` / `continuous` 布尔值，以及 `press_um` / `release_um` 整数 `micrometer` `10..=4000`）；死区 `keyboard.dead_zone` 为 `integer`（`unit = "micrometer"`，`0..=2000`）；SOCD 为 `bool` 或 `choice`；回报率为 `integer`（`unit = "hertz"`，`125..=8000`）或可带 `hz` 后缀的数值 `choice`。 | 每键或整组、有效行程与精度、RT 是否分方向、死区上下界顺序、SOCD 允许的配对/模式；各项独立声明。 |
| `macro.onboard` | 用下述 Macro IR 表达板载宏，按归属槽编译。 | 支持的事件、触发模式、事件数、时长、槽容量，是否可覆盖后读回并恢复。主软件托管执行是另一种权限和运行方式。 |
| `lighting.effect`、`lighting.brightness` | 基础原语如关闭、常亮、呼吸；颜色、周期只在该原语支持时出现；亮度为整数千分比。 | 分区/单灯/整机、原语枚举、亮度范围及步进。灯效是可选声明。 |
| `power.battery`、`power.sleep_timeout`；`device.slots`、`device.active_profile`、`device.firmware_version` | 电量为只读百分比及充电态；休眠为 `integer`（`unit = "second"`，`0..=7200`）或可带 `s`/`m` 后缀且折算至 `0..=7200` 秒的 `choice`；`device.active_profile` 为 `integer`（`unit = "count"`，`1..=16`）或可带 `profile_` 前缀的十进制档号 `choice`（`1..=16`，数值唯一、1–32 项）；板载槽信息、固件版本只读。 | 不把未知电量显示为零。切槽（`device.active_profile`）若隐含修改多项且不能完整验证、恢复，就不开放写入。固件信息不授予升级权限。 |

### 约束怎样变成控件

以下 JSON 是同一份**虚构的离线夹具**中的描述、输入和回读，不是完整清单或线上帧。步进 `100` 仅为测试整步校验，不代表任何具体设备的硬件参数。

```json
{
  "descriptor": {
    "id": "audio.output.volume",
    "scope": "playback_endpoint",
    "value": {"kind": "integer", "unit": "permille", "min": 0, "max": 1000, "step": 100},
    "access": {"read": "inspect", "write": "adjust"},
    "atomic_unit": "endpoint", "readback": "exact", "evidence": "fixture-only"
  },
  "patch": {"capability": "audio.output.volume", "selector": null, "value": 600},
  "observed": {"capability": "audio.output.volume", "selector": null, "result": {"known": 600}}
}
```

GPUI 对布尔值画开关，对 `choice` 的稳定枚举 ID 画选项，对定点数给带单位的输入/步进控件；有界记录、列表使用核心的频段、档位、键位或宏编辑器。CLI、导入器和 worker 使用同一套校验：整数须在 `[min,max]`、`step > 0` 且 `(value - min)` 整除 `step`；同时检查枚举成员、列表上限、必填字段和跨字段限制。拒绝越界、未知字段或不支持的组合，不静默取整、截断或降级。

`access` 是**可申请**的操作及权限类别，不是已授权位图：只读值只展示；可写但未授权时可请求单独授权；断开、绑定失效或读数未知时不得据此写入。主动测麦的 `invoke: sample_mic` 和板载写的 `write: onboard` 均不由 `adjust` 隐含授予。界面与 CLI 不解释厂商私有字段。

### 宏中间表示（Macro IR）

核心记录、编辑、存储带版本的 IR：逻辑按键按下/抬起、延时（整数 ms）、鼠标按钮按下/抬起、相对移动与滚轮；触发模式可表达按一次、按住或切换。记录须由用户主动开始/停止，不默认全局监听输入。以下仅是标准 IR 示例，没有设备字节：

```json
{
  "ir_version": 1, "trigger_mode": "once_on_press",
  "events": [
    {"op": "key_down", "input": "KeyA"},
    {"op": "delay", "ms": 20},
    {"op": "key_up", "input": "KeyA"}
  ]
}
```

核心先检查事件成对、时间/长度上限、触发能否停止，以及设备是否支持每一种事件。**硬件板载编译**只翻译已支持的 IR；不支持精度、触发方式或容量就明确拒绝，不丢事件。编译不写槽，写槽另需板载授权、可读快照和验证。**主软件托管执行**涉及输入注入、焦点与异常释放，留待后续评审；编译失败不能自动转为主机播放。本阶段没有宏录制或执行实现。

## 适配契约（Adapter Contract）

下列是宿主与插件之间的能力契约。核心决定是否做、对谁做、失败怎么办。外部 Luau 插件通过 `manifest.toml` 与受限 HID 回调负责标准值与设备协议之间的转换。

| 接口（概念签名） | 输入、输出与禁止事项 |
| --- | --- |
| `manifest` | 静态清单元数据。核心可在不运行插件的情况下查看匹配规则、能力和约束；清单不执行硬件探测。 |
| `probe/discover(evidence) → MatchFacts` | 启动推荐由平台只读 PnP 按清单匹配，不执行插件。授权后的 worker 才能就候选接口补充只读证据；返回匹配/不匹配/无法确定，不能触发试写。 |
| `verify_target(binding, role, transport) → VerifiedTarget` | 平台先核对会话引用与连接代次；worker 核对物理归属、方向、接口/集合与模式。返回仅本次调用有效的已验证目标。不能凭 VID/PID 重建绑定，不能接收 Profile 指定的设备路径。 |
| `read_state(target, capability, selector) → ObservedState` | 从已验证目标读取并解码；区分确定值、未知和不可用。数值与单位和描述一致，状态不附厂商帧或实例串。 |
| `apply_patch(target, patch, expected_before) → WriteReceipt` | 单能力、单单元，在同一已验证句柄上比对写前值，编码并提交。回执不是成功验收，核心另用读回对照。适配器不能替宿主重发或回滚。 |
| `compile_macro(ir, constraints) → CompiledPlan`（可选） | 纯编译，不接触设备。预检只回支持/拒绝和有界摘要；实际写槽时在本次 worker 内从同一 IR 重新编译，不跨 worker 缓存字节，不提供外部原始帧入口。 |

`CanonicalCommand` 走独立的 `Invoke` 分派，不伪装成可保存属性。例如主动测麦由核心管同意、停止和资源释放；适配器只给出已绑定的采集目标或经证实的命令映射。不经 IPC 传 PCM，不占用游戏或语音应用的声流，也不为了测试延长 worker 的 4 秒截止时间。

### 例一：端点音量，不打开音频流

1. 输入上述标准补丁。核心验证目标角色是播放端点、操作授权和清单约束；选择的是盒 A 时，确认端点由盒 A 的接口提供，方向正确。即使两个盒名称相同也不借用盒 B。`600` 是夹具值，非推荐音量。
2. 以受控会话中**已证实归属的端点 ID** 调用 Core Audio 的 `IMMDeviceEnumerator::GetDevice`，在该设备上 `IMMDevice::Activate(IAudioEndpointVolume)`；解析不出同一目标即停止，不调用 `GetDefaultAudioEndpoint`。读出原 `GetMasterVolumeLevelScalar`，转为可无损恢复或在已验证精度内恢复的标准快照，交回核心。
3. 写 worker 再验授权、绑定和前置值。在夹具映射中将千分比 `600` 换算为归一化标量 `0.6`，在同一端点调用 `SetMasterVolumeLevelScalar`。此量不是 dB，也不是与听感或声压线性对应的百分比。静音是独立能力，不能用写零音量代替。
4. 从同一目标读回标量、解码成标准值，按事前声明且实测的精度比较；差异按[失败流程](architecture.md#写操作生命周期)处理。这里只说明系统接口的转换，**不构成任何具体型号的实机写入验证**。

### 例二：类雷蛇 / ATK HID 鼠标的一档 DPI

**结构示意，不是真机抓包，不是兼容声明；ATK 的每个协议字段均待硬件实测验证。** 不能把另一品牌或型号的报告号、字节序、校验方式或 DPI 换算公式搬过来。

```text
标准输入：mouse.dpi.stage，selector = 档 S，value = { x: X, y: Y }
写方向：标准值 → 该型号的档位和轴值编码 → 目标集合的一次设置操作
帧的字段角色（不表示字节顺序）：<报告标识?> <操作?> <档?> <轴值?> <其他必需字段?>
读方向：目标集合的状态报告 → 解码档、X、Y → 同一 selector 的标准读回
```

1. 核心核验档 S 存在、两轴是否能独立设置、范围/步进及写权限。用会话绑定选定物理鼠标、传输模式与 HID 集合；无线接收器还须证明对应哪只配对鼠标，不能只认接收器 VID/PID。
2. 适配器解码对该档的真实读回，核心留下写前快照。只有受审证据能确定报告类型、字段位置/长度、字节序、轴换算及是否需要校验；任一未知就没有可写描述，不试发探测帧。
3. 写前复核同一集合与快照，将 `S/X/Y` 编到已核实的设备操作并提交；用已证明的读操作取回实际档和轴值，再解码、比较。仅收到 ACK 不算成功。只支持整张档表且不能安全快照、提交、恢复时，不冒充支持独立档写入。

## 新增设备 / 新增写能力 SOP

1. **先存证据。** 在 `docs/research/<型号>.md` 记录精确 SKU、固件、连接模式、型号级 VID/PID、接口拓扑、读回来源、已证/未知和复验条件。有线、2.4G 和不同固件分别判断。公开夹具用合成标识和获准记录的字段关系；不提交实例串、序列号、端点 GUID、设备日志、录音、账户路径、凭据或厂商专有数据。无证据标“待硬件实测验证”，不注册可写能力。
2. **先对齐语义。** 优先复用已有标准能力。新的共用语义先在核心定义单位、范围、操作、失败和恢复语义，提供共用展示和校验，再做适配。仅用于设备页的厂商特有功能可声明为插件专属设置。选定可逆单元后，检查请求和回复符合 32 KiB UTF-8 正文及每次 4 秒预算。[架构](architecture.md#工作进程与能力调用) · [ADR 0005](adr/0005-plugin-specific-device-settings.md)
3. **编写外部插件包。** `0.2.0` 不再内置设备适配器（历史 `CATALOG` 与永久槽 `1`/`2` 已退役）。所有设备适配均使用可分享 `.rgp` / `.rgp.luau` 包，并在独立文件夹或夹具中附带离线测试；候选匹配不产生任何操作授权。[可分享 Luau 插件](#可分享-luau-插件)
4. **显式升级授权。** 新能力、由读变写、增加采集/板载副作用、扩大目标、约束或操作权限，只要使旧同意覆盖更广，都要提高 `grant_version` 并重新让用户选择操作。旧授权不继承新范围；纯文案修改不扩大授权。撤销即禁止下一次调用、补偿也不能越权。
5. **先失败测试，后实现。** 从核心公开操作经假传输记录“对哪个目标写了几次”，不要只比 UI 文案。根据下表加离线夹具，再实现最小适配，运行[测试指南](testing.md)的离线验证。
6. **另做 `#[ignore]` 真机用例。** 标明所需 SKU、固件、连接模式、独立测试机、显式授权和恢复步骤，人工选择单个用例；默认 CI 不触碰设备。音频端点与外设写入测试须在独立干净环境区分播放/采集、另一默认端点、双机、拔插与睡眠；有其他默认端点是环境前提，不在脚本里改路由。新外设须同时证明另一台未被更改。按许可做读回、恢复及实效测量，不改在用主机驱动/音量、不自动开麦克风。按型号公开脱敏结果；离线通过不等于真机通过。

| 必备离线夹具 | 应观察到的结果 |
| --- | --- |
| 同厂错 PID、相似名称、只有子接口、固件/接收器拓扑不符 | 不匹配或只给有依据的只读能力；不试写。 |
| 两个同型号目标、扫描顺序对调、拔出再插回、睡眠后代次变化 | 只命中所选实例；旧绑定报失效，另一台写入次数为零。 |
| 旧 `grant_version`、只读权限、读取快照后撤权或目标消失 | 在第一笔写前拒绝；无默认目标调用，不自动换绑。 |
| 约束上下界、非整步、未知枚举、编解码往返、多字节 UTF-8 的 32768/32769 字节边界 | 可表示值双向一致，超界在副作用前拒绝，畸形和超量回复视为失败。 |
| CLI 与桌面同时写、只拿到上一次 `scan` 的型号或行号 | 已开始的写入不被另一笔打断，竞争者报忙；只有型号/行号时不派发写请求。 |
| worker 崩溃、4 秒超时、清理未确认、写后丢回复 | 仅回收本次 worker，结果未知时不重放；不影响其他设备的只读检查。 |
| 读回不符、复合配置中途失败、外部修改、回滚再失败 | 停止后续项；只对可归因的已改项逆序补偿并核验。不可确认就列出未恢复项，不报告“已恢复”。 |

## 可分享 Luau 插件

在桌面的「插件管理」中导入 `.rgp.luau` 或 `.rgp`，也可将包直接放到 `%LOCALAPPDATA%\RigPanel\plugins\` 后刷新。发现阶段只解析静态清单，按 VID/PID 匹配并显示插件 ID、内容指纹和能力。CLI 通过 `scan` 查看指纹，用 `grant-direct <插件 ID> --sha256 <内容指纹> --allow <类别,类别>` 授予外部插件权限（`0.1.0` 的 `install` 与 `grant-read` 已退役）。每个插件的各项权限须明确授予。重复声明同一 `plugin_id` 的包都会被拒绝。

- `.rgp.luau` 从 `--[[rigpanel` 和换行开始，到独立的 `]]` 行结束清单，剩余 UTF-8 内容是 Luau 源码。`capabilities = [{ … }, …]` 可让编辑器把清单识别为一段长注释。清单解析器也支持 TOML 的 `[[capabilities]]` 写法。
- `.rgp` 是单卷 ZIP。根目录须有 `manifest.toml` 与 `plugin.luau`，资源位于 `assets/`、`presets/`。原始包和解压后总计各限 4 MiB，清单限 64 KiB。压缩包限制在 128 个条目以内，禁止目录穿越、绝对路径、重名、链接和未定义的条目。加载器直接将条目读入内存。
- 两种形态用同一 TOML 清单。`schema_version` 支持 `1`、`2`、`3` 和 `4`，`grant_version` 为正整数。v2–v4 要求填写分发标签 `version`，例如 `"1.0.0"`。v4 在保持 100% 兼容 v1–v3 的基础上扩展多模 `[[matches]]`、命名 `[[hid_collections]]`（禁止 OS 独占键鼠 TLC `0x0001:0x0002|0x0006`）、`[input_surface]`、`[onboard_macro]`、强类型 `selector`、64 项标准能力/专属设置与仅限 `macro.onboard` 的 `readback = "normalized"` 分级写入预算（64 帧 / 1200 ms），详见 [ADR 0015](adr/0015-universal-peripheral-plugin-platform.md)、[ADR 0016](adr/0016-decoupled-macro-ir-and-execution-backends.md) 与 [ADR 0017](adr/0017-manifest-v4-p4a-control-plane-and-macro-readback.md)。`plugin_id` 最长 80 字节，只允许小写 ASCII 字母、数字、点、下划线、连字符，并排除首尾点和 Windows 保留文件名。`[match]` 定义 `vid`、`pid` 和 `connection`，`[hid]` 定义接口号、usage page、usage、输入输出报告长度及报告 ID。清单可提供 `eq_sample_rate_hz`。
- 每个能力使用既有 ID，声明 `type`、`access` 和 `readback`。基础类型支持 `bool`、`integer`、`choice`、`firmware_version`、`peq`、`battery_status`；v4 另支持 `dpi_stage`、`rapid_trigger`、`trigger_binding`、`onboard_macro`。整数需给出 `unit`、`min`、`max`、`step`，单选需给出 `values`。`access` 可写 `read`、`adjust`、`onboard`，后两项同时声明读取能力，也可用 `["read", "adjust"]` 或 `["read", "onboard"]` 表示。仅 v4 `macro.onboard` 可声明 `readback = "normalized"`，其余能力（含 v1–v3 全部能力）不得使用 `"normalized"`；其余写能力一律要求 `readback = "exact"`。清单受核心定义的值域、单位和权限类别约束。
- `power.battery` 使用 `type = "battery_status"`、`access = "read"`、`readback = "exact"`，并要求清单的 `power_source = "battery"`。`read` 返回 `{ percent: number, charging: boolean }`，百分比为 0–100 的整数。当前实机读取要求匹配的宿主策略与独立解码，读数结构可用离线夹具验证。

指纹使用 SHA-256。宿主以定界字段纳入换行规范化的清单、主脚本、按路径排序的附加内容、格式和原始包字节，输出 64 个小写十六进制字符。授权绑定插件 ID、`grant_version`、指纹、信任路径和操作类别。任何文件字节变化都要求重新授权，包括更改 ZIP 元数据。宿主派发前核对授权，worker 按 ID 从固定目录重新加载并核对指纹及授权。

### 包内资源

v2–v4 的 `.rgp` 清单可在顶层声明 `device_image = "assets/device.webp"`、`eq_presets = "presets/curves.json"` 或其中任意一个；v4 另可通过 `[input_surface].views` 声明多视角静态 PNG/WebP 预览图（最多 8 个视角，路径位于 `assets/` 下，复用与 `device_image` 相同的静态图解码与尺寸/像素上限预检）。路径按包内条目的原名精确匹配，允许子目录，分别接受 PNG 或 WebP、JSON 的普通条目。v1 和 v2 的原始包可继续加载并保留原有指纹及授权。

设备图使用静态 PNG 或 WebP，建议保留透明背景。每边最多 2048 像素，面积最多 2,097,152 像素。读取或解码无效时，设备卡片显示该类设备的线稿。

预设 JSON 最多 128 KiB，版本独立于包清单的 `schema_version` 和 `grant_version`。两版顶层都包含 `version`（`1` 或 `2`）、`sample_rate_hz` 和 `presets`。`sample_rate_hz` 要与清单的 `eq_sample_rate_hz` 一致，清单须声明 `audio.eq.peq`。列表接受 1–64 条曲线。每条包含 `name`、可选的 `description` 和 `curve`。名称最多 48 字符，忽略大小写后在全库唯一，描述最多 240 字符。`curve` 包含十个 `bands`（每段为 `frequency_hz`、`gain_cdb`、`q_centi`）和整数 `preamp_db`。曲线须符合标准 PEQ 描述，并且每段频率严格低于采样率的一半。

- v1 无 `groups` 或 `group`，继续按原包字节和原指纹加载，依原顺序显示在「插件附带」。
- v2 顶层增加 `groups`，每条预设增加 `group`，引用一个已声明的组 ID。按声明顺序显示 1–4 个非空组，同组保持曲线原顺序。「自定义」是宿主组，不占四个名额。`music`、`game` 只填 `id`，由宿主显示为「音乐」「游戏」。作者命名组须填 1–32 字符的单行 `label`。v2 的组标签及预设名使用 Unicode 大小写折叠比较；详见 [ADR 0011](adr/0011-grouped-plugin-presets.md)。

桌面独立标注预设来源。即使位于「音乐」或「游戏」组，插件包曲线仍标为「插件附带」；玩家另存或改名的本机自定义预设保存在 `%LOCALAPPDATA%\RigPanel\presets\<plugin_id>\custom.json` 中并标为「本机自定义」。切组、预览以及本机保存/改名/删除只处理本地数据，不发送设置报告；设备应用仍须明确操作、板载授权及读回。宿主持有同 `plugin_id` 的旧 `official.json` 缓存时一律忽略且原样留盘。采用 v2 的插件源条目应声明最低宿主版本至少为 `0.2.0`。

`plugin check` 在初始化 Luau 之前预检同一份包里声明的资源，完整解码静图并校验预设。损坏的图像像素流、动图和无效预设都会导致检查失败。解码的 RGBA8 像素最多 8 MiB，检查完成后即释放。

#### 透明设备预览图（`assets/preview.webp`）与导出脚本

Manifest v2–v4 可通过顶层 `device_image = "assets/preview.webp"` 声明随包静态透明预览图。主页卡片舞台在浅色与深色主题下共用抗融合纵深底色，优先显示 `preview.webp` 并保留四周 ≥10% 安全留白；缺失或解码失败时自动回退到设备分类线稿。桌面端按 LRU 有界缓存解码像素（最多 `16` 张且总计不超过 `16 MiB`），缩入托盘时调用 `release_all` 释放，恢复可见后按需重新加载。

推荐规范：

- 格式：静态透明 RGBA WebP（`VP8L` 带 Alpha，或 `VP8X` Alpha 标志 + `ALPH` + `VP8 `），禁止动图（`ANIM`/`ANMF` 与 `VP8X` 动画位）。
- 推荐尺寸：`960×480`（宽:高 = 2:1），体积目标 `<= 128 KiB`；加载器硬上限为单边 `2048` 像素、总面积 `2,097,152` 像素。
- 视角与光影：3/4 棚拍视角、透明背景配柔和接触阴影，兼容深/浅色舞台背景。

仓库提供无个人硬编码路径、仅依赖 Python 3.9+ 标准库的导出与校验脚本 [`scripts/export-device-model.py`](../scripts/export-device-model.py)（`.glb` 导出参数 `--target glb|preview+glb` 预留给 `#47`）：

```powershell
# 从本地 .blend 只读渲染 960x480 透明 RGBA WebP 与脱敏 preview-meta.json
# Blender 路径优先级：--blender > 环境变量 BLENDER_EXE > PATH 中的 blender
python scripts/export-device-model.py `
  --blend path/to/device.blend `
  --out-dir path/to/out `
  --preview-width 960 `
  --preview-height 480 `
  --max-preview-kib 128 `
  --model-id example.device

# 无 Blender 时仅校验既有 WebP（容器、分辨率、Alpha 头标志、体积上限）
python scripts/export-device-model.py `
  --validate-webp path/to/preview.webp `
  --out-dir path/to/out
```

`export-device-model.py` 拒绝 `..` 路径穿越、符号链接和 Windows 重解析点，不修改源 `.blend`，输出的 `preview-meta.json` 仅含脱敏元数据（文件名、尺寸、体积、SHA-256、编码参数与 Blender 版本号），不包含本地绝对路径。`alpha_validation` 字段取值 `"header"` 表示标准库仅校验容器与 Alpha 头标志，像素完整性仍须通过 `rigpanel-cli plugin check` 的完整解码预检。

在候选包目录下打包临时验证包时，须显式传入 `--out` 以避免改动仓库内固定指纹的 `.rgp`：

```powershell
python plugins/nicehck-pureaural/candidate/build-package.py `
  --preview path/to/preview.webp `
  --out path/to/staged/nicehck.pureaural.preview.rgp
```

### 模块契约与在线范围

脚本返回一张模块表。`read(hid, key, selector?)` 返回键对应的值，可附比较标记；标准能力沿用原有键字符串，插件专属键写作 `setting.<id>`，非索引项及 v1–v3 传入的 `selector` 为 `nil`。`encode(key, value, context?, selector?)` 只做编码：默认预算（v1–v3 与全部非 `macro.onboard` 的 v4 能力）返回 1–32 项待提交报告，单计划累计等待上限 500 ms；仅当 v4 清单为 `macro.onboard` 声明 `onboard` 写权限时启用分级预算（返回 1–64 项待提交报告，单计划累计等待上限 1200 ms）。v1 和 v2 均须导出 `encode`，v3–v4 只在清单有可写项时要求导出。提交列表每项支持 `buffer` 或 `{ report = buffer, after_ms = 20 }`，省略间隔时取零；每项间隔均为 0–50 ms 的整数。宿主冻结字节并兑现间隔，包括发出后续查询前的等待。缺省 `write` 由宿主按序发送，脚本提供 `write(hid, key, value, frames, selector?)` 时按同一顺序完整发送宿主交给回调的预检缓冲区。

固件检查可提供 `inspect(hid)`，省略时通过 `read` 读取 `device.firmware_version`。导出可选的 `check_write_support(hid)` 前须声明读取该固件能力。直通兼容性回调须在同一句柄上查询设备并返回支持的版本，遇到不兼容版本可调用 `rigpanel.err("unsupported_firmware")`。此回调使用当前设置的读取授权。固定检查权限由用户独立选择。

`hid.query(request, match_fn)` 按清单中的报告 ID 和长度收发，`match_fn` 只检查候选输入报文。发送缓冲区的第一个字节是报告 ID，短输出报告由 Windows 传输层补零。`hid.send` 仅在已预检的提交中可用。`rigpanel.hid` 提供当前回调的同一传输入口。`rigpanel.err` 使用固定错误码，`rigpanel.dsp.peaking_biquad_q2_30` 使用核心的五系数量化算法。Luau VM 使用 16 MiB 内存上限，运行在 Windows Job Object 监督的短命进程内。脚本可用的标准库为 `bit32`、`buffer`、`math`、`string`、`table`、`utf8`，文件、网络、环境变量、进程和外部 `require` 均不可用。[Luau 类型声明](rigpanel.d.luau)

直通 worker 从包复核开始共用 3400 ms。每次交换最多等待 650 ms，受剩余期限约束。默认预算（v1–v3 与全部非 `macro.onboard` 能力）每个 worker 最多发送 64 次查询和 32 次设置报告，最多处理 512 帧输入，单计划累计等待上限 500 ms；仅当 v4 清单为 `macro.onboard` 声明 `onboard` 写权限时启用分级预算（单计划最多 64 次设置报告、累计等待上限 1200 ms，会话池单调放宽至 128 次查询、192 次输出与 1024 帧输入）。每次查询最多清理 32 帧旧报告，并检查最多 32 帧候选。`hid.try_query(request, match_fn)` 只在已完整提交输出、仅输入等待超时、取消已回收且目标和总期限仍有效时返回 `nil`。同一设置和阶段只允许紧接着补询一次完全相同的请求，每 worker 最多补询三次。进入设置计划后，两种查询都禁止发送与任何冻结设置报告相同的内容，含补零等价形式。

直通 `read` 回调传入的 `hid.read_phase` 在批读时为 `"batch"`，在写后确认时为 `"readback"`，写前快照及其他调用不提供此字段。此只读标记允许适配器仅在有证据的阶段补询，不增加 I/O 权限或额度。

模块初始化和各回调均可用 `rigpanel.log("debug", "当前处理分支")` 记录离线诊断。等级须为小写的 `trace`、`debug`、`info`、`warn` 或 `error`，消息须为 Luau 字符串。实机不采集这些文本，仍校验参数。全局 `print` 不可用。

`0.2.0` 已移除 `0.1.0` 的 `Verified` 分路（仅用于历史回溯）；所有外部包均通过受限 HID 直通（`DirectHid`）运行。先用离线夹具证明查询、写入序列与读回语义，再由用户确认包指纹、目标集合和操作风险。支持的 HID 拓扑可用同一份宿主构建接入，本地编辑产生的新指纹须重新确认。`hid.query` 与 `hid.try_query` 都会发送输出报告，命令语义和回包解释由插件负责，宿主核验传输和结果值约束。[ADR 0010](adr/0010-single-scoped-direct-hid.md)

### 标准麦克风增益

`audio.mic.gain` 可声明 `type = "integer"`、`unit = "half_decibel"`。`min`、`max`、`step` 及 Luau `read`、`encode`、`write` 的值均使用整数刻度，每刻度为 `0.5 dB`。量程须在 `-24..=24` 刻度以内。`-3` 刻度显示为 `-1.5 dB`，`0` 显示为 `0 dB`。离线夹具用 `{"half_decibel": -3}` 表示该整数刻度。原有 `unit = "decibel"` 声明仍使用整数 dB 和 `{"integer": -3}` 形式。

读数在声明量程内可以离格。写入目标须从 `min` 按 `step` 递增，并且每次写入前都要能用同一协议及当前读回上下文复编码原值。离格原值或协议无法复编码的原值仍可查看，不能据此提交写入。成功要求精确读回目标刻度。只有标准 `audio.mic.gain` 接受 `half_decibel`。采用该单位的插件源条目须声明最低宿主版本至少为 `0.2.0`。[半分贝验证](testing.md#标准麦克风增益半分贝)

### 插件专属设置（v3–v4）与多 Report ID 集合

`[[settings]]` 用于 v3–v4，v3 冻结上限与 v4 扩展上限如下（两类声明 `[[capabilities]]` 与 `[[settings]]` 均可省略，至少需要一项）：

- **v3 冻结上限**：`[[settings]]` 最多 8 项、4 个分组，单选 `values` 1–8 项；`[[capabilities]]` 最多 9 项（单选最多 5 项）；专属整数 `unit` 仅限 `count`（默认）、`permille`、`percent`、`decibel`。
- **v4 扩展上限**：`[[settings]]` 最多 64 项、16 个分组，单选 `values` 1–32 项；`[[capabilities]]` 最多 64 项（单选最多 32 项）；专属整数 `unit` 额外允许 `hertz`、`millisecond`、`second`、`degree`、`dpi`、`micrometer`（仍拒绝 `half_decibel`）。

`id` 为 1–32 字节 ASCII，首字母小写，之后可用小写字母、数字、`_` 和 `-`，在插件内唯一。`label`、`group` 和档位标签均为 1–128 UTF-8 字节的单行文字，禁止首尾空白、控制字符和 Unicode 双向控制符。分组按首次出现顺序排列，组内保持声明顺序。

| `type` | 声明和值 |
| --- | --- |
| `bool` | 布尔值。省略数值约束和档位。 |
| `integer` | 必填 `i32` `min`、`max`、正 `step`。合法值从 `min` 起，以 `step` 递增且不大于 `max`。`unit` 默认 `count`；v3 可用 `permille`、`percent`、`decibel`，v4 另可用 `hertz`、`millisecond`、`second`、`degree`、`dpi`、`micrometer`。 |
| `choice` | `values = [{ id = "near", label = "近场" }, …]`（v3 为 1–8 项，v4 为 1–32 项）。每项的 `id` 按设置 ID 的规则校验，在本项设置内唯一。编解码与比较使用 ID。 |

v4 另支持在 `[[hid_collections]]`（最多 4 个集合，至少包含一个双向 `role = "control"` 且禁止 OS 独占键鼠 TLC `0x0001:0x0002|0x0006`）中按方向声明多 Report ID 数组：`input_report_ids`、`output_report_ids`、`feature_report_ids`（向后兼容单数 `input_report_id` / `output_report_id` / `feature_report_id`）。约束如下：

- 每个方向最多 32 个 ID，禁止重复 ID；
- 禁止将未编号 `0x00` 与带编号 ID 混用；
- 同一方向禁止同时填写单数 `*_report_id` 与复数 `*_report_ids`；
- 若某方向 `*_bytes == 0`，则该方向禁止声明非零单数 ID 或非空复数 `*_report_ids`；
- 清单去重键同时纳入 `feature_bytes` 与规范化排序后的各方向有效 ID 集合以消除多集合歧义。多 ID / `hid.open(alias)` 的 Win32 运行时路由归属 `P4-B`（见 [ADR 0017](adr/0017-manifest-v4-p4a-control-plane-and-macro-readback.md)）。

`access` 为 `read`、`adjust` 或 `onboard`，后两者包含读取。各项须声明 `readback = "exact"`。宿主按插件 ID 与局部设置 ID 隔离专属键。桌面设备页在有读取授权时自动读值，标准能力和 PEQ 沿用原分区。首版专属设置通过显式 `DirectHid` 授权访问。仅声明专属设置的包可单独获得读取授权，首次进入设备设置页直接读取这些项。

批读保留在发出任何本项报告前即可确认的单项拒绝。兼容性检查在本阶段出帧前明确拒绝时，已确认值仍可查看，写入保持禁用。报告可能已发出且状态无法确认时，整次直通读取停发并提示重新读取。

PureAural 外部直通试点通过 `setting.peq_preset_index` 读取十段 PEQ 回复里的当前预设编号，范围 0–255。全部十段一致才有有效读数，当前仅提供读取。可用下文的离线命令测试 [v3 包](../plugins/examples/pureaural-peq-direct.rgp) 和 [v2 夹具](../plugins/examples/pureaural-peq-direct.fixture.json)。

```text
rigpanel-cli grant-direct <插件 ID> --sha256 <内容指纹> --allow read
rigpanel-cli settings <插件 ID> --direct-hid --sha256 <内容指纹>
```

### 离线开发命令

```text
rigpanel-cli plugin check <插件路径> [--candidate] [--log-level <级别>]
rigpanel-cli plugin test <插件路径> --fixture <夹具路径> [--candidate] [--trace] [--fault-inject] [--log-level <级别>]
rigpanel-cli plugin watch <插件路径> [--fixture <夹具路径>] [--no-trace] [--log-level <级别>]
```

```powershell
cargo run --locked -p rigpanel-cli -- plugin check plugins/examples/pureaural-demo.rgp.luau
cargo run --locked -p rigpanel-cli -- plugin test plugins/examples/pureaural-demo.rgp.luau --fixture plugins/examples/pureaural-demo.fixture.json --trace --log-level debug
cargo run --locked -p rigpanel-cli -- plugin test plugins/examples/pureaural-demo.rgp.luau --fixture plugins/examples/pureaural-demo.fixture.json --fault-inject
cargo run --locked -p rigpanel-cli -- plugin watch plugins/examples/pureaural-demo.rgp.luau --fixture plugins/examples/pureaural-demo.fixture.json
```

`check` 校验清单、已声明的资源、Luau 语法和模块导出，stdout 输出插件 ID、指纹、标准能力及专属键。`test` 使用假 HID 逐项验证读取、编码、写入和读回，stdout 输出插件 ID 和每项结果。两条命令成功返回 `0`，失败返回 `1`，调用受监督的离线 worker 最多 8 秒，包含传输时间。`--candidate` 保留为可接受选项，不改变本地导入或实机路由。[PureAural 候选用法](testing.md#pureaural-v3-固定候选)

`test --fault-inject` 在基线夹具通过后，基于同一份包和夹具字节对每次 HID 交换系统注入五类离线故障：干净超时（`clean_timeout`）、截断短包（`truncated_short_packet`）、错误 Report ID（`wrong_report_id`）、不匹配回包（`mismatched_reply`）及只读阶段未授权发送（`read_only_unauthorized_send`）。发生未捕获 panic、非幂等写重发（`write_resend`）、只读阶段发送尝试或静默接受故障回包时退出 `1`，并在 stderr 输出目标键、交换索引、故障类型与原因。

日志、失败摘要和可用的 Luau 源码行及调用栈走 stderr。源码位置使用逻辑文件名，单文件包显示 `plugin.rgp.luau`，ZIP 显示 `plugin.luau`。日志等级默认 `info`，`--log-level` 设置采集的最低等级。`test --trace` 单独启用假 HID 时间轴，显示标准能力或专属键、阶段、报文、匹配结果和首个差异字节，报告 ID 的偏移量为 `0`。超出预算的诊断会标记为截断。离线诊断可包含夹具报文和插件自由文本，仅供本地使用，公开材料须限于核对过的型号级信息。[诊断数据边界](adr/0007-offline-plugin-diagnostics.md)

`watch` 启动即校验。修改、替换、移除或重建指定文件后，在最后一次变更 300 ms 后重跑。指定夹具时，每轮先冻结两个文件的字节，校验成功后用同一份包测试。日志默认从 `debug` 采集，带夹具默认显示 HID Trace，`--no-trace` 可关闭。单轮失败后继续监听，Ctrl+C 会停止调度并等待当前 Worker 退出，成功退出 `0`，监听终止或进程回收待确认时退出 `1`。

桌面「插件管理」会为每个插件记住本次会话最近选定的夹具。「重载并重跑上次测试」校验当前唯一版本后用该夹具测试。「调试输出」可切换显示级别、清空记录和复制摘要。离线原文复制需要确认，其中的插件日志与报文字节按本地敏感数据处理。

夹具是最多 512 KiB 的 JSON，顶层含 `version` 和 `cases`。每个声明项准备一个用例。`before` 是带 `Value` 类型标签的预期初值，如 `{"bool": false}`、`{"integer": 20}` 或 `{"choice": "low"}`。为可写项提供一个不同于初值的 `write`，以及写后查询与回复。`reject` 可以列出越界、错类型或无法安全编码的值，v2 可写用例须至少提供一个，专属项须有一个违反清单约束的值。十六进制串包含报告 ID，声明 ID 的输入回复应是完整报告。一次查询可提供多个候选输入。额外、漏掉或不匹配的交换都会失败。

- v1 用 `capability` 指定标准能力 ID，`exchanges` 按顺序列出 `{"query":{"request":"…","replies":["…"]}}` 和 `{"send":{"request":"…"}}`。[示例源码](../plugins/examples/pureaural-demo.rgp.luau) · [示例夹具](../plugins/examples/pureaural-demo.fixture.json)
- v2 的 `target` 二选一，如 `{"standard":"audio.eq.peq"}` 或 `{"custom":"peq_preset_index"}`；专属目标填局部 ID，同一个用例只对应同一包内一个声明项。Manifest v4 索引能力须附带可选 `selector` 字段（与 `PatchSelector` JSON 同构，按 `kind` 标注），如 `{"kind":"stage","index":0}`、`{"kind":"trigger","input":"mouse_back"}`、`{"kind":"macro_slot","slot":0}`（`trigger` / `macro_slot` 可带可选 `profile`，`trigger` 另可带可选 `layer`）。假 HID 使用同一套直通约束。`send` 可添加 `after_ms` 来核对预检间隔，省略表示零。`{"clean_input_timeout":{"request":"…"}}` 模拟完整出帧后已干净回收的输入等待超时，普通 `query` 的空 `replies` 仍表示终止操作的超时。假时钟核对下一输出的发送时刻。`plugins/examples/` 提供两套 Manifest v4 离线示例：`atk-f1-extreme-demo`（[包](../plugins/examples/atk-f1-extreme-demo.rgp) · [夹具](../plugins/examples/atk-f1-extreme-demo.fixture.json)）与 `asus-tx75-analog-demo`（[包](../plugins/examples/asus-tx75-analog-demo.rgp) · [夹具](../plugins/examples/asus-tx75-analog-demo.fixture.json)）。

固件用例验证 `read` 后，还会在独立的假会话中调用 `inspect`。两次都须读到 `before` 指定的版本，并完全消耗各自的预期交换。`inspect` 默认复用 `exchanges`。如果它使用不同的查询，可为该固件用例单独提供 `inspect_exchanges`，格式相同。

### 枚举 HID 集合

```powershell
cargo run --locked -p rigpanel-cli -- hid list
cargo run --locked -p rigpanel-cli -- hid list --toml
```

Windows 上用零访问权限的描述符句柄枚举 HID 顶级集合。普通输出按型号和集合元数据合并计数。`--toml` 的 stdout 仅含证据完整的 `[match]` 与 `[hid]` 片段，stderr 说明无法生成片段的条目及原因。双向报告长度采用 Windows 描述符中的字节数，包含报告 ID 所在字节。片段作为清单候选，仍需核对设备用途和实际协议。[HID 只读验收](testing.md#hid-集合只读复验)

### 编辑器补全

在 VS Code 的工作区设置中加入以下配置，补全 `rigpanel`、`HidHandle` 与插件返回表类型。[Luau Language Server](https://github.com/JohnnyMorganz/luau-lsp#for-general-users)

```json
{
  "luau-lsp.platform.type": "standard",
  "luau-lsp.types.definitionFiles": { "@rigpanel": "docs/rigpanel.d.luau" }
}
```
