# 测试与兼容性

## 自动化

在 Windows 的仓库根目录运行：

```powershell
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --locked -p rigpanel-desktop -p rigpanel-cli
```

测试覆盖物理设备和 HID 集合归属、独立授权和撤销、RGP1 / RGP2、有变化的写前快照、失败后停写、PEQ 量化、预设校验和本地存储。宿主使用自带的测试进程注入故障。`#[ignore]` 的外部接口和实物用例按下面的命令单独运行。

## Windows 桌面合成烟测

在交互式 Windows 桌面中从仓库根目录运行。默认跟随系统外观，复验暗色时可加 `-Theme dark`。

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\smoke-desktop.ps1 -Theme dark
```

脚本用 Windows UI Automation 查找原生窗口中的可见节点，检查一、二、三列卡片网格及合成设备的电池、未启用和离线状态。它还会验证卡片菜单检测、常规设置就地授权和批量操作、返回后的工况摘要、频响图点击选段及 `F5`、`Ctrl+R`、`Ctrl+S`、`Esc` 的详情页操作。

通过时脚本会输出 `Native smoke passed` 和截图目录。默认目录为系统临时文件夹下的新 `rigpanel-ui-*`，也可用 `-OutputDir` 指定。查看 `home-*.png`、`settings-*.png` 和 `equalizer-*.png`，检查文字裁切、对齐和纵轴留白。合成设备操作只存在于测试进程内，测试进程使用独立的 `LOCALAPPDATA`。PureAural 实物读写、断电恢复、播放和采集各有独立验收步骤。

## PureAural 实物只读

在普通用户环境连接一台已知固件为 `0.5` 的 PureAural：

```powershell
cargo test --locked -p rigpanel-cli --test connected pureaural_first_launch_install_inspect_remove -- --ignored --exact --nocapture
cargo test --locked -p rigpanel-cli --test connected pureaural_reads_seven_settings_with_separate_permission -- --ignored --exact --nocapture
```

两项用例使用临时授权目录。第一项核对已知固件 `0.5`。第二项要求单独授权后读齐六项标量与十段 PEQ，停用后再次启用时须重新授予设置读取权限。桌面可在「常规设置」开启读取权限，也可在「权限与安全」管理授权。运行测试时关闭其他调音工具的设备连接。[样机环境和集合特征](research/nicehck-pureaural.md#hid-请求与设备读回)

## 预设和均衡器界面

```powershell
cargo test --locked -p rigpanel-platform presets::tests::official_server_supplies_pureaural_curves -- --ignored --exact
```

该用例在临时目录通过 HTTPS 获取型号配置，验证并缓存 8 套预设。手工检查「均衡器」时可使用临时 `LOCALAPPDATA` 验证官方预设刷新、切换分组、表格和滑块、标准化、本地保存和改名、取消删除及确认删除。检查未开启均衡器控制权限时「写入设备」按钮是否禁用。

## PureAural 写入验收

在独立 Windows 11 x64 测试环境使用已知固件 `0.5` 的专用设备。记下设备原值和原曲线。连接并关闭其他调音工具，由测试者授权并逐项点击「写入设备」。先选易恢复的滤波器，记录写后同一设备的读回、应用效果和人工恢复原值，再分别验证其他标量。测试设备音量及增益时使用专用的安全输出负载。用另一台同型号设备分别检查新增绑定、无歧义选择及断开后的拒绝。

PEQ 挑选一套可明确区分的预设及非零全局增益，验证全部十段、独立总增益、Flash 后断电恢复、原值恢复、中途失败和其他调节项是否受到影响。应用相同曲线会跳过发送。遇状态未知时先检查设备并重新读取，不连续重复 Flash。基础播放与采集和控制进程退出连续性各自验收。发布前记录测试条件和结论。

## H6 Air 实物只读

插好 H6 Air 随附 USB 音频盒后：

```powershell
cargo test --locked -p rigpanel-devices --test connected_h6_air -- --ignored --nocapture
cargo test --locked -p rigpanel-cli --test connected first_launch_install_inspect_remove -- --ignored --exact --nocapture
```

第二条只在临时目录写入或移除测试授权。手工 UI 验收顺序为启动 → 找到 H6 Air → 启用设备 → 检测状态 → 停用设备 → 刷新。拔掉且未启用时应从清单中隐藏。启用后拔掉仍应显示离线并允许停用。扫描失败时应显示错误提示。

已验证系统、驱动提供者、端点数见[硬件证据](research/h6-air.md)，窗口和辅助功能检查见[桌面证据](research/gpui.md)。没有改动系统默认设备，没有在这轮测试中播放或录音。单机运行不能建立整个 Windows 11 x64 版本范围的兼容保证。ARM64、Windows 10 不在当前认证范围。

## H6 Air 原定发布门槛

| 场景 | 怎么判断 |
| --- | --- |
| 干净 Windows 11 x64 | 在独立测试环境确认无 Hub、索尼服务、驱动及 APO，记录 Windows 构建、实际绑定的驱动提供者和物理连接方式。先证实系统基线可播放和采集。不要为测试改动在用游戏机的驱动。 |
| 断开与恢复 | 覆盖冷启动、拔插、睡眠/唤醒、默认声卡不是 H6 Air、两只相同音频盒；不串设备、不改默认路由、不自动写回过期设置。 |
| 控制进程消失 | 已有游戏播放不通过面板；分别退出 UI、使插件超时/崩溃。比较独立声源的连续性和输入输出归属。自动化的进程回收不代替连续播放实测。 |
| 稳定性与“无感” | 用同一负载对比有/无 RigPanel，记录空闲 CPU、内存、音频中断及控制延迟；至少一次连续游戏/语音双工长测。每次结果记录测量时长和设备/系统版本，不写“永不掉音”。 |
| 效果与回滚 | 未启用时与基线一致；切换、损坏配置、工作进程异常时可旁路。若引入实时音效组件，在干净镜像验证失败回滚，无需重启 Windows Audio 才能撤销。 |

再次断声时，先记录发生时间、所用端点，以及另一个已知能响的输出是否也无声。经用户选择才做播放/录音或导出诊断。枚举成功不是断声根因证据，不自动重启音频服务或尝试修复其它声卡。
