# 测试与故障排查

在 Windows 11 x64 上用 `plugin check` 检查最终分发包，再用 `plugin test` 验证标准值和合成 HID 报文。两条命令使用离线 RGP0 工作进程，直接读取指定包，在设备离线、包尚未导入或授权时也能运行。完整示例见入门页。[第一个夹具](Quickstart-First-Plugin#编写夹具) · [离线路由](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L30-L58)

## CLI 命令与授权

安装版可在安装目录中用 PowerShell 执行 `.\rigpanel-cli.exe`。从仓库根目录开发时可改用前缀 `cargo run --locked -p rigpanel-cli --`。把下表参数接到任一前缀之后，带空格的路径加引号。无参数、`--help` 或 `-h` 显示用法。[CLI 参数定义](https://github.com/IZRINO/RigPanel/blob/main/crates/cli/src/main.rs#L7-L125)

| 参数 | 用途与前置条件 |
| --- | --- |
| `plugin check <包路径>` | 校验 `.rgp.luau` 或 `.rgp` 的格式、清单和 Luau 模块初始化。通过时输出 `plugin_id`、`content_sha256` 和声明能力。 |
| `plugin test <包路径> --fixture <JSON 路径>` | 在假 HID 会话运行各项用例，逐项输出通过或失败。任一用例失败时退出码非零。 |
| `scan` | 枚举 Windows 设备并列出静态校验通过的本地插件及在线、授权状态。外部条目还显示 `content_sha256`、声明能力和固定检查可用性，设备离线时仍可列出。 |
| `install <插件 ID>` | 为随附插件启用固定检查授权。首次启用需要连接匹配设备。 |
| `install <插件 ID> --sha256 <内容指纹>` | 为当前用户的指定外部包授予 `inspect`。使用从 `scan` 核对过的 `content_sha256`，即 64 个小写十六进制字符。首次启用需要宿主支持该包至少一项实机操作，且有匹配设备在线。 |
| `inspect <插件 ID>` | 使用有效的 `inspect` 授权运行固定检查。外部插件需支持固件检查，并能绑定唯一的已核验 HID 目标。 |
| `grant-read <插件 ID>` | 为已启用且支持设置读取的当前版本单独授予 `read`。授予阶段只处理权限，实际绑定在读取时发生。 |
| `settings <插件 ID>` | 使用 `read` 权限读取当前设备上宿主支持的设置。CLI 逐项输出，部分读取失败时返回非零退出码。 |
| `remove <插件 ID>` | 撤销检查和设置权限，设备离线时也可执行。接受随附插件、可识别的外部包或有授权记录的外部 ID。 |

存放包（stage）用桌面「插件管理」导入，或把普通 `.rgp.luau` / `.rgp` 文件放入 `%LOCALAPPDATA%\RigPanel\plugins\`，再运行 `scan`。授权（authorize）用表中的 `install` 与 `grant-read`。命令输出里的「已安装」表示当前版本持有固定检查授权。要删除包文件，可使用桌面「插件管理」的删除操作，该操作先撤销授权再删文件。桌面的撤销设置权限操作仅涉及 `read`、`adjust` 和 `onboard`。真实写入从桌面确认对应权限后发起。[CLI 离线命令](https://github.com/IZRINO/RigPanel/blob/main/crates/cli/src/plugin.rs#L5-L39) · [发现和授权](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/lib.rs#L444-L695) · [读取权限](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/controls.rs#L544-L601) · [导入、删除和撤权](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management.rs#L473-L649)

更改一行注释、换行或重新打包造成字节变化时，重新检查、扫描并核对新指纹，再授予需要的权限。`install --sha256` 接收由 `check` 或 `scan` 输出的 `content_sha256`，这个指纹覆盖清单、脚本、资源及分发包原始字节。[包指纹计算](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L415-L480) · [授权身份校验](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/external.rs#L137-L152) · [清单与打包](Manifest-and-Packaging)

## 夹具格式

夹具是最大 512 KiB 的普通 UTF-8 JSON 文件。顶层、用例、报文交换及 PEQ 结构都按各自字段校验，多余字段会报错。每个清单能力写一个用例。额外能力、重复能力 ID 或错误版本会使整个夹具无效，缺失的能力会逐项报「夹具，`InvalidDescriptor`」。运行和汇报顺序取自清单里的能力顺序。[文件与 JSON 结构](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L21-L24) · [夹具解析与覆盖校验](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L61-L89) · [用例定义](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L190-L255) · [用例派发](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L301-L335)

| JSON 字段 | 类型与规则 |
| --- | --- |
| `version` | 必填整数，当前为 `1`。 |
| `cases` | 必填数组，覆盖清单全部能力。 |
| `cases[].capability` | 必填字符串，使用清单能力 ID，例如 `device.firmware_version`。 |
| `cases[].before` | 必填标准 `Value`，表示首次读取的期望。 |
| `cases[].write` | 可写能力必须提供不同于 `before` 的标准 `Value`。只读能力省略此字段或使用 `null`。 |
| `cases[].reject` | 可选的标准 `Value` 数组，默认为 `[]`。各项必须被值域或预编码检查以 `ConstraintViolation` 或 `UnsafeWrite` 拒绝。 |
| `cases[].exchanges` | 必填的有序交换数组。纯计算读取可用 `[]`。 |
| `cases[].inspect_exchanges` | 仅用于固件能力的可选交换数组。省略或填 `null` 时复制 `exchanges`，显式 `[]` 则使用空序列。 |
| `exchanges[].query` / `inspect_exchanges[].query` | `{"query":{"request":"4b01","replies":["4b0100"]}}` 表示一次查询和按顺序投递的候选输入。`request` 与 `replies` 必填。 |
| `exchanges[].send` | `{"send":{"request":"4b0201"}}` 表示一次发送，`request` 必填。只在写回调或宿主发送预编码帧时安排这类交换。固件检查只可查询，`inspect_exchanges` 中的 `send` 无法消费。 |

`before`、`write` 和 `reject` 中的每个值均使用单键类型标签，Luau 回调使用对应的原生值。`integer` 服从清单的最小值、最大值、步进和标准能力范围，`choice` 必须匹配清单中的选项。[标准值和验证](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/schema.rs#L54-L112) · [清单能力校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L285-L313) · [值域校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/schema.rs#L288-L344) · [Luau API 与沙箱](Luau-API-and-Sandbox)

| 标签 | 局部示例或子字段 |
| --- | --- |
| `bool` | `{"bool":false}`，例如设备静音。 |
| `integer` | `{"integer":20}`，JSON 有符号整数，例如设备音量。 |
| `choice` | `{"choice":"low"}`，例如输出增益。 |
| `firmware_version` | `{"firmware_version":"0.10"}`，保留原始数字字段，最多 32 字节。使用 ASCII 数字，多个字段以点连接，每段至少一位。 |
| `peq` | 对象包含 `preamp_db`（−12 至 8 的整数 dB）及 `bands`（恰好十项）。每段包含 `frequency_hz`（20–20,000）、`gain_cdb`（−1200 至 1200，百分之一 dB）、`q_centi`（20–1200，Q 值的百分之一）。 |
| `record` | 对象内每个字段仍带类型标签。例如 `power.battery` 用 `{"record":{"percent":{"integer":70},"charging":{"bool":false}}}`，整数百分比为 0–100，记录键须唯一。 |
| `list` | `{"list":[{"integer":1}]}` 可解析为标准 `Value`，在当前外部能力的夹具中可作为错类型的 `reject`。 |

`request` 与 `replies` 的每项均为成对十六进制数字，接受大小写，省略 `0x` 和空格。输出从 `output_report_id` 开始，长度为 1 至 `output_bytes` 字节。夹具精确匹配脚本递交的字节，Windows 补零发生在真机传输层。有效输入从 `input_report_id` 开始，长度恰为 `input_bytes`。一次查询选取第一个被匹配函数接受的回复，该交换内的其余候选随本次查询丢弃。[十六进制解析](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L209-L255) · [假 HID 匹配](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/transport.rs#L84-L145) · [报告边界](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/runtime.rs#L272-L329) · [Windows 补零规则](https://github.com/IZRINO/RigPanel/blob/main/docs/plugin-development.md#L189)

## 用例顺序和故障复现

每项能力初始化自己的 Luau 模块和假 HID 会话。成功读取要完全匹配 `before`。随后依次检查 `reject`，其中符合值域的可写值还会进入预编码。可写用例先对原值与目标值各调用一次 `encode` 做检查，再分别调用一次以准备写入。插件导出 `check_write_support(hid)` 时，在准备原值期间首次调用它，成功后在本会话内复用检查结果。此回调要求清单声明 `device.firmware_version` 可读，回调涉及的查询放在该可写用例的 `exchanges` 中。[用例执行顺序](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L340-L398) · [写入准备](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/adapter.rs#L220-L275) · [回调名称](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/runtime.rs#L60-L73)

准备后的写入只发送目标值。`encode` 需生成 1–32 帧，写回调发送的帧须与预编码结果按序相同，每帧恰好一次。写入后再次读同一能力，返回的标准设置值须等于 `write`，比较标记也须与首次读取一致。最后检查预期交换已全部消费且没有发生未预期的 I/O。原值的预编码是可写性检查，夹具的成功路径到写后读回结束。[写入与读回检查](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L384-L411) · [写回调](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/adapter.rs#L257-L316) · [帧边界](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/runtime.rs#L331-L355) · [帧数上限](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/runtime.rs#L391-L412)

固件用例先运行 `read`，再用独立的 Luau VM 和假 HID 序列运行 `inspect`。省略 Luau 的 `inspect` 导出会回退到 `read`。固定检查须产生一个无选择子的已知固件观察，值等于 `before`，并消费该会话的全部交换。仓库示例包含先过滤一帧无关回复再读到固件，以及音量和增益的「读初值 → 查询固件兼容性 → 发送目标值 → 写后读取」。[固件检查](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L360-L368) · [独立观察校验](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L409-L433) · [读取回退](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/adapter.rs#L56-L88) · [仓库示例夹具](https://github.com/IZRINO/RigPanel/blob/main/plugins/examples/pureaural-demo.fixture.json)

| 场景 | 写法和期望 |
| --- | --- |
| 查询超时 | 使用 `replies: []`，或只提供错误报告 ID、匹配函数判为 `false` 的候选。假传输立即产生 `TimedOut`。在发送后的查询使用空回复可复现「读回，`TimedOut`」。 |
| 回复格式错误 | 给出报告 ID 正确但长度错误的候选，期望 `InvalidResponse`。匹配函数返回非布尔值也会得到 `InvalidResponse`。 |
| 顺序、类型或字节错 | 改动预期 `request`、交换类型或顺序，期望当前操作失败。若所有回调成功但还剩交换，失败阶段是「报文交换」，固件检查的未消费交换归入「固件检查」。 |
| 读回错误 | 返回合法但与 `before` 或 `write` 不同的值，或在写后返回不同的比较标记，期望 `ReadbackMismatch`。 |
| 沙箱资源耗尽 | 用独立测试包里的超时回调或超过堆限制的分配，验证 `TimedOut` 或 `ResponseTooLarge`，并核对失败阶段。 |

`reject` 仅断言值域和预编码边界。其他故障用独立夹具或专用测试包，在外部断言 CLI 非零退出、失败能力、阶段和错误码。所有用例连同固件 `inspect` 共用 worker 内 3400 ms 截止时间，单次 Luau VM 堆上限为 16 MiB，宿主另有 8 秒离线监督预算。某个用例耗尽共享期限后，后续用例也可能超时。[报告筛选与超时](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/transport.rs#L102-L145) · [错误和期限映射](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/runtime.rs#L272-L389) · [共享预算与错误阶段](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L125-L152) · [执行限额](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/lib.rs#L13) · [CLI 故障断言示例](https://github.com/IZRINO/RigPanel/blob/main/crates/cli/tests/plugin.rs)

假 HID 使用固定绑定，传输层的 `send` 匹配预期字节时返回成功。拔插、睡眠和唤醒、多机归属、Windows HID I/O 与发送超时、宿主提交结果、会话授权、真实固件策略和音频效果适用宿主集成测试或独立实机验收。真实外部操作目前限 PureAural `3302:4322` 的已核验控制集合、固件读取、设备音量和输出增益。返回值须符合 Rust 独立解码结果，比较标记须省略，写入还要求已核验的 `0.5` 固件及 Rust 策略认可的报文。其他型号和能力可先做静态发现和离线验证。[假传输策略](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/transport.rs#L117-L172) · [实机策略](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/external.rs#L295-L403) · [实物测试指南](https://github.com/IZRINO/RigPanel/blob/main/docs/testing.md#L71-L78)

## 按错误排查

`plugin test` 的单项失败会显示阶段和 `CapabilityError`，例如「读取，`TimedOut`」。「夹具」「模块」先查输入或模块初始化。「读取」「固件检查」对照各自会话的首读值和剩余交换。「边界校验」「预编码」检查约束、原值、目标值、帧和兼容性查询。「写入」「读回」「报文交换」从第一次偏离的发送或查询找起。整包错误由管理层输出，`inspect` 和 `settings` 的实机错误通常由呈现层翻译为中文。[阶段定义](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L257-L298) · [CLI 输出](https://github.com/IZRINO/RigPanel/blob/main/crates/cli/src/plugin.rs#L17-L35) · [实机错误文案](https://github.com/IZRINO/RigPanel/blob/main/crates/presentation/src/lib.rs#L184-L229)

### 包加载 `LoadError`

包加载在执行 Luau 前完成。`scan` 只列出注册成功的包，查看被拒绝条目及原因请打开桌面「插件管理」。[加载错误文字](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management.rs#L108-L126) · [插件管理列表](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management.rs#L394-L471)

| 错误 | 排查 |
| --- | --- |
| `Io` / `UnsupportedFormat` / `UnsafeFile` | 检查路径、读取权限和小写扩展名。使用普通文件与目录，避开链接、目录联接和 Windows 重解析点。 |
| `PackageTooLarge` | 核对包原始字节和 ZIP 解压总量各至多 4 MiB，清单至多 64 KiB，ZIP 至多 128 条目。插件目录另有 64 个候选包及 32 MiB 的解码内容预算。 |
| `MissingManifest` / `MissingSource` | 检查单文件首行 `--[[rigpanel` 和单独的 `]]` 行，或 ZIP 根目录的 `manifest.toml` 与 `plugin.luau`。 |
| `InvalidManifest` / `InvalidSource` | 校验 UTF-8、TOML、清单版本和能力声明。脚本语法或导出失败见模块检查。 |
| `InvalidZip` / `UnsafeEntry` / `DuplicateEntry` | 使用无加密的单卷 ZIP32 和 Store 或 Deflate。核对条目清单、路径和重复名称，确认本地与中央头引用同一条目。 |
| `InvalidResourcePath` / `MissingResource` | 确认在 `.rgp` 中声明资源，路径符合对应目录和扩展名，并与包内条目的大小写一致。 |
| `DuplicatePluginId` / `ReservedPluginId` | 同 ID 多份会一起被拒绝。用桌面导入确认替换或只保留一个活动包，自建 ID 应与随附插件区分。 |

完整的打包规则和资源字段见清单页。[加载器](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs) · [清单与打包](Manifest-and-Packaging)

### 资源 `ResourceError`

离线命令检查声明的资源路径和条目存在性。桌面读取资源时预检与解码图像，并校验预设库。图像无法显示时会回退为线稿。检查清单声明、静态 PNG / WebP 文件、单边最大 2048 像素及总计最多 2,097,152 像素。平台向桌面返回 `InvalidPreset` 以报告预设库错误。[资源路径校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L425-L447) · [资源预检](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/resources.rs#L7-L60) · [桌面图像回退](https://github.com/IZRINO/RigPanel/blob/main/crates/desktop/src/panel/illustrations.rs#L158-L214) · [预设错误映射](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/package_resources.rs#L51-L70)

| 错误 | 排查 |
| --- | --- |
| `PresetFileTooLarge` / `InvalidPresetFile` / `InvalidPresetCount` | 使用至多 128 KiB 的版本 `1` JSON、正确字段和 1–64 套预设。 |
| `UnsupportedPeq` / `SampleRateMismatch` | 声明 `audio.eq.peq`，库的 `sample_rate_hz` 与清单 `eq_sample_rate_hz` 一致。 |
| `InvalidPresetText` / `DuplicatePresetName` | 名称须非空，最多 48 字符，说明最多 240 字符。去除首尾空白和控制字符，按小写比较时每个名称须唯一。 |
| `InvalidCurve` | 检查十段、总增益和每段值域，并确认每段 `2 × frequency_hz < sample_rate_hz`。 |

预设的各项校验按文件大小、结构和版本、预设数量、PEQ 能力、采样率、文字及曲线的先后顺序执行。[预设校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/resources.rs#L186-L286)

### 管理层 `ManagementError`

| 错误 | 排查 |
| --- | --- |
| `ReadFixture` / `FixtureTooLarge` / `Fixture` | 核对普通文件路径和 512 KiB 上限，再查 JSON、版本、字段、十六进制格式和能力 ID。 |
| `Package(LoadError)` / `Module(CapabilityError)` | 分别定位到包加载与 Luau 模块。模块阶段先查脚本语法、顶层代码和必须导出的 `read`、`encode`。 |
| `OfflineResponse` / `Operation(CapabilityError)` | 检查使用项目支持的 Windows CLI 和同一安装版本的工作进程。按内部错误码区分回包格式、超时、目标和运行故障。 |
| `LocalData` / `PluginDirectory` / `SavePackage` / `Grant` | 检查 `LOCALAPPDATA` 指向可访问的绝对路径，检查插件目录、授权和锁目录的预期文件类型及当前用户的读写权限。 |
| `Busy` / `Changed` | 等待当前操作完成并刷新。重新选择包并核对指纹后再导入、删除或授权。 |
| `DeletePackage` / `DeletePackageAfterRevocation` | 确认可删除的目标和文件占用情况。出现后一项时权限已经撤销，刷新桌面列表确认包文件状态。 |
| `InvalidTemplate` / `SaveTemplate` | 创建桌面模板时核对设备名、VID/PID，并检查模板和类型声明的保存路径。 |

管理层会把包错误、模块错误和工作进程失败显示为不同消息。`Operation` 中的 `TargetInvalid`、`TargetAmbiguous`、`UnsupportedCapability`、`TimedOut` 有专用中文提示。[错误映射](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management.rs#L27-L106) · [离线回复](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L42-L58)

### 能力与工作进程 `CapabilityError`

| 错误 | 排查 |
| --- | --- |
| `InvalidDescriptor` / `ConstraintViolation` | 核对声明类型、值域、步进、枚举和夹具覆盖，按失败阶段检查预期值、Luau 模块形状或预编码输入。 |
| `InvalidResponse` / `ResponseTooLarge` / `ReadbackMismatch` | 检查报告 ID、长度、回调返回结构、VM 内存和输出边界，逐项比对预期回包、标准设置值与比较标记。 |
| `PermissionDenied` / `GrantUnavailable` | 检查包与 `content_sha256` 是否仍匹配、检查和读写权限是否齐备，以及授权目录和锁是否可读写。 |
| `UnsupportedOperation` / `UnsupportedCapability` / `UnsupportedFirmware` | 核对清单操作与宿主支持。固件只读时停止写入，先读回确认。 |
| `TargetInvalid` / `TargetAmbiguous` / `EnumerationFailed` | 重新枚举并确认只连接一台目标设备，核对 HID 集合与连接状态，再建立新会话。 |
| `UnsafeWrite` / `ExternalChange` | 核对帧、比较标记和最新读取值。遇状态变化时重新读取后再决定是否提交。 |
| `Busy` / `CleanupPending` / `TimedOut` | 查清当前操作和工作进程状态。若发生在实机提交中，待原工作进程退出后先发起新的只读核查，再决定是否写入。 |
| `WorkerFailed` / `WorkerIo` / `WorkerExited` / `UnsupportedPlatform` | 使用受支持的 Windows 环境，检查运行版本和失败阶段。必要时用最小合成夹具复现工作进程问题。 |
| `SettingsStorage` / `InvalidPreset` / `DuplicatePreset` / `PresetNotFound` / `PresetSource` | 核对预设来源、本地目录权限、名称和曲线。插件包内预设优先对照上节的结构规则。 |

实机写入遇超时、读回不符或进程退出时，设备可能已经应用设置。先确保原操作结束，再用新的会话读取状态并由操作者决定下一步。[能力错误枚举](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/schema.rs#L14-L50) · [工作进程映射](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/lib.rs#L270-L282) · [实机写入生命周期](https://github.com/IZRINO/RigPanel/blob/main/docs/architecture.md#写操作生命周期)

## 离线发布检查

- 用预备发布的确切文件跑 `plugin check` 与 `plugin test`，记录插件版本、`content_sha256`、各项用例结果。至少覆盖已声明能力的成功读取、写入和读回，以及适用的边界值、错类型、错报文和超时。修改包后以新产物重跑。[项目离线测试流程](https://github.com/IZRINO/RigPanel/blob/main/docs/testing.md#L16-L27)
- 在隔离的 `LOCALAPPDATA` 中验证导入、`scan` 和同 ID 替换。带图片或预设的包用桌面确认实际渲染、曲线预览与权限状态。用独立的测试环境核对授权、撤销和版本变化后需要重新授权。[桌面合成烟测](https://github.com/IZRINO/RigPanel/blob/main/docs/testing.md#L29-L44) · [外部插件验证步骤](https://github.com/IZRINO/RigPanel/blob/main/docs/testing.md#L71-L78)
- 发布说明列出已核对的型号、连接模式、型号级 VID/PID、固件、Windows 构建、测试步骤和结果。标明实机待验证项。计划交付实机操作时，另行验证目标归属、读取、授权写回与恢复，并分别验收基础播放、采集和退出 RigPanel 后的连续性。保持独立测试环境的系统驱动、服务和默认音频路由，实机写入仅针对已核验、已授权的专用目标。[开发与证据约定](https://github.com/IZRINO/RigPanel/blob/main/AGENTS.md) · [公开证据与实机验收](https://github.com/IZRINO/RigPanel/blob/main/docs/testing.md#L71-L94)
- 公开夹具使用合成报文和数据。公开材料仅保留型号级证据，删去设备实例路径与实例串、序列号、端点 GUID、连接代次、录音、设备日志、账户路径、凭据及未获准公开的厂商数据。提交故障报告时优先附最小合成复现、命令、版本、失败阶段和错误码。[设备证据规范](https://github.com/IZRINO/RigPanel/blob/main/docs/plugin-development.md#L144-L150) · [连接代次约定](https://github.com/IZRINO/RigPanel/blob/main/docs/architecture.md#四层控制面)
