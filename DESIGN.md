---
name: RigPanel
description: 航空战术桌面遥测台。深色石墨航天信号橙与浅色航天瓷灰双主题、瑞士航天精密三声部字体（内嵌 OFL 子集）与 6px 结构倒角硬件控制面。
colors:
  dark-frame: "#090C0F"
  dark-canvas: "#0E1216"
  dark-rail: "#10151A"
  dark-topbar: "#12171C"
  dark-topbar-end: "#10151A"
  dark-surface: "#151B21"
  dark-surface-top: "#181F26"
  dark-surface-bottom: "#141A20"
  dark-surface-hover: "#1C242C"
  dark-well: "#0F1419"
  dark-stage: "#0C1014"
  dark-stage-glow: "#161E26"
  dark-border: "#26313B"
  dark-border-strong: "#3A4A58"
  dark-control-border: "#6A7E8E"
  dark-ink: "#EEF3F7"
  dark-ink-secondary: "#B8C5D0"
  dark-ink-muted: "#8B9CA9"
  dark-accent: "#F9733A"
  dark-accent-hover: "#FF8852"
  dark-accent-ink: "#FF8E5C"
  dark-accent-subtle: "#261712"
  dark-on-accent: "#0B0E11"
  dark-online: "#38D39F"
  dark-warning-bg: "#262011"
  dark-warning-ink: "#F5E393"
  dark-warning-border: "#705F24"
  dark-warning-mark: "#F0C95A"
  dark-danger: "#F43F5E"
  dark-danger-bg: "#241216"
  dark-danger-fill: "#C81E3E"
  dark-danger-fill-hover: "#B41937"
  dark-danger-ink: "#FF7A90"
  dark-offline: "#7C8F9D"
  light-frame: "#D5DCE2"
  light-canvas: "#E7EBEF"
  light-canvas-top: "#EDF1F4"
  light-canvas-bottom: "#E5EAEF"
  light-rail: "#DCE2E8"
  light-topbar: "#F4F7FA"
  light-topbar-end: "#EDF1F5"
  light-surface: "#F8FAFB"
  light-surface-top: "#FFFFFF"
  light-surface-bottom: "#F3F6F9"
  light-surface-hover: "#E6ECF0"
  light-well: "#E1E7EC"
  light-stage: "#E1E7EC"
  light-stage-glow: "#EDF1F5"
  light-eq-canvas-top: "#F8FAFC"
  light-eq-canvas-bottom: "#EDF2F6"
  light-border: "#B5C0C9"
  light-border-strong: "#95A4B1"
  light-control-border: "#5D6E7C"
  light-ink: "#141B21"
  light-ink-secondary: "#33414E"
  light-ink-muted: "#4E5E6C"
  light-accent: "#D64515"
  light-accent-fill: "#C53C0E"
  light-accent-fill-hover: "#AE340B"
  light-accent-ink: "#B3350B"
  light-accent-subtle: "#FCECE6"
  light-on-accent: "#FFFFFF"
  light-online: "#13785A"
  light-online-ink: "#0F6B50"
  light-warning-bg: "#FCECE6"
  light-warning-ink: "#7A280E"
  light-warning-border: "#E2AC97"
  light-warning-mark: "#A6421C"
  light-danger: "#B82633"
  light-danger-bg: "#FDECEE"
  light-danger-hover: "#9E1F2A"
  light-offline: "#647482"
  on-danger: "#FFFFFF"
typography:
  page-title:
    fontFamily: '"Oxanium", "Noto Sans SC", "Microsoft YaHei UI", "Segoe UI Variable Text", sans-serif'
    fontSize: "22px"
    fontWeight: 700
    lineHeight: 1.27
  section-title:
    fontFamily: '"Oxanium", "Noto Sans SC", "Microsoft YaHei UI", "Segoe UI Variable Text", sans-serif'
    fontSize: "17px"
    fontWeight: 700
    lineHeight: 1.41
  card-title:
    fontFamily: '"Oxanium", "Noto Sans SC", "Microsoft YaHei UI", "Segoe UI Variable Text", sans-serif'
    fontSize: "15px"
    fontWeight: 600
    lineHeight: 1.47
  channel-id:
    fontFamily: '"Noto Sans SC", "HarmonyOS Sans SC", "MiSans", "Microsoft YaHei UI", sans-serif'
    fontSize: "12px"
    fontWeight: 500
    lineHeight: 1.33
  body:
    fontFamily: '"Noto Sans SC", "HarmonyOS Sans SC", "MiSans", "Microsoft YaHei UI", "Segoe UI Variable Text", sans-serif'
    fontSize: "14px"
    fontWeight: 400
    lineHeight: 1.57
  caption:
    fontFamily: '"Noto Sans SC", "HarmonyOS Sans SC", "MiSans", "Microsoft YaHei UI", "Segoe UI Variable Text", sans-serif'
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.50
  telemetry-hero:
    fontFamily: '"Martian Mono", "Cascadia Mono", Consolas, monospace'
    fontSize: "18px"
    fontWeight: 600
    lineHeight: 1.33
    fontFeature: '"tnum" 1, "calt" 0'
  telemetry-readout:
    fontFamily: '"Martian Mono", "Cascadia Mono", Consolas, monospace'
    fontSize: "12px"
    fontWeight: 500
    lineHeight: 1.50
    fontFeature: '"tnum" 1, "calt" 0'
  telemetry-hex:
    fontFamily: '"Martian Mono", "Cascadia Mono", Consolas, monospace'
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.50
    fontFeature: '"tnum" 1, "calt" 0'
rounded:
  chamfer: "6px"
  sharp: "2px"
  control: "3px"
  pill: "999px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
components:
  button-primary:
    backgroundColor: "{colors.dark-accent}"
    textColor: "{colors.dark-on-accent}"
    typography: "{typography.body}"
    rounded: "{rounded.control}"
    height: "32px"
    padding: "0 14px"
  button-primary-hover:
    backgroundColor: "{colors.dark-accent-hover}"
  button-primary-light:
    backgroundColor: "{colors.light-accent-fill}"
    textColor: "{colors.light-on-accent}"
    typography: "{typography.body}"
    rounded: "{rounded.control}"
    height: "32px"
    padding: "0 14px"
  button-primary-light-hover:
    backgroundColor: "{colors.light-accent-fill-hover}"
  button-secondary:
    backgroundColor: "{colors.dark-well}"
    textColor: "{colors.dark-ink}"
    typography: "{typography.body}"
    rounded: "{rounded.control}"
    height: "32px"
    padding: "0 12px"
  button-secondary-hover:
    backgroundColor: "{colors.dark-surface-hover}"
  button-danger:
    backgroundColor: "{colors.dark-danger-fill}"
    textColor: "{colors.on-danger}"
    typography: "{typography.body}"
    rounded: "{rounded.control}"
    height: "32px"
    padding: "0 14px"
  button-danger-hover:
    backgroundColor: "{colors.dark-danger-fill-hover}"
  button-danger-light:
    backgroundColor: "{colors.light-danger}"
    textColor: "{colors.on-danger}"
    typography: "{typography.body}"
    rounded: "{rounded.control}"
    height: "32px"
    padding: "0 14px"
  channel-rail-item:
    backgroundColor: "{colors.dark-rail}"
    textColor: "{colors.dark-ink-muted}"
    typography: "{typography.channel-id}"
    rounded: "{rounded.sharp}"
    width: "48px"
    height: "48px"
  channel-rail-item-active:
    backgroundColor: "{colors.dark-accent-subtle}"
    textColor: "{colors.dark-accent-ink}"
    typography: "{typography.channel-id}"
    rounded: "{rounded.sharp}"
    width: "48px"
    height: "48px"
  device-card:
    backgroundColor: "{colors.dark-surface}"
    textColor: "{colors.dark-ink}"
    typography: "{typography.card-title}"
    rounded: "{rounded.chamfer}"
    padding: "16px"
  device-card-hover:
    backgroundColor: "{colors.dark-surface-hover}"
  device-card-light:
    backgroundColor: "{colors.light-surface}"
    textColor: "{colors.light-ink}"
    typography: "{typography.card-title}"
    rounded: "{rounded.chamfer}"
    padding: "16px"
  notice-bar-warning:
    backgroundColor: "{colors.dark-warning-bg}"
    textColor: "{colors.dark-warning-ink}"
    typography: "{typography.body}"
    rounded: "{rounded.sharp}"
    padding: "10px 14px"
  notice-bar-warning-light:
    backgroundColor: "{colors.light-warning-bg}"
    textColor: "{colors.light-warning-ink}"
    typography: "{typography.body}"
    rounded: "{rounded.sharp}"
    padding: "10px 14px"
  preset-chip:
    backgroundColor: "{colors.dark-well}"
    textColor: "{colors.dark-ink}"
    typography: "{typography.body}"
    rounded: "{rounded.control}"
    height: "40px"
    padding: "0 12px"
  status-pill:
    backgroundColor: "{colors.dark-well}"
    textColor: "{colors.dark-ink-muted}"
    typography: "{typography.caption}"
    rounded: "{rounded.sharp}"
    padding: "2px 6px"
---

# Design System: RigPanel

## Overview

**Creative North Star: "Aero Tactical Desk Rig（航空战术桌面遥测台）"**

RigPanel 2.0 面向 Windows 10（2004 / Build 19041+）与 Windows 11 桌面玩家的硬件控制面，从 `0.2.0` 的克制中性阳极氧化壳体（`Anodized Desk Rig`）进一步进化为更具精密航空仪表与赛车遥测台秩序的 **Aero Tactical Desk Rig**。界面继续围绕「一眼确认外设真实工况 → 最少点击完成精确调节 → 读回核验明确是否写入硬件」的硬核操作闭环展开，同时把硬件本体、等宽遥测读数与多品类能力域统一纳入同一套机加工几何骨架。

深色主题（`#05 航空战术遥测 · Aero Signal Dark`）服务于低照度电竞房与硬核暗房桌面，以钢青装甲底板配合统一航天信号橙强调色，在暗环境中保持零刺眼晕光的高对比读数；浅色主题（`#L3 航天瓷灰 × 信号橙 · Ceramic Aero & Signal Orange`）服务于明亮桌面与日间工程工作站，取材 NASA 白色航电隔热瓦与精密工业无人机外壳，并以对等的克制微渐变光泽与深航天信号橙承接日间高可读性。两套主题共享同一套排版节奏、结构倒角、状态优先级与自动化对比度门禁。

为守住工业仪器级的克制与可信度，RigPanel 2.0 明确拒绝一切廉价装饰性反模式：零霓虹外发光与零偏移彩色光晕、零渐变文字、零卡片套卡片（Nested Cards）、零卡片单侧彩色竖条（Side-stripe border）、零标题上方全大写眉标（Eyebrow/Kicker）或装饰编号、零 Unicode/Emoji 替代图标、零彩底灰字。

**Key Characteristics:**
- **双场景统一信号橙主题**：深色与浅色共享单一品牌强调色系——**航天信号橙（Aerospace Signal Orange）**（深色 `#F9733A` / `#FF8E5C` 配石墨钢底板 `#0E1216`，浅色 `#D64515` / `#C53C0E` 配航天瓷灰 `#E7EBEF`）；顶栏、标志、图标与 3D 视口热点全面统一，杜绝跨色相色洗与四重品牌分裂。
- **瑞士航天精密三声部字体（内嵌 OFL 子集 `149.8 KiB`）**：安装包内嵌经审计的 SIL OFL 1.1 `Oxanium`（`SemiBold` / `Bold`）与 `Martian Mono`（`Regular` / `Medium` / `SemiBold`）拉丁/数字子集（共 `153,384 B`，零大体积中文字库），通过 `cx.text_system().add_fonts(...)` 注册；UI 正文采用中文原生优先探测（`Noto Sans SC` / `HarmonyOS Sans SC` / `HarmonyOS Sans` / `MiSans` / `Microsoft YaHei UI`），并建立 `ink / secondary / muted` 三级文字层级。
- **6px 结构倒角与 4px 工程栅格**：主面板、设备卡片、应用图标与弹窗采用 `6px` 45° 切角（Chamfer）几何语言；左侧通道栏宽 `64px`（单项 `48×48px`），内容区最大宽度 `1440px`，功能性最小字号 `12px`，图标统一收敛至 `16px` / `12px` 两档。
- **跨 Surface 统一秩序**：主页透明产品预览大卡片、详情与 10 段均衡器、原生 Windows 10/11 Direct2D 任务栏电量浮窗与分阶段 D3D11 3D 视口共享同一套色板语义、电量优先级与诚实状态契约。

本文件规范 RigPanel 2.0 的视觉令牌、排版、跨 Surface 布局与共享组件；持久产品定位见 [PRODUCT.md](PRODUCT.md)，工程阶段与量化门禁见 [架构 2.0 演进蓝图](docs/architecture-v2-blueprint.md) 与 [测试指南](docs/testing.md)。

## Colors

双主题色板由物理环境光驱动而非简单反色：深色以冷石墨钢底板托举航天信号橙，浅色以微冷航天瓷灰托举深信号橙，共享同一品牌色相并严格通过 sRGB 叠合对比度门禁。

### Dark Theme — `#05 航空战术遥测 · Aero Signal Dark`（默认深色）

#### Primary & Accent
- **Signal Orange（航天信号橙）** (`#F9733A`，`dark-accent` / `dark-accent-fill`)：深色主操作按钮实底、激活通道标识、EQ 编辑曲线、3D 视口选中热点与焦点框；主按钮文字固定配 **Carbon Ink（深炭黑）** (`#0B0E11`，`dark-on-accent`，实测对比度 `6.95:1`)。
- **Signal Flare（信号橙悬停）** (`#FF8852`，`dark-accent-hover` / `dark-accent-fill-hover`)：主按钮悬停态底色，配 `#0B0E11`（实测 `8.20:1`）。
- **Signal Orange Ink（深色橙字 / 链接）** (`#FF8E5C`，`dark-accent-ink`)：暗底小字与链接专用橙墨（全内容面 ≥ `6.93:1`）。
- **Ember Well（暗橙选中槽）** (`#261712`，`dark-accent-subtle`)：激活通道、选中 Tab、当前预览预设与文本选区底色，配 `#FF8E5C` 或 `#EEF3F7`。

#### Neutral Surfaces & Borders
- **Chassis Frame（外框深底）** (`#090C0F`，`dark-frame`)：窗口最外层框架与深层分割底。
- **Tactical Canvas（主画布）** (`#0E1216`，`dark-canvas`)：主工作区与滚动容器背景。
- **Channel Rail（左通道栏）** (`#10151A`，`dark-rail`)：`64px` 左侧通道导航栏底色。
- **Telemetry Topbar（顶栏）** (`#12171C` → `#10151A`，`dark-topbar` / `dark-topbar-end`)：纯中性极低落差纵向微移，零跨色相色洗。
- **Armor Panel（装甲面板）** (`#151B21`，`dark-surface`)：设备卡片与主要面板基色，支持克制纵向微渐变 `#181F26`（`dark-surface-top`）→ `#141A20`（`dark-surface-bottom`）；悬停态使用 **Armor Hover** (`#1C242C`，`dark-surface-hover`)。
- **Control Well（凹槽 / 控制井）** (`#0F1419`，`dark-well`)：次级按钮底、输入框井、状态标签底与滑块未填充轨道。
- **Hardware Stage（设备舞台）** (`#0C1014`，`dark-stage`)：主页透明预览图舞台（顶部微亮 `#161E26` `dark-stage-glow`）、EQ 示波画布底（`#0E1318 → #0B1014`）与 3D 视口底。
- **Steel Hairline（结构线）** (`#26313B`，`dark-border`)：面板与区块分隔线；加强边框使用 **Steel Strong** (`#3A4A58`，`dark-border-strong`)。
- **Control Edge（控件可辨识轮廓）** (`#6A7E8E`，`dark-control-border`)：次级按钮、输入框、未选复选框、开关轨道及禁用控件轮廓，全表面 ≥ `3.73:1`。
- **HUD White（主文字）** (`#EEF3F7`，`dark-ink`)：标题、核心数值与活跃读数。
- **Telemetry Secondary（正文辅助文字）** (`#B8C5D0`，`dark-ink-secondary`)：行说明、中性通知详情与次要解释文案（全表面 ≥ `8.92:1`）。
- **Telemetry Slate（元信息 / 弱化文字）** (`#8B9CA9`，`dark-ink-muted`)：时间戳、坐标刻度、禁用态、元信息与占位符（全表面 ≥ `5.55:1`）。

#### Semantic Status（深色）
- **Telemetry Mint（正常 / 在线 / 充电）** (`#38D39F`，`dark-online` / `dark-online-ink`)：在线状态、充电指示与写后确认成功（全表面 ≥ `8.21:1`）。
- **Amber Caution（警告条）**：底色 `#262011`（`dark-warning-bg`）、文字 `#F5E393`（`dark-warning-ink`）、图标 `#F0C95A`（`dark-warning-mark`）、容器边框 `#705F24`（`dark-warning-border`）。
- **Crimson Alert（危险 / 撤权）**：信号标记与高警示描边保留 `#F43F5E`（`dark-danger`），危险通知底色 `#241216`（`dark-danger-bg`）；**实底危险按钮采用对比度校核色 `#C81E3E`（`dark-danger-fill`，配 `#FFFFFF`）及悬停 `#B41937`（`dark-danger-fill-hover`）**；深色底小字危险文案与描边按钮采用 `#FF7A90`（`dark-danger-ink`）。
- **Offline Slate（离线 / 只读 / 待授权）** (`#7C8F9D`，`dark-offline`)：离线图标与状态标识。

### Light Theme — `#L3 航天瓷灰 × 信号橙 · Ceramic Aero & Signal Orange`（浅色）

#### Primary & Accent
- **Signal Orange（深航天信号橙）** (`#D64515`，`light-accent`)：焦点框、激活通道指示、滑块进度、选中边框与 EQ 曲线描边（对 `#F8FAFB` `4.25:1`、对 `#EDF2F6` `3.95:1`、对 `#DCE2E8` `3.41:1`，全表面满足 ≥`3:1` 非文本门禁）。
- **Signal Orange Fill（深信号橙实底 / 读数）** (`#C53C0E`，`light-accent-fill`)：由于 `#FFFFFF` 配 `#D64515` 实测为 `4.45:1`（略低于 `4.50:1`），浅色主操作按钮实底直接采用已锁定的深航天信号橙数据色 `#C53C0E` 配纯白字 `#FFFFFF`（`light-on-accent`，实测 `5.22:1`），悬停态采用 `#AE340B`（`light-accent-fill-hover`，实测 `6.37:1`）；同时用于面板（`4.98:1`）、EQ 画布（`4.63:1`）与选中浅底（`4.54:1`）上的数据与曲线读数。
- **Signal Orange Deep Ink（深槽橙字 / 链接）** (`#B3350B`，`light-accent-ink`)：当小号橙色文字或链接落于较深瓷灰底（`#E1E7EC` 凹槽 `4.91:1`、`#DCE2E8` 通道栏 `4.69:1`、`#E7EBEF` 画布 `5.11:1`）时使用，保证全表面 ≥`4.5:1`。
- **Ceramic Apricot（浅橙选中槽）** (`#FCECE6`，`light-accent-subtle`)：激活项、选中 Tab、预览预设与警告底色。

#### Neutral Surfaces & Borders
- **Aero Outer Frame（外框瓷灰）** (`#D5DCE2`，`light-frame`)：最外层窗口框架底色。
- **Ceramic Canvas（主画布）** (`#E7EBEF`，`light-canvas`)：工作区基色，配克制微渐变 `#EDF1F4`（`light-canvas-top`）→ `#E5EAEF`（`light-canvas-bottom`）。
- **Light Steel Rail（浅钢左通道栏）** (`#DCE2E8`，`light-rail`)：`64px` 左侧通道栏底色。
- **Ceramic Topbar（顶栏）** (`#F4F7FA` → `#EDF1F5`，`light-topbar` / `light-topbar-end`)：纯中性极低落差纵向微移，零跨色相色洗。
- **Avionics Tile（机身面板）** (`#F8FAFB`，`light-surface`)：卡片与内容面板基色，配克制微渐变 `#FFFFFF`（`light-surface-top`）→ `#F3F6F9`（`light-surface-bottom`）；悬停态使用 **Ceramic Hover** (`#E6ECF0`，`light-surface-hover`)。
- **Recessed Well（凹槽）** (`#E1E7EC`，`light-well`)：次级控件井、输入框底与滑块槽。
- **Hardware Stage（设备舞台）** (`#EDF1F5` 顶部微亮 → `#E1E7EC` 底部，`light-stage-glow` / `light-stage`)：主页产品预览舞台与 3D 视口底，符合自然顶光。
- **Blueprint EQ Canvas（浅底图纸 EQ 画布）**：克制微渐变 `#F8FAFC`（`light-eq-canvas-top`）→ `#EDF2F6`（`light-eq-canvas-bottom`）。
- **Ceramic Hairline（结构边框）** (`#B5C0C9`，`light-border`) 与悬停加强边框 **Ceramic Strong** (`#95A4B1`，`light-border-strong`)。
- **Control Edge（控件可辨识轮廓）** (`#5D6E7C`，`light-control-border`)：在所有浅色表面均 ≥`4.03:1`。
- **Avionics Charcoal（主文字）** (`#141B21`，`light-ink`)、**Secondary Ink（正文辅助文字）** (`#33414E`，`light-ink-secondary`) 与 **Instrument Slate（弱化元信息）** (`#4E5E6C`，`light-ink-muted`)。

#### Semantic Status（浅色）
- **Aero Emerald（正常 / 在线 / 充电）** (`#13785A`，`light-online`)：在 `#F8FAFB` 为 `5.19:1`、在 `#E7EBEF` 为 `4.54:1`；当小号在线文字置于较深凹槽 `#E1E7EC` 或通道栏 `#DCE2E8` 时，切换为 **Deep Emerald Ink** (`#0F6B50`，`light-online-ink`，实测 `5.20:1` / `4.97:1`)。
- **Signal Caution（警告条）**：底色 `#FCECE6`（`light-warning-bg`）、文字 `#7A280E`（`light-warning-ink`，实测 `8.55:1`）、容器装饰框 `#E2AC97`（`light-warning-border`）；需要独立满足 ≥`3:1` 非文本门禁的警告图标或强描边使用 **Caution Mark** (`#A6421C`，`light-warning-mark`，对 `#FCECE6` `5.35:1`，对 `#E7EBEF` `5.13:1`) 或 `#7A280E`。
- **Aero Crimson（危险 / 撤权）** (`#B82633`，`light-danger`)：危险通知底色 `#FDECEE`（`light-danger-bg`）；危险按钮配 `#FFFFFF`（实测 `6.24:1`），悬停 `#9E1F2A`（`light-danger-hover`，实测 `7.83:1`）。
- **Offline Ceramic（离线 / 只读）** (`#647482`，`light-offline`)：非文本离线图标与状态标识（对 `#F8FAFB` `4.60:1`，对 `#E1E7EC` `3.86:1`）；辅助离线文案一律使用 `#4E5E6C`。

### 自动化 sRGB 叠合对比度门禁与实测校验表

两套主题的所有标题、正文、占位符、控件标签、状态文字和禁用原因文字对实际 sRGB 叠合底色均须达到 **≥ 4.5:1**；焦点框、选中轮廓、开关轨道与拇指、频响曲线、必要控件轮廓及禁用控件辨识边框对相邻像素均须达到 **≥ 3.0:1**（沿用 `crates/desktop/src/theme/tests.rs` 8-bit Windows sRGB 混合口径）。

| 主题 | 组合说明（前景 / 背景） | 令牌 hex | 门禁要求 | sRGB 实测比值 | 校核说明 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| 深色 `#05` | 主文字 / 装甲面板（顶→底） | `#EEF3F7` / `#181F26`–`#141A20` | ≥ 4.5:1 | `14.89:1`–`15.69:1` | 通过 |
| 深色 `#05` | 辅助文字 / 面板・悬停・选中槽 | `#B8C5D0` / `#151B21`・`#1C242C`・`#261712` | ≥ 4.5:1 | `9.86:1` / `8.92:1` / `9.83:1` | 全表面通过 |
| 深色 `#05` | 次级元信息 / 面板・悬停・选中槽 | `#8B9CA9` / `#151B21`・`#1C242C`・`#261712` | ≥ 4.5:1 | `6.13:1` / `5.55:1` / `6.12:1` | 全表面通过 |
| 深色 `#05` | 顶栏纯中性底（`#12171C`）主/弱文字 | `#EEF3F7` & `#8B9CA9` / `#12171C` | ≥ 4.5:1 | `16.14:1` / `6.37:1` | 零跨色相色洗 |
| 深色 `#05` | 主按钮字 / 航天信号橙底（静态・悬停） | `#0B0E11` / `#F9733A`・`#FF8852` | ≥ 4.5:1 | `6.95:1` / `8.20:1` | 全态过线 |
| 深色 `#05` | 橙色小字与链接 / 面板・悬停・选中槽 | `#FF8E5C` / `#151B21`・`#1C242C`・`#261712` | ≥ 4.5:1 | `7.66:1` / `6.93:1` / `7.64:1` | 全内容面过线 |
| 深色 `#05` | 信号橙非文本 / 面板・凹槽 | `#F9733A` / `#151B21`・`#0F1419` | ≥ 3.0:1 | `6.23:1` / `6.65:1` | 通过 |
| 深色 `#05` | 在线状态 / 面板・悬停・凹槽 | `#38D39F` / `#151B21`・`#1C242C`・`#0F1419` | ≥ 4.5:1 | `9.08:1` / `8.21:1` / `9.68:1` | 通过 |
| 深色 `#05` | 警告条文字 / 警告条底 | `#F5E393` / `#262011` | ≥ 4.5:1 | `12.56:1` | 通过 |
| 深色 `#05` | 实底危险按钮字 / 校核危险底（静态・悬停） | `#FFFFFF` / `#C81E3E`・`#B41937` | ≥ 4.5:1 | `5.66:1` / `6.70:1` | `#F43F5E` 配白仅 `3.67:1`，实底按钮微调至 `#C81E3E` |
| 深色 `#05` | 危险小字与描边 / 面板・悬停・危险底 | `#FF7A90` / `#151B21`・`#1C242C`・`#241216` | ≥ 4.5:1 | `6.97:1` / `6.31:1` / `7.19:1` | `#F43F5E` 保留作信号标记（`4.72:1`–`4.88:1`） |
| 深色 `#05` | 控件边框 / 悬停・选中槽・画布・危险底 | `#6A7E8E` / `#1C242C`・`#261712`・`#0E1216`・`#241216` | ≥ 3.0:1 | `3.73:1` / `4.11:1` / `4.47:1` / `4.25:1` | 通过 |
| 浅色 `#L3` | 主文字 / 面板・画布・通道栏・外框 | `#141B21` / `#F8FAFB`・`#E7EBEF`・`#DCE2E8`・`#D5DCE2` | ≥ 4.5:1 | `16.60:1`–`12.55:1` | 全表面通过 |
| 浅色 `#L3` | 辅助文字 / 面板・画布・凹槽 | `#33414E` / `#F8FAFB`・`#E7EBEF`・`#E1E7EC` | ≥ 4.5:1 | `9.99:1` / `8.73:1` / `8.39:1` | 全表面通过 |
| 浅色 `#L3` | 次级元信息 / 面板・画布・凹槽・外框 | `#4E5E6C` / `#F8FAFB`・`#E7EBEF`・`#E1E7EC`・`#D5DCE2` | ≥ 4.5:1 | `6.38:1` / `5.58:1` / `5.36:1` / `4.83:1` | 全表面通过 |
| 浅色 `#L3` | 顶栏纯中性底（`#F4F7FA`→`#EDF1F5`）主/弱文字 | `#141B21` & `#4E5E6C` / `#F4F7FA`・`#EDF1F5` | ≥ 4.5:1 | `16.16:1`–`15.31:1` / `6.22:1`–`5.89:1` | 零跨色相色洗 |
| 浅色 `#L3` | 主按钮纯白字 / 深信号橙实底（静态・悬停） | `#FFFFFF` / `#C53C0E`・`#AE340B` | ≥ 4.5:1 | `5.22:1` / `6.37:1` | `#D64515` 配白为 `4.45:1`，实底按钮采用已锁定 `#C53C0E` 过线 |
| 浅色 `#L3` | 信号橙非文本（焦点/曲线/激活边） | `#D64515` / `#F8FAFB`・`#EDF2F6`・`#DCE2E8` | ≥ 3.0:1 | `4.25:1` / `3.95:1` / `3.41:1` | 非文本全表面过线 |
| 浅色 `#L3` | 橙色数据读数 / 面板・EQ 画布・深凹槽 | `#C53C0E` (`#B3350B` 于凹槽) | ≥ 4.5:1 | `4.98:1` / `4.63:1` / `4.91:1` | 深凹槽切换 `#B3350B` |
| 浅色 `#L3` | 在线状态 / 面板・画布・深凹槽 | `#13785A` (`#0F6B50` 于凹槽) | ≥ 4.5:1 | `5.19:1` / `4.54:1` / `5.20:1` | 深凹槽切换 `#0F6B50` |
| 浅色 `#L3` | 警告条文字 / 警告条底 | `#7A280E` / `#FCECE6` | ≥ 4.5:1 | `8.55:1` | 警告图标配 `#A6421C`（`5.35:1`） |
| 浅色 `#L3` | 危险按钮与危险文字 / 纯白・面板・凹槽 | `#B82633` / `#FFFFFF`・`#F8FAFB`・`#E1E7EC` | ≥ 4.5:1 | `6.24:1` / `5.96:1` / `5.01:1` | 悬停 `#9E1F2A` 达 `7.83:1` |
| 浅色 `#L3` | 控件边框 / 面板・凹槽・通道栏・选中槽 | `#5D6E7C` / `#F8FAFB`・`#E1E7EC`・`#DCE2E8`・`#FCECE6` | ≥ 3.0:1 | `5.03:1` / `4.22:1` / `4.03:1` / `4.59:1` | 全表面通过 |

### Named Rules

**The Quiet Neutral Chrome Rule.** 顶栏与主面板仅使用极低落差的纯中性明度微移（深色 `#12171C → #10151A`，浅色 `#F4F7FA → #EDF1F5`），严禁将强调色混入顶栏或画布做跨色相色洗；浅色设备舞台顶部微亮（`#EDF1F5`）向底部过渡（`#E1E7EC`），符合顶光物理直觉。通知条严守语义优先级：`Info` 采用安静中性槽底，`Danger` 采用专用警示底（深 `#241216` / 浅 `#FDECEE`）与高对比红边。

**The Cross-Surface Color Parity Rule.** GPUI 主窗口与 Win32 Direct2D 任务栏多设备电量浮窗必须消费同一套源自 `theme.rs` 的语义色板与电量状态优先级：**`严重低电 (0%–10%, Danger) > 低电量 (11%–20%, Warning) > 充电中 (21%–100%, Online) > 常规电量 (21%–100%, Neutral)`**。当设备电量 `≤ 20%` 且处于充电中时，必须保留低电/严重低电的警示色并叠加充电图标与文字，严禁以绿色充电态覆盖低电告警（彻底消除旧版托盘与首页卡片优先级冲突）。

**The Zero-Gray-On-Tint Rule.** 在彩色底或状态条（如 `#262011`、`#241216`、`#FCECE6`、`#FDECEE`、`#261712`）之上，禁止铺设未调色中性灰字，所有文字与图标必须取自该色系的专用高对比墨色令牌（`warning-ink`、`danger-ink`、`accent-ink`、`ink`），并经自动化 sRGB 叠合测试验收。

## Typography

**Display / Body / Telemetry-Mono Fonts（`#F3 瑞士航天精密 · Swiss Aerospace`，SIL OFL 1.1）：**
- **Display（页面标题 / 分区标题 / 外设型号）**：内嵌 OFL 子集 `Oxanium`（`SemiBold 600` / `Bold 700`），中文字符平滑回退至 `Noto Sans SC` / `Microsoft YaHei UI`。冷峻硬朗的几何倒角字形与 `6px` 切角面板形成同源工业辨识度。
- **UI Body（简体中文标签 / 界面正文 / 说明与反馈）**：中文原生优先探测 `Noto Sans SC` / `HarmonyOS Sans SC` / `HarmonyOS Sans` / `MiSans` / `Microsoft YaHei UI` / `Segoe UI Variable Text` / `Segoe UI`——**桌面安装包仅内嵌 `153,384 B`（`149.8 KiB`）的 `Oxanium` 与 `Martian Mono` 拉丁/数字子集，严禁内嵌 `4–12 MB` 大体积中文字库**。
- **Telemetry Mono（精密遥测数值与十六进制核验）**：内嵌 OFL 子集 `Martian Mono`（`Regular 400` / `Medium 500` / `SemiBold 600`，强制启用 `tnum` 等宽数字与关闭连字 `calt=0`），回退 `Cascadia Mono` / `Consolas`。专职音量百分比、DPI、回报率 Hz、磁轴触发行程 mm、均衡器增益 dB / 频率 Hz / Q 值、电池百分比、固件版本、VID:PID 与完整 SHA-256 指纹。

### Hierarchy

| 角色（Token） | 字体声部 | 字重 | 字号 | 行高 | 字距 / 特性 | 用途与约束 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Page Title** (`PAGE_TITLE` / `page-title`) | Display (`Oxanium` + CJK) | `700` | `22px` | `28px` | — | 顶栏页面主标题与设备详情页型号名 |
| **Section Title** (`SECTION_TITLE` / `section-title`) | Display (`Oxanium` + CJK) | `700` | `17px` | `24px` | — | 分区标题、弹窗标题、空状态标题与 EQ 图表标题 |
| **Card Title** (`CARD_TITLE` / `card-title`) | Display (`Oxanium` + CJK) | `600` | `15px` | `22px` | — | 主页设备卡片型号、插件条目名称 |
| **Channel ID** (`channel-id`) | UI Body | `500` / `600` | `12px` | `16px` | — | 左侧通道栏中文短标签（全应用功能性文字底线 `12px`） |
| **Body** (`BODY` / `body`) | UI Body | `400` / `500` | `14px` | `22px` | — | 正文、按钮标签、控件名称、说明文案与错误提示 |
| **Caption** (`CAPTION` / `caption`) | UI Body | `400` | `12px` | `18px` | — | 次要元信息、状态标签、禁用原因、预设分组来源 |
| **Telemetry Hero** (`TELEMETRY_HERO` / `telemetry-hero`) | Telemetry Mono (`Martian Mono`) | `600` | `18px` | `24px` | `tnum=1, calt=0` | 详情页核心实时读数（如主音量、当前 DPI、触发行程） |
| **Telemetry Readout** (`telemetry-readout`) | Telemetry Mono (`Martian Mono`) | `500` | `12px` | `18px` | `tnum=1, calt=0` | 卡片工况数值、滑块双读数、EQ 轴刻度、电池百分比、固件号 |
| **Telemetry Hex** (`telemetry-hex`) | Telemetry Mono (`Martian Mono`) | `400` | `12px` | `18px` | `tnum=1, calt=0` | VID:PID、Usage Page、Report ID、完整 `content_sha256` 逐字核验 |

### 中文排版与深色底防晕光规范
- **行宽与行高**：中文说明与授权风险段落正文行高固定 `1.55`（次级说明 `1.45`），阅读段落限宽 `65–75ch`（约 `34–42` 个汉字），避免宽屏下出现难以扫视的超长单行。
- **深色底防晕光补偿**：深色主题正文使用低眩光冷白 `#EEF3F7` 而非刺眼纯白 `#FFFFFF`，常规正文坚持 `400` 字重，标题与关键按钮中文标签使用 `500–600`，避免在深暗底板上产生 ClearType 笔画发虚或泛光。
- **读数精度约定**：麦克风零增益固定显示 `0 dB`，非零半分贝读数保留正负号与 `.5` 精度（如 `-1.5 dB`、`+1.5 dB`）；所有数值与单位共享 Telemetry Mono 字形，防止滑块拖动时横向抖动。

### Named Rules

**The Mono Means Measurement Rule.** 中文标签、状态文字与操作说明必须使用 UI Body 字体，严禁将中文标签混入 `Martian Mono`；所有设备数值、单位、频率/分贝刻度、版本号与十六进制指纹必须使用开启 `tnum` 与 `calt=0` 的 `Martian Mono`，绝不把等宽字体当作装饰性“极客风”外衣滥用。

## Layout

### 顶层壳层与多能力域路由架构
RigPanel 2.0 升级为**顶部遥测状态栏 + 左侧 `64px` 紧凑通道栏 + 响应式主工作区**三区结构，为 `#48` / `#49` 全外设工作台与全局自动化预留稳定导航骨架，以显式多能力域枚举路由取代旧版扁平 `Option` 页面覆盖：

- **自绘标题栏（Client-drawn Title Bar，高 `32px`）**：使用 `frame`（`#090C0F` 深色 / `#D5DCE2` 浅色）填底并配 `1px` `border` 底边线；左中为 `HTCAPTION` 拖拽区（`16px` 主题自适应矢量标志 + `RigPanel` 标题），右侧为三枚 `46 × 32px` 原生语义窗口控件（最小化 / 最大化还原 / 关闭，在 Windows 10 保留直角窗口外框与 Aero Snap，在 Windows 11 保留圆角外框与 `WindowControlArea::Max` Snap Layouts）。因贴齐窗口顶/右边，键盘聚焦采用内缩 `2px` `accent` 外框 + 内侧 `1px` `frame` 隔离线，避免裁切且在关闭悬停红底上仍具清晰辨识度。
- **顶部遥测状态栏（Topbar，高 `48px`）**：承载当前视图标题（仅详情页与插件子操作页展示「← 返回」；一级通道栏平级页不重复放置返回按钮）、全局连接/扫描计数、固定忙态指示（防布局抖动）与页面主操作按钮；采用纯中性微渐变。
- **左侧紧凑通道栏（Channel Rail，宽 `64px`，`< 640px` 自动折叠为顶部 `48px` 横向切换栏）**：排布主工作域入口，采用直白中文短标签（避免与页面大标题碰撞，并配完整 Tooltip 与 `Role::TabList` / `Role::Tab` 方向键漫游焦点）：
  - **设备**（Tooltip「我的设备」：主页网格与外设总览）
  - **插件**（Tooltip「插件管理」：本地已装插件、签名插件源与导入）
  - **设置**（Tooltip「应用设置」：主题、托盘电量、开机自启、开发者模式、关于与许可）
  - **多能力域扩展位（`#48` / `#49`）**：进入多品类工作台或启用全局自动化后，通道栏下方或设备二级上下文槽自然承接 **Profile 与联动**、**宏（Macro IR）** 及 **调试输出**，保持 `64px` 窄轨零文字溢出、全项暴露 `aria-label` 与 Tooltip。
  - **开发者模式（应用设置开关）**：默认关闭以保持面向普通玩家的克制界面；开启后在插件管理页解锁「新建模板」、离线校验/测试与「调试输出」诊断面板。
- **窗口尺寸、断点与分数 DPI 规范**：所有尺寸以逻辑像素为准，按 Win32 客户区宽度分断：
  - 默认窗口 **`960 × 700`**，最小窗口 **`520 × 400`**；主工作区内容最大宽度 **`1440px`**（含内边距）并水平居中。
  - 客户区 `< 640px` 时内容两侧内边距 `16px`，`≥ 640px` 为 `24px`；顶栏、二级栏、状态提示条与滚动正文严格对齐同一内容边线。
  - **设备网格**：`< 640px` 为 `1` 列，`640px–1039px` 为 `2` 列，`≥ 1040px` 为 `3` 列，卡片间距 `16px`。
  - **宽屏双栏断点**：`≥ 1120px` 时均衡器采用「左频响图 + 右参数」双栏、3D 视口采用「左 3D 舞台 + 右能力控制」双栏；`< 1120px` 自动降级为纵向堆叠。
  - **分数 DPI 聚焦留白**：在 `100% / 125% / 150% / 200%` Windows 缩放下，焦点滚动容器按 `ceil(3 * scale_factor) / scale_factor` 为 `2px` 焦点外框 + `1px` 间隔预留整像素安全留白，键盘 Tab 到达控件时自动滚入可视区域且不裁切边框。
  - **间距节奏**：控件内部 `4–8px`，关联项 `12px`，功能区块 `20–24px`，标题上方留白严格大于下方。

### 架构 2.0 跨 Surface 布局与交互规范

#### 1. 主页透明产品预览大卡片（`#41`）
- **双主题防融底衬托规则**：主页卡片中央舞台（高 `112px–136px`，底色 `dark-stage #0C1014` / `light-stage #E1E7EC`）展示插件包内透明背景预览图 `preview.webp`（清单 `device_image` 字段，推荐 `960×480`）时，禁止使用硬边圆形/多边形遮罩裁切产品轮廓。为防止纯黑外设融进深色舞台或纯白外设融进浅色舞台，舞台内层采用柔和顶光微渐变背衬（深色 `dark-stage-glow #161E26` 过渡到 `dark-stage #0C1014`，浅色 `light-stage-glow #EDF1F5` 过渡到 `light-stage #E1E7EC`），无额外内嵌框线（避免卡片套框），使黑白外设在双主题下均保持清晰轮廓。
- **多长宽比留白安全区**：无论耳放、鼠标还是全尺寸键盘，渲染图四周在舞台内强制保留 ≥ `10%` 安全留白并按 `contain` 等比缩放，不贴边、不变形；无预览图或解码失败时平滑回退至统一 `192×96` 几何线稿。
- **显存与缓存生命周期**：后台异步解码并纳入有界 LRU 缓存；主窗口最小化至系统托盘或不可见时主动执行 `drop_image` 释放纹理显存，唤醒后按需恢复。

#### 2. 设备详情与 10 段均衡器收口（`#18` / `#45`）
- **工具栏与二级栏精简**：详情页顶栏左为带边框「← 返回」，中为设备型号与已确认的连接/固件摘要，右为「重新读取」及固定忙态位；二级栏左为能力分面 Tab（「常规设置」/「均衡器」），右侧集成轻量权限管理按钮（「允许操控设备」/「管理权限」，在权限确认弹窗内统一支持修改范围与「撤销全部权限」）。**彻底移除旧版常驻的大面积权限说明框与 6 行重复能力标签**，将完整指纹与技术明细折叠进权限管理弹窗。
- **标量双读数反馈**：标量滑块拖动期间实时显示**待确认草稿读数**，同时保留设备最后一次读回的**已确认读数**；松开滑块提交并在写后读回一致时合并为单一确认值；超时或结果不明时标示待核查并禁止静默重放。
- **10 段均衡器布局与交互**：预设条置顶，预设项高 `40–44px`，`< 640px` 为 `1` 列、`640px–1119px` 为 `2` 列、`≥ 1120px` 为 `4` 列，按分组展示且长列表默认折叠；`≥ 1120px` 下方左图右参，默认 `960×700` 首屏可同时看到完整频响图与首段参数。
- **性能与无障碍收口**：频响曲线由 `PreparedEqCurve` 预计算并做参数/尺寸记忆化静帧缓存（静帧 0 次重算）；只读态或无写入权限时禁用曲线画布点选并给出明确说明；「标准化」使用带图标的次级描边按钮并暴露 `aria_expanded`；当任意频段滤波系数不稳定或超界时，除图形警示外必须提供清晰的中文文本与 ARIA 描述说明具体频段与恢复建议。

#### 3. Windows 10 / 11 原生任务栏多设备电量浮窗（`#44`）
- **渲染与配色共享**：基于原生 Win32 分层窗口 + Direct2D / DirectWrite 离屏绘制并经 `UpdateLayeredWindow` 提交**预乘（Premultiplied）BGRA**（严禁与 GPUI 3D 视口的非预乘格式混用）；浮窗色板与 `theme.rs` 共享，实时监听 `WM_SETTINGCHANGE` 与 `SystemUsesLightTheme` 注册表键值在 `#05` 深色与 `#L3` 浅色任务栏方案间自动切换（Win10 缺失该键时安全回退深色），同时适配 Windows 10 经典任务栏（`ReBarWindow32`/`TrayNotifyWnd` 及 `SHAppBarMessage(ABM_GETTASKBARPOS)` 上/下/左/右四边停靠）与 Windows 11 XAML 任务栏。
- **统一电量优先级**：严格执行 **Cross-Surface Color Parity Rule**（`严重低电 ≤10% > 低电量 11%–20% > 充电中 21%–100% > 常规`），修复旧版托盘绿色充电态掩盖低电警示的问题。
- **1–4+ 设备聚合阈值**：`1–3` 台已授权在线无线外设在任务栏通知区左侧并排展示「品类迷你图标 + 等宽百分比」；`≥ 4` 台时自动折叠为「最低电量/警示设备优先 + `+N` 聚合徽标」，单击展开无焦点抢占的轻量倒角浮窗列出全部设备；在独占或无边框全屏游戏期间自动隐藏，退出即恢复，且随 `TaskbarCreated` 与 `WM_DPICHANGED` 自动重锚。

#### 4. 原生 D3D11 交互 3D 视口（`#47`）
- **渲染桥接与响应占比**：经分阶段原生 Direct3D 11 渲染为**非预乘（Straight）BGRA** `RenderImage` 呈现在设备设置页舞台；宽屏（`≥ 1120px`）占左侧 `48%–54%` 宽度与右侧控制面板并排，窄屏置顶并限高 `240px–300px` 避免挤压操作控件。
- **视角栏与热点防遮挡**：视口右下角悬浮克制的视角快捷重置栏（正面 / 俯视 / 侧面 / 重置），采用半透明装甲底与 `1px` 钢青边；2D/3D 语义热点（`model_hotspots`）标签具备视口边界钳制与碰撞避让，禁止热点浮签互相叠压或挡住设备核心区域。
- **无障碍与安全降级**：每个 3D 可拾取热点（如鼠标侧键、滚轮、键盘区域）必须在右侧或下方同步提供等价的纯键盘列表/下拉选择路径；模型加载中、硬件设备丢失（`DXGI_ERROR_DEVICE_REMOVED`）或遇到畸形/超限/不支持扩展的 `.glb` 时，无闪烁平滑降级回 `preview.webp`（或线稿）并停止占用 GPU。

#### 5. Schema 驱动全外设工作台与自动化（`#48` / `#49`）
- **左侧能力域导航**：多能力外设详情页在主工作区内提供紧凑能力域子导航（概览 / 音频与均衡器 / 鼠标性能 / 磁轴按键 / 灯光 / 宏 / 专属设置），仅渲染插件实际声明并验证的能力域。
- **多品类专有控件规约**：
  - **鼠标 DPI 档位矩阵（详见 Components）**：直铺主画布的 2 列倒角档位卡（`< 760px` 单列、`items-start` 防跨列拉伸），支持 `1–6` 档（默认 `DPI 1..4`），仅激活档位高亮边框并暴露「X/Y 轴独立设置」与删除入口；每轴使用 `10..42000` 步进输入框 + 两段线性校准游标滑块（`0–50%` 覆盖 `10–3200`，`50–100%` 覆盖 `3200–42000`），开启 X/Y 独立时纵向堆叠双轴避免刻度撞车；
  - **磁轴键盘配列行程与 RT 死区**：紧凑交互键位矩阵支持单键/框选/全选，按键内显示简明触发行程数值（`mm`），右侧以双游标可视化标尺调节触发点（Actuation）、快速触发灵敏度（Rapid Trigger）与上下死区；
  - **灯光色盘与模式**：提供色相/明度网格 + 精确 `#HEX` 等宽输入 + 预设色块，确保所有色块外框与底板满足 ≥`3:1` 分辨度；
  - **Macro IR 限时前景录制防护栏**：宏录制仅在应用处于前台、用户显式点击「开始录制」且限时自动截止的受控防护栏内运行，顶部常驻醒目红色录制状态条、剩余倒计时与一键「停止录制（Esc）」入口，绝不在后台驻留全局键钩。
- **全局 Profile 三态诊断条**：在工作台与 Profile 管理顶部呈现统一的三态诊断条——**「已手动固定」**（强调色标记 + 解除固定）、**「前景规则联动中（应用名）」**（在线色标记 + 规则优先级摘要）、**「未接管 / 已恢复原值」**（中性态），外部改动或状态不明时即时切换警告态并停止覆盖。
- **五维身份三模合一与一拖 N 归属**：同一 `LogicalDeviceId` 在 USB 有线 / 2.4G / 蓝牙三模切换时归并为一张设备卡片与同一套 Profile，卡片顶部微标动态切换当前有效传输方式；1 拖 N 无线接收器下的各逻辑子设备拆分为独立设备卡片、独立授权、独立呈现接收器归属徽标，严禁串机或合并控制。

## Elevation & Depth

RigPanel 2.0 摒弃大面积弥散投影与毛玻璃模糊，以**低落差定向微渐变表面 + `1px` 机加工结构边框**构建清晰、锐利、低视觉噪声的深度阶梯：

- **四级物理表面阶梯**：`Frame`（外框深底）→ `Canvas`（主画布）→ `Surface`（装甲/瓷灰微渐变面板）→ `Well / Stage`（凹陷控制井与设备舞台）。卡片与面板通过底色差与 `1px` `border` 确立边界，绝不在 `1px` 描边之下再叠加宽泛弥散投影。
- **悬停与激活反馈**：卡片悬停切换至 `surface-hover` 并将边框提亮至 `border-strong`；Tab、通道栏与分段控件激活态以 `1px` 主强调色边框与 `accent-subtle` 填充双信号标识，并同步暴露原生 `aria-selected`。
- **焦点外框（唯一允许的外部盒影）**：键盘聚焦控件统一使用零模糊、不透明的 **`2px` 主强调色外框 + `1px` 画布色间隔**（GPUI 经无模糊 `box_shadow` 在布局外绘制，不引起任何元素抖动）。
- **弹窗遮罩与浮层**：仅模态确认框与任务栏独立分层浮窗允许轻微结构投影（`0 12px 32px rgba(8,11,13,0.48)` 深色 / `0 10px 28px rgba(20,27,33,0.16)` 浅色）以与下层画布脱离，绝不使用彩色发光外晕。

### Shadow Vocabulary
- **Focus Ring（键盘焦点外框）**：`0 0 0 1px <canvas>, 0 0 0 3px <accent>` — 零模糊、整像素、布局外绘制，所有可聚焦控件共享。
- **Dialog Lift（确认弹窗与分层浮窗）**：深色 `0 12px 32px rgba(8, 11, 13, 0.48)` / 浅色 `0 10px 28px rgba(20, 27, 33, 0.16)` — 仅用于中断式模态框与 Windows 10/11 任务栏弹出详情面板。
- **No Ambient Card Shadow**：常规卡片、按钮、输入框与通知条一律 `none`。

### Named Rules

**The Declare Elevation Once Rule.** 界面层级通过表面明度阶梯、克制定向微渐变与 `1px` 结构线一次声明到位；禁止在描边卡片下叠弥散阴影，禁止任何零偏移彩色霓虹光晕，禁止使用装饰性毛玻璃模糊。

### 精密工业点缀规约（Precision Craft Accents）

为在零发光、零毛玻璃与克制工业仪器秩序内建立高辨识度硬件手感，RigPanel 2.0 锁定四项可由原生 GPUI 原语直接绘制的精密点缀（并**明确禁止额外新增装饰性菱形语素**）：

- **五点光学准星（`device-figure` 硬件舞台）**：在透明产品图或 `1.5px` 线稿下方铺设 `16px` 校准微点阵（深色 `ink 4%` / 浅色 `ink 6%`）、四角内缩 `6px` 的 `6px` L 形准星角标（静止 `control-border 55%`，在线卡片悬停/聚焦提亮至 `accent`）、底沿 3 点稀疏基准刻度（四分位 `3px` + 中心 `5px`）及顶部 `1px` 凹舱内暗沿；全由原生 `canvas` 绘制，不侵占产品图 ≥`10%` 安全留白。
- **游标刻度、确认标与 10 段微表（Vernier Scale & Micro-Gauge）**：
  - 标量滑块轨道下方渲染对齐步进栅格的游标刻度尺（大刻 `5px` / 小刻 `3px`），轨道上以 `2×12px` 垂直细线标注设备已确认位置（已确认 `online` 实线，未确认 `warning-mark` 空心框）；拖动草稿偏离确认值时绘制半透明 `accent` 偏移桥接段；设备读回确认更新时触发一次 `210ms` `ease_out_quint` 扩散圆环锁定脉冲（`anim_until` 门控 + 遵守 `reduce_motion`）。
  - 主页在线设备卡片主工况之间以 `1px` 竖线分隔；凡经读回确认的百分比工况（如主音量 `%` 用 `accent`，无线电量 `%` 严格复用 `BatteryTone` 统一语义色）下方附 `10` 段 `3px` 高无发光微表（`4×3px` 块 + `2px` 间隙），非百分比指标与离线设备绝不附微表；离线设备卡片切换沉降哑光 `canvas` 底 + `6px` 虚线倒角描边（`[5, 4]`），与在线装甲微渐变卡片结构分离。
- **10 段 EQ 单频隔离包络与实时十字游标（Oscilloscope Inspection）**：选中频段增益非零时叠加独立 Biquad 钟形隔离包络（`1.25px` 虚线 `accent 72%` + `8%` 局域填充至参考基线）与节点至横轴的 `1px` 虚线定位垂线；可交互态鼠标移动时渲染 `muted 38%` 实时十字游标与紧贴轴边的等宽坐标标牌（频率 `Hz/kHz` + `±X.X dB`，字号 ≥ `12px`，拖拽与离区时隐藏）。
- **`1px` 机加工高光、凹槽内暗沿与机械棘轮分段（Machined Bevel & Ratchet Detent）**：抬升态 `6px` 倒角装甲/瓷灰面板顶直边内侧加 `1px` 机加工高光线（深色 `ink 8%` / 浅色 `#FFFFFF 90%`）、底直边内侧加 `1px` 倒唇（深色 `rgba(0,0,0,0.42)` / 浅色 `border-strong 32%`）；下沉态 EQ 示波画布与硬件舞台顶部加 `1px` 内暗沿；分段单选控件增加四角内缩 `3px` 定位微角标与 `120ms` `ease_out_quint` 单行滑动棘轮板（`anim_until` 门控 + `reduce_motion` 降级）。

## Shapes

RigPanel 2.0 以 **`6px` 结构倒角（Structural Chamfer）** 为标志性硬件工业几何语言，呼应品牌标志的 45° 机械折角支架：

- **核心倒角层（`6px` Chamfer）**：主页设备卡片、主要内容装甲面板、确认弹窗与关键视觉舞台采用 **6px 45° 结构切角**（Web/预览侧使用 `clip-path: polygon(6px 0, calc(100% - 6px) 0, 100% 6px, 100% calc(100% - 6px), calc(100% - 6px) 100%, 6px 100%, 0 calc(100% - 6px), 0 6px)`）。
- **GPUI 原生实现策略**：
  1. 设备卡片、模态面板与主容器优先通过 GPUI 自定义切角路径绘制 `6px` 倒角轮廓与 `1px` 钢青/瓷灰折线描边；
  2. 对 GPUI Kit 原生子控件（按钮、文本输入框、下拉菜单、预设块、状态标签、通道栏项）中暂不支持任意多边形切角的组件，**统一采用 `2px–3px` 锐角边框（`rounded.sharp: 2px` / `rounded.control: 3px`）与 6px 切角母体保持硬朗几何协同**，彻底摒弃旧版 `10px / 12px` 柔和圆角，**严禁在界面中混用大圆角胶囊按钮或圆润标签**；
  3. 全圆（`999px`）严格限定于三类微小物理指示器：**状态圆点（`6px`）、开关轨道与滑块拇指**；
  4. **菱形语素禁扩规则**：除品牌标志既有中心菱形外，界面组件不额外引入装饰性菱形语素——通道栏保持 `3px` 锐角框、状态灯保持 `6px` 圆形、硬件线稿保持单色 `1.5px`、EQ 选中节点保持双同心圆、滑块硬件确认标保持 `2×12px` 垂直细线。
- **无单侧彩条**：所有卡片与提示条一律采用完整四边闭合结构线或整面语义着色，严禁在左侧或单侧加粗彩色竖条（Side-stripe border）。
- **硬件简图与图标规范**：
  - 4 张内置矢量硬件线稿（`dac-amp.svg`、`audio-box.svg`、`mouse.svg`、`keyboard.svg`）固定 `192 × 96` 视口、`1.5px` 统一描边、45° 倒角轮廓、方端点与斜切连接、无填充渐变，离线态舞台整体透明度降至 `0.58`；
  - 界面功能图标统一来自 Lucide 线性图标集，统一收敛至 `16px`（标准）与 `12px`（微指示器）两档，并在 `P1-A` 通过 `gpui-kit-assets` 的 `icon_assets!` 宏**精准裁剪为桌面端实际引用的最小图标子集**，零冗余打包，严禁用 Unicode 符号或 Emoji 替代图标。

## Components

### 按钮家族（Buttons）
高密度、边界清晰的机加工按键，最小高度 `32px`，横向内边距 `12–16px`，圆角 `3px`（主卡片/大动作区配 `6px` 切角），全状态内置 `2px` 焦点外框。
- **主按钮（Primary）**：深色为航天信号橙 `#F9733A` 配深炭黑字 `#0B0E11`（悬停 `#FF8852`）；浅色为深航天信号橙 `#C53C0E` 配纯白字 `#FFFFFF`（悬停 `#AE340B`）。每屏聚焦单一首要动作（如「浏览插件源」「确认导入」「应用预设」）；主页多张设备卡片底部动作使用次级描边样式避免满屏高饱和主色抢焦点。
- **次级按钮（Secondary / Outline）**：凹槽底色（`dark-well` / `light-well`）+ `1px` `control-border` + 主文字，悬停切 `surface-hover`，按下切 `accent-subtle`。用于「← 返回」「重新读取」「标准化」「导入插件」与取消动作。
- **幽灵按钮（Ghost / Quiet）**：默认透明底无边框，悬停显现 `surface-hover`，仅用于工具栏次要图标或「关闭」按钮，且必须提供高对比图标与 `accessibility_label`。
- **危险描边按钮（DangerOutline）**：凹槽底 + `1px` `danger-ink` 边框与文字，用于列表中的「删除」或「撤销设备授权」触发入口。
- **危险实底按钮（Danger，`.danger()`）**：深色 `#C81E3E`（悬停 `#B41937`）、浅色 `#B82633`（悬停 `#9E1F2A`），一律配纯白字 `#FFFFFF`。**所有不可逆确认动作与「撤销全部权限」按钮强制使用 `.danger()` 实底样式**，并在按钮文案中明确写出实际结果（如「删除插件」「撤销全部权限」）。
- **禁用态**：所有禁用按钮统一切换画布底 + `1px` 虚线 `control-border`（≥`3:1`）+ `ink-muted`（≥`4.5:1`）+ 禁用光标，绝不通过单纯降低透明度隐藏边界。

### 左侧紧凑通道栏（Channel Rail）
宽 `64px` 纵列导航（`< 640px` 折叠为顶部 `48px` 横向切换栏），承载「设备 / 插件 / 设置」主域与后续多能力域扩展位。
- 纵向单项尺寸 `48 × 48px`（锐角 `2px`），上方 `16px` 线性图标，下方 `12px` UI Body 中文短标签；紧凑横栏单项高 `32px`（`16px` 图标 + `12px` 中文短标签）；
- 默认态使用 `rail` 底与 `ink-muted`，悬停切换 `surface-hover` 与 `ink`；
- 激活态使用 `accent-subtle` 填充、`1px` `accent` 完整边框与 `accent-ink` 图标文字，暴露 `Role::TabList` / `Role::Tab`、`aria-selected`、方向键漫游焦点及禁用态 UIA 语义。

### 倒角设备卡片与主页空状态（Device Card & Empty Home）
采用 `6px` 结构倒角的三段式装甲卡片（高 `276px`），内部绝不嵌套子卡片或带边框内框。
- **顶部状态行**：左侧单行截断设备名（`Oxanium 15px / 600`）、传输微标（`USB-C` / `2.4G` / `BLE`）与必要同型号计数 `×N`；右侧状态圆点 + 明确文字（「已连接」使用 `online-ink`、「离线」使用 `muted`，绝不单靠色点）及轻量更多管理菜单（已授予任意设备访问权限时显示，收纳「检测状态」与「管理权限」）。
- **中央视觉舞台（`124px`）**：优先显示透明 `preview.webp`（附双主题防融底微光背衬与 ≥`10%` 安全留白），缺失或损毁时无闪烁回退 `192×96` `1.5px` 几何线稿；底衬叠加五点光学准星（`16px` 微点阵、四角 `6px` L 形准星角标与底沿 3 点稀疏基准刻）及顶部 `1px` 凹舱内暗沿；离线态整体透明度 `0.58`。
- **在线 / 离线结构分离**：在线卡片使用 `panel_background()` 微渐变 + `1px` 机加工顶高光/底倒唇；离线卡片切换沉降哑光 `canvas` 底 + `6px` 虚线倒角描边（`[5, 4]`），无顶高光。
- **底部工况区（溢出保护）**：按设备类别与真实供电形态渲染经读回确认的等宽工况指标（有线设备绝不渲染电池位或 `N/A`），主工况间以 `1px` 竖线分隔；经读回确认的百分比工况（音量 `%` 用 `accent`，无线电量 `%` 严格复用 `BatteryTone`）下方附 `10` 段 `4×3px` 无发光微表。未授权或未读取时以单行清晰提示替代工况，使用次级描边按钮「允许操控设备」或「打开设置」。
- **主页空状态**：扫描完成且无可用插件时，标题「还没有设备插件」，说明「浏览插件源为设备选装插件，或导入你已有的插件包。」主操作「浏览插件源」（有已连接匹配候选时替换为「查看匹配插件」），副操作「导入插件」。

### 标量双读数滑块与插件专属控件行（Scalar Row）
左右结构：左侧中文参数名（`UI Body 14px`），右侧 `Martian Mono` 双读数区——静止时显示单一已确认设备值；拖动或提交等待期间并列呈现**待确认草稿值**（强调色）与**设备已确认值**（次级文字），读回核验一致后合并更新。下方滑动轨道附游标刻度尺（大刻 `5px` / 小刻 `3px`）、`2×12px` 垂直细线硬件确认标（已确认 `online` 实线，未确认 `warning-mark` 空心框）、拖动偏移桥接段及读回确认 `210ms` `ease_out_quint` 扩散圆环锁定脉冲。插件专属设置（开关、整数、枚举）复用同一行结构，整区共用一层外框与单层水平分隔线。

### 10 段均衡器示波画布与预设条（Frequency Response Chart & Preset Strip）
- **示波画布**：高 `268px`，采用凹槽内暗沿 `6px` 倒角容器，左侧纵轴固定预留 `80px` 放 5 档等宽分贝刻度（`+12.0 dB` / `+6.0 dB` / `0.0 dB` / `-6.0 dB` / `-12.0 dB`），上下预留 `12px` 防撞边空隙，采用极淡 Hairline 网格（`ink` `8%` 透明度）。深色使用 `#0E1318 → #0B1014` 舞台底，浅色使用 `#F8FAFC → #EDF2F6` 图纸微渐变底。选中频段增益非零时叠加单频 Biquad 隔离包络（`1.25px` 虚线 `accent 72%` + `8%` 局域填充）与至横轴的虚线定位垂线；可交互态鼠标悬停绘制 `muted 38%` 实时十字游标与紧贴轴边的 `12px` 等宽 `Hz/kHz`、`dB` 坐标芯片。编辑草稿曲线采用主题主强调色 `2px` 实线、曲线至 `0 dB` 基线的克制半透明填充（`10%` 透明度）与频段圆点（当前选中频段双同心圆环标识），设备已确认曲线用 `1.5px` `ink-muted` 实线，`0 dB` 平直参考线用 `1px` `chart_guide` 虚线。
- **控制与无障碍**：图表标题右侧提供带图标次级描边按钮「标准化」并暴露 `aria_expanded`；只读态禁用曲线点选并明确提示原因；不稳定频段以危险色标记并附中文文本与 ARIA 说明。
- **预设条**：分组名称与来源（「插件附带」/「本机自定义」）分别标识；切换分组与点击预设仅本地预览（零硬件写入），仅点击主按钮「应用预设」才发起设备写入并等待读回确认。

### 统一顶部通知条（Notice Bar）
固定在内容滚动区上方（与顶栏共用边线），不随后台轮询闪烁或堆叠多条冗长横幅；错误与重要警告暴露原生 `Role::Alert`。带明确语义图标、单段清晰问题与下一步建议、以及带可访问标签的「关闭」幽灵按钮。正在读取/写入的忙态反馈固定于顶栏或二级栏预留槽位，绝不通过动态插入/删除通知条引发正文跳动。

### 统一确认弹窗与响应式授权确认弹窗（ConfirmDialog & DirectConsentDialog）
- **响应式容器与滚动**：弹窗宽度统一为 **`min(viewport - 32px, 624px)`**（在 `520×400` 最小窗口下保持 `488px` 零水平裁切），正文区限高并支持内部垂直滚动，底部按钮栏固定置底；高危破坏性确认弹窗默认将初始焦点置于「取消」按钮。
- **授权确认弹窗收口**：以玩家可理解的语言命名标题「允许操控设备」或「管理设备控制权限」，顶部警告条清晰说明风险（即使仅读取设备设置也可能向设备发送查询指令并影响当前状态），主区展示设备型号、插件来源与勾选权限范围；**将完整 `content_sha256`、VID:PID、Usage Page、Report ID 等技术端点详情默认折叠在可展开区域**（带 `aria_expanded` 与等宽 `Martian Mono` 展示），兼顾普通玩家清晰度与高级用户逐字核验需求。当取消全部已选权限准备撤回时，主提交按钮切换为 `.danger()`「撤销全部权限」。

### 表单输入与十六进制核验字段（TextInput & Hex Field）
输入框统一使用 `well` 凹槽底、`1px` `control-border`、`3px` 锐角与 `Role::TextInput` 原生语义；数值与十六进制输入（频率、Q 值、VID:PID、颜色 `#HEX`、SHA-256 核对）强制采用 `Martian Mono`（`tnum=1, calt=0`）。内联校验错误紧贴输入行下方，以 `danger-ink` 图标 + 中文具体范围提示同步关联 `aria-describedby` 与 `danger-ink` 边框。

### 四态开关与分段单选（Switch & ChoiceGroup）
- **Switch**：`36 × 20px` 全圆轨道与 `14px` 拇指（切换时执行 `140ms` `ease_out_quint` 纯合成位移过渡，响应系统 `reduce_motion`），通过位置、颜色与原生 `Role::Switch` / `aria-checked` 区分四态：开启态轨道用主按钮实底（深 `#F9733A` + `#0B0E11` 拇指 / 浅 `#C53C0E` + `#FFFFFF` 拇指），关闭态轨道用 `control-border`（深 `#6A7E8E` + `#0B0E11` 拇指 / 浅 `#5D6E7C` + `#FFFFFF` 拇指），禁用态用画布底 + 虚线 `control-border` + `ink-muted` 拇指并关联禁用原因说明。
- **ChoiceGroup（主题与单选档位）**：使用分段容器外观与原生单选语义（`Role::RadioGroup` / `aria-checked`），静态选中项用 `accent-subtle` 填底、`1px` `accent` 描边与四角内缩 `3px` 定位微角标，单行切换时执行 `120ms` `ease_out_quint` 棘轮板滑动过渡（`anim_until` 门控 + `reduce_motion` 降级）；重复点击当前选中项不触发多余磁盘写入。三级导航使用内嵌凹槽分段 Tab 区分信息层级。

### 鼠标 DPI 档位矩阵（Mouse DPI Stage Matrix，P4/P6-B）
规划用于后续 Schema 驱动鼠标能力域，桌面端仅在真实硬件协议与插件清单就绪后挂载，绝不伪造合成鼠标控制面：
- **网格与容量**：直铺主画布的 `2` 列 `6px` 倒角档位卡（`< 760px` 自动降级单列，网格顶部对齐 `items-start` 防止展开单卡拉伸同行），支持 `1–6` 档（默认 `DPI 1..4`），右上角「+ 新增 DPI 档位」按钮满 `6` 档禁用；卡片内部绝不嵌套带边框子卡片。
- **激活与操作收敛**：仅当前激活档位渲染 `1.5px` `accent` 倒角描边、右上角「X/Y 轴独立设置」开关与删除按钮（仅剩 `1` 档时禁用）；非激活档位保持安静常规态，单击卡片切换当前激活档位。
- **LED 色标与步进输入**：卡片左上角展示 `DPI n` + `10px` 硬件 LED 指示色点（带 `1px` 轮廓，点击轮换并暴露中文颜色无障碍名称）；轴行右侧配 `Martian Mono` 可编辑数字输入框（`10..42000`，步进 `10`）与上下紧凑 `▲ / ▼` 微调钮。
- **两段线性校准游标滑块**：针对玩家高频低 DPI 区间采用分段比例映射——`0%–50%` 精细覆盖 `10–3200 DPI`，`50%–100%` 覆盖 `3200–42000 DPI`（底沿刻度标 `10 / 800 / 1600 / 3200 / 10000 / 42000`），并附 `2×12px` 垂直细线硬件确认标。
- **X/Y 独立轴纵向堆叠**：开启「X/Y 轴独立设置」后，在激活卡片内部**纵向堆叠「X 轴」与「Y 轴」**（每轴独占一行完整游标滑块与步进输入框），严禁横向并排挤占导致 `42000` 与 `10` 刻度撞车或 `Y` 标签被遮挡。

## Do's and Don'ts

### Do:
- **Do** 严格遵守深色（`#0E1216` / `#151B21` / `#F9733A`）与浅色（`#E7EBEF` / `#F8FAFB` / `#D64515` & `#C53C0E`）统一航天信号橙双主题令牌，确保所有文本对叠合底色 ≥ `4.5:1`、非文本与焦点框 ≥ `3:1`。
- **Do** 在实底危险按钮与「撤销全部权限」中使用对比度校核的 `.danger()` 实底（深色 `#C81E3E` / 浅色 `#B82633` 配 `#FFFFFF`），绝不直接使用未过线的 `#F43F5E` 配白字。
- **Do** 使用 `Oxanium`（`+0.02em`）承载标题与通道编码、原生 UI Body 承载中文文案、`Martian Mono`（`tnum=1, calt=0`）承载全部数值与十六进制核验信息。
- **Do** 让主页设备卡片与 Windows 10/11 任务栏电量浮窗共享同一电量优先级：`严重低电 (≤10%) > 低电量 (11%–20%) > 充电中 (21%–100%) > 常规`。
- **Do** 对可折叠区与「标准化」按钮提供 `aria_expanded`，对输入控件提供 `Role::TextInput`，对重要通知条提供 `Role::Alert`，且绝不仅靠颜色圆点传递状态。
- **Do** 按真实硬件类别、有效授权与读回确认渲染工况；所有面向用户的文案统一使用玩家语言（「允许操控设备」「设备控制权限」「重新读取」）。
- **Do** 为所有 3D 视口热点交互提供等价纯键盘与列表控制路径，并在模型加载失败或畸形时无闪烁降级为 `preview.webp` 或统一 `1.5px` 硬件线稿。

### Don't:
- **Don't** 在任何界面中使用霓虹外发光、零偏移彩色光晕、渐变文字、装饰性毛玻璃、卡片套卡片、单侧彩色竖条（Side-stripe border）或大圆角胶囊混搭。
- **Don't** 在标题上方堆砌全大写眉标（Eyebrow / Kicker）或无语义装饰编号（`01 / 02`），也不要用 Unicode 符号或 Emoji 替代 Lucide 线性图标。
- **Don't** 在彩色底或状态警告条上放置未调色中性灰字，也不要把中文标签混入 `Martian Mono` 字体。
- **Don't** 在面向玩家的任何界面文案中出现「社区直通」或 `hid.query` 等内部实现词，也不要使用「工作进程」「设备读回」「能力声明」代替清晰操作与反馈。
- **Don't** 在有线设备卡片上渲染电池图标或「无电池 / N/A」占位，绝不伪造未获读回确认的硬件写入状态或音频通路健康状态。
- **Don't** 在 GPUI `RenderImage`（必须非预乘 BGRA）与 Win32 `UpdateLayeredWindow` 任务栏浮窗（必须预乘 BGRA）之间混用 Alpha 缓冲区格式。
- **Don't** 向桌面端打包 `4–12 MB` 中文字体库或未裁剪的全量图标集。
