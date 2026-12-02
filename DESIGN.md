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
  ink-dark: "#eef1f5"
  ink-muted-dark: "#9aa3b2"
  ink-faint-dark: "#687182"
  canvas-light: "#f4f5f7"
  surface-light: "#ffffff"
  surface-raised-light: "#f8f9fb"
  surface-hover-light: "#eceff3"
  border-light: "#dde1e8"
  border-strong-light: "#c4cbd6"
  ink-light: "#14171c"
  ink-muted-light: "#555e6e"
  ink-faint-light: "#8690a0"
  accent: "#2f7cf6"
  accent-hover: "#468cf8"
  accent-subtle-dark: "#192840"
  accent-subtle-light: "#e8f1fe"
  on-accent: "#ffffff"
  status-online: "#22b573"
  status-warning: "#e59a24"
  status-danger: "#e04f5f"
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
    fontFamily: '"Cascadia Mono", "JetBrains Mono", Consolas, monospace'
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
    backgroundColor: "{colors.accent}"
    textColor: "{colors.on-accent}"
    rounded: "{rounded.sm}"
    height: "32px"
    padding: "0 12px"
  button-primary-hover:
    backgroundColor: "{colors.accent-hover}"
  button-secondary:
    backgroundColor: "{colors.surface-raised-dark}"
    textColor: "{colors.ink-dark}"
    rounded: "{rounded.sm}"
    height: "32px"
    padding: "0 12px"
  status-pill:
    backgroundColor: "{colors.surface-raised-dark}"
    textColor: "{colors.ink-muted-dark}"
    typography: "{typography.readout}"
    rounded: "{rounded.xs}"
    padding: "2px 6px"
---

# Design System: RigPanel

## Overview

**Creative North Star: "Anodized Desk Rig"**

RigPanel 是面向 Windows 11 桌面玩家的硬件控制面（Operate 模式）。界面服务于「一眼确认外设状态 → 最少点击完成调节 → 明确知道是否已写入设备」的真实使用场景。

设计语言从阳极氧化铝合金与专业音频/外设仪表汲取克制、精准与材质层次：

- **暗色优先，完整适配 Windows 11 系统浅色。** 炭灰底色契合玩家桌面低照度环境；跟随系统外观自动切换高对比浅色。
- **硬件是主角，界面退居二线。** 主页卡片中央展示真实去背渲染图或精确几何线稿简图，底部只呈现与设备类型匹配的真实工况。
- **拒绝“电竞光污染”与“AI 默认灰屏”。** 不用霓虹发光边框、玻璃拟态、无意义的眉标（Eyebrow）或装饰性渐变。颜色只承担明确的状态或选中语义。
- **签名视觉。** 等宽数字读数（Tabular Numerals）、统一描边（1.5px）的几何硬件简图和实时频响曲线预览图。

## Colors

- **表面阶梯（Tonal Layering）：** canvas → surface（设备卡片/内容面板）→ surface-raised（控件轨道/状态标签/输入底），靠微差拉开层级，不依赖厚重阴影。
- **单一主色（Accent）：** 仅用于选中态、主要操作按钮、滑块已填充轨道和频响编辑曲线，不大面积铺作背景。
- **status-online：** 已连接圆点、电池充电态、操作成功图标。
- **status-warning：** 尚待设备确认的修改、低电量（≤ 20%）或设备状态外部变更提醒。
- **status-danger：** 严重低电（≤ 10%）、参数超界/滤波系数不稳定、写入失败或破坏性删除确认。
- **status-offline：** 未连接设备、只读或待授权状态及次要辅助信息。

正文与占位符对比度至少 4.5:1，标题与大号状态图标至少 3:1；不在彩色填充上放低对比灰字。

## Typography

- **界面字体：** Windows 11 原生 Segoe UI Variable 与 Microsoft YaHei UI，保证中英文混排清晰，与系统标题栏融为一体。
- **Mono Means Measurement：** Cascadia Mono / Consolas 与等宽数字仅用于音量百分比、增益 dB、频率 Hz、Q 值、DPI、回报率、电池百分比和固件版本号，避免拖动滑块时读数左右抖动。普通说明不使用等宽字体。
- **字阶：** 页面标题 20px / 600，分区标题 15px / 600，卡片标题 14px / 600，正文与控件标签 13px / 400，辅助说明与刻度 12px / 400；功能性文字不低于 11px。

## Layout

- **窗口基线：** 默认 960 × 700，最小 520 × 400。
- **设备网格：** 宽度 < 640px 为 1 列，640px–1039px 为 2 列，≥ 1040px 为 3 列；卡片间距 16px。内容区最大宽度 1200px，居中。
- **主页工具栏：** 单行标题、在线汇总与刷新动作，不设无信息量的常驻脚注。
- **详情工具栏：** 左侧「返回」、当前设备名称及连接/固件摘要，右侧「重新读取」。二级导航为「常规设置」及可用的「均衡器」；已有授权可在同一栏撤销，不另设权限标签页。
- **均衡器：** 宽屏（≥ 1120px）上方预设条、下方左图右参；窄屏频响图在上、参数在下。
- **节奏：** 组件内部 4px–8px，关联项 12px，功能区间 20px–24px；标题上方留白大于下方留白。

## Elevation & Depth

**Declare Elevation Once：** GPUI 原生界面采用 Tonal Surface + 1px Hairline Border，不在描边下再叠宽泛的弥散阴影。

- **悬停：** 卡片用 surface-hover 表面和 border-strong 边界反馈。
- **选中：** 1px 主色边框与 accent-subtle 浅底。
- **焦点：** 键盘聚焦元素显示清晰的 2px 主色外框，满足键盘及 UI Automation 可达性。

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
- **底部工况：** 有电池时可显示充电/低电状态、等宽百分比、设备核心参数及配置名。无电池时不设电池位置：耳放可显示音量、功放模式、增益和匹配的 EQ；音频盒可显示播放与麦克风的端点数量。工况仅来自成功读取或确认写入。
- **未启用或未读取：** 用单行提示替代工况，只保留明确主动作。可控设备从卡片进入设置，已有读取许可时自动读取；需要授权时由一个「允许操控设备」入口处理，不逐项询问。检测状态和停用放在次要入口。

### 顶部通知条（Notice Bar）

固定在内容滚动区之上，带语义图标与「关闭」按钮，不随后台任务开始而闪烁或堆叠多条冗长警告。

### 标量控件行（Scalar Row）

左侧参数名，右侧等宽设备读数；下方为滑块或分段选择。选定档位或松开滑块即提交，不另设写入、还原或批量按钮。同步期间区分当前修改与已确认读数；仅在读回一致后更新确认状态。

### 频响预览图（Frequency Response Chart）

高度约 200px–220px，纵轴预留 80px，上下留白避免顶部刻度撞到图例。编辑曲线用主色 2px 实线与频段圆点，选中频段双环高亮；设备当前曲线用中性灰 1.5px 实线，参考线用中性灰 1px 虚线。点击切换预设组只改变列表；选定预设才提交曲线。高级参数的有效编辑在松开滑块、短暂停顿或按 Enter 后提交。

### 文案原则（Voice & Copy）

说玩家听得懂的设备语言。按钮用「动词 + 对象」或明确结果，错误提示交代发生了什么及下一步，破坏性确认按钮写明实际动作。

## Do's and Don'ts

- **Do** 按真实硬件类别及供电形态选择底部工况。
- **Do** 给数字读数使用等宽数字，确保滑动与切换时不抖动。
- **Do** 隐藏未连接、未授权或不支持读取的指标，或显示未读取提示。
- **Do** 所有矢量硬件简图保持统一的几何精度与 1.5px 描边。
- **Don't** 在有线设备卡片上加电池图标或「无电池/N/A」占位。
- **Don't** 使用霓虹发光、渐变文字、玻璃模糊或卡片套卡片。
- **Don't** 在界面暴露「本地插件」「工作进程」「设备读回」「能力声明」等实现术语。
- **Don't** 在卡片标题上方堆全大写眉标或装饰性编号（01 / 02）。
