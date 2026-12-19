# Windows worker 宿主

`discover` 枚举平台设备并静态读取插件清单。`inspect` 和 `control` 使用内置槽位，`inspect_external` 和 `control_external` 使用插件 ID 与内容指纹。平台核验操作授权，`health_check` 验证 IPC。接口为同步调用，桌面在后台使用。此 crate 管理管道与工作进程生命周期。

可读性入口在进入 `main` 时先调用 `worker_entry_external_only`（或在测试中调用 `worker_entry_with_routes` / `worker_entry_with_control` / `worker_entry_with`），得到 `Some(exit_code)` 就直接退出。历史内置槽位 `1` 与 `2` 已永久退役，任何健康检查、内置检查或内置控制请求在打开设备前一律拒绝。CLI 和桌面插件管理共用平台提供的离线路由。

## 公共帧格式

宿主直接启动 `current_exe()`，唯一参数为 `--rigpanel-worker`。每次调用使用新的进程，请求与回复仅通过该进程的 stdin、stdout 管道传递。请求发送完毕即关闭 stdin，worker 验证正文边界及 EOF 后才派发。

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

操作 `1` 到 `3` 的请求恰好 6 字节。操作 `5` 的正文恰好为外部路由字段。该字段依次为 ID 字节数 (`u8`)、经过校验的 ASCII `plugin_id`、由 64 个小写十六进制 ASCII 字符组成的 `expected_sha256`。

平台发现正文使用带版本的 JSON，按清单顺序给出各型号在线数量和可选连接代次。代次要求完整的本地物理设备集合，每个型号最多附带 16 台的证据。证据缺失或超出正文预算时，省略代次并保留在线数量。连接代次仅用于同一会话的读数缓存核对。

## IPC v2

| 操作 | 请求（字段依次排列） |
| --- | --- |
| `4` 内置控制 | ASCII `RGP2` + `4` (`u8`) + 有效内置槽号 (`u8`) + 长度 (`u16` 小端) + UTF-8 控制正文 |
| `6` 外部控制 | ASCII `RGP2` + `6` (`u8`) + `0` (`u8`) + 长度 (`u16` 小端) + 外部路由字段 + UTF-8 控制正文 |

操作 `6` 的长度覆盖外部路由字段和控制正文。控制正文使用紧凑 JSON，携带绑定、批量读取请求或单项设置。设备路由只传插件 ID 和指纹，worker 以固定插件目录为查找范围。平台在派发前验证当前包和操作授权，worker 静态重读并比对 `expected_sha256`，随后核验同一版本及指纹的授权。提交前再检查包和授权。包或授权缺失及版本或指纹不符均返回 `PermissionDenied`。授权范围与设备策略见[写操作生命周期](../../docs/architecture.md#写操作生命周期)。

旧外部控制正文使用 `Verified`。`scoped` v1 正文使用信任路径、按清单顺序排列的类型化设置键、授权代次和命令。键对应标准能力或本包的专属设置，worker 从核对后的包取得插件 ID。命令可携带连接代次、原目标、单项设置的预期值和目标值，以及比较标记。回复回显版本、路径、键和授权代次。绑定与比较标记限于本地 IPC，实机状态和诊断只显示宿主生成的白名单字段。[ADR 0005](../../docs/adr/0005-plugin-specific-device-settings.md) · [ADR 0010](../../docs/adr/0010-single-scoped-direct-hid.md)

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

候选选项仅作用于离线 worker 内的包 ID 检查，不改变本地导入、插件注册表、实机权限或设备路由。

平台对设备调用使用 **4 秒**宿主期限。离线上传和执行共用 **8 秒**宿主期限。外部设备操作在 worker 内限 **3400 ms**，包含清单重核验、打开句柄和 Luau 执行。离线 worker 的包解析、资源预检和所有夹具回调共用一份 **3400 ms** 预算。

## 回收和限制

- 宿主创建不可继承的 Windows Job Object，保留唯一的 Job 句柄，分配成功后才发送请求。分配前宿主消失会使 worker 读到 EOF 并退出。Job 分配失败时终止该调用。实机调用按 VID:PID 共用启动门禁和命名 Job。宿主在放行请求前原子记录进程和创建时间。后继宿主核实旧进程已退出后才能放行同型号操作。记录只用于本地回收检查。[Windows Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects) · [对象生命周期](https://learn.microsoft.com/en-us/windows-hardware/drivers/kernel/life-cycle-of-an-object)
- 外部检查、外部控制和离线 worker 读取前 6 字节后查询当前进程的直接 Job。只有 `ActiveProcessLimit = 1` 且 `LimitFlags` 恰为 `ACTIVE_PROCESS`、`KILL_ON_JOB_CLOSE` 和 `DIE_ON_UNHANDLED_EXCEPTION` 时才接收正文。核验证明的是当前 Job 的限制配置。Job 负责约束进程并回收故障，当前用户权限下的脚本访问由 Luau 沙箱和 Rust 宿主 API 限定。[Job 限制](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_limit_information) · [QueryInformationJobObject](https://learn.microsoft.com/en-us/windows/win32/api/jobapi2/nf-jobapi2-queryinformationjobobject)
- 宿主独占 stdout 读句柄，用 `PeekNamedPipe` 计数，只读取已排队的字节。等待进程使用有截止时间的短等待，每次调用结束即回收 worker。[PeekNamedPipe](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-peeknamedpipe)
- 超时或协议失败时，仅终止自己启动的进程，另等最多 1 秒确认退出。若挂起的内核 I/O 延迟退出，返回 `CleanupPending`。Windows 进程创建仍为同步系统调用。[TerminateProcess](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-terminateprocess)

运行 `cargo test --locked -p rigpanel-plugin-host` 验证 Windows 监督与协议边界。测试覆盖超时回收、后续健康握手、父进程退出、Job 限制核验以及畸形、串槽和超限帧，全部使用合成请求。
