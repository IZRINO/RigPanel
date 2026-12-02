# Luau API 与沙箱

插件入口只在受监督的 worker 内执行。编辑器可载入 `docs/rigpanel.d.luau` 获取宿主 API 的类型提示。[Wiki 首页](Home) · [第一个插件](Quickstart-First-Plugin) · [Luau 类型声明][types]

## 模块导出

入口脚本返回无元表的模块表。下列键区分大小写，必须用这些原名直接放在表里。必选键缺失，或任一已提供的回调不是函数，模块加载会失败。只读插件也要导出 `encode`，可以对不支持的操作调用 `rigpanel.err("unsupported_operation")`。[运行时][runtime] · [Luau 类型声明][types]

| 导出和签名 | 必须 | 调用约定 |
| --- | --- | --- |
| `inspect(hid) → string` | 否 | 固定检查只读 `device.firmware_version`，清单须有该能力的读取声明。省略时改用 `read(hid, "device.firmware_version")`。 |
| `check_write_support(hid) → string?` | 否 | 提供此回调时须声明固件读取。可返回兼容的固件版本或 `nil`，发现固件不兼容用 `rigpanel.err("unsupported_firmware")`。传输层独立核对兼容性，成功结果在此次适配器会话内复用。 |
| `read(hid, capability) → (RigPanelValue, RigPanelReadContext?)` | 是 | `capability` 为清单中已声明的标准能力 ID。第一项返回该能力的标准值，第二项可附比较标记。值或标记的形状不合约会产生 `InvalidResponse`。 |
| `encode(capability, value, context?) → { buffer }` | 是 | 将同一能力的标准设置预编码为 `1–32` 帧。使用无元表、从 `1` 起连续且没有额外键的数组。此回调执行时没有活动 HID 句柄。非法的帧、数组或未经策略许可的写入会被拒绝。 |
| `write(hid, capability, value, frames) → ()` | 否 | 按数组顺序调用 `hid.send`，每帧恰好一次。`frames` 的表被冻结，元素是缓冲区副本，发送时仍逐字节核对。省略 `write` 时由宿主按序发送。宿主负责写后读回。 |

HID 方法使用点调用，如 `hid.query(request, matches)`。`encode` 和 `write` 接收 `RigPanelSettingValue`，即布尔值、整数、枚举键或 PEQ 曲线。`read` 的 `RigPanelValue` 还包含固件文本和电量记录。普通脚本异常按阶段映射，模块加载通常为 `InvalidDescriptor`，检查或读取为 `InvalidResponse`，编码或提交为 `UnsafeWrite`。已知的类型化错误会保留，超时及 VM 内存错误也有独立映射。[Luau 类型声明][types] · [适配器][adapter] · [运行时][runtime]

### 标准值

| 清单 `type` | Luau 形状 |
| --- | --- |
| `bool` | `boolean`。 |
| `integer` | 精确整数，在 `−(2^53−1)` 到 `2^53−1` 内，并满足清单和标准能力的单位、范围及步进。 |
| `choice` | 清单 `values` 中的标准字符串键，例如 `low`、`medium`、`high`。 |
| `firmware_version` | 一个或多个非空 ASCII 数字段，以点分隔。最多 32 字节，保留读到的文本，例如 `"0.10"`。 |
| `peq` | `{ bands = …, preamp_db = … }`。`bands` 有十段，每段恰有 `frequency_hz`、`gain_cdb`、`q_centi` 三个整数键。`preamp_db` 为 `−12..8` 的整数。 |
| `battery_status` | `{ percent = …, charging = … }`，`percent` 是 `0..100` 的整数，`charging` 是布尔值。 |

记录只接受列出的键，记录及数组均须无元表。适配器按能力描述验证返回值，文本先经过 UTF-8 和 128 字节长度检查，再应用能力本身的约束。[清单与打包](Manifest-and-Packaging) · [运行时][runtime] · [适配器][adapter] · [标准值校验][schema] · [PEQ 标准值][settings]

### 读回比较标记

`read` 的第二项可缺省或为 `nil`，也可为 `0..2^53−1` 的整数，或恰好 8 字节的小端 `u64` 缓冲区。宿主通过 `read_context` 取得 `Option<u64>` 供比较，整数和缓冲区只要数值相同就相等。`encode` 收到的是同一能力最近一次成功读回的标记，保留该次读回的 Luau 表示形式。一次读取开始时会清除该能力的旧标记。当前已核验的 PureAural 外部策略只接受 `nil`。[运行时][runtime] · [适配器][adapter] · [已核验传输][verified-transport]

宿主比较会话读数和写前快照的标记，再由提交 worker 复读标准值和标记，与快照核对。写前预检先为原值编码，再为目标值编码，因此两者都须能稳定编码。确认已经是目标值时可以返回 `AlreadySet`。实际提交前再次核对包、授权和绑定。进入发送阶段会消耗预检结果及此次读数，同一能力再次编码前要先读回。[设置控制][controls] · [适配器][adapter]

同一会话写后读回须同时匹配目标值和原来的标记，才会返回 `Applied`。标记应描述写入前后应保持一致的上下文。结果不明时会返回 `Unconfirmed` 并使当前绑定失效，先重新绑定并读取设备，再决定下一次写入。宿主不自动重放或恢复这次提交。[设置控制][controls] · [架构][architecture]

## HID 调用

`rigpanel.hid` 转发到当前回调的 HID 句柄，与传给回调的 `hid` 使用相同的权限和目标。句柄只在本次回调期间有效。`inspect`、`check_write_support`、`read` 以及可选的 `write` 可按策略查询。模块加载和 `encode` 阶段没有活动句柄，保存旧句柄也无法延长权限。宿主拥有物理绑定，并在 I/O 前后检查时限和目标。[运行时][runtime] · [适配器][adapter] · [Windows HID 会话][windows-hid]

| 调用 | 报告约定 |
| --- | --- |
| `hid.query(request: buffer, matches: (buffer) → boolean) → buffer` | 在指定集合发送输出报告并等待匹配的输入。输入 ID 不符会跳过，ID 相同但长度不等于 `input_bytes` 会失败。匹配函数只检查候选报告，返回 `true` 接受、`false` 继续等待。在其中再次调用 HID 会被拒绝，回调异常或返回非布尔值会终止查询。 |
| `hid.send(request: buffer) → ()` | 仅在预检后的 `write` 可用。缓冲区必须逐字节等于下一帧，禁止缺帧、重复、改字节和调换顺序。 |

两个调用的输出报告长度均为 `1..output_bytes`，首字节（缓冲区偏移 `0`）是 `output_report_id`。输入报告首字节是 `input_report_id`。清单的 `input_bytes`、`output_bytes` 各限 `1..4096`，包含报告 ID。Windows 传输会将短输出补零至声明长度，离线夹具比较插件提交的原始字节。查询也会发输出，在线由可信策略按当前能力核准请求。[HID 清单字段][manifest] · [运行时][runtime] · [Windows HID 会话][windows-hid] · [传输及夹具][transport]

## 错误与 DSP

`rigpanel.err(code: RigPanelErrorCode) → never` 中止当前调用。只识别下列字符串。其他字符串、非字符串参数和普通 `error(...)` 引发一般脚本错误，由当前阶段映射。`PermissionDenied`、`TimedOut` 等由宿主判定。[Luau 类型声明][types] · [运行时][runtime]

| 错误码 | 适用情况 |
| --- | --- |
| `constraint_violation` | 参数或设置超出已声明的约束。 |
| `invalid_response` | 设备回包形状、内容或解码结果无效。 |
| `unsupported_capability` | 适配器不支持请求的标准能力。 |
| `unsupported_firmware` | 固件版本不支持当前操作。 |
| `unsupported_operation` | 已知能力不支持请求的操作，例如只读能力无法编码写入。 |
| `unsafe_write` | 无法安全生成或按约定提交报文。 |

`rigpanel.dsp.peaking_biquad_q2_30(band: RigPanelEqBand, sample_rate_hz: number) → { number }` 计算一段峰值滤波器。`band` 的三个整数键分别是 `frequency_hz`（`20..20000` Hz）、`gain_cdb`（`−1200..1200`，单位 `0.01 dB`）和 `q_centi`（`20..1200`，单位 `0.01`）。采样率是无符号 32 位整数并严格大于该中心频率的两倍。参数形状或范围错误产生 `ConstraintViolation`。[Luau 类型声明][types] · [运行时][runtime] · [DSP 实现][settings]

返回从 `1` 开始的五个有符号 32 位 Q2.30 整数，依次为 `b0, b1, b2, -a1, -a2`。归一化系数乘 `2^30` 后取最近整数，恰好一半时向正无穷舍入。溢出或量化后极点落在单位圆上或圆外产生 `UnsafeWrite`。协议报文的字节顺序、全局增益和发送序列由适配器负责。[DSP 实现][settings]

## 沙箱与时间预算

模块以 Luau 文本加载。全局环境、标准库表、`rigpanel`、`rigpanel.dsp`、`rigpanel.hid` 和活动的 `hid` 表均只读。脚本可使用局部状态。可用标准库为 `bit32`、`buffer`、`math`、`string`、`table`、`utf8`。基础全局白名单为 `_G`、`_VERSION`、`assert`、`error`、`getmetatable`、`ipairs`、`next`、`pairs`、`rawequal`、`rawget`、`rawlen`、`rawset`、`select`、`setmetatable`、`tonumber`、`tostring`、`type`、`typeof`、`unpack`，外加宿主提供的 `rigpanel`。[运行时][runtime] · [沙箱回归测试][runtime-tests]

沙箱移除了 `require`、`package`、`io`、`os`、`debug`、`loadstring`、`loadfile`、`dofile`、`getfenv`、`setfenv`、`pcall`、`xpcall`、`coroutine` 和 `print` 等全局，脚本也无文件、网络、环境变量、进程、设备枚举或音频接口。外部和离线路由在读取正文前核对 Windows Job Object 的单进程上限及关闭 Job 和未处理异常的退出规则，宿主保留 Job 句柄负责回收。[运行时][runtime] · [沙箱回归测试][runtime-tests] · [worker 监督][host]

| 范围 | 上限 |
| --- | --- |
| 每个 Luau VM 的堆 | **16 MiB**。 |
| 单次外部设备 worker | **3400 ms**，重核验、打开设备、模块初始化、批量或单次回调和 HID I/O 共用同一截止时刻。 |
| 单次离线 worker 评估 | **3400 ms**，解析包和夹具、初始化模块及所有用例共用。每个用例和固件检查的独立 VM 也受共同期限约束。 |
| 单次实际 Windows HID 查询或发送 | **650 ms** 或当前会话余量，取较小者。查询先清理已排队的输入，超过 32 份即超时。清理、发送和等待回复共用这段时间。 |
| 宿主监督 | 设备调用每次派发 **4 秒**。离线调用含上传 **8 秒**。失败后最多额外等 **1 秒**确认进程退出，未确认时返回 `CleanupPending`。 |

宿主通过 Luau 中断和 API 边界检查截止时刻。超时产生 `TimedOut`，VM 内存超限产生 `ResponseTooLarge`。设备 IPC 请求及全部 IPC 回复正文各限 32 KiB，离线 IPC 上传正文另限 5 MiB。[运行时][runtime] · [worker 监督][host] · [离线 worker][offline] · [Windows HID 会话][windows-hid]

## 离线和在线范围

`plugin check` 在 `RGP0` 离线 worker 检查清单、源码和模块导出。`plugin test` 用假 HID 按夹具顺序测试读回、预编码、写入和写后比较，也可验证固件检查与非法输入。测试结论限于夹具的报文和标准值。[测试与排错](Testing-and-Troubleshooting) · [离线 worker][offline] · [传输及夹具][transport] · [仓库示例][example]

实机 `RGP1` 检查、`RGP2` 设置要求宿主找到唯一适用的 Rust 策略并唯一绑定目标集合。当前策略覆盖 PureAural `3302:4322` 的固件版本、设备音量和输出增益，固件 `0.5` 才支持在该外部路径写音量和输出增益。策略核对完整请求字节，接受相符的零补齐，并独立解码回复与校验写入。其他型号或能力可以先静态声明和做离线测试。社区直通仍在规划中。[策略选择][registry] · [已核验传输][verified-transport] · [PureAural 策略][pureaural-policy] · [直通架构决策][direct-hid]

[types]: https://github.com/IZRINO/RigPanel/blob/main/docs/rigpanel.d.luau
[runtime]: https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/runtime.rs
[adapter]: https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/adapter.rs
[transport]: https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/transport.rs
[runtime-tests]: https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/tests/runtime.rs
[schema]: https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/schema.rs
[settings]: https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs
[manifest]: https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs
[host]: https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-host/README.md
[windows-hid]: https://github.com/IZRINO/RigPanel/blob/main/crates/devices/src/windows/hid.rs
[controls]: https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/controls.rs
[registry]: https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/registry.rs
[verified-transport]: https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/external.rs
[pureaural-policy]: https://github.com/IZRINO/RigPanel/blob/main/plugins/nicehck-pureaural/src/shareable.rs
[offline]: https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs
[example]: https://github.com/IZRINO/RigPanel/blob/main/plugins/examples/pureaural-demo.rgp.luau
[architecture]: https://github.com/IZRINO/RigPanel/blob/main/docs/architecture.md
[direct-hid]: https://github.com/IZRINO/RigPanel/blob/main/docs/adr/0006-scoped-direct-hid-for-luau-plugins.md
