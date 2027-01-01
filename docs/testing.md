# 测试与兼容性

## 架构 2.0 性能、3D 与任务栏验收门禁

架构 2.0 演进在沿用下列全部自动化与安全隔离测试的基础上，新增五类硬指标验证（详见 [架构 2.0 演进蓝图](architecture-v2-blueprint.md#四统一量化验收门禁)）：

1. **微基准与故障注入门禁（`P0` / `P2`）**：`cargo bench --workspace --no-run --locked` 纳入 CI；本地 `criterion` 核对 16 插件合成目录下未变更索引验证 `< 0.1 ms`、假 HID 单事务 `CompareAndCommit` 软件控制面耗时 `< 0.5 ms`（`P2-A` + `P2-B` 联调目标 `< 0.3 ms`）、EQ 406 点 × 10 段批量频响重算 `< 0.02 ms`（静帧 0 次重算）；`rigpanel-cli plugin test <包> --fixture <夹具> --fault-inject` 在官方候选包与示例包零非幂等重发通过。
2. **分协议真机延迟与持续隔离门禁（`P2` 起分阶段验证）**：软件控制面耗时与协议计划间隔分开统计；PureAural `0.5` 单帧标量（音量/增益/功放/滤波）目标 `< 10 ms`，20 ms 间隔双帧标量（麦克风增益/声道平衡）目标 `< 30 ms`，14 帧 260 ms 计划间隔 PEQ 单独记录分步耗时；新增外设须先具备真实硬件协议证据与分阶段实机留证。
3. **系统空闲态 ETW 实测（`P2` / `P5`）**：使用 Windows Performance Recorder (WPR/ETW) 与 Process Monitor 在开启任务栏电量且连接真实/合成无线设备的条件下连续观测 10 分钟空闲态，断言 `CreateProcess = 0`、稳态 `FlushFileBuffers = 0`，并记录真实 CPU 占用、托盘后台总 Private Bytes 与浮窗增量内存（严禁用管道 RTT×频率推算 CPU）。
4. **Windows 10 / 11 任务栏电量组件验收（`P5`）**：在 Windows 10 经典任务栏（含上/下/左/右四边停靠）与 Windows 11 XAML 任务栏下，覆盖 100% / 125% / 150% / 200% DPI、浅色/深色任务栏、自动隐藏任务栏、`explorer.exe` 重启、多设备在线及独占/无边框全屏游戏场景，验证预乘 BGRA 渲染清晰度、定位避让、自动隐藏与内存增量（目标 `< 1 MiB`，挑战 `< 512 KiB`）。
5. **原生 D3D11 3D 视口原型与降级门禁（`P6-A`）**：阶段 1 桥接原型先验证非预乘 BGRA `RenderImage` 透明边缘无黑边/二次乘 Alpha、GPU 渲染 + Staging 回读 + CPU 拷贝 + GPUI 上传分段耗时（对比 120 FPS 的 8.33 ms 全帧预算）、连续换帧与切页 50 次无显存泄漏、静止 `0%` GPU 与缩进托盘资源归零；阶段 2 验证畸形、含外部 URI、含未支持扩展（如 Draco）或超限 `.glb` 优雅降级为 `preview.webp` 且零崩溃。

## 自动化

在 Windows 的仓库根目录运行：

```powershell
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --locked -p rigpanel-desktop -p rigpanel-cli
cargo build --release --locked -p rigpanel-desktop -p rigpanel-cli
git diff --check
```

测试覆盖物理设备和 HID 集合归属、外部直通权限授予/撤销与旧记录兼容、RGP0 / RGP1 / RGP2（含槽 `1`/`2` 退役拒绝）、有变化的写前快照、失败后停写、PEQ 量化、包内与本机自定义预设校验、遗留 `official.json` 忽略与逐字节保留及本地存储。宿主使用自带的测试进程注入故障。`#[ignore]` 的外部接口和实物用例按下面的命令单独运行。

### 按变更范围路由测试

本地迭代可先用 `scripts/test-affected.ps1` 根据变更路径挑选受影响的检查（默认同时纳入工作区未提交文件）：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\test-affected.ps1 -DryRun
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\test-affected.ps1
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\test-affected.ps1 -RunSmoke
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\test-affected.ps1 -ForceFull
```

- `-DryRun` 输出结构化 JSON 计划，不执行 Cargo、Python 或 UI 烟测。纯文档变更只运行 `git diff --check`；`viewport3d` 仅运行 `rigpanel-desktop` 的 `viewport3d` 单测；`crates/transports/**` 路由至 `rigpanel-transports --features core-audio,ble-gatt` 的 clippy 与测试；`crates/devices/**` 始终运行 `rigpanel-devices`，且仅在公开拓扑契约变更（`src/lib.rs` / `Cargo.toml`）时联动 `rigpanel-transports --features core-audio,ble-gatt`；`crates/platform/tests/p6c_macro_e2e.rs` 与 `crates/worker/tests/macro_compile_isolation.rs` 分别直连对应集成测试；`profiles`/`macros` 与 `scripts/smoke/automation.ps1` 路由至 `-Suite automation`；`scripts/smoke/workbench.ps1` 路由至 `-Suite workbench`；未知代码/配置文件会安全回退到全量 Rust 工作区和 Python 测试套件。
- 默认不拉起桌面窗口；传入 `-RunSmoke` 且计划包含界面分组时，脚本调用 `scripts/smoke-desktop.ps1 -Suite <分组逗号列表>`。
- `-ForceFull` 强制运行完整工作区测试、第三方许可检查、全部 Python 套件及全量烟测（配合 `-RunSmoke`）。
- 路由器自身由 `uv run --no-project python scripts/test-affected-router.py -v`（Windows PowerShell 下避免 `python` 命中微软商店占位符）回归校验。

直接运行桌面合成烟测的局部套件时，使用 `-Suite` 指定逗号分隔的分组，并可在已编译测试二进制后加 `-SkipBuild` 跳过重编：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1 -Suite shared-ui,home
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1 -Suite controls,preset-groups,microphone-gain -SkipBuild
```

## Luau 插件离线验证

```powershell
cargo test --locked -p rigpanel-plugin-luau
cargo test --locked -p rigpanel-platform changing_external
cargo test --locked -p rigpanel-platform edited_external_package
cargo test --locked -p rigpanel-platform --test offline_worker
cargo test --locked -p rigpanel-cli --test plugin
cargo test --locked -p rigpanel-cli --test watch
cargo run --locked -p rigpanel-cli -- plugin check plugins/examples/pureaural-demo.rgp.luau --log-level debug
cargo run --locked -p rigpanel-cli -- plugin test plugins/examples/pureaural-demo.rgp.luau --fixture plugins/examples/pureaural-demo.fixture.json --trace
cargo run --locked -p rigpanel-cli -- plugin watch plugins/examples/pureaural-demo.rgp.luau --fixture plugins/examples/pureaural-demo.fixture.json
```

自动化覆盖静态发现非法语法和死循环、执行超时、Luau 内存和访问限制、Zip 目录穿越与解压上限、授权后内容变化，以及假 HID 编解码。`check` 输出 `content_sha256` 和声明能力。`test` 在独立的假 HID 会话中核对固件 `read` 和 `inspect`，并验证音量和输出增益的预编码、预期写报文及读回。两条开发命令使用离线 worker。准备自己的夹具时，发送缓冲区从报告 ID 开始，预期输入为包含报告 ID 的完整报告，报文按交换顺序逐条匹配。[插件格式与夹具](plugin-development.md#离线开发命令)

`check` 在创建 Luau VM 前预检声明的设备图和 PEQ 预设。检查或测试时，日志和可用的源码详情走 stderr，诊断默认从 `info` 采集。`test --trace` 在 stderr 显示假 HID 时间轴，可观察跳过、拒绝、命中、错误以及首个报文差异。stdout 保留原摘要，两条命令成功退出 `0`，失败退出 `1`。Windows 的 `offline_worker` 测试覆盖 RGP0 v2 帧边界和诊断预算。原始诊断仅供本地开发，实机验收见下文。

监听集成测试使用隔离临时文件，覆盖初次运行、两类文件的变更、原子保存、防抖、失败后恢复、报文诊断和停止。`offline_worker` 通过修改磁盘文件验证两步使用同一份快照，Worker 监督测试用所启动的 PID 核对取消回收。

## 3A 社区直通

```powershell
cargo test --locked -p rigpanel-cli --test direct_hid
cargo test --locked -p rigpanel-platform --lib
cargo test --locked -p rigpanel-platform --test offline_worker
cargo test --locked -p rigpanel-plugin-luau
cargo test --locked -p rigpanel-devices
cargo test --locked -p rigpanel-plugin-host
cargo run --locked -p rigpanel-cli -- plugin test plugins/examples/pureaural-peq-direct.rgp --fixture plugins/examples/pureaural-peq-direct.fixture.json --trace
```

平台与 CLI 测试核对信任分路、权限依赖、版本和指纹、撤权重授的旧绑定失效，以及无内置策略的合成设备准入。设备、Luau 与监督测试核对唯一性、输入和输出额度、物理变化、超时后的回收门禁。假时钟验证 PEQ 的 13 个 `20 ms` 间隔、Flash 后就绪查询早于 DAC 写入，以及补询和读回不一致时停发。功放和麦克风各有写后补询与失败停发用例。实机路由的诊断测试注入标记，验证脚本、报告和设备标识留在白名单输出之外。

试点的版本化包与 JSON v2 夹具可用 `python plugins/examples/pureaural-peq-direct/build-fixture.py` 从仓库内的合成预设和 Luau 源码重新生成。桌面烟测验证两处风险确认入口、取消与实际勾选、进入设置页自动读取、结果不明后手动重读、独立撤权和剪贴板摘要。PureAural `0.5` 单机已实测断电保留、人工恢复、独立播放及采集。未内置支持的新实物、同型号双机及休眠唤醒隔离各待单独验收。[单机实测](pureaural-development.md#2026-12-06-里程碑-3-单机试点) · [三种桌面烟测](#windows-桌面合成烟测)

## 3B 插件专属设置

```powershell
cargo test --locked -p rigpanel-plugin-api -p rigpanel-plugin-luau
cargo test --locked -p rigpanel-platform --lib
cargo test --locked -p rigpanel-platform --test offline_worker
cargo test --locked -p rigpanel-cli --test plugin --test direct_hid --test watch
cargo run --locked -p rigpanel-cli -- plugin check plugins/examples/pureaural-peq-direct.rgp
cargo run --locked -p rigpanel-cli -- plugin test plugins/examples/pureaural-peq-direct.rgp --fixture plugins/examples/pureaural-peq-direct.fixture.json --trace
```

清单测试核对 v1/v2 原包指纹、授权和字段规则，以及 v3 纯专属包、混合包和约束。平台测试在假 HID 上检查 `scoped` v1 的键、专属值、权限、比较标记、序列和失效。CLI 测试继续使用 v1 夹具覆盖标准能力，使用 v2 夹具执行三类专属值的读写与读回，并核对 Trace 中的键、阶段、报文顺序和越界拒绝。PureAural v3 试点另测十段回报编号一致、最后一段缺失及最后一段不一致。所有夹具均为合成数据。[ADR 0005](adr/0005-plugin-specific-device-settings.md)

PureAural `0.5` 实物已验证同 ID v3 替换后从待授权开始。用户授予直通读取后，桌面设置页自动显示只读预设编号。同一连接代次下，编号与内置适配器独立完整读回一致，公开记录只保留一致性结论。可写的插件专属项仍需独立实物证据。[实测记录](pureaural-development.md#2026-12-06-里程碑-3-单机试点)

## 4A 插件源与离线分发

```powershell
cargo test --locked -p rigpanel-devices recommendation_models
cargo test --locked -p rigpanel-platform --lib plugin_sources::
cargo test --locked -p rigpanel-platform --test source_protocol
cargo build --locked -p rigpanel-cli
python scripts/test-plugin-source.py
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1 -PluginSourcesOnly
```

| 4A 场景 | 验证方式 |
| --- | --- |
| 地址、镜像和隐私 | 环回 HTTPS 检查请求方法、头和正文，拒绝错误证书、错误主机、越界路径和非允许跳转。隔离目录用不同的合成 VID:PID 对照，推荐变化不能改变索引请求，也不触发制品下载。 |
| 签名与索引兼容 | 固定 Ed25519 向量、原始 `payload` 字节、错钥、缺签、撤下公钥、限制序号；以主源、镜像、快照和重启复验防回退。较高包清单版本或最低宿主版本只禁用对应候选。 |
| 刷新与限额 | 假时钟覆盖 24 小时周期和失败后的 30 分钟间隔；受控响应覆盖 `200`、`304`、无缓存补取、超限、断网、超时及坏索引；控制回复顺序，核对并发上限、同源去重和修改、停用及删除后的失效。 |
| 冲突、替换与回退 | 用隔离包复验同版异指纹、同源更新、双重摘要与清单比对、取消及新目录撤下旧预览。确认发布使用原子导入，重复内容不改来源或授权，替换及回退须重新授权。 |
| 源仓与离线快照 | 用合成 Git 目录和假 HID 夹具对最终制品执行 CLI `check` / `test`；检查错误批次不进入索引、镜像字节一致、已发布历史不被覆盖。`sign-published` 用受控 HTTPS 复核制品失败时不产生索引。原生烟测使用测试签名和断网传输选装，核对预览、授权和已装包重启。 |

`test-plugin-source.py` 的 HTTPS 用例用 OpenSSL 生成临时测试证书（可使用 Git for Windows 自带的 `openssl.exe`）。`-PluginSourcesOnly` 只运行 4A 原生交互流程；三种完整烟测也包含它。合成签名密钥不进入普通宿主。

发布工作流在 `windows-2025` 托管环境以独立应用目录静默安装并原位升级两份签名快照，核对只读资源替换、已装包及授权记录逐字节保留。升级后的 CLI 从安装目录定位并校验快照；`scan` 检查本地包指纹和有效授权，`plugin check` 通过离线工作进程检查已装包。两条命令不发送 HID 报告。安装器最低版本门槛已扩展至 `10.0.19041`，覆盖 Windows 10（2004+）与 Windows 11。发布配置见[源仓发布工具](plugin-source-publishing.md)。

### 正式源首发与安装门禁

2026-12-06，官方源从 `bdf1cf99d50579033c09a990a3c9858646e18295` 构建并签名。首发索引序号为 `1`，签名 key ID 为 `official-2026-1`，唯一条目为 `example.pureaural-peq-direct 1.0.0`。首发先部署制品并核对线上原字节，再签名归档。正式索引部署遇到 Pages 复用同一提交的部署版本，随后用签名归档提交作独立部署版本，恢复同一签名索引。公开索引返回 `200`，与归档逐字节一致，带正式公钥编译的 `rigpanel-cli plugin source verify-index ... --official` 通过。 [源码提交](https://github.com/IZRINO/RigPanel-Plugins/commit/bdf1cf99d50579033c09a990a3c9858646e18295) · [签名运行](https://github.com/IZRINO/RigPanel-Plugins/actions/runs/47632501113) · [正式索引部署](https://github.com/IZRINO/RigPanel-Plugins/actions/runs/47634260751) · [正式索引](https://izrino.github.io/RigPanel-Plugins/index.json)

本机 Windows 11 x64 使用嵌入正式公钥的桌面与独立 `LOCALAPPDATA`。手动刷新显示「已验签 · 目录可用」，候选显示 `1.0.0` 和「实物已验（来源声明）」，完整内容 SHA-256 为 `9c98c70f1d1ce9221f42e0c24950531eff1716a3d174637fcf93a270efe069a7`。验收限于刷新和浏览目录。

主仓库从 `main` 手动触发 `release.yml`。`windows-2025`（Windows Server 2025 x64）托管 runner 通过构建、正式安装器的安装与卸载烟测，以及 `smoke-installer-snapshot.ps1` 的合成签名快照原位升级与卸载。带正式公钥的安装器未配置正式离线快照。`Publish tagged release` 跳过。 [Windows 安装门禁](https://github.com/IZRINO/RigPanel/actions/runs/47633658336)

## 4B 切换验收

### 直通扩展与授权迁移

```powershell
cargo test --locked -p rigpanel-platform --lib direct_grants::
cargo test --locked -p rigpanel-platform --lib controls::scoped::
cargo test --locked -p rigpanel-platform --features test-fixtures --test scoped_worker
```

`scoped_worker` 在临时 `LOCALAPPDATA` 通过 Windows Job Object 与 RGP2 启动 worker，按会话核对合成 HID 输出。工作区测试包含该入口。平台测试另覆盖旧试点仅读时拒绝固定检查、历史记录字节保留、旧授权和绑定失效、同型号旧宿主及 worker 锁竞争、写前快照与写后读回。设置页同时持有两种读取授权时，已核验的设置沿用对应路径，其余设置走直通。

跨版本竞争沿用型号锁。新版的单独直通改权由新版宿主执行，`0.1.0` 仍按其原授权解释历史记录。全撤或同 ID 替换推进共享的包代次，使两版宿主拒绝原记录。包回退规则见 [ADR 0009](adr/0009-external-only-device-plugins.md)。

### 物理计数与确认读数

```powershell
cargo test --locked -p rigpanel-devices --lib
cargo test --locked -p rigpanel-platform --lib discovery_
cargo test --locked -p rigpanel-platform --lib controls::scoped::expansion_tests
cargo test --locked -p rigpanel-desktop --bin rigpanel-desktop panel::
```

合成 PnP 和桌面事件覆盖同机多包、同型号双机、复合接口、发现失败、被动刷新零 worker 和检查调用。缓存按包身份、对应操作的授权代次、唯一物理连接和 HID 集合证据核对。测试分别撤销固定检查和设置读取，也覆盖同指纹重授、替换、重插、唤醒及不明写回。固定检查通过有界 worker 核对目标。设置路径的兼容探测只参与写入判断。

### 标准麦克风增益半分贝

```powershell
cargo test --locked -p rigpanel-cli --test plugin microphone_gain_
cargo test --locked -p rigpanel-platform --features test-fixtures --test scoped_worker
cargo test --locked -p rigpanel-presentation microphone_gain_
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1 -MicrophoneGainOnly
```

CLI 和受监督的 worker 使用合成 HID 与独立临时 `LOCALAPPDATA`，结束时清理测试数据。用例核对 `0 → -3 → 0` 刻度、精确读回、整分贝包原指纹、值域和写入步长。离格读数及协议无法复编码的原值都可读取，写入预检拒绝发送设置报告。桌面和 CLI 共用格式，呈现测试核对 `-1.5 dB`、`+1.5 dB` 和 `0 dB`。

专项原生烟测用 UI Automation 核对离格的 `-0.5 dB` 读数和禁用滑块，并检查合成设置从 `0 dB` 调至 `-1.5 dB` 再恢复。设备协议的报文顺序由受监督的 worker 夹具独立验证。

### PureAural v3 标量候选

`1.0.0` 是只有固件检查和六项标量的历史候选。其提交保留了当时的 ZIP 和改值、恢复夹具。[#21](https://github.com/IZRINO/RigPanel/issues/21) · [历史制品](https://github.com/IZRINO/RigPanel/tree/d9d9aaa62872078146197d95a7cb59c00307bf70/plugins/nicehck-pureaural/candidate)

### PureAural v3 固定候选

`nicehck.pureaural` 新增 `audio.eq.peq` 板载写入和只读 `setting.peq_preset_index`。包内 JSON v2 按「音乐」「游戏」顺序提供两条独立设计的合成示例，名称和说明均标明来源。采样率为 `96000 Hz`。[#22](https://github.com/IZRINO/RigPanel/issues/22) · [候选包及夹具](../plugins/nicehck-pureaural/candidate/)

| 固定制品 | 层 1 验收值 |
| --- | --- |
| 文件 | `plugins/nicehck-pureaural/candidate/nicehck.pureaural.rgp`，18,663 字节 |
| 包版本 / 清单版本 / 授权版本 | `1.1.0` / `3` / `2` |
| 原始 ZIP SHA-256 | `8073075335760a2178bc0ed7ed368c035a5028a5af37d140d46dbab439dcee29` |
| 完整内容指纹（CLI `content_sha256`） | `7d3b414df882bb6d754ff161ab10a58b7a21d0ae8fbb6ce387424ac2895cae25` |

```powershell
cargo test --locked -p rigpanel-cli --test plugin pureaural_candidate_
cargo test --locked -p rigpanel-platform --features test-fixtures --test scoped_worker
python plugins/nicehck-pureaural/candidate/build-package.py --check
python plugins/nicehck-pureaural/candidate/test-package.py
```

`build-package.py` 以二进制读取 `manifest.toml`、`plugin.luau` 和 `presets/`、`assets/` 下的静态文件。入口须为普通文件，可选资源根须为目录，遇到链接或 Windows 重解析点即报错。ZIP 条目按相对路径（`/`）排序，采用 STORE、`1980-01-01 00:00:00`、Unix 普通文件 `100644`。夹具留在包外。`--check` 在内存中重建并逐字节核对已提交的 ZIP。打包回归还使用嵌套资源、混合换行、二进制数据和修改过的文件时间复验这一规则。

CLI 用例在独立临时 `LOCALAPPDATA` 运行 `plugin check <制品> --candidate`，再把同一个 `.rgp` 交给 `plugin test <制品> --candidate --fixture <夹具>`。`fixture.json`（改值）和 `fixture-restore.json`（恢复）各通过 9/9，覆盖固件、六项标量、PEQ 及设备编号，夹具使用固定的合成报文并校验改值与恢复的对称关系。`0.2.0` 已退役槽 `1`/`2`，允许正常导入外部 `nicehck.pureaural` 包，拒绝的是遗留 RGP1/RGP2 槽位 `1`/`2` 的 IPC 请求。

标量只在批读时允许有界补询；写后仅功放、麦克风允许。写前不补询。声道平衡在右声道发生干净超时后，先按直通契约补相同查询，再完整读两路两次并比较。收到完整匹配的固件帧但版本字段无效时，保留已确认的标量为只读；传输超时等不明结果仍由宿主停写并要求重新确认。

受监督的 Windows worker 在隔离目录用同一制品和假 HID 读取、改值和恢复。PEQ 的比较标记来自十段一致的编号。同一批次若还读取只读编号，须与曲线快照的编号一致。提交预检十段峰值滤波器的 Q2.30 系数，按当前编号发送 14 帧，含 13 个 `20 ms` 间隔。Flash 后先查独立 DAC，设备恢复应答才继续。首问和唯一补询都超时时，时间线在第二次查询终止。写后在同一句柄核对十段、独立 DAC 增益和编号，另做完整读取比对六项标量。首询干净超时只允许补相同请求一次，PEQ 快照还需复读整组并比较。读回不明时停写并废弃绑定。固件检查、同句柄 `0.5` 兼容门禁、同值跳过及麦克风 `0 → -3 → 0` 半分贝刻度继续走相同的 worker 接口。

以上为本机层 1 软件验收。Windows PR 工作流对提交的制品运行工作区测试及打包复现。单机实物验收须在切换宿主上重新记录这份包的断电保留、恢复、拔插及基础播放和采集，再以相同双摘要核对不可变制品。[持续真机门禁 #50](https://github.com/IZRINO/RigPanel/issues/50) · [制品发布 #29](https://github.com/IZRINO/RigPanel/issues/29)

### 正式切换门禁

4B 随附插件与槽位退役（`#24`）、厂商在线预设退役（`#25`）及零插件主页烟测已完成层 1 软件验证；桌面详情与均衡器打磨、安装器官方快照强校验门禁、正式包实物切换验收与正式发布已纳入架构 2.0 对应阶段。执行完整矩阵时固定 `0.2.0` 宿主构建、`nicehck.pureaural` 包原字节和完整内容指纹。分别记录自动化、实物与安装门禁的结果。[架构 2.0 演进蓝图](architecture-v2-blueprint.md) · [正式切换发布](plugin-source-publishing.md#4b-正式切换发布)

- **切换与离线。** 使用隔离的 `LOCALAPPDATA`，覆盖断网干净安装、旧版原位升级、同 ID 本地包冲突、正式索引与离线快照一致性、旧槽 `1` / `2` 请求拒绝和同型号互斥。验证旧随附授权、旧 `Verified` 授权及可能扩大操作范围的旧直通授权在切换宿主中失效。可证明范围未扩大的本地包直通授权可接续。用兼容的同 ID 制品核对替换后的重新授权与绑定。断网启动时核对预设列表使用随包合成预设和本机自定义预设，忽略旧厂商缓存。
- **实物与恢复。** 在独立 Windows 10 / 11 x64 普通用户环境，用候选正式包核对固件、六项标量、十段 PEQ、独立 DAC 全局增益和只读预设编号。保留已验证的基线，逐项复验同值跳过、断电保留、读回、人工恢复、拔插、同型号双机和休眠隔离。发生超时或结果不明时沿用停写、等待 worker 退出和独立只读核查的顺序。基础播放和采集分别实测。此前未支持的 HID 实物免编译接入、可写专属项和支持标准 `power.battery` 的实物各自留证。现有 PureAural `0.5` 单机结果作为对照。[单机试点](pureaural-development.md#2026-12-06-里程碑-3-单机试点)
- **桌面。** 复用 Windows 原生烟测覆盖零插件主页、匹配提示、同型号计数、外部详情与均衡器、插件管理、插件源、模板和应用设置。分别检查浅色、深色和跟随系统的显示、焦点和键盘流程。[设计规范](../DESIGN.md)

## HID 集合只读复验

```powershell
cargo test --locked -p rigpanel-cli --test hid
cargo test --locked -p rigpanel-cli --bin rigpanel-cli hid::tests
cargo test --locked -p rigpanel-devices --lib connected_hid_metadata_uses_only_zero_access_description_handles -- --ignored --nocapture
cargo run --locked -p rigpanel-cli -- hid list
cargo run --locked -p rigpanel-cli -- hid list --toml
```

合成样本覆盖 USB 父链和接口证据、单向、多个报告 ID、仅含常量字段的 ID、描述符读取失败及元数据分组。连接实物的复验单独运行，用探针核对打开句柄的访问掩码全部为 `0`、报文读写调用数为 `0`。公开记录仅含型号和集合级字段。`--toml` 没有证据完整的片段时仍成功退出。

## Windows 桌面合成烟测

在交互式 Windows 桌面中从仓库根目录运行。默认使用隔离测试配置的主题偏好。`-Theme dark` 和 `-Theme light` 强制测试进程使用指定配色。

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1 -Theme system
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1 -Theme dark
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1 -Theme light
```

完整流程包含共享控件专项。单独运行 `-SharedUiOnly` 可检查七个页面的截图、Tab 与单选的角色和选中状态、已选主题取得键盘焦点时的边框，以及重复选主题时的保存次数。用方向键和 Enter／Space 往返切换插件源子页，全程保持组内焦点。在最小窗口用 Tab 到达模板的「取消」和「生成模板」，检查按钮及其焦点环都在视口内。

脚本测量 Win32 客户区，核对 520、639/640/641、960、1039/1040/1041、1119/1120/1121、1200、1280 逻辑像素下的页边距，并在宽屏切换详情分面时比较正文两侧边线。完整流程还检查第三方许可全文的键盘焦点和翻页。

在单一缩放的显示器上，可用 `-SharedUiOnly -RenderDpi 120` 或 `-RenderDpi 144` 给合成窗口发送 DPI 变化，分别核对 125% 和 150% 的原生渲染。报告中区分此夹具与实际显示器缩放。脚本退出时清除本次隔离数据的只读属性并删除数据和测试注册表键，截图留在 `-OutputDir` 供检查。

脚本用 Windows UI Automation 查找原生窗口中的可见节点，检查一、二、三列卡片网格及合成设备的电池、未启用和离线状态。详情流程核对社区直通授权、自动读取、随包合成预设浏览、改值与读回、未确认时停写及重新读取、本地曲线另存和撤销授权。也核对卡片菜单检测、返回后的工况摘要及频响图点击选段。

应用设置流程检查键盘导航、开关和单选项的即时保存、关于信息及完整声明翻页。脚本用隔离的 `HKCU\Software\RigPanel\NativeSmoke\<id>` 核对自启动命令的启用、参数更新和撤销，再检查关闭到托盘、重复与静默启动、托盘打开和退出。合成设备操作只存在于测试进程内，测试进程使用独立的 `LOCALAPPDATA`。真实登录自启和电量实物读取需要独立验收。

主题验收核对「跟随系统」「浅色」「深色」的单选状态、保存后的画布配色和重启恢复。强制配色运行分别保存相反的主题偏好，核对 JSON 仍为 `version = 1`、原有设置及隔离自启动项保持原值，并确认强制配色在保存和重启后继续生效。

「插件专属设置」流程检查标准分区、分组顺序、开关、整数与档位的键盘操作、只读与权限不足、忙态、精确整数提交及匹配读回。纯专属包以独立的 `DirectHid/read` 进入设备页并自动读取。烟测核对读取后的包指纹变化、撤销授权及读回不一致会清除读数和草稿，检查手动重读前的模拟报文记录。平台另用合成连接代次验证连接变化和同指纹重授会使旧快照失效。

插件管理流程核对外部和异常条目并断言随附入口已移除，取消和确认导入及同 ID 替换，并实际运行示例的 RGP0 校验和夹具测试。新建模板、离线校验/测试及调试输出面板默认收纳在应用设置的「开发者模式」开关之后，烟测与开发复验须先开启该开关。烟测以隔离路径代替原生选取操作，后续预览、确认和发布使用正式逻辑。合成包验证透明 PNG、WebP 的实际渲染像素、损坏图回退线稿，以及标为「插件附带」的曲线预览和应用按钮的权限门槛。`Esc` 返回「我的设备」。

预设分组专项可用 `powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1 -PresetGroupsOnly` 单独运行（运行前在 PowerShell 5.1 会话重设 `$env:PSModulePath = "$PSHOME\Modules"`）。它使用独立临时 `LOCALAPPDATA` 与临时截图目录，导入合成 v1、v2 包，并在磁盘预置遗留 `official.json` 验证其内容既不出现在预设列表也不被改动（逐字节保留）、界面不存在厂商预设刷新入口；同时核对离线的「插件附带」入口、v2 声明顺序及组内顺序、独立来源和额外的宿主「自定义」组，切组不启动预览、点击预设仅本机预览且设备应用保持禁用，并在离线状态完成另存、重命名、预览和删除（零 HID I/O）。脚本退出时先清除隔离快照的只读属性，再删除该次的隔离数据。在验收记录中注明实际系统版本。

调试输出流程使用合成日志和设备结果，分别核对采集与筛选等级、组合重跑两步各自的日志预算、折叠、清空、跨页保留和实机白名单摘要。两种复制写入隔离的测试文件，检查摘要字段、离线原文确认和转义。夹具选择、取消、文件缺失、同 ID 替换、损坏包删除后重新导入都在临时目录验收。

通过时脚本会输出 `Native smoke passed` 和截图目录。默认目录为系统临时文件夹下的新 `rigpanel-ui-*`，也可用 `-OutputDir` 指定。查看 `home-*.png`、`app-settings-*.png`、`settings-*.png`、`equalizer-*.png` 和 `plugins-*.png`，检查文字裁切、对齐、纵轴留白及图片回退。PureAural 实物读写、断电恢复、播放和采集各有独立验收步骤。

## P4-C / P4-D / P6-C 与安装器加固验证

下列命令验证已合入的传输隔离 crate（`6ffbd8c` / `65f7e6b`）、平台执行面与宏自动化收口（`bba67d8` / `0d7d2c0`）、安装器加固（`08046e3`）以及 `-Suite automation` 桌面合成烟测（`6e3662e` / `8a08b81`；`fix-desktop` 真实运行时接线与 UI 打磨随本批 Stage 3 落地，不编造提交 SHA）。以下全部为软件验证，**不等价于 `#50` 待执行的真机硬件验收**：

```powershell
cargo test --locked -p rigpanel-transports --features core-audio,ble-gatt
cargo test --locked -p rigpanel-devices
cargo test --locked -p rigpanel-platform --features test-fixtures --test p6c_macro_e2e
cargo test --locked -p rigpanel-worker --test macro_compile_isolation
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1 -Suite automation
uv run --no-project python scripts/test-verify-installer-snapshot.py -v
```

- `rigpanel-transports --features core-audio,ble-gatt`：核验 `CoreAudio` 仅允许拓扑证明的物理 USB 端点读写/读回（拒绝 `DefaultEndpoint` 回退与音频流），以及 `ble-gatt` 专用 MTA WinRT、UUID 白名单（含 `0x180F`/`0x2A19`）、`5..=20s` 监督超时与跨调用持久化 `BleLinkStateMachine`（`recv_timeout`、`ConnectionStatusChanged`、`SupervisionLost` 窗口内恢复及到期转 `DisconnectedTimedOut`）。
- `rigpanel-devices`：核验独立于 `rigpanel-transports` 的设备发现、零访问 HID 元数据、`RawInputObserver` 及 `ForegroundObserver` 生产级内核等待 `ProcessExited`（`RegisterWaitForSingleObject` + `WM_APP_PROCESS_EXIT` + `UnregisterWaitEx` 清理）。
- `p6c_macro_e2e`：以真实 `rigpanel-worker-fixture.exe`（支持 `RIGPANEL_TEST_WORKER_FIXTURE` 覆盖，否则按 `OnceLock` 重编）串联 `*.macro.luau` → `WorkerMacroCompiler`/`compile_macro_with` → `MacroLibrary` → `BindingResolver`（含 `Dormant` 与同级 `Active` 共存）→ `IrRuntime`（同型号 `RawDeviceKey` 隔离、拒接 `hDevice == 0` 合成 `SendInput`、零宿主注入 DAC 静音、暂停/退出 `release_all()`），并拒绝死循环、`VK_*` 与 `os.execute`；平台侧同时覆盖真实 `PlatformControlExecutor`（`RGP3` `CompareAndCommit` + `CoreAudio`）、真实 `OnboardFirmware` 刷写（`apply_indexed_setting_with` + 零静默回退）、手动固定 Profile 保留反作弊暂停、`ExecutionPlanner` 能力校验、原子 `LinkageRuleStore` 与实时零轮询 `AutomationHost`。
- `macro_compile_isolation`：核验 `Operation::CompileMacro`（`RGP0` op 9）强制 Job Object 隔离、IR 等价性、越界/`VK_*` 拒绝、死循环截止时间终止及 16 MiB OOM 后下一编译保持干净。
- `-Suite automation`：桌面合成烟测，核验 `Profiles` 三态诊断/前景规则、`Macros` 四种状态与后端徽标及 `HostOSBackend` 非反作弊声明（零真实 HID / `SendInput`）。
- `test-verify-installer-snapshot.py -v`：核验 `LICENSE` 强制无条件、`target\installer\stage` 暂存与 `SHA256SUMS.txt` 校验、篡改与坏 Ed25519 签名拒绝、禁止 `rigpanel-worker-fixture.exe`/`.pdb`，以及 `verify_iss` 对 `#if`/`#ifdef`/`#ifndef`/`#elif`/`#else`/`#endif` 分支的解析。
- 依赖隔离核对（即使在多包联合构建语境下亦必须成立）：
  - `cargo tree --locked -p rigpanel-desktop -i mlua`（必须为空）
  - `cargo tree --locked -p rigpanel-platform -i mlua`（必须为空）
  - `cargo tree --locked -p rigpanel-worker -i rigpanel-transports`（必须为空）
  - `cargo tree --locked -p rigpanel-worker -i windows@0.62.2`（必须为空）
  - `cargo tree --locked -p rigpanel-platform -i windows@0.62.2 --format "{p} {f}"`（不得包含任何 `Devices_Bluetooth` feature）

## Windows 安装器与第三方许可

在仓库根目录用 Python 3.9 及以上版本生成和核对 Windows x64 发布声明。Cargo 缓存齐全时可以给生成器加 `--offline`。

```powershell
python scripts/generate-third-party-notices.py
python scripts/generate-third-party-notices.py --check
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-installer.ps1
uv run --no-project python scripts/test-verify-installer-snapshot.py -v
```

生成器读取锁定的 Cargo 元数据和桌面、CLI 发布构建的默认 feature 依赖图。检查会比较声明和关于区摘要的完整字节。升级依赖时核对对应版本的版权、许可、NOTICE 和嵌入内容。源包缺失的许可与手工核对的资源在 `third-party/evidence.json` 中记录来源，原文副本放在同目录的 `evidence` 下。安装目录无条件随附 `THIRD_PARTY_NOTICES.md` 与 `LICENSE`；`build-installer.ps1` 先单独调用 `cargo build --release --locked -p rigpanel-worker --bin rigpanel-worker` 构建独立 worker，再构建 `rigpanel-desktop` 与 `rigpanel-cli`，随后将精确允许列表（三份 exe、`THIRD_PARTY_NOTICES.md`、`LICENSE`，严禁 `rigpanel-worker-fixture.exe` 与 `.pdb`）拷入 `target\installer\stage` 并生成、校验 ISCC 前 `SHA256SUMS.txt`，传入 `/DStageDir=...` 并于退出时清理暂存目录。[第三方许可声明](../THIRD_PARTY_NOTICES.md) · [证据索引](../third-party/evidence.json)

发布工作流在一次性 Windows 环境核对安装文件的 SHA-256、卸载时自启值的归属和静默卸载后设置保留。交互卸载在独立普通用户环境验证。先保存应用设置并选保留，确认 `%LOCALAPPDATA%\RigPanel\app-settings.json` 仍存在。重新安装后再选清理，确认该文件删除。

## PureAural 实物只读

`0.1.0` 随附适配器的 `first_launch_install_inspect_remove` 与 `pureaural_reads_seven_settings_with_separate_permission` 已在 `0.2.0` 随内置槽 `2` 退役。当前 `0.2.0` 实物只读入口使用临时 `LOCALAPPDATA` 核对零插件空扫描、导入外部包扫描与未授权拒绝：[4B 切换验收](#4b-切换验收)

在普通用户环境连接一台已知固件为 `0.5` 的 PureAural：

```powershell
cargo test --locked -p rigpanel-cli --test connected pureaural_external_discovery_requires_import_and_direct_authorization -- --ignored --exact --nocapture
```

运行测试时关闭其他调音工具的设备连接。若需通过 CLI 做直通实机读取，可先用 `grant-direct <插件 ID> --sha256 <完整指纹> --allow inspect,read` 确认范围，再运行 `inspect` / `settings --direct-hid --sha256 <完整指纹>`。[样机环境和集合特征](research/nicehck-pureaural.md#hid-请求与设备读回)

## Luau 外部插件 Windows 真机复验

本节记录 `0.1.0` 的外部已核验路径历史证据。`0.2.0` 已退役 `Verified` 分路并统一采用受限 HID 直通（`DirectHid`）。[4B 切换验收](#4b-切换验收)

在独立 Windows 11 x64 测试环境以普通用户执行。这里验证 PureAural `3302:4322` 的已核验外部路径，覆盖固件版本、设备音量和输出增益。宿主核验 USB 物理归属及 HID 集合 `MI_00`、usage page `0x000C`、usage `0x0001`、输入输出均为 64 字节、双向报告 ID `0x4B`。查询只接受 Rust 已知的能力报文，读值须与 Rust 独立解码一致，写入只接受该设置的经预检报文及零填充，且须确认固件 `0.5`。外部 PEQ 和专属编号按下方直通实物步骤验收。[型号协议证据](research/nicehck-pureaural.md#hid-请求与设备读回)

1. 为测试进程指定独立的 `LOCALAPPDATA`，把已离线检查的样例复制到其中的 `RigPanel\plugins\`。先 `scan` 核对外部插件 ID、指纹和声明能力。只读阶段用 `install <插件 ID> --sha256 <核对过的内容指纹>` 授权固定检查，再用 `grant-read` 授权读取设置。核对固件、音量和输出增益。
2. 在桌面确认「允许操控设备」对话框中的完整 ID 和 SHA-256，再在专用设备和安全输出负载上，从已知原值开始各改一项，核对写后读值及恢复结果。用双机、拔插、休眠唤醒和「撤销控制权限」核对旧会话失效及另一台设备的状态。遇写入结果未知，先重新读取，再决定是否恢复。
3. 在隔离目录修改样例的一个注释字节，再刷新。确认 `content_sha256` 变化、旧检查与读写授权失效、旧会话无法提交、旧指纹无法再次选装。核对并重新授权新指纹。
4. 分别验收播放、采集及关闭 RigPanel 后的连续性。公开记录只保留系统构建、型号、固件、集合特征、步骤和结论。实例路径、序列号、设备日志和录音留在本机。

在 2026-12-02 的单台样机上验证了外部示例的读取、音量和输出增益写入与恢复，以及更改内容后旧指纹、旧授权和旧会话拒绝。双机隔离未测。[实测步骤与结论](pureaural-development.md#外部-luau-示例插件)

## 预设和均衡器界面

`0.2.0` 已移除厂商在线预设拉取入口与 `official.json` 读取。均衡器在断网时加载包内声明的合成预设与 `%LOCALAPPDATA%\RigPanel\presets\<plugin_id>\custom.json` 中的同 ID 本机自定义曲线，并完整忽略、原样保留遗留 `official.json`。使用隔离临时目录验证本地预设存储、均衡器状态机、呈现文本及原生桌面预设分组（运行桌面烟测前先重设 `$env:PSModulePath = "$PSHOME\Modules"`，并在完成后删除临时 `-OutputDir` 与测试数据）：

```powershell
cargo test --locked -p rigpanel-platform presets
cargo test --locked -p rigpanel-platform --features test-fixtures --test scoped_worker
cargo test --locked -p rigpanel-desktop equalizer
cargo test --locked -p rigpanel-presentation
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1 -PresetGroupsOnly
```

上述测试核对启动/刷新不访问厂商预设服务、桌面无厂商刷新入口、断网下浏览随包合成示例与同 `plugin_id` 自定义曲线、遗留 `official.json` 忽略且逐字节保留、切换分组和本地预览/另存/改名/删除不触发 HID 写入；同时在桌面测试中核对表格和滑块布局、标准化、取消删除与确认删除。`0.1.0` 历史厂商 HTTPS 曲线的实测记录保留在[开发记录](pureaural-development.md#验证范围)与[调研文档](research/nicehck-pureaural.md#预设应用和持久化)。

## PureAural 写入验收

在独立 Windows 10 / 11 x64 测试环境使用已知固件 `0.5` 的专用设备。连接并关闭其他调音工具，在安全输出负载上先记下读回的原值和原曲线。由测试者确认「允许操控设备」后逐项操作；选择档位就会发起修改，移动滑块时在松手后提交。先选易恢复的滤波器，记录写后同一设备的读回、应用效果及重新选择原值后的恢复结果，再分别验证其他标量。用另一台同型号设备检查绑定和断开后的拒绝。

PEQ 挑选一套可明确区分的预设及非零全局增益。用宿主的完整读数逐段核对频率、增益、Q 和独立 DAC 增益，同时比较六项标量。记录相同曲线返回 `AlreadySet`，此时只执行必要的查询。USB 断电重连后先只读，再恢复原值。遇状态未知即停写，用独立会话查明设备实际状态后再决定恢复。操作中保持安全输出负载，设备音量原值较高时也须保证恢复安全。基础播放与采集和控制进程退出连续性各自验收。[实测结果](pureaural-development.md#2026-12-02-实机验收)

连续性验收时，可先在安全负载上设置一个可恢复的非原值。由操作者分别选择 PureAural 播放和采集，保持运行并退出 RigPanel。核对实际桌面进程已经退出，再只读检查该值。完成音频观察后暂停播放和采集，在安全负载上恢复原值。

### PureAural 外部直通实物复验

以下为 `0.1.0` 的单机试点流程，依赖随附适配器作独立对照。正式包使用 4B 切换验收。[4B 切换验收](#4b-切换验收)

使用同一宿主构建、独立临时 `LOCALAPPDATA`、唯一的 `0.5` 样机和安全输出负载。先跑两条实物只读用例和两份外部包的 `plugin check`。CLI 只显示 PEQ 段数和全局增益，完整恢复基线需从受监督的内置批读保留十段业务值、独立增益及预设编号。旧包核对固件、音量、输出增益的 Verified 路径后，使用同 ID v3 测试副本走替换并核对待授权状态。

导入 `example.pureaural-peq-direct`，在真实交互终端用 `grant-direct <插件 ID> --sha256 <完整指纹> --allow read` 核对范围，由操作者输入 `DIRECT`。检查设备设置页自动读取且专属编号无编辑或提交入口，与同连接代次的内置独立读取比较。再由操作者确认桌面 `read` 与 `onboard` 权限，显式重读后，一次应用随包预设及 `−3 dB` 增益。以独立内置读取比较十段和全部标量，在桌面本次实机记录被刷新前核对「复制摘要」的白名单内容。

桌面会过滤同值编辑。实物检查 `AlreadySet` 时，使用已绑定会话调用宿主单项提交接口，以完整读回值作为相同的起始值和目标值。USB 断电至少 10 秒并重连后，对保留的旧绑定用同值请求验证 `TargetInvalid`，再用新会话独立读回。遇 `Unconfirmed` 或超时立即停写，确认原 worker 退出后才发起新会话只读核查。确认状态后，显式提交一次原基线，随后独立读回。基础播放和采集由操作者在完整退出前后分别核对。[单机实测及耗时](pureaural-development.md#2026-12-06-里程碑-3-单机试点)

## 平台兼容边界

认证目标为 Windows 10（2004 / Build 19041+）与 Windows 11 x64 普通用户环境；ARM64 与低于 Windows 10 2004 的旧版系统不在当前认证范围。实机验证不改动系统默认音频设备，不在脚本中触发播放或录音，不自动重启音频服务。
