# Product

<!-- impeccable:product-schema 1 -->

## Platform

adaptive

RigPanel 当前认证并交付的目标平台为 **Windows 10（2004 / Build 19041+）与 Windows 11 x64 原生桌面端**（普通用户权限运行，基于 Rust + GPUI Kit 1.0 + 原生 Win32 Direct2D / Direct3D 11，零 Chromium / Electron / WebView2 依赖），同时提供配套原生命令行工具 `rigpanel-cli`；`Platform` 采用 `adaptive` 表示产品以原生宿主界面与系统能力（Windows 明暗主题、DPI、任务栏、UI Automation、系统托盘）对齐宿主操作系统，而非 Web 应用或移动端壳层。

## Users

- **主要用户 — 桌面外设发烧友与电竞玩家**：在低照度电竞房或日间工程桌面使用 USB 解码耳放、音频盒、电竞鼠标、磁轴键盘与多模无线外设的用户。他们希望在一个轻量、可信的控制面板中一眼确认已连接外设的真实状态，用最少点击完成音量、增益、均衡器、DPI 或触发行程调节，并清楚知道每次改动是否已实际写入硬件。
- **核心痛点用户 — 厌倦多套常驻厂商套件的多品牌桌面用户**：桌面同时混用不同品牌音频与键鼠外设，拒绝为每台设备安装常驻后台进程、内核驱动或系统 APO，也不愿因控制软件升级或崩溃牵连游戏音频与语音通信。
- **次要用户 — Luau 社区设备插件作者**：为自有硬件编写、测试并分发 `.rgp` / `.rgp.luau` 协议适配插件的开发者，依赖 `rigpanel-cli`（`hid list --toml`、`plugin check`、`plugin test --trace`、`plugin watch`）与桌面「调试输出」抽屉完成离线回归与夹具验证。

## Product Purpose

RigPanel 是面向 Windows 10 / 11 桌面的**脱离音频通路（Off the audio path）的轻量级硬件控制面**。

- **为什么存在**：传统外设控制套件往往向 Windows 注入重型常驻服务、内核驱动或音频处理对象（APO），不仅占用高额内存，还会直接危及基础播放与麦克风采集。RigPanel 将控制面与音频面彻底隔离：游戏播放和语音采集永远直连 Windows 原生音频栈与硬件本身，RigPanel 仅在用户主动查看或修改配置时与已绑定的目标设备通信。
- **成功标准**：
  1. 面板关闭、崩溃或撤销权限时，外设的基础播放、采集与输入能力完全不受影响；
  2. 每次硬件调节都经过写前快照核对与写后设备读回（read-after-write）确认，绝不以界面状态伪造写入结果；
  3. 通过可审查、可离线运行的外部 Luau 插件包扩展新外设，无需重编译主程序或安装厂商驱动。

## Positioning

RigPanel 与厂商驱动套件或通用音频增强工具的本质差异，在于五项相邻产品难以同时真实成立的机制：

1. **严格脱离音频通路**：不安装内核驱动、不注入 APO、不截获或转发音频流，也绝不回退操作 Windows 系统默认音频端点。
2. **显式指纹授权与最小沙箱隔离**：发现设备绝不触发任何读写；首次操控须由当前用户核对完整插件 ID、目标 HID 接口范围与 `content_sha256` 指纹后授权；实际设备 I/O 运行在受 Windows Job Object 与 16 MiB Luau 堆上限约束的独立受监督子进程中。
3. **诚实的读后验证契约**：只有经设备真实读回且连接代次与物理拓扑一致的数值，才作为已确认工况呈现；结果不明或超时一律停写并提示核查，绝不静默重放或假装成功。
4. **纯外部插件单轨架构**：自 `0.2.0` 起彻底退役随附内置插件与厂商在线预设拉取；所有设备协议与换算逻辑均由用户主动选装或导入的 `.rgp` / `.rgp.luau` 包承载，签名静态插件源仅负责发现与验签，已安装插件与本机自定义曲线可完全断网离线工作。
5. **原生轻量工程栈**：全栈 Rust + GPUI Kit 1.0 + 原生 Win32 Direct2D / D3D11，无需管理员权限即可安装、运行、更新与卸载，避免为控制面板或任务栏电量浮窗常驻浏览器引擎。

## Operating Context

- **物理使用场景**：同时覆盖低照度电竞房/暗房桌面与明亮日间工程工作站；用户通过「跟随系统 / 浅色 / 深色」即时匹配环境光与 Windows 外观。
- **典型工作流**：
  - 托盘常驻与快速唤醒：开机自启可选、关闭窗口最小化到托盘、单实例唤醒、全屏游戏期间任务栏电量浮窗自动隐藏不抢焦点；
  - 主页一眼巡检：扫描已连接外设、展示匹配插件提示或已装外设的真实工况摘要（按设备类别与供电形态动态呈现）；
  - 设备详情与调音工作台：进入单台已绑定设备，自动读回已授权配置，调整标量、10 段参数均衡器（PEQ）或插件专属设置，本地预览预设并显式提交至硬件；
  - 插件选装与离线调试：浏览 Ed25519 验签官方/自定义插件源或导入本地 `.rgp` 包，使用 CLI 与假 HID 夹具完成免实物开发验证。
- **运行环境与边界**：认证 Windows 10（2004 / Build 19041+）与 Windows 11 x64 普通用户环境；授权记录独立保存于 `%LOCALAPPDATA%\RigPanel\grants`，应用偏好保存在 `%LOCALAPPDATA%\RigPanel\app-settings.json`，本地自定义预设保存在 `%LOCALAPPDATA%\RigPanel\presets\<plugin_id>\custom.json`。

## Capabilities and Constraints

### 已确认能力与架构约束
- **单轨外部插件与受限 HID 直通（`DirectHid`）**：`0.2.0` 已退役全部内置槽位与旧 `Verified` 分路；所有外部插件统一通过用户显式确认包指纹与目标 HID 集合的受限直通访问硬件。
- **三摘要分离与完整性边界**：`content_sha256` 覆盖规范化清单、脚本、资源与原始包字节，永远作为唯一授权身份依据（包字节任何变动均须重新授权）；`code_sha256` 仅作字节码缓存键，`asset_sha256` 仅作预览图/模型/预设懒加载缓存键。
- **隐私与公开材料红线**：不采集、不上传、不提交本机设备实例路径、硬件序列号、录音文件、原始设备日志、用户账户绝对路径或任何凭据；公开支持列表与验证记录仅保留型号级与接口级证据。
- **硬件与状态诚实边界**：不对断开设备、未知型号或默认音频端点试写；不复制厂商二进制、专有音效或原厂预设数据包；软件离线测试不等价于真机硬件验收，基础播放与采集须独立实测。
- **非破坏性运维红线**：任何测试与功能均不移除本机驱动、不停止系统音频服务、不修改系统默认音频设备、不擅自更改用户音量或开启麦克风。
- **零反作弊对抗与诚实宏边界**：坚持零内核驱动、零 APO 与普通用户权限，不做反作弊绕过、不做主机侧隐蔽驱动注入；宏规则在界面上明确标注实际运行后端（板载固件 / 设备控制 / 主机模拟），其中标准软件宏（`HostOSBackend`）仅面向日常办公、单机游戏与允许软件宏的环境，不提供任何反作弊安全保证，并支持按前台应用自动切换或暂停。

### 架构 2.0 演进边界（`#38`–`#50`）
当前主线在保留上述全部安全红线的前提下，按以下分阶段边界推进：
- **`P0`（`#40`）**：`criterion` 微基准基线、EQ 频响预计算与静帧缓存、故障注入离线测试（`--fault-inject`）。
- **`P1`（`#39` / `#41`）**：显式 `DataDir` 上下文、拆分静态 `rigpanel-plugin-package` 与运行时 `rigpanel-plugin-luau`、Release 与图标集裁剪，以及基于既有 Manifest v3 立即交付透明产品预览图主页大卡片。
- **`P2`（`#42` / `#43`）**：三摘要内容索引缓存（消除 12× 全盘扫描）、OS 内核事件总线与零分配 HID、`rigpanel-worker.exe` 独立微型按需持久沙箱（`RGP3`，单事务重置脚本可变状态，预派发持久化围栏）。
- **`P3`（`#45` / `#18`）**：桌面设置与均衡器纯无头状态机抽离、详情与均衡器交互收口、统一桌面烟测。
- **`P4`（`#46`）**：证据驱动 Manifest v4（先补齐真实鼠标或磁轴键盘协议证据，再落定 64 能力/专属设置、五维设备身份模型、1 拖 N 接收器、多集合 `on_report`、`CoreAudio` 与可选 `BleGatt`，并前置整合 `CanonicalInputId`、`PatchSelector`、`[input_surface]` 多视角 2D 热点与 `[onboard_macro]` 画像及基础 `MacroProgram` 契约）。
- **`P5`（`#44`）**：原生 Win32 Layered Direct2D 预乘 BGRA 任务栏多设备电量浮窗（全屏游戏自动隐藏，优先 `on_report` + 非推送设备低频自适应回退）。
- **`P6`（`#47` / `#48` / `#49`）**：`P6-A`（`#47`）原生 D3D11 交互 3D 视口降级为**远期可选实验项**（保留阶段 1 桥接原型门禁）；`P6-B`（`#48`）Schema 驱动全外设模块化工作台，近期可视化改键收敛为透明 `preview.webp`（多视角）+ 2D 归一化热点直接绑定 `CanonicalInputId`；`P6-C`（`#49`）全局 Profile、`SetWinEventHook` 零轮询前景联动（支持规则自动切换/暂停）、Compile-Once Luau 宏编译与纯 Rust 事件驱动 `IrRuntime`、可视化普通宏编辑器、缺键优雅降级与三层执行后端（板载 / 设备控制 / 主机模拟），以及安装器正式签名快照门禁。
- **持续真机门禁（`#50`）**：随 `P2`–`P6` 分检查点完成 PureAural `0.5`、首批鼠键、无线电量、双机与休眠隔离、不可变制品及正式安装器闭环。

### 明确未决 / 尚未证实的边界
- `nicehck.pureaural` `0.2.0` 正式外部包的实物切换、同型号双机隔离、休眠唤醒隔离及可写插件专属设置仍待实机验收。
- 华硕天选 TX75 磁轴键盘（`0B05:1D6A`）与 ATK 接收器/有线鼠标（`373B:1342`、`373B:11D8` + `373B:11E3` `ATK F1 EXTREME 2.0` 双模描述符已完备）已完成脱敏静态与零权限描述符调研归档，已解锁 `P4 / #46` 推进 Manifest v4 底座；RigPanel 实机 `(cid, mid)` 在线读回、物理读写与断电持久化、板载宏实测参数及上报推送频率均尚未经授权真机验证，具体硬件上限与分块写入预算将在实测取证后校准。
- 远期可选 D3D11 3D 视口（`#47`）分辨率上限、Staging 缓冲深度与任务栏电量 10 分钟空闲 ETW 实测指标尚未冻结，以原型与 WPR/ETW 实测数据为准。
- ARM64 与低于 Windows 10 2004（Build 19041）的旧版系统不在当前认证范围。

## Brand Commitments

- **产品名称与身份**：`RigPanel` — 独立开源项目（Mozilla Public License 2.0），与任何硬件厂商无关联或背书。
- **语言与声音**：全程简体中文面向玩家表达，使用玩家可理解的硬件与操作语言（如「允许操控设备」「设备控制权限」「重新读取」），禁止将内部实现术语（如「社区直通」「`hid.query`」「工作进程」「能力声明」「设备读回」）直接暴露给普通用户。按钮遵循「动词 + 对象」或明确结果，错误反馈必须同时说明发生了什么与下一步恢复路径。
- **视觉身份绑定约束**：项目已锁定 RigPanel 2.0 的双主题视觉方向、字体组合与结构几何（详见根目录 [DESIGN.md](DESIGN.md)）；既有品牌标志由一对带 45° 斜边的错位机械折角支架与中央菱形核心构成，所有内置硬件简图保持统一几何精度与 `1.5px` 描边。

## Evidence on Hand

### 仓库已有资产与实证路径
- **品牌矢量与宣传图**：
  - `assets/brand/logo.svg`、`assets/brand/logo-mark.svg`、`assets/brand/logo-mark-light.svg`、`assets/brand/README.md`
  - `crates/desktop/assets/rigpanel.ico`、`crates/desktop/assets/rigpanel.rc`
  - `docs/assets/banner.png`、`docs/assets/social-preview.png`
- **内置硬件几何线稿（`192×96`、`1.5px` 描边）**：
  - `crates/desktop/assets/illustrations/dac-amp.svg`
  - `crates/desktop/assets/illustrations/audio-box.svg`
  - `crates/desktop/assets/illustrations/mouse.svg`
  - `crates/desktop/assets/illustrations/keyboard.svg`
- **已验证插件制品与设备文档**：
  - `plugins/nicehck-pureaural/candidate/nicehck.pureaural.rgp`（层 1 离线验证通过的 v3 候选包）与 `plugins/examples/` 示例包及假 HID 夹具
  - `docs/pureaural-development.md`（PureAural `0.5` 历史内置验收与单机直通试点实测记录）、`docs/research/nicehck-pureaural.md`、`docs/research/atk-wireless-charging-s-dongle.md`、`docs/research/atk-wireless-mouse-8k-dongle-h.md` 与 `docs/research/asus-tx75-analog.md`
  - `crates/desktop/src/theme/tests.rs`（双主题 sRGB 叠合对比度自动化回归测试）与 `scripts/smoke-desktop.ps1`（Windows UI Automation 合成烟测脚本）

### 明确缺口（严禁编造或替代）
- **无已提交黄金截图（Golden Screenshots）**：`scripts/smoke-desktop.ps1` 仅在运行期向系统临时目录输出截屏供人工核对，仓库内尚无长期提交的基线视觉黄金截图集。
- **无已交付的透明产品渲染图与可选 3D 模型资产**：`preview.webp`（含多视角 2D 热点基础图）将在 `#41` 起随 Blender 导出管线与外设插件同步补齐，`.glb` 模型资产仅属远期可选实验项 `#47`。
- **无鼠标/磁轴键盘授权真机读写与断电实测记录，以及 10 分钟 WPR/ETW 基线报告**：静态协议调研与零权限描述符观测不等价于硬件实测；新外设物理读写与断电持久化、任务栏电量浮窗内存/CPU 实测与 D3D11 桥接帧时分段基准均属待产出证据，不得提前杜撰性能倍率或硬件支持声明。

## Product Principles

1. **音频安全高于一切**：任何控制功能、插件执行或界面异常，都不得介入、阻塞或破坏用户正在进行的播放与语音采集。
2. **只呈现经证实的硬件真相**：无连接证据不显示在线，无读回确认不标为已生效，不具备电池的设备绝不渲染电量占位，只发布具备实证支持的能力。
3. **显式同意，最小权限，可随时撤回**：发现与操控严格分离，权限绑定精确包指纹与目标集合，任何已授予权限均可一键独立撤销。
4. **原生轻快，克制不打扰**：避免浏览器进程与多余后台常驻，全屏游戏零弹窗抢焦，空闲态零无意义进程重启与磁盘刷写。
5. **说玩家的语言，把技术细节折叠到需要时**：主页和设置页直达设备调节本身；完整 SHA-256 指纹、HID Usage Page/Report ID 等专业核验字段提供清晰可查的受控展开入口，而非堆砌在日常操作面前。

## Accessibility & Inclusion

- **自动化对比度门禁（WCAG AA）**：深色、浅色与跟随系统主题下的所有功能性标题、正文、占位符、控件标签、状态文字与禁用原因文字对实际叠合底色均须达到 **≥ 4.5:1**；焦点框、选中轮廓、开关轨道与拇指、频响曲线、必要控件边框及禁用控件辨识边框对相邻色均须达到 **≥ 3:1**，由 `crates/desktop/src/theme/tests.rs` 在每次 PR 自动回归验证。
- **完整键盘操作与 Windows UI Automation 语义**：全应用支持纯键盘 Tab/方向键/Enter/Space/Esc 操作；所有交互控件暴露准确的原生 ARIA/UIA 角色与状态（`Role::Tab`、`Role::Switch`、`Role::TextInput`、`Role::Alert`、`aria_selected`、`aria_expanded`、`aria_checked`、`aria_describedby`），焦点进入时自动滚入可见视口并保留完整外框留白；2D 热点预览图与远期可选 3D 交互视口的所有热点操作均须提供等价纯键盘与列表控制路径。
- **绝不单靠颜色传递状态**：所有在线、充电、低电、严重低电、警告、错误与禁用状态必须同时通过图标、形态/位置与明确文字标签呈现，确保色觉障碍用户与读屏工具可无障碍辨识。
- **多分辨率与分数 DPI 适配**：支持最小 `520×400` 至宽屏多列布局，并在 Windows 100% / 125% / 150% / 200% 缩放比例下保持清晰排版、无文字裁切与整像素焦点外框。
