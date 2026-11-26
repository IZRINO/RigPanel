# 测试与兼容性

## 自动化

在 Windows 的仓库根目录运行：

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked -p rigpanel-desktop -p rigpanel-cli
```

测试覆盖精确匹配、同型号不同物理设备的端点归属、推荐不授权、持久化/撤销授权，以及工作进程的正常回复、崩溃、卡死、错误协议和超量输出。宿主测试只注入自带测试进程，不诱导真实驱动崩溃。托管 Windows CI 不是用户的 Windows 11，不接耳机；含 `#[ignore]` 的实物用例不计入 CI 硬件覆盖。

## 实物只读

插好 H6 Air 随附 USB 音频盒后：

```powershell
cargo test --locked -p rigpanel-devices --test connected_h6_air -- --ignored --nocapture
cargo test --locked -p rigpanel-cli --test connected -- --ignored --nocapture
```

第二条只在临时目录写入/移除测试授权。手工 UI 验收：启动 → 找到待安装的 H6 Air → 安装 → 读取状态 → 移除 → 刷新。拔掉且未授权时应是空清单；已选装后拔掉应是可移除的离线行；枚举出错要显示错误而不是假装没有设备。

已验证系统、驱动提供者、端点数见[硬件证据](research/h6-air.md)，窗口和辅助功能检查见[桌面证据](research/gpui.md)。没有改动系统默认设备，没有在这轮测试中播放或录音。单机运行不能建立整个 Windows 11 x64 版本范围的兼容保证。ARM64、Windows 10 不在当前认证范围。

## 第一期发布门槛（不是本轮通过项）

| 场景 | 怎么判断 |
| --- | --- |
| 干净 Windows 11 x64 | 在独立测试环境确认无 Hub、索尼服务、驱动及 APO，记录 Windows 构建、实际绑定的驱动提供者和物理连接方式。先证实系统基线可播放和采集。不要为测试改动在用游戏机的驱动。 |
| 断开与恢复 | 覆盖冷启动、拔插、睡眠/唤醒、默认声卡不是 H6 Air、两只相同音频盒；不串设备、不改默认路由、不自动写回过期设置。 |
| 控制进程消失 | 已有游戏播放不通过面板；分别退出 UI、使插件超时/崩溃。比较独立声源的连续性和输入输出归属。自动化的进程回收不代替连续播放实测。 |
| 稳定性与“无感” | 用同一负载对比有/无 RigPanel，记录空闲 CPU、内存、音频中断及控制延迟；至少一次连续游戏/语音双工长测。每次结果记录测量时长和设备/系统版本，不写“永不掉音”。 |
| 效果与回滚 | 未启用时与基线一致；切换、损坏配置、工作进程异常时可旁路。若引入实时音效组件，在干净镜像验证失败回滚，无需重启 Windows Audio 才能撤销。 |

再次断声时，先记录发生时间、所用端点，以及另一个已知能响的输出是否也无声。经用户选择才做播放/录音或导出诊断。枚举成功不是断声根因证据，不自动重启音频服务或尝试修复其它声卡。
