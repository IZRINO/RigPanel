# Windows worker 宿主

`discover` 枚举平台设备并静态读取插件清单。`inspect` 和 `control` 使用内置槽位，`inspect_external` 和 `control_external` 使用插件 ID 与内容指纹。平台核验操作授权，`health_check` 验证 IPC。接口为同步调用，桌面在后台使用。此 crate 管理管道与工作进程生命周期。

可读性入口以独立的 `rigpanel-worker.exe` 为主：`main` 依次调用 `worker_entry_rgp3`（按需常驻命名管道 `RGP3`）与 `worker_entry_dedicated`（短生命周期 `RGP0` / `RGP1` / `RGP2`，含离线故障注入 `op 8`），得到 `Some(exit_code)` 就直接退出。旧入口 `worker_entry_external_only` / `worker_entry_with_routes` / `worker_entry_with_control` / `worker_entry_with` 保留用于兼容与测试。历史内置槽位 `1` 与 `2` 已永久退役（`BuiltinPlugin::new` 仅接受 `>= 3`），任何健康检查、内置检查或内置控制请求在打开设备前一律拒绝。CLI 和桌面插件管理共用平台提供的离线路由。

## 公共帧格式

宿主通过 `resolve_worker_executable()` 解析独立同目录的 `rigpanel-worker.exe`（在 Cargo 测试/基准目录布局 `target/{profile}/deps/` 或 `target/{profile}/build/<pkg>/<hash>/out/` 下回退至 `target/{profile}/rigpanel-worker.exe`），并支持通过 `WorkerSupervisor::with_executable`（及 `test-fixtures` 下的 `*_with_worker`）注入测试夹具可执行文件。协议分两类传输：

- `RGP0` / `RGP1` / `RGP2`：短生命周期进程，唯一参数为 `--rigpanel-worker`。每次调用启动新进程，请求与回复仅通过该进程的 stdin、stdout 管道传递。请求发送完毕即关闭 stdin，worker 验证正文边界及 EOF 后才派发。
- `RGP3`：由可插拔 `WorkerSupervisor` 管理的按需常驻进程，参数为 `--rigpanel-worker-pipe <pipe>`，通过当前用户 SID 受限的双工 Overlapped 命名管道复用，详见下文 [IPC v3](#ipc-v3)。

下表仅适用于 `RGP0` / `RGP1` / `RGP2` 短生命周期模式：

| 方向 | 精确内容 |
| --- | --- |
| 请求（stdin） | 4 字节 ASCII 版本标识 + 操作 `u8` + 槽号 `u8`，再按路由附加长度和正文 |
| 回复（stdout） | 原样回显请求前 6 字节 + 状态 `u8` + 正文长度 `u16`（小端）+ UTF-8 正文，随后成功退出 |

回复状态 `0` 表示交付了回调结果，`1` 表示回调失败，`2` 表示回复超限。健康握手与非零状态的正文长度为零。所有回复正文及带正文的 `RGP1` / `RGP2` 请求各限 **32 KiB（32768 字节）**。外部路由的 ID 和指纹也计入请求正文。所有长度均按字节计算。

stdout 专用于协议。宿主核对版本、操作、槽号、状态、长度、UTF-8 和结束边界，收到 EOF 且确认 worker 成功退出后才交付回复。外部检查和设置的类型化 `CapabilityError` 可以用状态 `0` 的 JSON 正文返回。脚本错误映射为标准枚举，stderr 由宿主丢弃。成功正文只携带展示或会话校验所需的证据。

## IPC v1

| 操作 | 请求（字段依次排列） |
| --- | --- |
| `1` 平台发现 | ASCII `RGP1` + `1` (`u8`) + `0` (`u8`) |
| `2` 健康握手 | ASCII `RGP1` + `2` (`u8`) + 有效内置槽号 (`u8`) |
| `3` 内置检查 | ASCII `RGP1` + `3` (`u8`) + 有效内置槽号 (`u8`) |
| `5` 外部检查 | ASCII `RGP1` + `5` (`u8`) + `0` (`u8`) + 长度 (`u16` 小端) + 外部路由字段 |

操作 `1` 到 `3` 的请求恰好 6 字节。操作 `5` 的正文恰好为外部路由字段。该字段依次为 ID 字节数 (`u8`)、经过校验的 ASCII `plugin_id`、由 64 个小写十六进制 ASCII 字符组成的 `expected_sha256`。`rigpanel-worker.exe` 目前通过 `reject_inspect_wire()` 对 `InspectExternal` 统一返回 `UnsupportedOperation`；实机检查与电池读取均走 `ControlExternal` 的 `scoped` v1 JSON 负载。

平台发现正文使用带版本的 JSON，按清单顺序给出各型号在线数量和可选连接代次。代次要求完整的本地物理设备集合，每个型号最多附带 16 台的证据。证据缺失或超出正文预算时，省略代次并保留在线数量。连接代次仅用于同一会话的读数缓存核对。

## IPC v2

| 操作 | 请求（字段依次排列） |
| --- | --- |
| `4` 内置控制 | ASCII `RGP2` + `4` (`u8`) + 有效内置槽号 (`u8`) + 长度 (`u16` 小端) + UTF-8 控制正文 |
| `6` 外部控制 | ASCII `RGP2` + `6` (`u8`) + `0` (`u8`) + 长度 (`u16` 小端) + 外部路由字段 + UTF-8 控制正文 |

操作 `6` 的长度覆盖外部路由字段和控制正文。控制正文使用紧凑 JSON，携带绑定、批量读取请求或单项设置。设备路由只传插件 ID 和指纹，worker 以固定插件目录为查找范围。平台在派发前验证当前包和操作授权，worker 静态重读并比对 `expected_sha256`，随后核验同一版本及指纹的授权。提交前再检查包和授权。包或授权缺失及版本或指纹不符均返回 `PermissionDenied`。授权范围与设备策略见[写操作生命周期](../../docs/architecture.md#写操作生命周期)。`rigpanel-platform` 的生产设备控制（`apply_setting`、检查、批量读取及电池读取等）通过 `WorkerSupervisor::control_external_rgp3` 经由 `RGP3` 派发。

旧外部控制正文使用 `Verified`。`scoped` v1 正文使用信任路径、按清单顺序排列的类型化设置键、授权代次和命令。键对应标准能力或本包的专属设置，worker 从核对后的包取得插件 ID。命令可携带连接代次、原目标、单项设置的预期值和目标值，以及比较标记。生产写入使用单事务 `CompareAndCommit`（经 `RGP3` 在单次请求内完成读、比对、预检写与读回校验）；旧 `Snapshot` + `Commit` 仅保留在 `scoped_wire` 中供协议与测试兼容。回复回显版本、路径、键和授权代次。绑定与比较标记限于本地 IPC，实机状态和诊断只显示宿主生成的白名单字段。[ADR 0005](../../docs/adr/0005-plugin-specific-device-settings.md) · [ADR 0010](../../docs/adr/0010-single-scoped-direct-hid.md)

授权文件位于当前用户的 `%LOCALAPPDATA%\RigPanel\grants`。历史检查和单项设置的文本记录为 `<id>.external.<scope>.grant`，由 `Verified` 路径解释。新的直通确认原子写入 `<id>.external.direct-hid.v2.json`，分别保存固定检查、设置读取、调节和板载权限。历史 `<id>.external.direct-hid.json` 留盘，只有包身份、授权版本、指纹与代次匹配且可证明所选操作范围未扩大时才接续。在新版宿主中，新代次生效后旧记录及旧绑定失效。如果进程在预留新代次后、发布记录前退出，直通暂停到玩家再次确认授权。

## IPC v0 离线开发

请求依次为 ASCII `RGP0`、操作 `7` (`u8`)、槽号 `0` (`u8`)、正文长度 (`u32` 小端)、最多 **5 MiB** 的二进制正文。正文字段如下，顺序固定。

| 字段 | 格式 |
| --- | --- |
| 正文版本 | `u8`，固定为 `2`。拒绝旧正文首字节 `0` 或 `1` |
| 模式 | `u8`，`0` 检查，`1` 测试 |
| 格式 | `u8`，`0` 单文件，`1` ZIP |
| 最低日志级别 | `u8`，`0` 至 `4` 依次对应 `trace`、`debug`、`info`、`warn`、`error` |
| 选项 | `u8`，第 `0` 位启用假 HID Trace，仅测试模式可置位；第 `1` 位允许在 RGP0 内验证占用随附 ID 的 v3 候选。其余位为零 |
| 包长度及字节 | `u32` 小端长度，随后为最多 **4 MiB** 的原始包 |
| JSON 夹具字节 | 仅测试模式使用，最多 **512 KiB**，接受夹具 JSON `version: 1` 或 `2` |

状态 `0` 的回复是带 `version: 2`、`result` 和 `diagnostics` 的 JSON。`result` 为 `checked`、`tested` 或 `failed`。状态 `1` 和 `2` 的正文为空。**32 KiB** 的回复正文上限包含 JSON 转义。日志和 VM 错误各限 **4 KiB**，假 HID Trace 限 **16 KiB**，各区及整包均有 `truncated` 标记。[诊断边界](../../docs/adr/0007-offline-plugin-diagnostics.md) · [离线开发命令](../../docs/plugin-development.md#离线开发命令)

候选选项仅作用于离线 worker 内的包 ID 检查，不改变本地导入、插件注册表、实机权限或设备路由。独立 `rigpanel-worker.exe` 通过 `worker_entry_dedicated` 额外注册 `RGP0` 操作 `8`（`OfflineFaultInject`），与操作 `7` 共用 **5 MiB** 请求正文和 **32 KiB** 回复上限，用于隔离的故障注入回放（超限时优先裁减 `findings`）。

平台对设备调用使用 **4 秒**宿主期限。离线上传和执行（操作 `7` 与 `8`）共用 **8 秒**宿主期限。外部设备操作（`RGP2` 与 `RGP3`）在 worker 内限 `DEVICE_BUDGET`（**3400 ms**），包含清单重核验、打开句柄和 Luau 执行。离线操作 `7` 的包解析、资源预检和所有夹具回调共用一份 **3400 ms** 预算；操作 `8` 受 **8 秒**宿主期限约束。

## IPC v3

`RGP3` 为可插拔 `WorkerSupervisor` 管理的按需常驻协议，用于降低外部设备控制的进程冷启动开销，同时保持单进程单插件、跨进程围栏和每事务 Luau 状态重置。

### 二进制帧头（20 字节，4 字节对齐）

所有多字节整数字段均按小端（LE）编码，`RGP3_HEADER_BYTES = 20`（编译期断言为 4 的倍数）。

| 字节偏移 | 长度 | 字段 | 格式与约束 |
| --- | --- | --- | --- |
| `0..4` | 4 | `magic` | 固定 ASCII `RGP3` |
| `4` | 1 | `version` | `u8`，固定为 `1` |
| `5` | 1 | `msg_type` | `u8`：`1` `Hello`、`2` `ControlExternal`、`3` `InspectExternal`、`4` `Shutdown`、`5` `Error` |
| `6..8` | 2 | `flags` | `u16` LE；正常请求与回复为 `0`；`Error` 回复携带错误码：`1` `RGP3_ERR_OPERATION_FAILED`、`2` `RGP3_ERR_RESPONSE_TOO_LARGE`、`3` `RGP3_ERR_INVALID_REQUEST` |
| `8..12` | 4 | `seq_id` | `u32` LE；握手 `Hello` 为 `1`，业务请求从 `2` 起递增（回绕时跳过 `0`/`1` 取 `.wrapping_add(1).max(2)`）；回复必须回显一致的 `seq_id` |
| `12..14` | 2 | `subdevice_slot` | `u16` LE；当前请求/回复构造函数均置 `0`，worker 原样回显 |
| `14..16` | 2 | `reserved` | `u16` LE；必须为 `0`，非零按 `InvalidResponse` 拒绝 |
| `16..20` | 4 | `payload_len` | `u32` LE；请求上限 **32 KiB（32768 字节）**，回复上限 **32 KiB（32768 字节）** |

`InspectExternal` 与 `ControlExternal` 的负载沿用外部路由编码（`u8` ID 长度 + ASCII `plugin_id` + 64 字节小写十六进制 `expected_sha256` + UTF-8 正文；`InspectExternal` 正文必须为空，`ControlExternal` 为紧凑 JSON `scoped` v1 正文）。`rigpanel-worker.exe` 在首次收到合法请求后即固定 `(plugin_id, expected_sha256)`，后续若不一致则回复 `RGP3_ERR_INVALID_REQUEST` 并以失败退出；目前 `InspectExternal` 在 `rigpanel-worker.exe` 内仍由 `reject_inspect_wire()` 返回 `UnsupportedOperation`。

### 命名管道传输与握手

- 宿主以 `--rigpanel-worker-pipe \\.\pipe\RigPanel.Worker.<pid>.<nonce_hex>.<seq_hex>` 启动 `rigpanel-worker.exe`（`stdin`/`stdout`/`stderr` 均置空，不继承控制台）。
- 服务端使用 `CreateNamedPipeW` 创建单实例字节模式双工异步管道（`PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE`、`PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS`，读写缓冲各 **64 KiB**），DACL 通过 SDDL `D:P(A;;GA;;;{current_user_sid})` 仅限当前用户 SID 且句柄不可继承。
- 客户端先核验前缀 `\\.\pipe\RigPanel.Worker.` 与直接 Job 限制（`has_worker_job()`），再以 `FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` 连接；服务端通过 `GetNamedPipeClientProcessId` 核对客户端 PID 与刚启动的子进程一致。
- I/O 等待使用手动复位事件与子进程句柄配对的 `WaitForMultipleObjects`，消除旧短生命周期管道的 10 ms 轮询；超时、退出或错误时执行 `CancelIoEx` 并以 `GetOverlappedResult(..., 1)` 等待内核释放引用后再返回。
- 管道连接完成后先执行 `Hello` 握手（`seq_id = 1`，空负载），收到空 `Hello` 回复后才派发业务帧。

### 按需常驻池、空闲回收与设备串行化

- `WorkerSupervisor` 按 `PhysicalDeviceKey` 维护按需常驻的 `PersistentWorker`（绑定 `WorkerPoolKey { plugin_id, content_sha256, device }` 与 `locks_directory`），同一物理设备严格串行化：每个 `PhysicalDeviceKey` 持有独立的 `DeviceGate`（`Mutex<bool>` + `Condvar`），I/O 期间不持有池级 `workers` 互斥锁。
- 若同一 `PhysicalDeviceKey` 切换了 `WorkerPoolKey`（不同插件或内容摘要）或 `locks_directory`，宿主先优雅关闭旧 worker（`graceful = true`）并确认退出及清除围栏，再启动新 worker；若旧进程已退出则先执行强制清理再重起。
- 默认空闲 TTL `DEFAULT_IDLE_TIMEOUT` 为 **60 秒**（可通过 `WorkerSupervisor::new` 配置）。后台线程 `rigpanel-worker-reaper` 仅持 `Weak<PoolInner>` 和独立唤醒 `Condvar`（确保 `Drop` 立即唤醒退出），以 `idle_timeout.clamp(10 ms, 250 ms)` 为周期使用 `try_lock` 扫描空闲 worker 并优雅发送 `Shutdown`（等待 **150 ms** 后回退 `TerminateJobObject` + 最长 **1000 ms** 退出确认）。worker 循环另设 **300 秒**接收空闲期限与 **4 秒**回复写期限。
- 拔出与撤销驱逐：提供 `evict_device(PhysicalDeviceKey)`（`refresh_with` 调用 `PlatformContext::evict_disconnected_devices` 在设备断开或连接代次变化时触发）、`evict_plugin(plugin_id)`（撤销授权时及 `PlatformContext::evict_plugin_worker` 调用）、`reclaim_idle()` 与 `shutdown_all()`（`PoolInner::drop` 亦调用）。`evict_device` 与 `evict_plugin` 均直接终止进程（`graceful = false`）。若在等待 `DeviceGate` 或建立进程/管道阶段失败且非 `CleanupPending`，返回 `HostError::BeforeDispatch(...)` 证明尚未派发业务帧。

### 每事务 Luau 状态重置

- `rigpanel-worker.exe` 为每个进程维护 `BytecodeCache`（按 `code_sha256` 索引，上限 **8** 条），仅缓存不可变的预编译 Luau 二进制字节码。
- 每次 `worker_external` 事务都通过 `LuauControl::new_with_bytecode` 构建全新的沙箱 `Lua` VM 与全新的 `DEVICE_BUDGET` 中断期限，全局变量和模块 upvalue（例如 `batchCurveIndex`）不会跨事务残留。单次 `ReadAll` 事务内复用同一个 `LuauControl` 实例顺序读取各键，保留清单 v3 `read_batch_setting` 所需的事务内双遍漂移校验。

### 派发前持久化 `WorkerFence`（稳态零额外 `FlushFileBuffers`）

- 每个 `(vid, pid)` 在私有锁目录下使用 `hid-<vid>-<pid>.launch.lock`（跨进程排他 `try_lock`）与 `hid-<vid>-<pid>.worker.fence`（16 字节固定记录：`RPF1` + `pid: u32 LE` + `creation_time: u64 LE`）。锁文件与记录文件均拒绝目录、重解析点（`FILE_FLAG_OPEN_REPARSE_POINT` / `FILE_ATTRIBUTE_REPARSE_POINT`）、非磁盘文件及硬链接（`nNumberOfLinks != 1`）。
- 写入先落到同目录唯一临时文件（`create_new(true)`、`share_mode(0)`），执行一次 `sync_all()`（`FlushFileBuffers`，由 `worker_fence_flush_count()` 计数），再通过 `MoveFileExW(..., MOVEFILE_WRITE_THROUGH)` 原子发布。
- 对常驻 `RGP3`，`fence.remember(&child)` 仅在进程启动、分配 Job 后且连接管道/握手/`Hello`/首帧派发**之前**执行一次；稳态复用期间的后续 `RGP3` 事务产生 **0** 次额外 `FlushFileBuffers`。
- 围栏文件仅在 `WaitForSingleObject` 返回 `WAIT_OBJECT_0` 确认进程退出后才删除；若退出未确认则返回 `CleanupPending` 并保留围栏。后继 `WorkerFence::acquire` 通过 `OpenProcess` + `WaitForSingleObject(..., 0)` + `GetProcessTimes`（遇到 `ERROR_INVALID_PARAMETER` 时辅以 `K32EnumProcesses`）确认旧进程已退出或 PID 已被新创建时间的进程复用后，才移除旧记录并放行。

### `CompareAndCommit` 与错误恢复语义

- `scoped_wire::Command::CompareAndCommit { target, expected, desired, context }` 在单次 `RGP3` 请求内完成读取、`validate_typed_value`、`current == expected && setting_context == context` 比对、写支持与编码检查、`prepare_direct_setting_write`（若 `before == desired` 返回 `AlreadySet`）、`write_setting_with_preflight(desired, guard)` 及写后读回校验。
- 若尚未提交输出前当前读数编码不可写，worker 返回 `UnsafeWrite`；若读数或上下文不匹配，返回 `ExternalChange`（均在重核验目标与授权守卫后返回）。一旦可能已经提交输出且随后出错（除 `CleanupPending` 外），`after_output` 将错误收敛为 `CapabilityError::Unconfirmed`。
- 宿主侧 `controls::scoped::apply_direct_single_tx` 通过 `direct_host_error` 透传 `BeforeDispatch(_)`、`CleanupPending`、`UnsupportedPlatform` 和 `RequestTooLarge`，其余派发后 `HostError`（超时、断管、协议错误、崩溃、`OperationFailed`、`ResponseTooLarge`）一律映射为 `CapabilityError::Unconfirmed`，并在返回时转为 `Ok(ApplyResult::Unconfirmed)`；`invalidate_direct_binding` 在 `Unconfirmed`、`CleanupPending`、`TargetInvalid`、`TargetAmbiguous`、`PermissionDenied`、`GrantUnavailable` 及专属设置的 `ExternalChange` 时作废 `SessionBinding`。
- 任何 `RGP3` `exchange` 出错时，`WorkerSupervisor` 立即调用 `worker.shutdown(false)`（`TerminateJobObject` + `child.kill()` + 最长 **1000 ms** 等待）；仅在确认退出后移除围栏，否则返回 `CleanupPending`。

## 回收和限制

- 宿主创建不可继承的 Windows Job Object，保留唯一的 Job 句柄，分配成功后才发送请求。分配前宿主消失会使 worker 读到 EOF（或命名管道断连）并退出。Job 分配失败时终止该调用。实机调用按 VID:PID 共用启动门禁（`hid-<vid>-<pid>.launch.lock`）、命名 Job（`Global\RigPanel.Hid.<vid>.<pid>`，`ERROR_ALREADY_EXISTS` 或 `ERROR_ACCESS_DENIED` 返回 `CleanupPending`）和持久化 `WorkerFence`（`hid-<vid>-<pid>.worker.fence`）。宿主在放行请求前原子记录进程 PID 与创建时间，后继宿主核实旧进程已退出后才能放行同型号操作。记录只用于本地回收检查。[Windows Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects) · [对象生命周期](https://learn.microsoft.com/en-us/windows-hardware/drivers/kernel/life-cycle-of-an-object)
- 外部检查、外部控制和离线 worker（含 `worker_entry_rgp3`）在接收正文或连接管道前查询当前进程的直接 Job。只有 `ActiveProcessLimit = 1` 且 `LimitFlags` 恰为 `ACTIVE_PROCESS`、`KILL_ON_JOB_CLOSE` 和 `DIE_ON_UNHANDLED_EXCEPTION` 时才继续执行。核验证明的是当前 Job 的限制配置。Job 负责约束进程并回收故障，当前用户权限下的脚本访问由 Luau 沙箱和 Rust 宿主 API 限定。[Job 限制](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_limit_information) · [QueryInformationJobObject](https://learn.microsoft.com/en-us/windows/win32/api/jobapi2/nf-jobapi2-queryinformationjobobject)
- 短生命周期 `RGP0` / `RGP1` / `RGP2` 宿主独占 stdout 读句柄，用 `PeekNamedPipe` 计数，只读取已排队的字节，等待进程使用有截止时间的短等待（1–10 ms），每次调用结束即回收 worker；`RGP3` 改用 Overlapped 事件 + `WaitForMultipleObjects` 等待（见 [IPC v3](#ipc-v3)）。[PeekNamedPipe](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-peeknamedpipe)
- 超时或协议失败时，仅终止自己启动的进程（`TerminateJobObject` + `child.kill()`），另等最多 **1 秒**确认退出。若挂起的内核 I/O 延迟退出，返回 `CleanupPending` 并保留围栏。Windows 进程创建仍为同步系统调用。[TerminateProcess](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-terminateprocess)

运行 `cargo test --locked -p rigpanel-plugin-host` 验证 Windows 监督与协议边界；运行 `cargo test --locked -p rigpanel-worker --test p2b_isolation` 验证 `rigpanel-worker.exe` 的 `RGP3` 隔离、围栏与复用语义。测试覆盖超时回收、后续健康握手、父进程退出、Job 限制核验以及畸形、串槽和超限帧，全部使用合成请求。
