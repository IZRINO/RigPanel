---
status: accepted
---

# 独立轻量持久沙箱 Worker、二进制管道与内核事件总线

`0.2.0` 实测表明，性能瓶颈并非 Rust 或 Luau 解释器本身，而是每次硬件操作重复拉起 35 MB 桌面可执行文件（含 43 个 GUI/DirectX 静态 DLL 导入）、每操作执行 12 次全目录 ZIP 解压与双重 SHA-256、每 worker 执行 2 次 NVMe 同步刷盘围栏（`WorkerFence`）、每帧 HID 触发约 180 次 CfgMgr32/NtPower RPC，以及桌面端三条 2s/5s 后台轮询定时器。

决定：
1. **剥离独立微型工作进程 `rigpanel-worker`**。仅依赖 `devices`、`plugin-api`、`plugin-luau` 与本地命名管道，不链接 GPUI、DirectX、DirectWrite、UI Automation、ICU、TLS 或图像解码库。每个已授权且在线的设备插件运行在受 Windows Job Object（`KILL_ON_JOB_CLOSE | ACTIVE_PROCESS=1 | DIE_ON_UNHANDLED_EXCEPTION`）与 16 MiB Luau 堆上限监管的持久沙箱进程内，启动时一次编译 Luau 字节码并复用已验证的 HID 句柄与重叠 I/O 缓冲；超时或崩溃仍按单进程即刻强杀隔离。
2. **引入 `RGP3` 二进制命名管道与单事务 `CompareAndCommit`**。以异步重叠 Named Pipe 替代匿名管道的 10 ms 轮询；将原先跨两个短命进程的 `Snapshot` + `Commit` 合并为同一已验证会话内的单事务原子操作，保留写前快照比对、预检、写后读回及结果不明即废弃绑定的安全语义；正常路径改用内核命名互斥/Job 证明独占，仅在超时强杀未确认退出时落盘异常围栏，正常操作零同步刷盘。
3. **建立 OS 内核事件总线与内容寻址插件索引**。使用 `CM_Register_Notification`、`PowerRegisterSuspendResumeNotification`、`ReadDirectoryChangesW` 与 `SetWinEventHook` 驱动 `AtomicU64` 连接/电源/目录代次，移除所有 2s/5s 轮询循环，并将每帧 CfgMgr32 RPC 替换为纳秒级原子代次核查（事件触发或首写前执行完整 PnP 核验）。插件指纹拆分为独立校验的 `code_sha256`（`manifest.toml` + `plugin.luau`）与按需懒加载的 `asset_sha256`（预览图、3D 模型、预设），结合句柄钉死缓存，使 Worker 零资产解压、目录未变时零重算。

代价是宿主需维护持久 Worker 生命周期、异常断连自愈以及 `RGP3` 与既有离线 `RGP0` 路由的边界；换取的是控制面软件延迟降低 2–4 个数量级、空闲 CPU 与 NVMe 同步刷盘归零，同时保持与既有安全边界严格等价的隔离能力。

本决定演进并取代 [ADR 0004](0004-shareable-luau-device-plugins.md) 与 [ADR 0010](0010-single-scoped-direct-hid.md) 中“每次调用拉起 `current_exe()` 短命进程”的运行形式，继续遵守 [ADR 0001](0001-keep-control-off-the-audio-path.md) 与 [ADR 0009](0009-external-only-device-plugins.md)。详细基线数据与验证门禁见 [架构 2.0 重构蓝图](../architecture-v2-blueprint.md)。
