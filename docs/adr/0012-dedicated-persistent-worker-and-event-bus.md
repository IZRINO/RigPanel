---
status: accepted
---

# 独立轻量 Worker、可替换执行后端、按需持久池与内核事件总线

`0.2.0` 源码与运行剖面表明，控制面主要开销来自四处：每次硬件操作拉起携带完整 GUI/DirectX/UIAutomation 静态导入的桌面主程序（且桌面通过 `rigpanel-platform -> rigpanel-plugin-luau` 传递依赖 `mlua`/`luau0-src`）、`Registry::for_id` 忽略插件 ID 导致单次写入触发 12 次目录扫描、每次短命启动触发 `WorkerFence` 磁盘同步刷盘（`FlushFileBuffers` + `MOVEFILE_WRITE_THROUGH`），以及 HID 会话高频 CfgMgr32/NtPower 核查与每帧事件对象分配。

同时，审计复核发现初版持久 Worker 方案存在五项必须修正的安全与工程约束：
- Cargo 在工作区联合构建时会合并普通依赖 feature，仅靠 feature 开关无法彻底把 `mlua` 从桌面依赖树剔除；
- 现有 `LuauControl` 与 PureAural 脚本（如 `batchCurveIndex`）持有跨回调可变状态，持久进程绝不能把上一次操作的可变脚本状态泄漏到下一次事务；
- `content_sha256` 覆盖清单、脚本、资源与原始分发包字节，`(file_id, mtime, size)` 缓存与目录通知（`ReadDirectoryChangesW` 溢出时会丢事件）只能做失效加速，不能替代完整包授权核验；
- 仅在超时异常后补写 `WorkerFence` 无法防护宿主进程意外崩溃或被强杀的场景；
- 不同插件可匹配同一物理设备、1 拖 N 接收器共享同一物理总线，Worker 复用键不能充当物理设备互斥锁。

决定：

1. **Crate 级职责拆分与独立微型 `rigpanel-worker.exe`**：
   - 将原 `crates/plugin-luau` 拆分为纯静态加载 crate `crates/plugin-package`（清单、三摘要计算、安全 ZIP/文件读取、懒加载资源提取，零 `mlua`/`luau0-src`）与运行时 crate `crates/plugin-luau`（Luau VM 与受限传输，图像预检通过独立 crate/feature 仅给离线校验使用）；
   - 新增独立二进制 `crates/worker`（`rigpanel-worker.exe`），仅链接系统基础库、传输层与 Luau 运行时，不链接 GPUI / D3D11 / DirectWrite / UIAutomation / TLS；`rigpanel-desktop` 通过 `rigpanel-platform -> rigpanel-plugin-package` 彻底脱离 `mlua` 依赖；同步将 `rigpanel-worker` 纳入 `scripts/generate-third-party-notices.py` 的 `PRODUCTS` 许可审查清单。
2. **可替换执行后端（Worker Supervisor）与按需持久策略**：
   - 平台核心面向抽象执行后端编程，支持三类路由：`RGP0`（离线短命检查/测试/故障注入）、`RGP2`（CLI 单次调用与迁移期兼容短命进程）、`RGP3`（按需持久 Overlapped 异步命名管道，采用 4 字节对齐的 16 B 或 20 B 固定二进制帧头）；
   - 不对所有已授权设备常驻后台进程：打开设备设置页或存在活跃后台电量订阅时按需启动持久 Worker，长期空闲自动回收，拔出、撤权、超时或崩溃时立即 `TerminateJobObject` 强杀回收。
3. **进程/字节码复用与单次事务状态重置严格分层**：
   - 每个 Worker 仍独占单进程受限 Windows Job Object（`KILL_ON_JOB_CLOSE | ACTIVE_PROCESS=1 | DIE_ON_UNHANDLED_EXCEPTION`）与 16 MiB Luau 堆上限；
   - 允许跨操作复用的仅限于：**进程、预编译 Luau 字节码、以及经连接代次核验的物理 HID 会话与重叠 I/O 缓冲**；每次操作必须新建独立操作上下文，重置脚本可变事务状态、重新核验授权/预算/绑定、独立产出快照与写入计划；
   - 引入单事务 `CompareAndCommit` 合并同会话内读前对比、写入与写后读回；新增可选 `read_batch` 钩子前必须显式定义一致性契约（不得在未论证等价性的情况下破坏既有两遍跨读漂移检测回归，如 `crates/platform/tests/scoped_worker/peq.rs:405-418`）。
4. **保留预派发 `WorkerFence`、拆清五维身份与三类摘要**：
   - **围栏生命周期**：每个设备 Worker 在首次派发前写一次持久化 `WorkerFence`，稳态 `RGP3` 事务期间零重复 `FlushFileBuffers`，仅在确认 Worker 进程退出后清理围栏；Job 活跃进程归零不代表固件写入完成，结果不明时禁止自动重放；
   - **三类摘要**：`content_sha256`（完整包授权身份，不可绕过）、`code_sha256`（字节码编译缓存键）、`asset_sha256`（预览图/模型/预设懒加载缓存键）；
   - **五维身份**：分别建模 `WorkerPoolKey`（执行环境复用）、`PhysicalDeviceKey`（物理设备/接收器操作互斥）、`SessionBinding`（本次物理连接代次证明）、`LogicalDeviceId`（多模产品卡片与 Profile 身份）与 `GrantIdentity`（插件授权身份）。
5. **OS 内核事件总线与零分配原子代次 HID**：
   - 聚合 `CM_Register_Notification`、`PowerRegisterSuspendResumeNotification` 与 `ReadDirectoryChangesW`（复用 `crates/cli/src/plugin/watch/windows.rs` 的 Overlapped 模式，缓冲区溢出或错误时强制回退全量重扫）驱动 `AtomicU64` 代次；
   - `DirectHidSession` 复用收发 `OVERLAPPED` 事件与定长缓冲，稳态改用原子代次核查，在开会话、代次变更、首次写入前及异常重试时执行完整 `verify_attachment()`；
   - 移除桌面端条件 2s 发现复核定时器；对缺乏主动推送能力的已授权无线电池设备，允许显式低频自适应回退查询并在文档中明确边界；CPU 与刷盘开销必须经 WPR/ETW 实测，严禁用管道墙钟 RTT 乘以频率推算 CPU 占用。

代价是平台层需维护 crate 拆分、执行后端抽象、五维身份模型与按需 Worker 回收状态机；换取的是在不牺牲任何安全边界与隔离语义的前提下，从根源消除 12× 扫盘、35 MB 短命进程启动与稳态同步刷盘开销。

本决定演进并取代 [ADR 0004](0004-shareable-luau-device-plugins.md) 与 [ADR 0010](0010-single-scoped-direct-hid.md) 中“所有操作均短命拉起 `current_exe()`”的运行形态，继续遵守 [ADR 0001](0001-keep-control-off-the-audio-path.md) 与 [ADR 0009](0009-external-only-device-plugins.md)。详细任务切片与验收门禁见 [架构 2.0 演进蓝图](../architecture-v2-blueprint.md)。
