# RigPanel 架构 2.0 演进蓝图（稳定核心、可替换执行后端与全外设平台）

本文定义 RigPanel 在 `0.2.0`（4B 外部插件单轨切换、`gpui-kit 1.0.0` / 官方 `gpui 0.3.0`）之上的架构演进设计、经过源码核验的基线事实、分阶段任务切片（`P0`–`P6` + 持续实机验证）与量化验收门禁。**核心路线为“保留现有仓库与安全红线、稳定核心层、可替换执行后端、按需持久化、证据驱动扩展与分阶段真机验证”**——既不推倒重写，也不一次性冻结未经实测的底层细节。

配套架构决策：[ADR 0012（独立轻量 Worker、按需持久池、围栏与内核事件总线）](adr/0012-dedicated-persistent-worker-and-event-bus.md) · [ADR 0013（原生 Windows 10/11 任务栏多设备电量浮窗）](adr/0013-native-win11-taskbar-battery-widget.md) · [ADR 0014（Blender 透明预览图与远期可选 D3D11 3D 视口）](adr/0014-3d-product-preview-and-d3d11-viewport.md) · [ADR 0015（证据驱动 Manifest v4、五维身份与多传输引擎）](adr/0015-universal-peripheral-plugin-platform.md) · [ADR 0016（设备与宏解耦、统一 Macro IR 与三层执行后端）](adr/0016-decoupled-macro-ir-and-execution-backends.md)。

## 一、经源码核验的现状基线与性能模型

### 1. 端到端耗时分解（软件控制面与协议时序严格分离）

外设单次读写耗时由两段组成：

$$T_{\text{total}} = T_{\text{software\_control\_plane}} + T_{\text{wire\_and\_protocol\_pacing}}$$

- **$T_{\text{software\_control\_plane}}$（软件控制面开销）**：涵盖插件索引查找、授权核验、Worker 调度与 IPC 往返、HID 拓扑校验。这是软件重构的直接优化对象。
- **$T_{\text{wire\_and\_protocol\_pacing}}$（物理总线往返与协议计划间隔）**：由 USB 帧周期及设备协议强制的帧间等待决定。以 `plugins/nicehck-pureaural/candidate/plugin.luau`（经 `crates/plugin-luau/src/direct.rs` 真实执行）为例：
  - **单帧标量**（音量、输出增益、功放模式、数字滤波）：1 个设置报告，无额外帧间等待；
  - **双帧间隔标量**（麦克风增益、左右声道平衡）：2 个报告，含 **1 × 20 ms** 协议计划间隔；
  - **10 段 PEQ**：14 个报告，含 **13 × 20 ms = 260 ms** 协议计划间隔（注：该 260 ms 是现有协议计划的固定等待预算，不等同于已证实的 MCU Flash 物理写入耗时）。

因此，**不能对所有标量设置采用统一的端到端 `< 10 ms` 指标**；性能目标必须拆分为独立的软件控制面开销预算与按协议类别分层的端到端预算。

### 2. 已证实的 `0.2.0` 瓶颈与现状盘点（区分实测、估算与既有能力）

以下事实均已对照当前 `main` 源码核实，并明确区分已证实代码事实、特定负载估算与尚未实测的工程目标（**不将跨口径推算倍率作为既成事实**）：

| 问题域 | 已证实的 `0.2.0` 源码事实 | 准确边界说明 | 演进目标（待 `P0` 基准与 ETW 实测校准） |
| :--- | :--- | :--- | :--- |
| **12× 插件目录全盘扫描** | `crates/platform/src/registry.rs` 的 `Registry::for_id` 忽略 `_id` 每次调用 `Self::scan`；单次成功桌面写操作跨宿主（2）、Snapshot Worker（4）、Commit Worker（5）与写后刷新（1）共触发 **12 次**目录扫描。 | 当前 `nicehck.pureaural.rgp` 仅 **18,663 字节**且使用 `ZIP_STORED`（无 Deflate 解压）；但随着后续插件携带 PNG/WebP 预览图与 3D 模型（单包 ~0.5–2 MiB，16 包场景），12× 读取与双重 SHA-256 会成为主导软件开销。 | 内容寻址索引缓存 + `Registry::for_id` O(1) 命中 + 三摘要分离，目录未变更时单次查找核验目标 `< 0.1 ms`（单次写入目录扫描降至 0 次）。 |
| **短命重启 35 MB 桌面主程序** | `crates/plugin-host/src/windows.rs` 每次调用拉起 `current_exe()`（含 GUI/D3D11/UIAutomation 静态导入的桌面二进制），并通过匿名管道 + 10 ms `WaitForSingleObject` 轮询回包。 | `rigpanel-desktop` 通过 `rigpanel-platform -> rigpanel-plugin-luau` **传递依赖** `mlua`/`luau0-src`（而非直接依赖）；仅靠 Cargo feature 无法对抗工作区 feature 合并。 | 拆分 `crates/plugin-package`（纯静态包）与 `crates/plugin-luau`（VM 运行时）；独立 `rigpanel-worker.exe`（Release 目标 `≤ 3.5 MB`，零 GUI/DX DLL）+ 按需持久 `RGP3` 异步命名管道（目标软件往返 `< 0.5 ms`）。 |
| **每次调用强制同步刷盘** | `crates/plugin-host/src/windows/worker_fence.rs` 在每次短命 Worker 启动前调用 `sync_all`（`FlushFileBuffers`）+ `MoveFileExW(MOVEFILE_WRITE_THROUGH)`。 | **重要勘误**：`app_settings.rs` 默认关闭任务栏电量，且 `nicehck.pureaural` 为 `wired_only`，故默认配置下后台电量刷盘为 **0 次/天**；“17,280 次/天”仅是开启电量且存在已授权无线设备时按 `86400 ÷ 5` 推算的理论上限，且实际定时为完成读取后再等待 5 秒。 | 保留首次派发前的持久化 `WorkerFence` 防止宿主意外退出，在持久 Worker 存活期间稳态操作 **0 次刷盘**；仅在确认 Worker 退出后清理围栏。 |
| **条件周期复核与 HID 冗余开销** | `panel.rs`（2s）、`controls/readbacks.rs`（2s）为有条件的可见态状态复核，`battery.rs`（5s）仅在开启电量且存在合格无线设备时触发；`DirectHidSession` 每次收发分配新 `CreateEventW` 并高频调用 `verify_attachment()`。 | 2s 任务为有条件刷新而非无条件持续读 HID；但热插拔感知仍有秒级延迟，且单次查询内存在大量冗余 CfgMgr32/NtPower 调用与事件对象分配。 | 引入 OS 内核事件总线（`CM_Register_Notification`、`PowerRegisterSuspendResumeNotification`、`ReadDirectoryChangesW`）驱动 `AtomicU64` 代次，复用 `OVERLAPPED` 事件与缓冲；仅对不支持主动上报的已授权电池设备保留显式低频自适应回退查询。 |
| **EQ 频响每帧重算** | `crates/desktop/src/panel/controls/equalizer/preview.rs` 在重绘时逐点重算 10 段双二阶频响。 | 静帧缓存可使**曲线重算耗时归零**，不代表整帧 GPUI 渲染耗时为零。 | `PreparedEqCurve` 预计算 + 批量频点评估（目标 `< 0.02 ms`）+ 参数/尺寸记忆化缓存（静帧 0 次重算），与原逐点公式误差 `< 1e-6 dB`。 |
| **既有基础能力（切勿低估）** | 仓库**已具备**：`DeviceCategory::{Mouse, Keyboard}`、`PowerSource::Battery`、`power.battery` 能力、PNG/WebP 插件设备图后台解码与 `cx.drop_image` 释放（`illustrations.rs`）、CLI `ReadDirectoryChangesW` Overlapped 监听（`watch/windows.rs`）、`TaskbarCreated` 托盘自愈（`tray.rs`）。 | 真正缺失的是：鼠标/键盘完整标准控制语义、多传输（多集合/`on_report`/CoreAudio/BLE）、五维身份模型、3D 视口与任务栏电量浮窗。 | **透明建模预览图（`assets/preview.webp`）可直接基于现有 Manifest v3 立即交付**，无需等待 Manifest v4 或 3D 渲染器。 |

> 注：历史实测记录 `docs/pureaural-development.md` 中的 `243 ms`（历史内置适配器完整读取）与 `516 ms`（3B 外部试点对照读取）来自不同实现路径，不作为同一 `0.2.0` 基线的分布区间。
>
> **演进实测注记（`5a4ba98` / Stage 4 复验，2027-01-01）**：上表 `rigpanel-worker.exe` Release `≤ 3.5 MB` 目标保持公开不改写；实测基线 `0aefc80` 为 **`4,647,936` B（`4.65 MB` / `4.43 MiB`）**，合入 `MacroCompiler`（`9e50133`）及拆分 `rigpanel-transports` 后 Stage 4 复验（`5a4ba98`）均为 **`4,867,584` B（`4.87 MB` / `4.64 MiB`，相对基线增量 `+219,648` B / `+214.5 KiB`；`5a4ba98` 各节 `.text` `3,819,008` B、`.rdata` `889,344` B、`.data` `11,544` B、`DELAY_IMPORTS: []`）**。PE 静态与延迟导入表中 **`d3d11.dll` / `dcomp.dll` / `dwrite.dll` / `dxgi.dll` / `gdiplus.dll` / `uiautomationcore.dll` 全部为 0**，体积差距已单列为 Release 裁剪调优跟进项。

## 二、目标分层架构：稳定核心 + 可替换执行后端 + 按需持久化

```text
1. 桌面交互与 CLI 呈现层 (rigpanel-desktop.exe / rigpanel-cli.exe)
   ├─ GPUI Kit 1.0 (官方 gpui 0.3.0)：主页透明建模预览大卡片（Manifest v3 即刻可用）
   │   └─ 近期可视化改键/宏映射主线：透明 preview.webp（可扩展多视角）+ 2D 归一化热点多边形直接绑定 CanonicalInputId
   ├─ 纯 Rust 无头业务状态机（controls/equalizer/profiles/macros，PR CI 直接全覆盖）
   ├─ 普通宏可视化编辑器 + Luau 宏脚本（*.macro.luau）导入管理（明确展示每条规则的实际后端徽标与缺键 Dormant 提示）
   ├─ 原生 Win32 Layered Direct2D 任务栏多设备电量浮窗（输出预乘 BGRA，全屏自动隐藏）
   └─ [远期可选实验项] 分阶段原生 D3D11 交互 3D 视口（先最小桥接原型验收，再落地 PBR/热点；输出非预乘 BGRA）
                    │ 显式 DataDir 上下文 + 事件订阅（零隐式 env::set_var）
2. 平台状态与编排核心 (rigpanel-platform，依赖纯静态 rigpanel-plugin-package，零 mlua)
   ├─ Device Registry（内容寻址索引缓存 + 三摘要分离 + ReadDirectoryChangesW 溢出全扫兜底）
   ├─ Authorization & Five-Key Identity（GrantIdentity / LogicalDeviceId / PhysicalDeviceKey / SessionBinding / WorkerPoolKey）
   ├─ Macro & Automation Core（CanonicalInputId / MacroProgram IR / BindingResolver 缺键降级 / ExecutionPlanner / 纯 Rust 事件驱动 IrRuntime，摒弃 on_tick() 轮询）
   │   ├─ OnboardFirmwareBackend（可选：GrantClass::Onboard + v4 encode + WorkerFence + CompareAndCommit 烧录外设 MCU）
   │   ├─ DeviceControlBackend（跨设备硬件联动：RawInputObserver / on_report → 控制面改外设能力，零 OS 注入，复用前景恢复契约）
   │   └─ HostOSBackend（标准软件宏：RawInputObserver / on_report + IrRuntime + 标准 SendInput，结合 SetWinEventHook 自动切换/暂停）
   ├─ Profile & Foreground Linkage Engine（SetWinEventHook 零轮询前景联动与退出按需恢复）
   └─ OS Kernel Event Coordinator（CM_Register_Notification / PowerSuspendResume / 目录变更）
                    │ Pluggable Worker Supervisor（执行后端接口与平台核心解耦）
3. 可替换受监督执行层 (rigpanel-plugin-host + 独立微型 rigpanel-worker.exe)
   ├─ RGP0 离线短命后端（plugin check / test / --fault-inject，开启图像/资产预检）
   ├─ RGP2 兼容短命后端（CLI 单次调用与迁移期兼容）
   ├─ RGP3 按需持久后端（Overlapped 异步命名管道，16/20B 对齐帧头，空闲自动回收）
   │   ├─ 持久复用层：Job Object 沙箱 + 预编译 Luau 字节码 + 按连接代次复用的 HID 会话
   │   └─ 单次事务重置层：每次操作重建上下文、授权复核、预算、快照、写入计划，绝不携带上次可变脚本状态
   └─ MacroCompiler（Compile-Once 纯计算沙盒：加载/保存时一次性求值 *.macro.luau → 产出不可变 MacroProgram IR，零设备/文件/网络 I/O）
                    │ 白名单多传输抽象（零内核驱动、零 APO、零默认音频端点回退、不做反作弊对抗）
4. 多传输系统抽象层 (rigpanel-devices + 物理隔离的 rigpanel-transports)
   ├─ rigpanel-devices（零 windows 0.62 / core-audio / ble-gatt）：
   │   ├─ DirectHid（热句柄 + 复用 OVERLAPPED + 原子代次核查 + 按证据设定的多集合/异步 Interrupt-IN 队列；设备插件严禁拦截标准键鼠热路径）
   │   ├─ RawInputObserver & Host Input（只读 Raw Input 按 PhysicalDeviceKey 区分多台同类设备，拒接 hDevice == 0 合成事件；标准 Windows SendInput 软件宏输出，无反作弊安全保证）
   │   └─ ForegroundObserver（SetWinEventHook + RegisterWaitForSingleObject 内核等待 ProcessExited）
   └─ rigpanel-transports（独立 crate，严格分离可选 feature；worker 零依赖、platform 零 Devices_Bluetooth）：
       ├─ CoreAudio（core-audio，windows 0.62：已证明归属端点的音量/静音，严禁打开/转发音频流）
       └─ BleGatt（ble-gatt，windows 0.62 + windows-future 0.3.2：MTA WinRT + ConnectionStatusChanged + recv_timeout 持久化 BleLinkStateMachine，5..=20s 监督超时）
```

### 架构 2.0 六条刚性设计约束（审计纠偏固化）

1. **Crate 级真实依赖隔离**：拆分静态包解析 crate `crates/plugin-package`（零 `mlua`/`luau0-src`）与运行时 crate `crates/plugin-luau`（仅 `rigpanel-worker` 及离线工具依赖），并用独立 feature 隔离图像预检依赖，避免 Cargo 工作区 feature 合并把 `mlua` 或图片解码器反向带入错误产物；用户侧 `*.macro.luau` 同样遵循 Compile-Once 隔离在 `rigpanel-worker.exe` 内求值，`rigpanel-desktop` 与 `rigpanel-platform` 始终保持零 `mlua`（见 [ADR 0016](adr/0016-decoupled-macro-ir-and-execution-backends.md)）。
2. **持久进程 ≠ 持久可变脚本状态**：`rigpanel-worker` 按需启动（打开设置页 / 活跃电量订阅 / 宏编译）并在空闲后回收；复用的仅是进程、Job、编译字节码与同代次物理会话，**单次操作必须重置可变 Luau 状态与操作上下文**（防止 `LuauControl` 缓存或 `batchCurveIndex` 跨事务污染）；宏运行期由 `rigpanel-platform` 内的纯 Rust 事件驱动 `IrRuntime` 执行，摒弃固定周期 `on_tick()` 轮询。
3. **三摘要分离与五维身份解耦**：
   - `content_sha256` 永远是完整包授权身份（覆盖清单、脚本、资源与原始包字节），目录通知仅用于触发缓存失效（溢出必须全盘重扫），绝不能以 `(file_id, mtime, size)` 替代加密授权核验；`code_sha256` 仅索引字节码编译缓存；`asset_sha256` 仅索引图片/模型/预设缓存。
   - 严格区分 `WorkerPoolKey`（执行环境复用）、`PhysicalDeviceKey`（物理设备写入互斥，同物理设备多插件或 1 拖 N 接收器共用物理串行调度）、`SessionBinding`（本次连接证明）、`LogicalDeviceId`（三模统一卡片与 Profile 身份）、`GrantIdentity`（授权记录身份）。
4. **`WorkerFence` 完整生命周期**：每个设备 Worker 在**首次派发前**写一次持久化围栏（防护宿主意外崩溃/强杀），稳态 `RGP3` 操作零重复刷盘，**确认 Worker 进程退出后**才删除围栏；Job 活跃进程归零不等于固件写入完成，结果不明时禁止自动重放。
5. **Alpha 通道与渲染契约严格区分**：
   - `gpui 0.3.0` 的 `RenderImage` 必须输入 **非预乘（Straight）BGRA**（源码 `gpui/src/color.rs` 显式解除预乘，且 `gpui_renderer_d3d11` 使用 `D3D11_BLEND_SRC_ALPHA`）；
   - Win32 `UpdateLayeredWindow` 任务栏电量浮窗必须输入 **预乘（Premultiplied）BGRA**。
6. **严禁盲目冻结未实测参数**：在拿到真实硬件/原型实测证据前，不硬性冻结“512 HID 缓冲区”“固定 720p 视口”“全设备永久常驻 Worker”“15 MB 全套硬承诺”“PEQ 强制去重 10 帧（须先评审 `peq.rs:405-418` 两遍漂移检测契约）”；新增 Win32 COM/WinRT 绑定严格锁定 `windows = "0.62"` 与 `windows-sys = "0.61.2"`，禁止引入新主版本分裂依赖树。

## 三、重新规划的分阶段开发路线（`P0`–`P6` + 持续实机验证）

采用“先测基准、先收高 ROI 核心瓶颈、先用真外设反向约束 v4、3D 先原型后满血、实机验证贯穿全流程”的节奏（对应重构后的 GitHub Issues `#38`–`#50`）：

| 阶段 | Issue | 范围与核心交付 | 依赖 / 并行关系 | 实机或原型门禁 |
| :--- | :--- | :--- | :--- | :--- |
| **P0** | `#40` | `criterion` 微基准套件（建立可复现 `0.2.0` 基线）、EQ `PreparedEqCurve` 加速与静帧缓存、Q2.30 属性测试、`plugin test --fault-inject` | **Wave 1**（仅 `#40` 改 `Cargo.toml`/`Cargo.lock`，与 `#41` 零文件冲突） | 本地基准基线落盘 |
| **P1-B** | `#41` | Blender 透明 `preview.webp` 通用导出脚本（无硬编码个人路径）+ **基于现有 Manifest v3 立即升级主页预览大卡片** + 有界 LRU 缓存与托盘显存释放 | **Wave 1**（与 `#40` 零文件冲突，无需等 Manifest v4 或 3D） | PureAural 候选包透明预览图实显验收 |
| **P1-A** | `#39` | 显式 `DataDir` 上下文（消除全局环境变量跨测试污染）、退役随附收敛、**拆分 `crates/plugin-package` 与 `crates/plugin-luau`**、Release 裁剪 + `gpui-kit-assets 1.0` `icon_assets!` 裁剪、`scoped_worker`/`offline_worker` 测试运行器加固 | 紧随 `#40`（串行化 `Cargo.toml`/`Cargo.lock` 修改） | Release 体积前后精确对比 |
| **P2-A** | `#43` | 内容寻址插件索引缓存（三摘要分离 + O(1) `for_id`，先消除 12× 扫盘主瓶颈）、OS 内核事件总线（含 `ReadDirectoryChangesW` 溢出全扫兜底）、`DirectHidSession` 零分配 I/O 与原子代次核查 | 依赖 `#39` | **实机检查点 1**：PureAural `0.5` 热插拔/休眠隔离与读写复验 |
| **P2-B** | `#42` | 独立微型 `rigpanel-worker.exe`、可替换 Worker Supervisor（`RGP0`/`RGP2`/`RGP3` 16/20B 对齐帧头）、按需持久池 + 单事务 Luau 状态重置 + 预派发持久化 `WorkerFence` + `CompareAndCommit` + 经评审的 `read_batch` 契约 + `THIRD_PARTY_NOTICES.md` 纳入 `rigpanel-worker` | 依赖 `#39`, `#43` | **实机检查点 2**：PureAural `0.5` 分协议延迟实测、崩溃围栏与音频连续性验收 |
| **P3** | `#45` | 桌面设置页与均衡器纯无头状态机抽离（`H4`）、真实 `worker_fixture` 统一烟测、模块化 `smoke-desktop.ps1`、详情与均衡器 UI 打磨（`#18`）及 CLI/文档一致性修复 | 依赖 `#39`, `#42` | 原生桌面三主题与 DPI 烟测全绿 |
| **P4** | `#46` | **证据驱动 Manifest v4（前置统一输入与宏契约）**：先补齐至少一款真实鼠标或磁轴键盘的协议证据，落定 64 能力/专属设置、五维身份模型、1 拖 N 接收器、多集合 + 按证据设定的 `on_report` 队列、`CoreAudio`（`windows 0.62`）与可选 `BleGatt`（`ble-gatt` feature）；**前置整合 `CanonicalInputId`、强类型 `PatchSelector`（`Profile`/`Trigger`/`MacroSlot`）、`[input_surface]`（含多视角 2D 归一化热点多边形）与可选 `[onboard_macro]` 画像、基础 `MacroProgram`（Macro IR）定义、证据驱动 `ReadbackRule` 演进、按能力分级/分块写入计划预算及 v4 `encode` 选择器接口**（避免首款鼠键以临时 `setting.<id>` 堆砌导致返工） | 依赖 `#42`, `#43`（+ 实机协议证据准入） | **实机检查点 3**：首款新外设免编译 `.rgp` 只读/受控写入及输入面声明留证 |
| **P5** | `#44` | 原生 Windows 10/11 任务栏多设备电量浮窗（`windows 0.62` Direct2D/DirectWrite **预乘 BGRA** `UpdateLayeredWindow`、全屏游戏隐藏、Explorer 自愈、优先 `on_report` + 非推送设备自适应低频回退） | 依赖 `#42`, `#43`, **`#46`** | **实机检查点 4**：无线设备任务栏电量 + 10 分钟 WPR/ETW 实测 |
| **P6-A（可选）** | `#47` | **[远期可选实验项 / Deferred & Optional]** 原生 D3D11 交互 3D 视口（保留原**阶段 1 最小桥接原型门禁**作为未来触发前提：非预乘 BGRA `RenderImage`、8.33 ms 全链路分解、连续换帧 `drop_image`、托盘回收、核显/独显功耗实测；**阶段 2 完整落地**：`.rgp` v4 模型契约、`gltf 1.4` 无 `import`/无 Draco、`glam`、PBR/IBL、热点拾取与安全降级）；**不阻塞 `#48` 与 `#49`** | 依赖 `#41`, `#45`（可选实验轨，非主线前置依赖） | 仅在未来启动该实验项时，阶段 1 桥接原型实测通过后才解锁阶段 2 |
| **P6-B** | `#48` | Schema 驱动模块化全外设工作台 UI（音频/鼠标/磁轴键盘 RT 行程/灯光/专属设置），**可视化改键与宏映射主线基于 `P1-B` 透明 `preview.webp`（支持多视角）+ 2D 归一化热点多边形直接绑定 `CanonicalInputId`**（并保留纯键盘与列表等价控制路径） | 依赖 `#41`, `#45`, `#46`（不再依赖可选 `#47`） | 多品类离线夹具与实机 2D 热点工作台验收 |
| **P6-C** | `#49` | 全局 Profile、零轮询 `SetWinEventHook` 前景应用联动（支持按前台自动切换/暂停规则）、**`MacroCompiler`（`rigpanel-worker` Compile-Once `*.macro.luau`）、纯 Rust 事件驱动 `IrRuntime`、`BindingResolver`（缺键 `Dormant` 优雅降级）、`ExecutionPlanner` 与三层执行后端（`OnboardFirmwareBackend` / `DeviceControlBackend` / `HostOSBackend`）、可视化普通宏编辑器、Luau 宏导入管理**与安装器正式签名快照自动门禁（`#27`，安装器门禁可按发版需要提前独立交付） | 依赖 `#46`, `#48` | 宏编排与三层后端回归、跨设备缺键降级验收与隔离安装器签名快照原位升级回归 |
| **持续** | `#50` | 分阶段真机硬件验收辅助脚本（`H6-A` 脱敏采集）、PureAural `0.5` / 首款鼠键 / 无线电量 / 双机与休眠隔离 / 不可变制品与正式安装器发版总闭环 | 与 `P2`–`P6` 同步分检查点推进，不推迟至末尾 | 脱敏型号级真机证据归档 |

> **实施进度快照（不改变上表设计决策与验收门禁）**：`P0`–`P3`、`P4-A`/`P4-B`/`P4-C`（`core-audio`，`9ab1ec7`/`31f024e`）/`P4-D`（`ble-gatt`，`9ab1ec7`）、`P5`、`P6-A`、`P6-B`、`P6-C`（含 `6e3662e`/`8a08b81` 桌面 `Profiles`/`Macros` UI 与 `d17348c`/`9484c57` 文档/路由同步），Stage 3 审校加固与桌面实时接线 `6ffbd8c`/`65f7e6b`（`rigpanel-transports` 物理拆分、持久化 `BleLinkStateMachine`、生产级内核等待 `ProcessExited`、`build-installer.ps1` 独立构建 worker）、`bba67d8`/`0d7d2c0`（真实 `PlatformControlExecutor` / `OnboardFirmware` 零回退、`hDevice == 0` 拒接、`pinned` 保留反作弊暂停、`ExecutionPlanner` 能力校验、原子 `LinkageRuleStore`、零轮询实时 `AutomationHost`）、`a07e702`/`9a48b6b`（桌面实时 `AutomationHost`/RGP3/板载接线与 UI 打磨），以及 Round-2 审计收口 `619d678`/`48a8412`、`75461b6`/`f189c83`、`993cde7`/`c5297af` 均已合入 `main`。`#50` 各阶段真机硬件验收仍待完成，`rigpanel-worker.exe` Release 体积（`4,647,936` B `0aefc80` → `4,867,584` B `9e50133`/`5a4ba98`，`0` 禁止 GUI/DX DLL 导入，目标 `3.5 MB`）仍待调优。详见 [架构与扩展](architecture.md#已合入主线含-stage-2b--wave-2--stage-3)。

## 四、统一量化验收门禁（区分静态、基准、ETW 与分协议真机门禁）

1. **构建、静态与许可门禁**：
   - `cargo fmt --all -- --check`
   - `cargo clippy --workspace --all-targets --locked -- -D warnings`
   - `cargo test --workspace --locked`
   - `cargo test --locked -p rigpanel-platform --features test-fixtures --test scoped_worker`
   - `cargo bench --workspace --no-run --locked`（`P0` 起）
   - `python scripts/generate-third-party-notices.py --check`（`P2-B` 起 `PRODUCTS` 须包含 `rigpanel-worker`）
   - `python plugins/nicehck-pureaural/candidate/test-package.py`、`python scripts/test-plugin-source.py`、`git diff --check`
2. **微基准防退化门禁（`criterion`，以 `P0` 实测基线为参照）**：
   - 16×合成大插件目录下，未变更单次插件查找核验目标 `< 0.1 ms`；
   - 假 HID 环境下，单事务 `CompareAndCommit` 软件控制面耗时目标 `< 0.5 ms`（`P2-A` + `P2-B` 联调目标 `< 0.3 ms`）；
   - EQ 406 点 × 10 段批量频响重算目标 `< 0.02 ms`（静帧 0 次重算）。
3. **系统级 ETW / WPR 实测门禁（绝不用 RTT×频率推算 CPU）**：
   - 开启任务栏电量且连接真实/合成无线设备连续观测 10 分钟空闲态，核实 `CreateProcess = 0`、稳态 `FlushFileBuffers = 0`，记录真实 CPU 占比、托盘后台总 Private Bytes 与任务栏浮窗增量内存（作为实测指标追踪与回归门禁，不预设未经验证的夸张倍率）。
4. **分协议真机延迟与隔离门禁**：
   - PureAural `0.5` 端到端写入按协议分层验收：单帧标量（音量/增益/功放/滤波）目标 `< 10 ms`；20 ms 计划间隔双帧标量（麦克风增益/声道平衡）目标 `< 30 ms`；14 帧 260 ms 计划间隔 PEQ 另行分步统计 `T_software` 与 `T_wire_and_pacing`；
   - 故障注入（`--fault-inject`）、Luau 死循环/OOM 强杀、宿主意外退出后 `WorkerFence` 拦截、同型号双机隔离、休眠唤醒隔离、基础播放与采集退出连续性全部 100% 通过。
5. **3D 视口原型与降级门禁（远期可选 `P6-A / #47` 触发前提）**：
   - 若未来启动可选的 D3D11 3D 视口实验，阶段 1 桥接原型必须分别量化 D3D11 渲染、Staging 回读、CPU 拷贝与 GPUI 纹理上传耗时（对比 120 FPS 的 8.33 ms 全帧预算），验证透明边缘无黑边/二次乘 Alpha、连续换帧无显存增长、停止交互后 GPU 占用归 `0%`；
   - 畸形、含外部 URI、含未支持扩展（如 Draco）或超限 `.glb` 自动降级为 `preview.webp` 且零崩溃。
6. **解耦宏架构、2D 热点与三层执行后端门禁（`P4` / `P6-B` / `P6-C`）**：
   - **零 `mlua` 与零轮询核验**：`rigpanel-desktop` 与 `rigpanel-platform` 依赖树持续零 `mlua`；`MacroCompiler` 在隔离 `rigpanel-worker.exe` 内 Compile-Once 执行且无设备/文件/网络 I/O；`IrRuntime` 稳态空闲零周期唤醒；
   - **缺键优雅降级与多设备隔离**：同一 `MacroProgram` 在缺键外设上加载零报错，缺失触发器精确标记 `Dormant` 且不影响其他 `Active` 规则；`RawInputObserver` 按 `PhysicalDeviceKey` 严格区分多台同类物理设备，无串触发；
   - **诚实后端与异常释键**：`OnboardOnly` 或板载编译/写入失败绝不静默切换为 `HostOSBackend`；UI 准确显示每条规则的后端徽标与非反作弊适用声明；规则暂停、前景切换、断连或退出时 `IrRuntime` 100% 释放未抬起按键；2D 热点改键完整支持纯键盘与列表等价操作。

### 联动优先级与退出恢复（规划规则）

- 用户手动选择并固定的 Profile 优先于应用规则；解除固定后重新求值。自动规则按用户设置的优先级从高到低、同级按已保存的规则顺序取第一条，不依赖枚举顺序或最后启动的进程。一个规则匹配多个同名进程时，最后一个退出才算结束。
- 对每个已绑定目标只选一个获胜 Profile。首次接管某项前保存该项原值；A、B 同时运行且 B 优先时应用 B，B 退出或解绑后重算，A 仍匹配就回到 A。新获胜配置未覆盖的项只恢复本轮曾接管的那部分；不把上一个 Profile 整份覆盖回去。
- 全部退出、停用联动、解绑或正常关闭面板时，只恢复仍属于本会话、授权有效且自上次已核验写入后未被外部改动的项。手动改动或状态不明时停止覆盖并报告；断开、休眠或崩溃后不靠后台服务、重插或下次启动补写。异常退出不能保证还原设置，基础音频必须独立可用。
