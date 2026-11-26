# Windows 只读 worker 宿主

`discover` 在用户授权插件前运行平台枚举；`inspect` 才会调用目录中对应槽位的插件。`health_check` 只验证 IPC，不证明设备在线、插件已启用或音频可播放。三者都是同步调用，桌面程序必须在后台调用。这个 crate 不包含设备型号，不经手 PCM，不打开音频/HID 设备，也不启停任何服务。

可执行文件进入 `main` 时先调用 `worker_entry_with(discover, inspect)`，得到 `Some(exit_code)` 就直接退出，不初始化 GUI 或常驻服务。发现和检查回调都在子进程执行。平台目录负责分配稳定的非零槽号、核对用户启用状态及拒绝未知槽位；不把持久化数据或设备字符串当成可执行路径。添加设备不需要改本 crate。

## IPC v1

宿主只启动 `current_exe()`，唯一参数为 `--rigpanel-worker`。不经过 shell，没有网络端口、共享临时文件、从 PATH 搜索的插件或任意命令参数。每次调用使用新的进程和管道，无跨调用残留状态。

| 方向 | 精确内容 |
| --- | --- |
| 请求（stdin） | ASCII `RGP1` + 操作 `u8` + 槽号 `u8`，共 6 字节，随后关闭 |
| 响应（stdout） | 原样回显上述 6 字节 + 状态 `u8` + 正文长度 `u16`（小端）+ UTF-8 正文，随后成功退出 |

操作：`1` 为平台发现（槽号必须为 0）；`2` 为健康握手，`3` 为插件检查（槽号必须非零）。状态：`0` 成功，`1` 回调失败，`2` 结果太大。错误和健康握手均不带正文；其他成功正文最多 **4096 字节**，不能按字符数计算。未来不兼容的格式使用新版本标识，不复用旧槽号。

stdout 专用于协议，不可打印日志。版本、操作或槽号不匹配、额外或截断的字节、未知状态、非法 UTF-8、超量和异常退出都不能作为成功结果。错误正文不透传，stderr 不接入 UI。不要往成功正文放序列号、端点路径或其他不需要的标识。

## 回收和限制

- 先创建无名、不可继承的 [Windows Job Object](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)，再启动可信的 worker；**分配 Job 成功后才发送请求**。若父进程恰好在分配前消失，尚未获得请求的 worker 从 stdin 读到 EOF 后退出。外部 Job 不允许嵌套时，本次操作失败，不降级为裸进程。
- Job [限制](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_limit_information)设为最多一个活动进程、最后一个 Job 句柄关闭即终止、无未处理异常弹框。平台回调应直接使用系统接口，不派生 PowerShell 或厂商工具。这里防的是故障，不是恶意代码：worker 与用户同权，Job 不是安全沙箱。
- 宿主独占每个 stdout 读句柄，用 [`PeekNamedPipe`](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-peeknamedpipe) 计数，只读取已经排队的字节，从不等待未来的正文、EOF 或独立读线程。等待进程用有截止时间的短等待，空闲时没有轮询或常驻 worker。
- 超时或协议失败时，仅终止自己启动的进程。退出确认另设最多 1 秒；坏内核驱动的挂起 I/O 可能不能立即撤销，[Windows 不保证强制终止同步完成](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-terminateprocess)，这时返回 `CleanupPending`，不谎报已退出。系统的进程创建函数本身是同步的，这不是硬实时承诺。
- IPC 字节上限不是插件堆内存配额。不要把这个宿主开放给第三方可执行文件。签名、权限约束、兼容清单和资源预算须在支持外部插件之前另外设计。

Windows 验证：`cargo test --locked -p rigpanel-plugin-host`。测试使用相同的可执行文件扮演真实平台和测试 worker，验证超时后 PID 消失、后续握手仍可用、父进程强退时回收，并注入 panic、坏帧、串槽和超量回复；不需要连接设备或改变音频设置。
