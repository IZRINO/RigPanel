# NICEHCK PureAural 功能调研

取证日期 2026-11-30。PureAural 是 Type-C 输入、3.5 mm 单端输出的便携式解码耳放。在 RigPanel 暂停 H6 Air 开发后，当前任务是盘点 PureAural 的原厂网页功能，形成后续插件接入依据。[原厂设备页](https://app.nicehck.cn/device) · [中文产品页](https://www.nicehck.cn/store/pureaural)

## 网页功能

未建立设备会话时，访问 `/device` 会回到连接页。用户授权后，Playwright 接入已有的 Helium 标签，核对了 `/device` 与 `/device/equalizer`。样机页面显示固件 `0.5`，WebHID 的已授权列表包含 `3302:4322`。Windows PnP 也枚举到该型号的 USB、HID 和 MEDIA 节点。[原厂设备页](https://app.nicehck.cn/device) · [高级均衡器](https://app.nicehck.cn/device/equalizer)

| 设备能力 | 网页入口、选项和范围 |
| --- | --- |
| 均衡器 `usb.equalizer` | 「音乐／游戏」各有 4 套官方预设。切换标签或选中另一套预设都会发起应用。激活游戏预设时，设备首页会收起「自定义均衡器」和「高级均衡器设置」。 |
| 数字滤波器 `usb.digital_filter` | `FAST-LL`、`FAST-PC`、`SLOW-LL`、`SLOW-PC`、`NON-OS` 共 5 种。 |
| 输出增益 `usb.gain_level` | 低 / 中 / 高（`Low` / `Medium` / `High`）。 |
| 功放工作模式 `usb.work_mode` | `CLASS-H` 和 `CLASS-AB`。 |
| 麦克风增益 `usb.microphone_gain` | −12 至 +12 dB，步进 1 dB。滑块提交时发起写入，网页没有为此开启采集。 |
| 左右声道平衡 `usb.channel_balance` | −50 至 +50，步进 1，0 为居中。 |
| 独立设备音量 `usb.device_volume` | USB 设备输出音量 0–100，步进 1。 |

实机页面确认了七项控件、三个下拉菜单的完整选项，以及高级编辑器的 10 段表格、滑块和另存窗口。音乐预设名称见实机页面，游戏预设名称与切换行为见型号配置和脚本。侧栏可返回、访问设备选项、均衡器、连接页与官网主页，语言可选中文或 English。[前端脚本][bundle] · [PureAural 型号配置][configuration]

`GameMode` 在该型号配置中用于归类 EQ 预设。PureAural 未声明 `usb.ota` 或 `usb.special_mode`。当前设备页分支未见 EQ 静音、DRC、AGC、麦克风测试、侧音、应用联动或固件更新控件。[前端脚本][bundle] · [PureAural 型号配置][configuration]

| 音乐预设 | 游戏预设 |
| --- | --- |
| 默认 / Default | FPS 脚步 / FPS Footsteps |
| 摇滚 / Rock | FPS 枪声 / FPS Gunshots |
| 人声 / Vocal | 语音增强 / Vocal Boost |
| 器乐 / Instrumental | 氛围沉浸 / Immersion Mode |

配置 `17186` revision `1` 的 `data.equalizer.presets` 含编号 `1`–`8` 的完整预设。每套记录预设键、名称、分组、全局增益，以及按 `bandIndex` 编号 `0`–`9` 的频率、增益、Q 值，共 80 组频段。八套的全局增益均为 `0 dB`，「默认」的十段增益也均为 `0 dB`。`usb.equalizer.parameters` 提供同一组配置。完整曲线以该官方响应为准。[PureAural 型号配置][configuration]

### 高级均衡器 `/device/equalizer`

- 10 段 PEQ，带滑块和表格。每段可调频率 20–20 000 Hz、增益 −12 至 +12 dB、Q 值 0.2–12。全局增益 −12 至 +8 dB。频段编辑提交时，页面发起应用。每段使用峰值型滤波模型，未见逐段滤波类型选择。[前端脚本][bundle] · [PureAural 型号配置][configuration]
- 图表的「标准化」面板提供频率和频响输入。PureAural 曲线接口实测 HTTP 200、`data: []`，脚本内置曲线也没有型号 `17186`。高级页的回退参考线包含 20–20 000 Hz 内 512 个均匀对数频点，参考频响为 `0 dB`，标准化默认 `600 Hz / 60 dB`。原厂图表以 `96 kHz` 计算，仅叠加各频段响应，RigPanel 预览另外计入全局增益。[前端脚本][bundle] · [曲线接口][curve]
- 可选择官方或自定义预设、重置为当前预设、刷新列表，或保存自定义。编辑官方预设后「保存」会打开「另存为」。另存时可填名称和描述。删除只对自定义预设开放，并要求确认。当前脚本在特殊模式下进入高级页时会尝试应用普通预设。[前端脚本][bundle]
- 自定义预设写进浏览器 IndexedDB `NICEHCK_APP` 的 `eq_presets`，按型号筛选。保存和另存还会尝试应用到设备。当前编辑器未见原位改名、文件导入导出或分享入口。拔插后的设备保留行为待实测。[前端脚本][bundle]

## 页面实现

1. React 单页应用从 `https://nicehck.cn/api/app/v1/device/config-sync` 获取型号清单及配置版本，再按型号获取具体配置。PureAural 的配置 ID 为 `17186`，revision 为 `1`，配置里的 USB VID/PID 为 `3302:4322`。页面将 `usb.*` 能力和参数映射为对应控件。
2. 网页通过浏览器 WebHID 申请 USB 设备访问。初次连接走 `navigator.hid.requestDevice()`，已授权设备由 `navigator.hid.getDevices()` 枚举。选中设备后建立页面会话并请求初始状态，进入高级均衡器时请求读取频段。设备断开会清除会话，`/device` 及其子路由在会话为空时回连接页。网页的发送队列按 `productId` 查找设备，RigPanel 接入时要另外验证同型号实物的集合归属。[前端脚本][bundle]
3. 设置经页面的控制层调用 `HIDDevice.sendReport()` 发往本地设备，并通过 `inputreport` 处理返回。部分控件在初值未知时显示「读取中」或禁用。前端按型号将自定义预设与最近使用的游戏预设分别记在 IndexedDB 和 `localStorage`。官网 HTTP 接口提供型号配置和参考曲线数据。

### HID 请求与设备读回

型号配置将控制传输标为 `usb`，协议变体标为 `ttgk_v1`。脚本通过 WebHID 输出报告 ID `75`（`0x4B`）发送请求，同批报告之间等待 `20 ms`。查询有效负载以 `0x80` 开头，修改请求以 `0x01` 开头，响应按 `0x80` 标记和操作码分派。[PureAural 型号配置][configuration] · [前端脚本][bundle]

| 查询对象 | 操作码 | 脚本中的读回 |
| --- | --- | --- |
| 固件版本 | `0x0C` | 独立查询。脚本在响应内按有效的声明长度读取文本，遇 NUL 停止，保留数字及点。样机显示的 `0.5` 来自此路径。 |
| PEQ 频段、全局增益 | `0x09`、`0x03` | 按频段索引分别查询，读回频率、增益、Q、预设编号、偏移。另有全局增益查询。频段的增益和 Q 使用小端固定点，比例因子为 `256`。 |
| 数字滤波器、输出增益、工作模式、设备音量 | `0x11`、`0x19`、`0x1D`、`0x85` | 各有查询及设值分支。脚本滤波选项 `1`–`5` 对应上表顺序。输出增益 `0`–`2` 对应低、中、高，工作模式 `0`、`1` 分别对应 `CLASS-H`、`CLASS-AB`。 |
| 麦克风增益、声道平衡 | `0x02`、`0x16` | 麦克风增益以 dB 表示。平衡分别查询两个声道的增益。脚本向左偏时衰减右声道，向右偏时衰减左声道。平衡解析会跳过单声道 `0 dB` 回包，网页的「居中」需要两路独立读回佐证。 |

#### Windows 控制集合

在 Windows 11 x64（构建 `26300`）的非提权进程中枚举到样机的 `3302:4322` 物理 USB 节点。其复合接口 `MI_00` 下有一个符合控制特征的 HID 顶级集合，usage page `0x000C`、usage `0x0001`（Consumer Control）。`HidD_GetAttributes` 同样返回该 VID/PID。`HidP_GetCaps` 报告输入和输出长度各 `64` 字节，均计入首字节的报告 ID。输入描述符包含 `0x01`、`0x03`、`0x4B`，输出描述符包含 `0x01`、`0x4B`。这些数据通过描述符枚举取得。[Windows HID 集合能力](https://learn.microsoft.com/windows-hardware/drivers/ddi/hidpi/ns-hidpi-_hidp_caps)

在样机上，固件查询使用编号 `0x4B` 的 64 字节输出报告，有效载荷为 `0x80 0x0C` 后补零。收回同一集合的编号 `0x4B` 输入报告，包含回显的查询标记、操作码和版本字段。样机的长度字节为 `0`，随后的 ASCII 版本以 NUL 终止，原生解码为 `0.5`。程序对非零长度做边界检查，并保留完整的点分数字。

传输以 `WriteFile` 提交查询，以 `ReadFile` 从同一句柄取回输入。等待超时后使用 `CancelIoEx` 取消本次请求，并等待 I/O 完成再释放缓冲。独立 worker 仍由宿主监督回收。报告 ID 的输入和输出方向从按钮及值能力读出。集合路径及物理父链只在当次 worker 中使用。[Windows 输出报告](https://learn.microsoft.com/windows-hardware/drivers/hid/sending-hid-reports) · [输入报告](https://learn.microsoft.com/windows-hardware/drivers/hid/obtaining-hid-reports) · [HID 值能力](https://learn.microsoft.com/windows-hardware/drivers/ddi/hidpi/ns-hidpi-_hidp_value_caps) · [Windows I/O 取消](https://learn.microsoft.com/windows/win32/api/ioapiset/nf-ioapiset-cancelioex)

### 预设应用和持久化

- 切到另一套预设时，`X5e` 经 `C2.setEqualizerCommand` 下发完整 PEQ。前端以配置中的 `96 kHz` 计算峰值型双二阶滤波系数，每段编码五个系数（`b0`、`b1`、`b2`、`−a1`、`−a2`，有符号小端 32 位，缩放 `2^30`），并携带频段索引、频率、Q、增益、全局增益与预设编号。[前端脚本][bundle] · [PureAural 型号配置][configuration]
- 队列依次发送十段参数、`EQ_DONE`、`SET_EQ_TO_FLASH`、独立全局增益设置、`DAC_DONE`。高级页的频段和全局增益提交复用这条路径。网页等待 `sendReport()` 返回后即以请求参数更新界面，设备响应另由 `inputreport` 处理。原厂网页路径的 Flash 完成回执、固件内置槽及提交中断后的状态仍待实测。RigPanel 的样机断电结果见下文。[前端脚本][bundle]
- 网页按设备回报的预设编号匹配官方列表，未匹配时查本地自定义预设，再尝试以读回数据生成临时预设。`0` dB 可为有效全局增益，网页状态更新却会跳过该值。原生验证须按同一设备的完整频段及明确读回的全局增益比较，预设名称和发送回执仅作为辅助信息。[前端脚本][bundle]
- 当前脚本在保存已有自定义预设时取正在编辑的全局增益，另存为时则取原预设的全局增益。厂商网页的另存行为仍待实测。[前端脚本][bundle]

复核锚点为实际交付脚本中的压缩符号及 UTF-8 字节偏移（从 0 起算）。脚本 SHA-256 为 `10e07052684635e1c228ce55394fe49830b430cd42aa17f9d67a5025c70607b9`，型号配置响应 SHA-256 为 `4ef6db32b67dd46f502fd8624776977f07fe994199b7a5069186698c0e733746`。[前端脚本][bundle] · [型号配置][configuration]

| 证据位置 | 内容 |
| --- | --- |
| `zLe` @ `790649`，`config-sync` 路径 @ `791550` | 能力映射、公开配置请求与版本 |
| `a5e` @ `799755`，`syncEqualizerPreset` @ `801481` | 读回预设编号和名称匹配 |
| `kre` @ `802252`，`d5e` @ `802783`，`A5e` @ `803739` | 双二阶系数、版本查询和单段 EQ 编码 |
| `D5e` @ `805031`，`R5e` @ `805302`，`O5e` @ `805895` | 版本与频段解码、设备响应分派与状态更新 |
| `requestDevice` @ `807229`，`k5e` @ `810743`，`pIe` @ `852231`，`LJe` @ `2110010` | WebHID 连接、初始化、返回连接页及路由 |
| `sendReport` 调用 @ `808531`，`C2.setEqualizerCommand` @ `810138`，`X5e` @ `829553` | 报告发送、整套 EQ 与 Flash 请求顺序 |
| `J5e` @ `832068`，`oIe` @ `845845`，`hIe` @ `849652` | 音乐／游戏预设、设备控件和首页条件 |
| `wIe` @ `879444`，`pJe` @ `2093565`，`MJe` @ `2105629`，`DJe` @ `2105883` | 曲线、编辑、预设管理及高级页进入行为 |

## RigPanel 功能对照

> [!NOTE]
> 以下功能对照（含「刷新官方预设」、八套厂商曲线、内置麦克风增益滑块）与 `2026-12-02` 实测均适用于 **RigPanel `0.1.0`**，保留为历史调研与对照证据。`0.2.0` 已退役内置适配器及厂商在线预设拉取，均衡器仅离线加载外部包附带预设与本机 `custom.json`，遗留 `official.json` 忽略且原样留盘。

2026-12-01 使用 Playwright 接入已授权的 Helium 标签，在固件 `0.5` 上复核设备页的七项控件、三个菜单、三个标量滑块和高级 EQ 的十段表格及滑块。本轮实机交互限于查看界面和切换编辑布局。页面加载的脚本、型号配置的 SHA-256 均与上方记录一致。REA 的全量脚本分析触及资源上限，交互差异依据功能函数的局部静态分析和原脚本字节定位。[原厂设备页](https://app.nicehck.cn/device) · [前端脚本][bundle] · [型号配置][configuration]

RigPanel 覆盖上表七项设备能力。内置麦克风增益滑块按 `1.5 dB` 档位调节并保留半分贝精度，实测值见下节。十段频率、段增益、Q 值、全局增益和 `96 kHz` 的名义规格一致。两端的八套官方预设来自同一个型号配置，80 段均符合原生的编码范围及精度。[候选清单](../../plugins/nicehck-pureaural/candidate/manifest.toml) · [PEQ 参数](../../crates/plugin-api/src/settings.rs) · [预设库](../../crates/platform/src/presets.rs)

| 行为 | 原厂网页 | RigPanel |
| --- | --- | --- |
| 音乐和游戏 | 切组和选中另一套预设会尝试写设备。网页记录最近使用的游戏预设。游戏预设生效时首页隐藏自定义和高级 EQ，直接进入高级页会尝试应用普通预设。 | 分组切换只改变浏览范围。具备板载权限时，选择可用预设会提交曲线。高级编辑器对两组均可用。 |
| 高级 EQ | 编辑提交、重置或选另一套曲线会尝试写设备。编辑提交时按频率重排频段，段增益滑块步进 `0.1 dB`。 | 重置和载入设备曲线更新草稿，提交时保留频段顺序。段增益滑块步进 `0.01 dB`。频响预览计入全局增益。 |
| 预设库 | 自定义存于 IndexedDB，保存及另存会尝试应用。当前另存路径取原预设的全局增益。高级页的「刷新」重读本地预设列表。 | 保存和另存使用当前草稿的全局增益，支持改名、编辑描述和确认删除。自定义与官方缓存分开存储。「刷新官方预设」从官网取回八套曲线供离线使用。 |
| 设备上的预设编号 | 下发目标预设的编号，并优先按编号显示官方预设名称。 | 写入完整曲线时沿用设备当前编号，按十段参数和全局增益匹配名称。用 RigPanel 换曲线后，网页可能仍按设备编号显示此前的名称。 |
| 滤波系数边界 | 当前脚本将系数量化后用位运算截取 32 位。 | 发送前校验有符号 Q2.30 的可表示范围，并检查量化后的滤波器稳定性。个别落在界面范围内的参数组合会被拒绝。 |

## 2026-12-02 写入与断电实测

Windows 11 x64 构建 `26300.9974`，单台 USB PureAural `3302:4322`，固件 `0.5`。两项实物只读用例通过。功放模式、输出增益、麦克风增益、左右平衡和设备音量均完成改值、读回与恢复。数字滤波器沿用 2026-12-01 的写入及恢复证据。首次麦克风提交 `-1 dB` 得到 `-1.5 dB` 独立读数，修正后的半分贝精度及写后补询通过 `0 → -1.5 → 0 dB` 复验。

首次 PEQ 提交时，十段及段内偏移已匹配，独立 DAC 增益仍是旧值。Flash 后加入有界的只读确认，再提交独立增益。修正后应用官方第 7 套曲线和 `-3 dB` 得到 `Applied`，相同曲线得到 `AlreadySet` 并跳过写入。USB 断电 10 秒后，十段及独立 `-3 dB` 均保留，六项标量与基线相符。拔插后恢复提交曾返回 `Unconfirmed`，停写后独立读回确认全部原值，额外一轮提交与恢复均返回 `Applied`。当前桌面使用「应用到设备」和「将均衡器设置保存到设备」文案。断电证据限本次组合。双机隔离未测。[完整步骤与耗时](../pureaural-development.md#2026-12-02-实机验收) · [测试指南](../testing.md#pureaural-写入验收)

外部 Luau 示例的固件读取、音量和输出增益的改值与恢复均通过。修改隔离副本注释后，旧会话、旧授权和旧指纹选装被拒绝。操作者确认基础播放和采集在 RigPanel 退出前后连续，退出后独立读回退出前写入的设备音量，随后恢复基线。[外部插件与音频验收](../pureaural-development.md#外部-luau-示例插件)

## 原厂资料

下表引用 [NICEHCK 英文产品页](https://www.nicehck.com/products/nicehck-pureaural)刊载的功能图及中文官网公告。品牌英文指南确认可通过 PC 网页和手机 App 切换游戏预设。[英文指南](https://www.nicehck.com/blogs/guides/nicehck-pureaural-your-gaming-audio-your-way)

| 功能 | 原厂资料 |
| --- | --- |
| 官方预设 | 音乐 4 套为 `Default`、`Rock`、`Vocal`、`Instrumental`。游戏 4 套为 `FPS Footsteps`、`FPS Gunshots`、`Voice Enhancement`、`Immersive`。原厂的 PC 网页示意图将后两套写作 `Vocal Boost`、`Immersion Mode`。具体当页名称以实际界面为准。[预设图](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__05.jpg?v=1795597272) · [PC 网页示意图](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__09.jpg?v=1795597240) · [中文新品公告](https://www.nicehck.cn/article/pureaural-news) |
| 自定义参数均衡器（PEQ） | 10 段，每段可实时调频率、增益和 Q 值。产品图说明可分享自定义调音，并展示了 PC 网页的曲线编辑图。[DSP 调音说明](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__08.jpg?v=1795597261) · [PC 网页示意图](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__09.jpg?v=1795597240) |
| 数字滤波器 | 5 种可选。原厂 App 图中的示例是 `FAST-LL`，PC 图中的示例是 `SLOW-LL`。[DSP 调音说明](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__08.jpg?v=1795597261) · [App 界面示意图](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__14.jpg?v=1795597248) · [PC 网页示意图](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__09.jpg?v=1795597240) |
| 设备音量与输出增益 | 独立设备音量标称 100 级。输出增益有低、中、高 3 档，PC 网页示意图展示了 `Gain Level`。[音量与增益说明](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__06.jpg?v=1795597271) · [PC 网页示意图](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__09.jpg?v=1795597240) |
| 工作模式 | `Class AB` 与 `Class H`，分别为固定供电和随信号幅度动态调整供电的模式。PC 网页示意图展示了 `Work Mode`。[工作模式说明](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__14.jpg?v=1795597248) · [PC 网页示意图](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__09.jpg?v=1795597240) |
| 左右声道平衡、麦克风增益 | 原厂说明两项分别可调，App 界面示意图标为 `Channel Balance` 和 `Microphone Gain`。中文产品页也明确写有麦克风增益独立调节。[DSP 调音说明](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__08.jpg?v=1795597261) · [App 界面示意图](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__14.jpg?v=1795597248) · [中文产品页](https://www.nicehck.cn/store/pureaural) |
| EQ 静音设置 | PureAural 的 App 示意图出现 `EQ mute settings`。App 2.3.8 公告描述了调均衡器和滤波等设置时用于减轻爆音的全局硬件静音功能。该公告中的新增四套预设属于 Octave。[App 界面示意图](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__14.jpg?v=1795597248) · [App 更新公告](https://www.nicehck.cn/article/appupdate) |

机身侧键短按暂停或恢复播放，长按 2 秒切换滤波模式。品牌也说明兼容带线控及麦克风的多数耳机，可用线控播放或暂停、调音量和切歌。这些是设备及耳机的物理操作。[机身按键说明](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_15-18__01.jpg?v=1795597263) · [线控说明](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__03.jpg?v=1795597271)

原厂称基础音频支持 Windows 10/11、macOS、Android、iOS 和 HarmonyOS 即插即用。PC 示意图脚注说明该型号的 iOS 个性调音有限制。中国官网资源中心将在线调音和固件下载列为不同入口。此次查阅的产品资料及下载页未提供 PureAural 专用网页操作手册，独立售后固件索引的型号内容待核实。[基础兼容性说明](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_15-18__03.jpg?v=1795597251) · [PC 网页示意图](https://cdn.shopify.com/s/files/1/0865/0850/3331/files/1200_1-14__09.jpg?v=1795597240) · [中文资源中心](https://www.nicehck.cn/app/download) · [固件索引](https://support.nicehck.cn/firmware/) · [英文下载中心](https://www.nicehck.com/pages/download)

[bundle]: https://app.nicehck.cn/assets/index-BBjPRS6v.js
[configuration]: https://nicehck.cn/api/app/v1/device/config-sync/17186?platform=web&buildType=official&appBuild=1
[curve]: https://nicehck.cn/api/app/device/curve?deviceId=17186
