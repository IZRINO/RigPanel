# Sony INZONE H6 Air：首期识别与证据

**结论：可以识别这款 USB 音频盒，并只读列出归属于该盒的 Windows 播放、采集端点数。** 这不证明模拟插头里一定插着原装耳机，不证明声音正常，也不代表已经替代 INZONE Hub 或修复断声。

需求取舍与交付标准见[一期产品验收边界](../phase-one.md)。

## 真机观察

2026-11-26，Windows 11 x64，26H2 build 26300.9711，非提升权限。下表由本机 PnP 硬件标识及父子关系得到；VID/PID 是产品级标识，**不是**索尼公布的全系列或全批次兼容表。只记录与结论有关的字段，不收集序列号、实例路径、端点 GUID、用户信息或事件日志。

| 层 | 当时观察到的结果 | 在 RigPanel 中的含义 |
| --- | --- | --- |
| 物理 USB 盒 | `USB\VID_054C&PID_0FC0` | 一个可匹配插件的物理设备；按照清单精确匹配 VID/PID |
| 音频功能 | 同一盒的 `MI_00`，MEDIA 设备名称为 `INZONE H6 Air` | 该复合设备的一个功能，不单列一台设备 |
| HID 功能 | 同一盒的 `MI_03`，HIDClass | 不另列，不打开 HID 句柄，不推断其命令集 |
| 端点 | 播放 1、采集 1；两个端点的父节点都是该盒的 `MI_00` | 只读的**已枚举端点数**，不是音量、静音、默认输出或声流状态 |

在根目录执行下面的手工测试可重验。它需要已经插上支持的 USB 盒并注册两类端点；普通单测不依赖实物：

```powershell
cargo test -p rigpanel-devices --test connected_h6_air -- --ignored --nocapture
```

本机输出：`H6 Air USB box: playback=1, capture=1`。机器上已安装 Sony INZONE Hub、INZONEHS 驱动和 INZONE APO；音频接口的当前驱动提供者确为 `Sony Corporation`，服务为 `INZONEHS`。本次代码没有调用索尼接口，也**不能**因此宣称已经在不安装任何索尼软件的系统上通过。未进行实际热拔插、休眠恢复、断声复现、双盒插拔或跨系统版本验证；两个同型号盒子不会串认端点的逻辑有离线用例。

## 如何认，如何不认

- 索尼说明：4 极 CTIA 模拟线插入随附 USB Type-C 音频盒，电脑通过 USB 连接；Windows 的输入、输出设备均可叫 `INZONE H6 Air`。[索尼：连接电脑或 PS5](https://helpguide.sony.net/mdr/2990/v1/zh-cn/contents/G006_Connecting_to_a_computer_or_PlayStation5.html)。**友好名称不作为匹配条件**。如果只接了主板的 3.5 mm 插孔，或者遇到名称相似但硬件 ID 不同的 USB 盒，本版不推荐插件。
- Windows 为整只 USB 复合设备和各个 `MI_XX` 接口分配不同标识。[Microsoft：标准 USB 标识](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/standard-usb-identifiers)。实现用 [GUID_DEVINTERFACE_USB_DEVICE](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/guid-devinterface-usb-device) 和 [SetupDiGetClassDevsW](https://learn.microsoft.com/en-us/windows/win32/api/setupapi/nf-setupapi-setupdigetclassdevsw) 枚举当前存在的物理设备，在 [SPDRP_HARDWAREID](https://learn.microsoft.com/en-us/windows/win32/api/setupapi/nf-setupapi-setupdigetdeviceregistrypropertyw) 列表中寻找完整的 `USB\VID_xxxx&PID_xxxx`；不按前缀、厂商名、兼容类或实例路径猜测型号。没有可靠标识就不匹配。
- 两步的权限与成本不同：`connected_usb` 给启动时的推荐流程使用，只检查物理 USB 节点；安装后插件的 `discover` 才查这些型号对应的音频端点。两者共用同一个 USB 匹配实现，不各自猜测。
- 播放/采集分别来自 Windows SDK `mmdeviceapi.h` 定义的 `DEVINTERFACE_AUDIO_RENDER` 和 `DEVINTERFACE_AUDIO_CAPTURE`。使用 [CM_Get_Parent](https://learn.microsoft.com/en-us/windows/win32/api/cfgmgr32/nf-cfgmgr32-cm_get_parent) 向上走到最近的物理 USB 设备；只有**同一次扫描中同一物理节点**的端点才计入，不按 VID/PID 把两只盒子合并。遇到另一只物理 USB 设备就停止，在图中查不到归属或枚举失败时不回退系统默认设备。无法取得完整端点快照时显示“未知”，不同于查完后确实有 0 个。
- Windows 的适配器、音频端点和实际插头不同，能否感知插头要看硬件的 jack-presence detection。[Microsoft：Audio Endpoint Devices](https://learn.microsoft.com/en-us/windows/win32/coreaudio/audio-endpoint-devices)。当前插件不判断模拟插头、麦克风杆、游戏声路或用户是否听得到，也不把端点数量当作健康检查。

## 原厂调节项目：已知与未知

| 项目 | H6 Air 专属资料明确写明 | 未从这些资料核实 |
| --- | --- | --- |
| EQ | 支持选择和自定义；[索尼 H6 Air 音质页](https://www.sony.co.uk/gaming-gear/products/inzone-h6-air/feature1)点名一个原厂预设 **`RPG/Adventure`**，与 PlayStation Studios 声音设计师共同开发。 | 原厂预设总数、其余名称、各频段中心频率与增益、实际处理参数。一个实名预设不等于总共只有一个；同名也不等于复现原曲线。 |
| 动态范围 | [本型号英文帮助指南](https://helpguide.sony.net/mdr/2990/v1/en/contents/G008_What_you_can_do_with_INZONE_Hub.html)列出 **Adjusting the dynamic range (dynamic range control)**。 | 是连续量还是离散档、档数/档名、默认值、阈值和处理曲线均未列出。 |
| 麦克风 | 同一份指南明确列出**麦克风音量、侧音音量、麦克风测试、自动增益控制（保持输入音量恒定）**。耳机另有[物理麦克风开关](https://helpguide.sony.net/mdr/2990/v1/en/contents/G007_What_you_can_do_while_connected_to_a_game_console.html)：按入启用，弹出关闭。 | 音量范围、步进、默认值、AGC 算法、软件是否能感知或反向控制物理按键，以及在没有索尼组件时哪些可用，均未核实。 |

这是原厂产品能力的证据，不是 RigPanel 已实现的功能清单。验收前不要借用 H5/H9 等机型的预设名或动态范围档位来补空白。

## 下一阶段的准入条件

- **第一期最终验收：零索尼软件**。使用未装 INZONE Hub、后台服务、厂商音频驱动或 APO 的干净 Windows 11 x64，在系统自带 USB 音频路径下逐项验证设备识别、双向端点绑定、播放与采集、拔插恢复和插件进程退出时的游戏声音连续性。并记录实际驱动提供者，防止 Windows Update 自动下发厂商组件造成误判。本轮不卸载这台在用电脑上的组件代替干净环境验证。
- **为什么值得试系统自带驱动**：本机 `MI_00` 报告了兼容 ID `USB\Class_01&SubClass_01&Prot_00`。微软的 [USB Audio Class 系统驱动说明](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/usb-audio-class-system-driver--usbaudio-sys-)表明符合 USB Audio 规范的设备可以由系统驱动支持。兼容 ID 本身不能证明 H6 Air 的所有描述符、声道、采样率及功能都受支持。
- **音量及静音**：先验证每个目标 Core Audio 端点与同一个 USB 盒的映射；读写要分开授权，写入还须覆盖拔插、设备消失、多个同型号端点与会话恢复。不接受回退到“系统默认输出”的实现。

  **系统接口依据（Microsoft Learn，非 H6 Air 实测）：** 本次会话确认播放端点归属后，用 [`IMMDeviceEnumerator::GetDevice`](https://learn.microsoft.com/en-us/windows/win32/api/mmdeviceapi/nf-mmdeviceapi-immdeviceenumerator-getdevice) 按该端点 ID 取对象，再用 [`IMMDevice::Activate`](https://learn.microsoft.com/en-us/windows/win32/api/mmdeviceapi/nf-mmdeviceapi-immdevice-activate) 激活 `IID_IAudioEndpointVolume`；找不到目标即停止，不取默认端点。用 [`GetMasterVolumeLevelScalar`](https://learn.microsoft.com/en-us/windows/win32/api/endpointvolume/nf-endpointvolume-iaudioendpointvolume-getmastervolumelevelscalar) 读端点主音量，获写授权后用 [`SetMasterVolumeLevelScalar`](https://learn.microsoft.com/en-us/windows/win32/api/endpointvolume/nf-endpointvolume-iaudioendpointvolume-setmastervolumelevelscalar) 设置，再从同一端点读回。数值为 `0.0` 至 `1.0` 的无量纲刻度，与振幅衰减非线性对应，不是 dB。静音单独用 [`SetMute`](https://learn.microsoft.com/en-us/windows/win32/api/endpointvolume/nf-endpointvolume-iaudioendpointvolume-setmute) 设置、[`GetMute`](https://learn.microsoft.com/en-us/windows/win32/api/endpointvolume/nf-endpointvolume-iaudioendpointvolume-getmute) 读回；`TRUE` 表示已静音。

- **EQ、侧音、动态范围、空间音效**：索尼将这些列为通过 USB 盒配合 Hub 使用的功能。[索尼：INZONE Hub 功能表](https://helpguide.sony.net/mdr/2990/v1/zh-cn/contents/G008_What_you_can_do_with_INZONE_Hub.html)。没有一手协议或可重复的兼容性证据前，不展示为已支持，也不能由“有 HID 接口”推断功能可写。
- **全机断声**：需要故障当时的对照（例如同一时刻不同输出是否仍能播放）。插件或界面隔离只保护 RigPanel，不可能保证厂商驱动、音效组件或 Windows 音频服务永远正常；当前代码不加载厂商 DLL、不播放或录音、不改默认路由、不安装驱动、不重启服务。
