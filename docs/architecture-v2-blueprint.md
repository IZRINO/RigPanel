# RigPanel 架构 2.0 全量重构蓝图（100× 性能底座与全外设平台）

本文定义 RigPanel 在 `0.2.0`（4B 外部插件单轨切换基础）之上的全量重构目标、实测性能证据、架构重设计、分阶段任务切片与量化验收门禁。**本蓝图统一吸纳并取代既有未完成的 4B 收口零散子票与 [4B 后核心收敛规划](post-4b-architecture-and-testing.md)**，作为后续开发、评审与 GitHub Issue 派发的唯一主线。[ADR 0012](adr/0012-dedicated-persistent-worker-and-event-bus.md) · [ADR 0013](adr/0013-native-win11-taskbar-battery-widget.md) · [ADR 0014](adr/0014-3d-product-preview-and-d3d11-viewport.md) · [ADR 0015](adr/0015-universal-peripheral-plugin-platform.md)

## 一、第一性原理性能剖析与基线证据

外设控制面端到端耗时由两段组成：

$$T_{\text{total}} = T_{\text{software\_control\_plane}} + T_{\text{USB\_HID\_wire\_and\_MCU}}$$

- **软件控制面（$T_{\text{software}}$）**：完全可通过架构重设计获得 **100×–6,000×** 加速，后台空闲消耗可压至近零。
- **物理总线与固件（$T_{\text{hardware}}$）**：受 USB 帧周期（Full-Speed 1 ms / High-Speed 0.125 ms）及 MCU Flash 写周期（如 PureAural 13×20 ms = 260 ms）物理限制，但可通过消除冗余二次读取与重复批读逼近物理极限。

### 本机实测基线（Windows 11 x64 Build 26300 · 14C/20T · NVMe · 14 USB / 48 HID）

以下数据在隔离临时 `LOCALAPPDATA` 环境下实测采集（未触碰真实用户配置或向实机试写）：

| 测量维度 | 当前 `0.2.0` 实测基线 | 重构目标（架构 2.0） | 目标收益 |
| :--- | :--- | :--- | :--- |
| **Worker 调度开销** | 拉起 34.97 MB `rigpanel-desktop.exe`（43 DLL）：热态中位 **59.69 ms**（P90 78.84 ms），冷态 Defender 扫描峰值 **6,593 ms**（击穿 4s 超时） | 独立 ~2 MB `rigpanel-worker.exe` 持久 Job 沙箱 + Overlapped Named Pipe（实测 RTT **9.2 µs**） | **~1,200×**（冷态 **>100,000×**） |
| **单次标量写入软件开销** | 2× 进程拉起 + 2× `WorkerFence` 刷盘 + **12× 全目录解压与双 SHA-256**（16×1.8 MB 插件下达 **~1,490 ms**；1 插件 ~128 ms） | 单事务 `CompareAndCommit` + 代码/资产摘要分离 + 目录事件缓存：**0.15–0.20 ms** | **~640×–7,450×** |
| **单次标量写入端到端（PureAural）** | 135 ms（1 插件）/ ~1,500 ms（16 插件） | **~5–7 ms**（逼近 USB 1 ms 物理下限） | **20×–250×** |
| **设置页批读（PureAural）** | 243–516 ms（1 插件）/ ~1,500 ms（16 插件）；`peq_preset_index` 重复读 10 段 PEQ | 首屏缓存 **< 1 ms**；`read_batch` 合并后实机全读 **~35 ms** | **15×–45×（感知 >200×）** |
| **USB 热插拔与权限失效发现** | 3 条轮询循环（主页 2s / 设置页 2s / 电量 5s），发现延迟 **2,000–5,000 ms** | `CM_Register_Notification` + `PowerRegisterSuspendResumeNotification` + `ReadDirectoryChangesW`：** < 1 ms** | **2,000×–5,000×** |
| **后台空闲消耗（开启电量）** | 5s 周期拉起 35 MB 进程 + 4× 扫盘 + `WorkerFence` 刷盘（**17,280 次 NVMe 同步刷盘/天**，16 插件下突发 >10% 单核） | 事件推送 / 自适应低频查询：**0 次刷盘/天**、平均空闲 CPU **< 0.05%** | **>200× CPU / ∞× 刷盘** |
| **HID 会话单查询内核 RPC** | 已挂 `TopologyWatch` 仍每帧 5× `verify_attachment()` ≈ **180 次 CfgMgr32/NtPower RPC**，且每帧新建 `CreateEventW` | 复用 Overlapped 事件与缓冲 + 1 ns `AtomicU64` 代次核查（事件触发或首写前完整核验） | **>1,000×** |
| **EQ 频响预览每帧计算** | 每次 `render()` 重算 406 点 × 10 段双二阶（实测 **0.669 ms/帧**） | 预计算双二阶 + 三角查表 + 单次 `log10`（**0.0113 ms**，**59.3×**）+ 曲线记忆化（静帧 **0.000 ms**） | **59×–∞×** |
| **任务栏电量常驻内存** | 参考 Electron 竞品任务栏窗 **300.7 MB**（整套 **955.8 MB WS / 449.6 MB 磁盘**） | 原生 Win32 Layered D2D 窗 **< 0.15 MB**（整套缩进托盘 **< 15 MB**） | **~2,000×（整套 ~60×）** |
| **3D 交互渲染开销** | 原为静态 SVG 线稿 | 原生 D3D11 4× MSAA PBR：**拖拽 120 FPS (<1 ms/帧)**、**静止 0% GPU**、模型 **< 380 KiB** | 零浏览器依赖 |

### 已定位的 8 处核心代码黑洞

1. **进程与 DLL 放大**：`crates/plugin-host/src/windows.rs` 每次调用拉起 `current_exe()`（35 MB `rigpanel-desktop.exe`），加载 43 个 GUI/DirectX DLL 并以 10 ms `WaitForSingleObject` 轮询回包。
2. **12× 全目录解压哈希**：`crates/platform/src/registry.rs` 的 `Registry::for_id` 忽略 `_id` 全盘扫描；`crates/plugin-luau/src/loader.rs` 每次扫描把图片/预设全量解压并算两遍 SHA-256；单次 `apply_setting` 跨越宿主、Worker 1（`Snapshot`）、Worker 2（`Commit`）与写后 `WriteReadback::observe` 共触发 **12 次**全目录扫描。
3. **强制磁盘同步刷盘**：`crates/plugin-host/src/windows/worker_fence.rs` 在每次 Worker 启动都执行 `FlushFileBuffers` + `MoveFileExW(MOVEFILE_WRITE_THROUGH)`（实测 3.114 ms/次）。
4. **三条轮询永动机**：`crates/desktop/src/panel.rs`（2s）、`crates/desktop/src/panel/controls/readbacks.rs`（2s）、`crates/desktop/src/panel/battery.rs`（5s + 仅取首台电池设备）。
5. **HID 冗余 RPC 与句柄分配**：`crates/devices/src/windows/hid/direct.rs` 已有 `TopologyWatch` 却仍高频轮询 `verify_attachment()` 且每帧分配内核事件对象。
6. **编译配置与资产膨胀**：根 `Cargo.toml` 缺少 `[profile.release]`（无 LTO/strip），桌面嵌入 `gpui-kit-assets` 全部 1,849 个 SVG 且静态链接了仅 Worker 需要的 `mlua`/`luau0-src`。
7. **EQ 预览无缓存**：`crates/desktop/src/panel/controls/equalizer/preview.rs` 每次重绘重算 4,060 次双二阶响应。
8. **单品类窄契约**：`crates/plugin-api` 硬编码 9 能力 / 8 专属设置上限、单 VID:PID、单 HID 集合、同步请求-响应，无法接入鼠标、磁轴键盘、多模无线与 1 拖 N 接收器。

## 二、目标四层架构（安全不降级，性能极限化）

```text
1. 桌面交互与视觉层 (rigpanel-desktop.exe, ~12–16 MB Release)
   ├─ GPUI 原生工作台：建模渲染大卡片 / Schema 驱动多域设备页 / 记忆化曲线与虚拟列表
   ├─ 原生 D3D11 PBR 3D 视口（glTF/GLB 轨道交互、部件热点拾取、LED/RGB 实时联动、静止 0% GPU）
   └─ 原生 Win32 Layered D2D 任务栏电量浮窗（< 512 KiB Private RAM、多设备、全屏游戏自动隐藏）
                    │ 异步二进制帧 Named Pipe (RGP3, ~9 µs RTT) + 事件推送
2. 平台状态与事件引擎 (rigpanel-platform，显式 DataDir，零轮询)
   ├─ OS 内核事件总线（CM_Register_Notification / PowerSuspendResume / ReadDirectoryChangesW / SetWinEventHook）
   ├─ 内容寻址插件缓存（code_sha256 与 asset_sha256 分离 + 句柄钉死）
   └─ 统一 Profile / 游戏前景联动 / Macro IR 编译器 / 授权与会话物理绑定管理
                    │ 每插件/每设备独占 Windows Job Object
3. 轻量持久沙箱 Worker (rigpanel-worker.exe, ~2 MB, ~15 DLL)
   ├─ 预编译 Luau 字节码常驻 VM（16 MiB 堆上限 + 截止时间中断）
   ├─ 单事务 CompareAndCommit / 批量读取 read_batch / 主动事件推送 on_report
   └─ 异常崩溃或超时毫秒级强杀回收，绝不波及 UI、其他设备或 Windows 音频栈
                    │ 受限白名单传输（零内核驱动、零默认设备回退）
4. 多传输系统抽象层 (rigpanel-devices v2)
   ├─ DirectHid（热句柄 + 复用 Overlapped 事件池 + Async Interrupt-IN + 原子代次核查）
   ├─ CoreAudio（已验证归属端点音量/静音，不打开/转发音频流）
   └─ BleGatt / 1-to-N 无线接收器逻辑子设备映射
```

## 三、分阶段实施路线（Phase A → Phase E）

所有重构严格遵守：**不破坏 Windows 基础播放/采集独立性、不复制厂商二进制或专有数据、不给未授权或模糊目标试写、所有外部依赖变更必须同步校验 `THIRD_PARTY_NOTICES.md`**。

### Phase A：100× 性能引擎底座与核心收敛

同时吸纳原 [4B 后核心收敛规划](post-4b-architecture-and-testing.md) 的 `H1`–`H5` 工程底座治理，消除平行技术债：

- **A1 · 核心上下文、编译裁剪与测试运行器加固**：
  - `rigpanel-platform` 引入显式 `DataDir` 上下文，彻底清零进程内 `unsafe { std::env::set_var("LOCALAPPDATA", ...) }`；
  - 清理退役随附插件与双轨残留平铺字段（`ModelRow` / `Controls` / `plugins/inzone-h6-air` 归档）；
  - 补齐 `[profile.release]`（`lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`）与 `[profile.dev]` 行号调试（`debug = "line-tables-only"`），裁剪 `gpui-kit-assets` 全量 SVG；
  - 标准化受监督 Worker 集成测试运行器（支持 `libtest` 过滤与独立报告）并在 `.github/workflows/windows.yml` 显式运行 `--features test-fixtures`。
- **A2 · 独立轻量 `rigpanel-worker` 与持久 Job 沙箱（`RGP3` + `CompareAndCommit`）**：
  - 新增 `crates/worker` 生成独立 ~2 MB `rigpanel-worker.exe`，桌面端彻底移除 `mlua`/`luau0-src` 直接依赖；
  - 升级 `rigpanel-plugin-host` 支持每插件持久 Job-Object 沙箱池、Overlapped 异步二进制 Named Pipe（`RGP3`）与超时/崩溃毫秒级回收重建；
  - 合并 `Snapshot` + `Commit` 为单事务 `CompareAndCommit`；正常路径以内核对象证明设备独占（零 `FlushFileBuffers`），仅异常未确认退出时落盘围栏；
  - 新增向后兼容的 `read_batch` 批量读取钩子（升级 `nicehck.pureaural` 消除 10 帧重复 PEQ 读取）。
- **A3 · 内容寻址插件索引与 OS 内核事件总线（零轮询）**：
  - `loader` 与清单兼容升级支持 `code_sha256` / 懒加载 `asset_sha256` 分离与句柄钉死缓存；
  - 在 `crates/devices` 与 `crates/platform` 实现统一 OS 内核事件总线（USB/HID PnP、电源睡眠/唤醒、`plugins/` 与 `grants/` 目录变化），驱动 `AtomicU64` 代次；
  - 复用 `DirectHidSession` 的 `OVERLAPPED` 事件与缓冲，将每帧 180 次 CfgMgr32 RPC 替换为原子代次核查；
  - 删除桌面端 3 条 2s/5s 轮询定时器，全部改为内核事件推送驱动。
- **A4 · UI 热路径加速、状态机抽离与性能/故障注入门禁**：
  - 优化 `EqCurve` 批量频响计算（预计算双二阶 + 三角查表 + 单次 `log10` + 记忆化缓存）；
  - 抽离桌面设置与均衡器纯状态机进入无头 PR CI，烟测接真实 `worker_fixture`；
  - 新增 `criterion` 性能基线基准测试、PEQ Q2.30 属性测试与 `rigpanel-cli plugin test --fault-inject` 自动故障注入门禁。

### Phase B：原生 Windows 11 任务栏多设备电量组件

- **B1 · Win32 Layered Direct2D 任务栏电量浮窗**：
  - 实现 `WS_POPUP | WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` 原生渲染窗口，使用 Direct2D/DirectWrite 渲染高清迷你外设剪影/预览缩略图 + 等宽百分比 + 充电/低电语义色；
  - 精准锚定 `TrayNotifyWnd` 左侧并避让任务栏应用区，支持多设备并排与点击展开紧凑浮窗；
  - 接入持久 Worker `on_report` 推送与自适应节律，完整覆盖全屏游戏自动隐藏、浅/深色任务栏、100%/125%/150%/200% DPI、自动隐藏任务栏与 Explorer 重启自愈。

### Phase C：建模渲染预览图与原生 D3D11 交互 3D 视口

- **C1 · Blender 资产自动化导出管线与 `.rgp` v4 模型资源校验**：
  - 编写可复现 Blender 后台导出脚本（接受通用建模目录与 Blender 可执行路径参数，禁止硬编码本机个人路径），从 `PureAural` 建模工程一键生成透明 `assets/preview.webp`（`960×480` ~50 KiB）与 LOD 优化量化 `assets/model.glb`（15k–25k 三角形，~200–380 KiB，含语义部件节点）；
  - 在 `plugin-api` / `plugin-luau` 新增 `device_model` 与 `model_hotspots` 声明及静态限额/安全预检，更新 `nicehck.pureaural` 候选包纳入透明预览图与 3D 模型。
- **C2 · 主页建模预览大卡片升级与托盘显存休眠**：
  - 升级主页设备卡片视觉舞台，展示建模导出的透明 `preview.webp`（仅无预览图插件回退线稿），支持 LRU 异步解码缓存；
  - 窗口最小化至托盘时自动释放离屏 GPU 与解码缓存，保证后台常驻内存 < 15 MB。
- **C3 · 产品设置页原生 Direct3D 11 PBR 交互 3D 视口**：
  - 在 `crates/desktop` 实现轻量化原生 D3D11 4× MSAA PBR Metallic-Roughness + Studio IBL + AgX 渲染器并经双缓冲提交至 GPUI `RenderImage`；
  - 支持阻尼轨迹球 360° 旋转、平滑缩放、平移、快捷视角切换（透视/正面/顶视/接口特写）、射线拾取语义热点联动设置项、LED/状态材质实时更新，以及静止 0% GPU 按需渲染。

### Phase D：全外设通用插件平台（耳机 / 鼠标 / 键盘 / 灯光 / 宏）

- **D1 · Manifest v4、全外设标准能力词表与多传输引擎**：
  - 解除 9 能力/8 专属设置上限（扩展至 64/64），补齐 `mouse.*`、`keyboard.*`、`macro.*`、`lighting.*`、`audio.*`、`power.*` 标准词表与校验器；
  - 实现多 `[[match]]` 三模统一身份、1 拖 N 无线接收器子设备映射、多 HID 集合与异步 `on_report` 主动推送、以及受限 `CoreAudio` / `BleGatt` 传输抽象。
- **D2 · Schema 驱动模块化外设工作台 UI（含详情与均衡器收口）**：
  - 根据能力域动态生成模块化设置工作台：3D 交互概览、音频/均衡器（同时完成原详情与均衡器页断点、对比度与可访问性收口）、鼠标 DPI/传感器/3D 点击改键、磁轴键盘可视化键表与实时行程/RT 调节、灯光与插件专属设置。
- **D3 · 全局 Profile、零轮询游戏联动、Macro IR 与安装器快照门禁**：
  - 统一版本化 Profile 存储与导入导出；
  - 基于 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` 实现零轮询应用/游戏自动切配置与退出安全恢复；
  - Macro IR 录制/编辑/板载编译预检；
  - 补齐安装器正式签名离线快照自动校验门禁与原位升级回归。

### Phase E：真机硬件综合验收与发版门禁

- 保留软件层与实物层严格分离原则，对 PureAural `0.5`、首批实机鼠标/磁轴键盘/无线电池外设分别执行隔离 `LOCALAPPDATA` 实物读写恢复、同型号双机隔离、休眠唤醒隔离、基础播放/采集退出连续性与任务栏实机电量验收，仅公开脱敏后的型号级证据。

## 四、统一量化验收门禁

1. **构建与静态门禁**：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked`、`cargo test --locked -p rigpanel-platform --features test-fixtures --test scoped_worker`、`python scripts/generate-third-party-notices.py --check`、`git diff --check`。
2. **性能微基准（`criterion`）**：16×2 MB 合成插件目录下，假 HID `CompareAndCommit` 软件开销 **< 0.3 ms**；目录未变时单次插件核验 **< 0.1 ms**；EQ 频响重算 **< 0.02 ms**（静帧 0 ms）。
3. **系统级空闲追踪（WPR / ETW / ProcMon）**：开启任务栏电量连续观测 10 分钟空闲态，断言 `CreateProcess = 0`、`FlushFileBuffers = 0`、平均 CPU **< 0.05%**、托盘后台总 Private Bytes **< 15 MB**、任务栏电量窗增量 **< 512 KiB**。
4. **3D GPU 性能与安全降级**：D3D11 Timestamp Query 实测交互帧时 **< 1.5 ms**（核显）/ **< 0.5 ms**（独显），停止操作后 GPU 占用归 **0%**；畸形或超限 GLB 自动降级预览图零崩溃。
5. **混沌与隔离安全回归**：注入 Luau 死循环、OOM、热拔插、系统休眠、单字节篡改包、双机同型号与 `--fault-inject` 报文故障，所有隔离与零误写断言 100% 通过。
