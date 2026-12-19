---
name: RigPanel
description: Anodized desk rig instrumentation. Quiet neutral chassis, crisp tabular readouts, and geometric hardware silhouettes.
colors:
  canvas-dark: "#111316"
  surface-dark: "#181b20"
  surface-raised-dark: "#20242b"
  surface-hover-dark: "#262b33"
  border-dark: "#2b303a"
  border-strong-dark: "#3b4250"
  control-border-dark: "#788497"
  ink-dark: "#eef1f5"
  ink-muted-dark: "#9aa3b2"
  ink-faint-dark: "#687182"
  canvas-light: "#f4f5f7"
  surface-light: "#ffffff"
  surface-raised-light: "#f8f9fb"
  surface-hover-light: "#eceff3"
  border-light: "#dde1e8"
  border-strong-light: "#c4cbd6"
  control-border-light: "#6c7787"
  ink-light: "#14171c"
  ink-muted-light: "#555e6e"
  ink-faint-light: "#8690a0"
  accent: "#2f7cf6"
  accent-hover: "#468cf8"
  accent-fill: "#2c72e0"
  accent-fill-hover: "#3c75cc"
  accent-subtle-dark: "#192840"
  accent-subtle-light: "#e8f1fe"
  on-accent: "#ffffff"
  link-dark: "#86b5ff"
  link-light: "#1a5fae"
  status-online: "#22b573"
  status-online-light: "#137846"
  status-warning: "#e59a24"
  status-warning-light: "#895808"
  status-danger: "#e04f5f"
  status-danger-ink-dark: "#ff8e9b"
  status-danger-ink-light: "#a92742"
  status-danger-fill: "#b73547"
  status-danger-fill-hover: "#a93242"
  status-offline: "#687182"
typography:
  page-title:
    fontFamily: '"Segoe UI Variable Display", "Microsoft YaHei UI", "Segoe UI", sans-serif'
    fontSize: "20px"
    fontWeight: 600
    lineHeight: 1.25
    letterSpacing: "-0.02em"
  section-title:
    fontFamily: '"Segoe UI Variable Text", "Microsoft YaHei UI", "Segoe UI", sans-serif'
    fontSize: "15px"
    fontWeight: 600
    lineHeight: 1.35
  card-title:
    fontFamily: '"Segoe UI Variable Text", "Microsoft YaHei UI", "Segoe UI", sans-serif'
    fontSize: "14px"
    fontWeight: 600
    lineHeight: 1.35
  body:
    fontFamily: '"Segoe UI Variable Text", "Microsoft YaHei UI", "Segoe UI", sans-serif'
    fontSize: "13px"
    fontWeight: 400
    lineHeight: 1.5
  caption:
    fontFamily: '"Segoe UI Variable Text", "Microsoft YaHei UI", "Segoe UI", sans-serif'
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.4
  readout:
    fontFamily: '"Cascadia Mono", Consolas, monospace'
    fontSize: "12px"
    fontWeight: 500
    lineHeight: 1.2
    fontFeature: '"tnum" 1'
rounded:
  xs: "4px"
  sm: "6px"
  md: "10px"
  card: "12px"
  pill: "999px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
components:
  device-card:
    backgroundColor: "{colors.surface-dark}"
    textColor: "{colors.ink-dark}"
    rounded: "{rounded.card}"
    padding: "16px"
  device-card-hover:
    backgroundColor: "{colors.surface-hover-dark}"
  device-card-light:
    backgroundColor: "{colors.surface-light}"
    textColor: "{colors.ink-light}"
    rounded: "{rounded.card}"
    padding: "16px"
  button-primary:
    backgroundColor: "{colors.accent-fill}"
    textColor: "{colors.on-accent}"
    rounded: "{rounded.sm}"
    height: "32px"
    padding: "0 12px"
  button-primary-hover:
    backgroundColor: "{colors.accent-fill-hover}"
  button-danger:
    backgroundColor: "{colors.status-danger-fill}"
    textColor: "{colors.on-accent}"
    rounded: "{rounded.sm}"
    height: "32px"
    padding: "0 12px"
  button-danger-hover:
    backgroundColor: "{colors.status-danger-fill-hover}"
  button-secondary:
    backgroundColor: "{colors.surface-raised-dark}"
    textColor: "{colors.ink-dark}"
    rounded: "{rounded.sm}"
    height: "32px"
    padding: "0 12px"
  status-pill:
    backgroundColor: "{colors.surface-raised-dark}"
    textColor: "{colors.ink-muted-dark}"
    typography: "{typography.caption}"
    rounded: "{rounded.xs}"
    padding: "2px 6px"
  preset-chip:
    backgroundColor: "{colors.surface-raised-dark}"
    textColor: "{colors.ink-dark}"
    typography: "{typography.body}"
    rounded: "{rounded.sm}"
    height: "40px"
    padding: "0 12px"
---

# Design System: RigPanel

## Overview

**Creative North Star: "Anodized Desk Rig"**

RigPanel 是面向 Windows 11 桌面玩家的硬件控制面（Operate 模式）。界面服务于「一眼确认外设状态 → 最少点击完成调节 → 明确知道是否已写入设备」的真实使用场景。

设计语言从阳极氧化铝合金与专业音频/外设仪表汲取克制、精准与材质层次：

- **完整支持浅色、深色与跟随系统。** 深色保留炭灰层次。浅色使用同一套排版和状态层级。「跟随系统」即时采用 Windows 外观。
- **硬件是主角，界面退居二线。** 主页卡片中央展示真实去背渲染图或精确几何线稿简图，底部只呈现与设备类型匹配的真实工况。
- **拒绝“电竞光污染”与“AI 默认灰屏”。** 不用霓虹发光边框、玻璃拟态、无意义的眉标（Eyebrow）或装饰性渐变。颜色只承担明确的状态或选中语义。
- **签名视觉。** 等宽数字读数（Tabular Numerals）、统一描边（1.5px）的几何硬件简图和实时频响曲线预览图。

本文件记录桌面端视觉令牌、版式与组件规范；演进路线与验收门禁见[架构 2.0 演进蓝图](docs/architecture-v2-blueprint.md)与[测试指南](docs/testing.md)。

## Colors

- **表面阶梯（Tonal Layering）** 从 canvas、surface（设备卡片和内容面板）到 surface-raised（状态标签和输入底）。用细边和底色区分层级。
- **单一主色（Accent）** 用于选中轮廓、焦点框、滑块已填充轨道和编辑曲线。主要按钮使用适配白字的 `accent-fill` 与 `accent-fill-hover`。链接使用适配当前底色的 `link-dark` 或 `link-light`。
- **Online** 标识连接、充电和成功。状态圆点与文字并用。
- **Warning** 标识待确认、低电量（≤ 20%）和设备状态外部变更。
- **Danger** 标识严重低电（≤ 10%）、超界、滤波不稳定、写入失败及删除。列表删除用危险色描边和文字，确认删除用危险色实底。
- **Offline** 标识离线、只读或待授权。辅助文案使用有足够对比度的正文次色。

**对比度。** 两套主题的标题、正文、占位符、控件标签和状态文字对实际底色至少为 4.5:1。焦点框、选中轮廓、开关轨道和拇指、频响曲线等必要非文本信息对相邻颜色至少为 3:1。必要控件轮廓使用 `control-border`，装饰分隔线使用 `border`。RigPanel 也要求禁用控件的辨识轮廓达到 3:1，禁用原因文字达到 4.5:1。开关以拇指位置、颜色及可访问状态区分开启、关闭、禁用。

## Typography

- **界面字体：** Windows 11 原生 Segoe UI Variable 与 Microsoft YaHei UI，保证中英文混排清晰，与系统标题栏融为一体。
- **Mono Means Measurement** 使用 Cascadia Mono / Consolas 和等宽数字呈现设备数量、音量百分比、增益 dB、频率 Hz、Q 值、DPI、回报率、电池百分比、固件版本和插件专属数值。读数与单位共享测量字形，标签与状态用界面字体。麦克风零增益显示「0 dB」，非零半分贝读数保留符号和精度。指纹在核验处也可用等宽字体，便于逐字对照。
- **字阶：** 页面标题 20px / 600，分区标题 15px / 600，卡片标题 14px / 600，正文与控件标签 13px / 400，辅助说明与刻度 12px / 400；功能性文字不低于 11px。

## Layout

- **窗口和内容宽度** 所有尺寸以逻辑像素为准，断点按客户区宽度计算。默认 960 × 700，最小 520 × 400。全应用的内容区最大宽度为 1200px（含内边距），水平居中。宽度 < 640px 时两侧内边距各 16px，其余为 24px。顶栏、二级栏、状态提示和正文共用内容边线。表单和阅读内容可在正文内限宽，沿左边线对齐。
- **设备网格** 宽度 < 640px 为 1 列，640px–1039px 为 2 列，≥ 1040px 为 3 列，卡片间距 16px。
- **主页工具栏** 并列标题、设备数量及操作。可用的匹配候选随主页状态放进空态或简短的上下文提示条。
- **详情工具栏** 左侧为带边框的「← 返回」，中部为设备名称及连接、固件摘要，右侧为「重新读取」。二级栏放「常规设置」与可用的「均衡器」，已有授权时在同栏右侧提供撤销入口。
- **均衡器** 预设条在上。≥ 1120px 时下方左图右参，较窄时先图后参数。预设控件每项高 40–44px，宽度 < 640px 为 1 列，640px–1119px 为 2 列，≥ 1120px 为 4 列。按组浏览，长列表可展开。标准样例在默认窗口首屏同时显示完整频响图及首段参数。
- **节奏** 组件内部 4–8px，关联项 12px，功能区间 20–24px。标题上方留白大于下方。

## Elevation & Depth

**Declare Elevation Once：** GPUI 原生界面采用 Tonal Surface + 1px Hairline Border，不在描边下再叠宽泛的弥散阴影。

- **悬停：** 卡片用 surface-hover 表面和 border-strong 边界反馈。
- Tab 和分段控件用 1px 主色边框及 `accent-subtle` 填充标明当前项，同步公开选中状态。
- 键盘聚焦元素显示 2px 主色外框。滚动区为外框保留空间，聚焦会带入视野。

## Shapes

- 设备卡片与图表容器：12px。
- 次级面板与表单容器：10px。
- 按钮、输入框和分段控件：6px。
- 状态小标签与快捷键徽章：4px；仅状态圆点与滑块拇指使用全圆（999px）。
- 卡片不加左侧单边彩色竖条（Side-stripe border）。

## Components

### 主页设备卡片（Device Card）

卡片采用统一的三段式结构（248px–268px），内部不再嵌套子卡片。

- **顶部状态栏：** 左侧为单行设备名称、连接方式微标和必要的 ×N；右侧为状态圆点、「已连接」或「离线」及轻量更多操作。
- **中央视觉舞台（112px）：** 优先展示透明 PNG/WebP 去背实图，不用几何遮罩硬裁。无实图时使用统一 1.5px 描边的精密几何线稿：解码耳放为 Type-C 插头、倒角机身和 3.5mm 端口；USB 音频盒为头戴耳机及控制盒；鼠标为带滚轮及侧键的俯视轮廓；键盘为紧凑键位矩阵。不使用手绘表现、渐变填充或阴影。离线时视觉区透明度为 0.42。
- **底部工况** 有电池时可显示充电、低电状态及等宽百分比。耳放可显示音量、功放模式、增益和匹配的 EQ 名。工况来自当前包、当前授权及当前连接有效的设备读数。相同能力和状态共用卡片样式。
- **未启用或未读取：** 用单行提示替代工况，只保留明确主动作。可控设备从卡片进入设置，已有读取许可时自动读取；需要授权时由一个「允许操控设备」入口处理，不逐项询问。检测状态和停用放在次要入口。

### 主页空状态

扫描完成且没有可加载的设备插件时，标题为「还没有设备插件」，正文为「浏览插件源为设备选装插件，或导入你已有的插件包。」主操作为「浏览插件源」，副操作为「导入插件」。已有可用匹配候选时，主操作为「查看匹配插件」。已有卡片时，将这条发现放入网格前的简短提示条。

### 顶部通知条（Notice Bar）

固定在内容滚动区之上，带语义图标与「关闭」按钮，不随后台任务开始而闪烁或堆叠多条冗长警告。

### 标量控件行（Scalar Row）

左侧参数名，右侧等宽设备读数，下方为滑块或分段选择。选定档位或松开滑块即提交。同步期间同时提供待确认反馈和已确认读数，读回一致后才更新确认状态。插件专属设置沿用同一控件行，分组用文字和一层行分隔，整区共用一层边框。

### Tab、分段选择与按钮

页面 Tab 暴露导航及当前分面。应用主题「跟随系统 / 浅色 / 深色」使用分段外观和单选语义，恰有一项选中。重复选择当前主题不写入偏好。路径中的「← 返回」和工具操作用次级描边按钮。可用的「下载并预览」是候选卡主操作，「匹配已连接设备」是状态标签，「查看实物记录」用链接。

### 频响预览图（Frequency Response Chart）

高度约 200–220px，纵轴预留 80px，上下留白避免刻度撞到图例。编辑曲线用主色 2px 实线与频段圆点，选中频段用双环标识。设备当前曲线用中性灰 1.5px 实线，参考线用中性灰 1px 虚线。「标准化」为有图标的次级描边按钮，切换预览参考，公开展开状态。

预设分组与来源分别显示。浏览分组和选中预设仅更新本机预览。「应用预设」才提交设备曲线，并等待确认读数。高级参数的有效编辑在松开滑块、短暂停顿或按 Enter 后提交。

### 文案原则（Voice & Copy）

说玩家听得懂的设备语言。按钮用「动词 + 对象」或明确结果，错误提示交代发生了什么及下一步，破坏性确认按钮写明实际动作。

## Do's and Don'ts

- **Do** 按真实硬件类别及供电形态选择底部工况。
- **Do** 给数字读数使用等宽数字，确保滑动与切换时不抖动。
- **Do** 隐藏未连接、未授权或不支持读取的指标，或显示未读取提示。
- **Do** 所有矢量硬件简图保持统一的几何精度与 1.5px 描边。
- **Do** 让状态文字、键盘焦点和原生可访问状态相互对应。
- **Don't** 在有线设备卡片上加电池图标或「无电池/N/A」占位。
- **Don't** 使用霓虹发光、渐变文字、玻璃模糊或卡片套卡片。
- **Don't** 用「工作进程」「设备读回」「能力声明」等实现术语代替操作和反馈。
- **Don't** 在卡片标题上方堆全大写眉标或装饰性编号（01 / 02）。
