# 4B 后核心收敛与测试底座加固

> [!NOTE]
> 本文所列的 `H1`–`H6` 工程债收敛项已通过 PR `#37` 合入，并已整体并入 [架构 2.0 重构蓝图](architecture-v2-blueprint.md)（其中 `H1`–`H3` 归入 Phase A1，`H4`–`H5` 归入 Phase A4 / D2，`H6-B` 批量读回归入 Phase A2 `read_batch`，`H6-A` 真机留证辅助归入 Phase E1）。后续实施排期与任务追踪以 `architecture-v2-blueprint.md` 为唯一总纲。

本文定义里程碑 4B（`0.2.0`）软件层切换完成后、进入二期输入外设接入与全局配置文件（Profile）/ 应用联动开发前的结构收敛与测试加固方案。所有任务服务于单轨外部插件架构的长期可维护性与自动化回归闭环，软件改造按层 1 门槛验收，不替代任何独立实物验收门禁。[4B 路线与矩阵](milestone4-plugin-registry-and-decoupling.md) · [功能大纲与演进路线](feature-roadmap.md) · [测试指南](testing.md)

## 背景与既有任务边界

4B 既有软件子单已覆盖外部插件受限 HID 直通（`DirectHid`）单轨化、预设分组与整条曲线名称匹配、七个桌面页面的共享令牌与无障碍打磨、随附插件及永久槽 `1` / `2` 退役、旧厂商在线预设退役，以及官方源兼容门槛与安装器正式离线快照自动门禁；随后依次执行单台 PureAural `0.5` 切换实物验收、源仓不可变制品与签名索引发布、切换安装器发布及额外硬件独立留证。

为控制 4B 单票改动半径并保障渐进迁移安全，切换期在代码与测试底座中留下了六处需要在 4B 软件开发收口后集中偿还的工程债务：

1. **隐式全局数据目录依赖**：`rigpanel-platform` 公开接口在底层直接读取进程环境变量 `LOCALAPPDATA`，迫使桌面端进程内多线程单测使用 `unsafe { std::env::set_var("LOCALAPPDATA", ...) }` 配合局部互斥锁隔离目录，在 Rust 2024 多线程测试运行器下存在跨线程读取环境块的竞争风险。
2. **过渡期平铺模型与退役代码残留**：历经随附插件、`Verified` 与 `DirectHid` 三轨并存及渐进删减后，`ModelRow`、`Controls`、`SessionBinding` 仍为数十个字段平铺的结构体，且工作区残留不再被宿主链接的退役随附插件代码。
3. **监督测试运行器与隐式特性耦合**：`offline_worker` 与 `scoped_worker` 为规避 `--rigpanel-worker` 参数与 `libtest` 冲突而采用 `harness = false` 串行执行，缺少用例级过滤与独立报告；`scoped_worker` 依赖下游 `rigpanel-desktop` 的 `dev-dependencies` 隐式开启 `test-fixtures`；开发配置 `debug = 0` 使测试失败回栈缺少源码行号。
4. **桌面巨型视图-状态混合文件与平行烟测替身**：`crates/desktop` 的设备设置页（`controls.rs`）与均衡器（`equalizer.rs`）将异步通道调度、停写恢复门槛、草稿对账等纯业务状态机与 GPUI 布局树混写，难以在无窗口 PR CI 中直接验证状态流转；同时 `controls/smoke.rs` 维护了独立于 `rigpanel-platform` 的手写内存状态机，`scripts/smoke-desktop.ps1` 单文件逾 2,600 行且仅能在本地交互桌面运行。
5. **外部协议故障空间主要依赖手工黄金夹具**：`0.2.0` 起协议编解码与固件兼容判断完全由外部 Luau 插件承担（[ADR 0010](adr/0010-single-scoped-direct-hid.md)），现有 RGP0 离线夹具以固定样本为主，尚未系统遍历双二阶定点量化边界与多帧中途超时/错包故障。
6. **真机验收记录手工成本高，且多能力切换尚缺单会话批量契约**：实物门禁需要反复保存恢复基线、统计分步耗时并人工脱敏；后续全局配置文件与应用联动若由宿主循环拉起 N 次单项 `RGP2` 短命进程，将放大进程冷启动开销与型号锁竞争。

## 排期窗口与不干扰原则

为避免与正在执行的 4B 软件波次发生文件冲突，或打乱 `0.2.0` 候选宿主与正式包原字节的锁定节奏，后续任务按两个窗口排期：

| 窗口 | 适用时机 | 纳入批次 | 准入约束 |
| --- | --- | --- | --- |
| **窗口 A：候选锁定前后的低风险工具与测试加固** | 4B 全部层 1 软件票合入 `main` 后；可按发版节奏在锁定 `#28` 候选构建前先行交付纯测试/辅助项，或在 `0.2.0` 正式包锁定后立即合入 | `H3`、`H6-A`（及可选的 `H2` 死代码清理） | `H3` 与 `H6-A` 不改变正式桌面宿主与受监督 worker 的生产协议行为；若 `H2` 在 `#28` 前执行，须在锁定候选宿主提交前完成并重验 `THIRD_PARTY_NOTICES.md` |
| **窗口 B：`0.2.0` 基线定型后、二期功能扩展前的主力收敛** | 4B 层 1 收口且不阻塞 `0.2.0` 实物切换线；在接入新输入外设、全局 Profile 与应用联动前完成 | `H1`、`H2`（若未在窗口 A 执行）、`H4`、`H5`、`H6-B` | 保持外部包格式（`.rgp` / `.rgp.luau`）、RGP0/RGP1/RGP2 既有线格式兼容与现有操作授权文件语义不变 |

## 任务批次与实施规格

### H1：显式数据目录上下文与并行单测清零 `env::set_var`

- **问题与目标**：消除 `rigpanel-platform` 对进程全局 `LOCALAPPDATA` 的隐式读取，使桌面端与平台层全部进程内单元测试可在默认多线程下安全并发执行，无需修改全局环境变量。
- **实施边界**：
  - 将 `crates/platform` 内部已有的目录参数化能力封装为显式的公开上下文类型（如 `DataRoot` 或 `PlatformContext`），统一派生 `grants/`、`plugins/`、`sources/` 与 `presets/` 路径；仅在进程入口（`rigpanel-desktop` 与 `rigpanel-cli` 的启动阶段）从当前用户环境构造一次。
  - 更新 `crates/desktop` 各后台命令与服务（主页刷新、插件管理、插件源、预设读写、操作授权变更）接收显式数据目录上下文，与 `AppSettingsStore` 的依赖注入模式对齐。
  - 移除 `crates/desktop` 测试中的 `IsolatedLocalAppData` 及全仓所有进程内 `unsafe { std::env::set_var("LOCALAPPDATA", ...) }` / `remove_var`；每个单测使用独立的 `tempfile::TempDir` 实例。跨进程集成测试（`crates/cli/tests/*`、`scoped_worker` 子进程）继续使用线程安全的 `Command::env("LOCALAPPDATA", ...)`。
- **依赖关系**：待 4B 层 1 软件票合入后执行；作为 `H4` 桌面无头状态机测试的前置底座。
- **层 1 验收条件**：
  - 全仓源码检索确认无任何测试或生产代码对 `LOCALAPPDATA` 调用 `std::env::set_var` 或 `std::env::remove_var`。
  - `cargo test --workspace --locked` 在默认多线程并发与高并发线程数（`-- --test-threads=16`）下重复运行稳定通过，临时目录在用例结束时完整清理（含只读快照夹具属性清除）。

### H2：单轨外部插件状态模型折叠与退役随附代码归档

- **问题与目标**：在 4B 退役随附槽 `1` / `2`、`Verified` 实机路由与厂商在线预设后，收口过渡期遗留的平铺大结构体与孤立随附插件 crate，降低核心状态引擎与桌面层之间的认知表面积。
- **实施边界**：
  - 重构 `crates/platform` 中的 `ModelRow`、`Controls` 与 `SessionBinding`：移除随附与双轨过渡期残留字段和恒真/恒假分支，按职责折叠为内聚子结构（如物理型号与连接拓扑代次、已安装包身份与能力声明、受限 HID 直通操作授权及代次）。
  - 清理工作区中的退役随附插件 crate：移除已无运行入口的 `plugins/inzone-h6-air`（历史研究与一期原验收表继续保留在 `docs/`）；对 `plugins/nicehck-pureaural`，将其退役的随附宿主控制适配器移除或收敛为仅用于离线核对 `nicehck.pureaural.rgp` 候选报文的最小开发测试参考模块，不进入发布构建依赖图。
  - 更新根 `Cargo.toml`、`Cargo.lock` 并重新生成核对 `THIRD_PARTY_NOTICES.md`。
- **依赖关系**：依赖 4B `#23`、`#24`、`#25` 全部合入。
- **层 1 验收条件**：
  - `rigpanel-desktop` 与 `rigpanel-cli` 的发布依赖图不再包含任何随附设备插件 crate，`python scripts/generate-third-party-notices.py --check` 通过。
  - 永久槽 `1` / `2` 拒绝语义、同型号跨进程物理锁（`0x3302:0x4322` 的 `nicehck.pureaural` 锁名兼容）及 PureAural 候选包逐帧对拍回归全部保持通过。

### H3：Worker 监督测试运行器标准化与 CI 显式门禁

- **问题与目标**：恢复 `offline_worker` 与 `scoped_worker` 的单用例可过滤性与失败可定位性，消除跨 crate 隐式特性开启盲区。
- **实施边界**：
  - 在 `crates/platform/tests/offline_worker.rs` 与 `scoped_worker.rs` 的 `worker_entry()` 早退分支之后接入轻量级测试运行器（或通过 `rigpanel-plugin-host` 已有的显式 worker 可执行路径参数将监督目标与测试宿主解耦），使每个监督场景成为可独立列出、按名称过滤运行并单独报告耗时的测试项。
  - 在 `.github/workflows/windows.yml` 及 `docs/testing.md` 中显式运行 `cargo test --locked -p rigpanel-platform --features test-fixtures`，不再依赖 `rigpanel-desktop` 的 `dev-dependencies` 间接触发 `scoped_worker`。
  - 在根 `Cargo.toml` 增加 `[profile.test] debug = "line-tables-only"`（保持 `[profile.dev] debug = 0` 不变），让 CI 与本地测试 panic 回栈携带精确的源码文件名与行号。
- **依赖关系**：无功能前置，可在 4B 层 1 收口后独立推进。
- **层 1 验收条件**：
  - `cargo test --locked -p rigpanel-platform --features test-fixtures --test scoped_worker -- <子用例名>` 支持按名过滤单跑并输出逐用例结果。
  - 单独测试 `rigpanel-platform`（显式带 `--features test-fixtures`）与整工作区测试结果一致，Windows PR CI 工作流显式覆盖该入口。

### H4：桌面设置与均衡器纯状态机抽离及烟测替身统一

- **问题与目标**：将 `crates/desktop` 中最复杂的设备设置与均衡器交互逻辑从 GPUI 窗口上下文中解耦出来进入 PR CI 无头测试，同时消解合成烟测中的第二套手写平台替身并拆分超长烟测脚本。
- **实施边界**：
  - **纯状态机（Reducer / ViewModel）抽离**：参照 `panel/home` 的分层方式，从 `crates/desktop/src/panel/controls.rs` 与 `controls/equalizer.rs` 提取不依赖 `gpui_kit::Window` / 视图元素的纯状态模块，封装：
    - 设备通道与本机预设通道的并发忙态门禁；
    - `ReadRecovery` 在 `Unconfirmed` / `TimedOut` / `CleanupPending` 后的停写锁定与显式手动重读解锁条件；
    - 包指纹变更、操作授权撤销、连接代次或 HID 拓扑代次失效时的确认读数与未提交草稿清理；
    - 均衡器在「设备当前 / 本机自定义 / 插件附带预览」三类编辑目标之间的切换、防抖提交门槛及整条曲线唯一预设名匹配呈现。
  - **统一烟测后端通路**：将 `crates/desktop/src/panel/controls/smoke.rs` 中按固定 `"smoke.*"` 插件 ID 硬编码的内存 `Fixture` 状态机，逐步替换为调用真实 `rigpanel-platform`（配合 `H1` 隔离目录与 `worker_fixture` 受监督假 HID 会话），确保桌面烟测与生产代码走同一套授权核验、绑定校对和错误映射逻辑。
  - **模块化 `smoke-desktop.ps1`**：将 `scripts/smoke-desktop.ps1` 拆分为 `scripts/smoke/` 下的共享基础库（Win32 窗口控制、DPI 与客户区测量、焦点环像素取色、UI Automation 查找、隔离注册表与目录清理）和按页面划分的子套件，保留现有命令行入口与专项参数（`-Theme`、`-RenderDpi`、`-SharedUiOnly`、`-PluginSourcesOnly`、`-MicrophoneGainOnly`、`-PresetGroupsOnly`、`-ZeroPluginsOnly`）完全兼容。原生窗口烟测聚焦布局断点、DPI 渲染、键盘焦点环、无障碍角色语义与系统托盘生命周期。
- **依赖关系**：依赖 4B `#14`、`#18`、`#19`、`#20`、`#24`、`#25` 及 `H1`、`H2` 完成，避免在 UI 规格落定前产生交叉冲突。
- **层 1 验收条件**：
  - 无头 `cargo test --workspace --locked` 在无交互桌面会话的 PR CI 环境中直接覆盖设置页与均衡器的完整状态转移、停写恢复与失效清理矩阵。
  - 原生桌面合成烟测在 `system` / `light` / `dark` 三主题及既有专项开关下全部通过，`controls.rs` 与 `equalizer.rs` 退化为薄视图适配层。

### H5：RGP0 定点属性测试与自动故障注入

- **问题与目标**：在外部 Luau 插件全面接管设备协议后，通过自动化状态空间遍历与故障注入提前拦截定点量化失真、超时后误重发写报文及多帧撕裂读回问题。
- **实施边界**：
  - **DSP 与刻度属性测试**：在 `crates/plugin-api` / `crates/plugin-luau` 为 `peaking_biquad_q2_30` 及标准单位刻度换算增加属性测试，覆盖合法频率（严格低于奈奎斯特频率）、增益、Q 值与采样率空间，验证系数稳定性边界、越界拒绝确定性以及 PureAural 候选包 `bandReport` 往返字节重建不变量。
  - **RGP0 自动故障注入（`plugin test --fault-inject`）**：基于插件既有的正常离线夹具（`fixture.json`），在离线 worker 内按序对每个 `cases` 的第 `k` 次 HID 交换自动衍生负向子运行：
    - 注入干净输入超时（验证 `try_query` 有界补询至多一次、写操作绝不因读回超时重发非幂等设置帧或 Flash 帧）；
    - 注入截断报告、错误 Report ID 及候选全部不匹配（验证返回预期 `CapabilityError` 而非崩溃或越界）；
    - 注入只读阶段越权调用 `hid.send` 或超出帧数/时间预算的拦截回归。
  - 对官方 `nicehck.pureaural` 候选包与仓库示例包启用 `--fault-inject` CI 门禁，并在 `docs/plugin-development.md` 记录该离线自检命令供插件作者使用。
- **依赖关系**：仅涉及 `plugin-api`、`plugin-luau`、`cli` 与候选包夹具测试，可与 `H3`、`H4` 并行。
- **层 1 验收条件**：
  - `rigpanel-cli plugin test <包> --fixture <夹具> --fault-inject` 在 `nicehck.pureaural` 正式候选包及示例包上零非幂等重发、零未捕获异常通过，并纳入 Windows PR CI。
  - 故意在测试夹具插件中加入“超时后重发写帧”或“忽略某段预设编号不一致”时，`--fault-inject` 能稳定检出并返回非零退出码及对应 HID Trace 定位。

### H6：隔离环境真机验收辅助与 RGP2 同绑定批量事务预研

- **问题与目标**：一方面降低 `#28` 与 `#32`–`#36` 真机验收中基线保存、计时采集与隐私脱敏的人工出错率；另一方面在编码全局 Profile 与应用联动前先行锁定多设置切换的进程与恢复架构。
- **实施边界**：
  - **H6-A · 隔离环境真机验收辅助（CLI / 脚本工具）**：提供显式交互式真机验收辅助模式，自动创建并在退出时清理独立临时 `LOCALAPPDATA`，在只读阶段导出当前设备的可恢复基线至本地临时文件，引导操作者逐步确认安全输出负载、执行单项调节/恢复、断电重连旧绑定失效核查以及退出面板前后的播放与采集连续性人工确认，最后生成**严格白名单脱敏的 Markdown 验收记录**（仅含系统构建号、型号 VID:PID、固件版本、HID 集合级元数据、包版本与双 SHA-256、各步结果与毫秒耗时；严禁输出设备实例路径、序列号、账户路径、录音或原始 HID 报告）。软件工具仅负责环境隔离、计时与白名单制表，**不自动连发硬件写操作，也不替代操作者对声音连续性与硬件状态的独立判断**。
  - **H6-B · RGP2 单会话有界批量事务（Batch Patch）设计评审**：针对后续全局配置文件（Profile）切换与应用联动（[功能大纲](feature-roadmap.md#主软件功能大纲)），新增 ADR 与协议设计文档，明确如何在**不引入常驻后台守护进程**的前提下，允许一次受监督的短命 `RGP2` worker 在同一已验证 `SessionBinding` 句柄与总时间预算内执行有界多项标准补丁：定义整包能力与编码预检、写前完整快照、原子单元（如整条十段 PEQ）与可拆分标量的执行次序、中途任一项返回 `Unconfirmed` / 超时后的即刻停写与绑定废弃规则，以及在满足安全恢复前提下的已变更项逆序补偿与结构化三态结果报告（已验证 / 未执行 / 待核实未恢复）。
- **依赖关系**：`H6-A` 无核心重构依赖，可优先交付以辅助 `#28` 与 `#32`–`#36` 实物留证；`H6-B` 为文档与 ADR 设计门槛，在启动全局 Profile 与应用联动编码前完成评审。
- **验收条件**：
  - `H6-A` 通过合成输出脱敏单测（注入模拟实例串、用户名路径与原始报文标记时，断言生成报告与剪贴板摘要零泄漏），并在实际单机复验中核对临时目录零残留。
  - `H6-B` 产出经评审的 ADR 与接口契约，明确与单能力提交共用授权核验、物理锁及结果不明停写边界。

## 批次依赖与文件隔离矩阵

供重新规划 Issue 与安排并行子工作树时参考：

```text
4B 层 1 软件票收口 (#23, #14, #20, #26, #19 → #25, #24+#17, #18, #27)
  ├──► H3  Worker 测试运行器与 CI 显式门禁       [Cargo.toml, .github/workflows/windows.yml, crates/platform/tests/*]
  ├──► H6-A 隔离真机验收基线与白名单报告辅助     [crates/cli/* 或 scripts/*，可直接辅助 #28 与 #32–#36]
  ├──► H1  platform 显式数据目录与清零 set_var   [crates/platform/*, crates/desktop/* 测试与入口]
  ├──► H2  单轨外部模型折叠与退役随附代码归档    [crates/platform/*, plugins/*, THIRD_PARTY_NOTICES.md]
  │      └──► (H1 + H2 完成后)
  │             └──► H4 桌面纯状态机抽离、烟测接 worker_fixture 与脚本模块化 [crates/desktop/src/panel/*, scripts/smoke*]
  ├──► H5  RGP0 定点属性测试与 --fault-inject   [crates/plugin-api/*, crates/plugin-luau/*, crates/cli/*]（可与 H1–H4 并行）
  └──► H6-B RGP2 同绑定有界批量事务 ADR 预研    [docs/adr/*, docs/architecture.md]（全局 Profile / 应用联动编码前完成）
```
