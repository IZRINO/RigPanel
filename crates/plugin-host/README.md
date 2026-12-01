# Windows worker 宿主

`discover` 在插件授权前运行平台枚举。`inspect` 和 `control` 分派到目录中的槽位，由平台核验操作授权。`health_check` 验证 IPC。接口为同步调用，桌面在后台使用。此 crate 负责管道与工作进程生命周期。

可执行文件进入 `main` 时先调用 `worker_entry_with_control(discover, inspect, control)`，得到 `Some(exit_code)` 就直接退出。仅使用 v1 的入口可沿用 `worker_entry_with(discover, inspect)`。平台负责分配稳定的非零槽号、核对用户启用状态及拒绝未知槽位。

## IPC v1

宿主只启动 `current_exe()`，唯一参数为 `--rigpanel-worker`。不经过 shell，没有网络端口、共享临时文件、从 PATH 搜索的插件或任意命令参数。每次调用使用新的进程和管道，无跨调用残留状态。

| 方向 | 精确内容 |
| --- | --- |
| 请求（stdin） | ASCII `RGP1` + 操作 `u8` + 槽号 `u8`，共 6 字节，随后关闭 |
| 响应（stdout） | 原样回显上述 6 字节 + 状态 `u8` + 正文长度 `u16`（小端）+ UTF-8 正文，随后成功退出 |

操作：`1` 为平台发现（槽号必须为 0）；`2` 为健康握手，`3` 为插件检查（槽号必须非零）。状态：`0` 成功，`1` 回调失败，`2` 结果太大。错误和健康握手均不带正文；其他成功正文最多 **4096 字节**，不能按字符数计算。未来不兼容的格式使用新版本标识，不复用旧槽号。

stdout 专用于协议，不可打印日志。版本、操作或槽号不匹配、额外或截断的字节、未知状态、非法 UTF-8、超量和异常退出都不能作为成功结果。错误正文不透传，stderr 不接入 UI。不要往成功正文放序列号、端点路径或其他不需要的标识。

平台发现正文使用带版本的 JSON，按清单顺序给出各型号在线数量和可选连接代次。代次要求完整的本地物理设备集合，每个型号最多附带 16 台的证据。证据缺失或超出正文预算时，省略代次并保留在线数量。连接代次仅用于同一会话的读数缓存核对。

## IPC v2

| 方向 | 精确内容 |
| --- | --- |
| 请求（stdin） | ASCII `RGP2` + `4` (`u8`) + 非零槽 (`u8`) + 长度 (`u16` 小端) + UTF-8 正文，随后关闭 |
| 响应（stdout） | 回显前 6 字节 + 状态 (`u8`) + 长度 (`u16` 小端) + UTF-8 正文，随后成功退出 |

请求和回复正文分别最多 4096 字节。回复沿用 v1 状态。`control` 回调在有界正文中处理紧凑 JSON，使用标准类型携带绑定、批量读数或单项设置。平台使用类型化正文区分设置结果与宿主传输失败。工作进程已退出且输出到达 EOF 后，宿主才交付有效回复。v1 与 v2 识别各自的操作号。

## 回收和限制

- 先创建无名、不可继承的 [Windows Job Object](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)，再启动可信的 worker；**分配 Job 成功后才发送请求**。若父进程恰好在分配前消失，尚未获得请求的 worker 从 stdin 读到 EOF 后退出。外部 Job 不允许嵌套时，本次操作失败，不降级为裸进程。
- Job [限制](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_limit_information)设为最多一个活动进程、最后一个 Job 句柄关闭即终止、无未处理异常弹框。平台回调应直接使用系统接口，不派生 PowerShell 或厂商工具。这里防的是故障，不是恶意代码：worker 与用户同权，Job 不是安全沙箱。
- 宿主独占每个 stdout 读句柄，用 [`PeekNamedPipe`](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-peeknamedpipe) 计数，只读取已经排队的字节，从不等待未来的正文、EOF 或独立读线程。等待进程用有截止时间的短等待，空闲时没有轮询或常驻 worker。
- 超时或协议失败时，仅终止自己启动的进程。退出确认另设最多 1 秒；坏内核驱动的挂起 I/O 可能不能立即撤销，[Windows 不保证强制终止同步完成](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-terminateprocess)，这时返回 `CleanupPending`，不谎报已退出。系统的进程创建函数本身是同步的，这不是硬实时承诺。
- IPC 字节上限不是插件堆内存配额。不要把这个宿主开放给第三方可执行文件。签名、权限约束、兼容清单和资源预算须在支持外部插件之前另外设计。

Windows 验证：`cargo test --locked -p rigpanel-plugin-host`。测试使用相同的可执行文件扮演真实平台和测试 worker，验证超时后 PID 消失、后续握手仍可用、父进程强退时回收，并注入 panic、坏帧、串槽和超量回复；不需要连接设备或改变音频设置。
