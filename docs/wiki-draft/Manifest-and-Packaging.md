# 插件清单与打包

单文件 `.rgp.luau` 把 TOML 清单和 Luau 脚本放在一起。ZIP 格式 `.rgp` 把两者分开，可附带设备图和 EQ 预设。离线命令按大小写敏感的扩展名识别这两种格式。已有插件原位替换时可保留旧文件名，安装目录扫描会优先识别包头。[格式识别](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L21-L48) · [原位替换兼容](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L247-L259)

## 单文件头与 ZIP 目录

单文件从第一个字节开始写 `--[[rigpanel`，后面接 LF 或 CRLF。用 UTF-8 无 BOM 文件，开头须紧贴包头。TOML 写在包头下一行，结束行必须恰好为 `]]`，正文紧跟在其后。加载器先剥离清单块再把正文交给 Luau。单文件须省略资源声明。[单文件解析与正文剥离](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L365-L411) · [资源声明检查](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L486-L501) · [完整单文件示例](Quickstart-First-Plugin)

ZIP 根目录要直接放 UTF-8 的 `manifest.toml` 和 `plugin.luau`。示例归档的条目如下。图片和预设目录按需添加，目录条目可以省略。[ZIP 根文件](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L402-L431) · [归档条目白名单](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L723-L749)

```text
manifest.toml
plugin.luau
assets/front.png
presets/demo.json
```

## TOML 字段

清单、`[match]`、`[hid]` 和能力项都会拒绝未知字段。两种包格式均支持清单 v1 和 v2。`schema_version = 1` 要求省略 `version`、`device_image` 和 `eq_presets`。`schema_version = 2` 要求填写 `version`，资源声明限 ZIP。可选字段省略时取空值 `None`。[清单结构和版本校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L33-L158) · [能力字段](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L195-L208) · [资源声明范围](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L486-L501)

| 顶层键 | 要求与取值 |
| --- | --- |
| `schema_version` | 必填整数，`1` 或 `2`。[版本校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L89-L135) |
| `grant_version` | 必填整数，`1–65535`，参与授权校验。能力范围扩大时递增。[范围校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L116-L135) · [版本用法](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/lib.rs#L155-L167) · [授权记录](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/external.rs#L223-L242) |
| `version` | v2 必填字符串，前后无空白，最多 128 个 UTF-8 字节且无控制字符，至少有一个非空白字符。可用 `1.0.0` 之类的版本文字。[版本与文字校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L116-L158) |
| `plugin_id` | 必填，1–80 字节，只允许 `a`–`z`、`0`–`9`、`.`、`_`、`-`。首尾不能是点，首个点前不能为 `con`、`prn`、`aux`、`nul`、`com0`–`com9` 或 `lpt0`–`lpt9`。随附插件 ID 保留，安装目录内同 ID 的多个外部包会一并被拒绝。[ID 校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L12-L31) · [重复和保留 ID](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L330-L356) |
| `device`、`short_name` | 必填字符串，分别为设备名和短名。各最多 128 个 UTF-8 字节，至少有一个非空白字符且无控制字符。[名称校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L125-L158) |
| `category` | 必填，`dac_amp`、`audio_box`、`mouse`、`keyboard`。[设备类别](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/lib.rs#L123-L131) |
| `power_source` | 必填，`wired_only` 或 `battery`。声明 `power.battery` 时须为 `battery`。[供电枚举](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/lib.rs#L133-L138) · [电量约束](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L138-L151) |
| `match` | 必填表，写作 `[match]`。`vid` 为 `1–65535`，`pid` 为 `0–65535`。`connection` 只接受 `usb`、`usb_type_c`、`usb_type_c_audio_box`。[匹配字段](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L33-L48) · [VID 校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L125-L135) · [连接枚举](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/lib.rs#L114-L121) |
| `hid` | 必填表，写作 `[hid]`。`interface`、`input_report_id`、`output_report_id` 为 `0–255`。`usage_page`、`usage` 为 `1–65535`。`input_bytes`、`output_bytes` 为 `1–4096`，声明报告总长度，报告的第一字节为 ID。[HID 字段与校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L50-L87) · [报告格式](https://github.com/IZRINO/RigPanel/blob/main/docs/rigpanel.d.luau#L32-L37) |
| `eq_sample_rate_hz` | 可选整数 `1–4294967295`，单位 Hz。声明预设库时必须填写并与库内采样率相等。[采样率字段](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L101-L135) · [预设采样率校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/resources.rs#L232-L255) |
| `device_image`、`eq_presets` | v2 ZIP 中可选的字符串，值为下文规定的归档内路径。省略时分别无插件设备图、无插件附带预设。[资源选取](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L123-L146) · [路径校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L486-L501) |
| `capabilities` | 必填，1–9 项，ID 不可重复。可写 `[[capabilities]]` 数组表或顶层 `capabilities = [...]`。[数量与唯一性](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L125-L151) · [内联数组示例](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/template.rs#L95-L113) |

每项能力必填 `id`、`type`、`access`、`readback`。`type = "integer"` 须再填 `unit`、`min`、`max`、`step`。整数需满足 `min <= max`、`step > 0`，实际值在闭区间内且 `(值 - min) % step == 0`。`type = "choice"` 须再填 `values`，提供 1–5 个互不重复的标准值，可选其中一部分。其余类型只填四个必填键。通用单位还定义了 `count` 和 `permille`，外部整数能力按下表使用各自的标准单位。[能力字段与类型组合](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L169-L243) · [描述和值校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/schema.rs#L260-L305) · [单位枚举](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/schema.rs#L5-L12)

| `id` | `type` | 标准约束 |
| --- | --- | --- |
| `device.firmware_version` | `firmware_version` | 只读。回调值为点分 ASCII 数字字段，各段非空，最多 32 字节，例如 `0.10`。[清单约束](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L288-L296) · [固件值](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/schema.rs#L65-L100) |
| `power.battery` | `battery_status` | 只读且 `readback = "exact"`。固定字段为整数 `percent`（`0–100`）和布尔 `charging`。[清单约束](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L288-L296) · [电量值](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/observation.rs#L46-L57) |
| `audio.device.mute` | `bool` | 布尔值。[能力类型](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L288-L310) |
| `audio.device.volume` | `integer` | `percent`，`0–100`，可收窄。[整数能力](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L253-L259) |
| `audio.mic.gain` | `integer` | `decibel`，`-12–12`，可收窄。[整数能力](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L253-L259) |
| `audio.channel_balance` | `integer` | `percent`，`-50–50`，可收窄。[整数能力](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L253-L259) |
| `audio.output.gain` | `choice` | `low`、`medium`、`high`。[枚举值](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L205-L210) |
| `audio.amplifier.mode` | `choice` | `class_h`、`class_ab`。[枚举值](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L211-L217) |
| `audio.digital_filter` | `choice` | `fast_ll`、`fast_pc`、`slow_ll`、`slow_pc`、`non_oversampling`。[枚举值](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L218-L227) |
| `audio.eq.peq` | `peq` | 十段峰值滤波器和一个全局增益，字段与下文的 `curve` 相同。[PEQ 清单类型](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L288-L310) · [曲线类型](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L30-L48) · [十段与全局增益](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L101-L117) |

`access = "read"` 表示 `Read + Inspect`，也可写作 `["read"]`。`"adjust"` 和 `"onboard"` 在读取之外分别声明 `Write + Adjust` 和 `Write + Onboard`，也可写作 `["read", "adjust"]` 和 `["read", "onboard"]`，两元素顺序任意。`readback` 必填，接受 `exact` 或 `unavailable`，可写能力必须用 `exact`。外部清单支持的操作只有读取和写入。[访问声明](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L244-L271) · [读回枚举](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/lib.rs#L104-L109) · [可写能力校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L288-L315)

外部能力的作用域和原子单元固定为物理设备，证据引用默认为 `None`。`scope`、`atomic_unit`、`evidence` 等键会被当作未知字段。请把型号级协议证据放在插件开发记录中。设备操作还须通过宿主可信策略和对应授权，能力声明只决定静态描述和值约束。[外部描述与补丁校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L195-L208) · [外部描述的固定值](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/manifest.rs#L275-L315) · [宿主能力过滤](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/registry.rs#L107-L152)

## 设备图和预设库

`device_image` 指向 `assets/` 中的 `.png` 或 `.webp`，`eq_presets` 指向 `presets/` 中的 `.json`。可用子目录，声明须逐字符匹配一个实际文件条目。声明路径违反规则或指向缺失条目时，静态加载会拒绝整个包。合法路径上的字节随包保留，桌面按插件 ID 和指纹复查后读取。[路径规则](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L486-L501) · [路径与后缀](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L723-L775) · [资源读取](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/package_resources.rs#L21-L71)

设备图接受单帧 PNG 和 WebP，建议用透明背景。宽、高各为 `1–2048` 像素，面积至多 `2,097,152` 像素。预检拒绝 APNG 和动画 WebP，读 PNG 时移去 `iCCP`、`iTXt`、`tEXt` 和 `zTXt` 块。解码失败、帧数或尺寸不符时，桌面卡片回退到内置图（如有）或设备类别线稿，尺寸检查允许宽高对调。[格式和尺寸](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/resources.rs#L7-L80) · [静态图预检与元数据处理](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/resources.rs#L82-L160) · [桌面图像解码与回退](https://github.com/IZRINO/RigPanel/blob/main/crates/desktop/src/panel/illustrations.rs#L161-L213)

v1 ZIP 可以保留符合路径规则的资源文件并纳入指纹。旧查找接口依次查找 `assets/device.webp`、`assets/device.png`，桌面则读取 v2 显式声明的图片和预设。v1 设备卡显示设备类别线稿。[v1 图片和预设接口](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L123-L146) · [资源参与指纹](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L445-L462) · [桌面资源选取](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/lib.rs#L463-L492)

预设 JSON 最多 128 KiB。根对象必须有 `version: 1`、`sample_rate_hz` 和 `presets` 三个键，`presets` 含 1–64 项。每项必填 `name` 和 `curve`，可选 `description` 默认是空字符串。名称非空且最多 48 个 Unicode 标量值，说明最多 240 个，两者都须无首尾空白及控制字符。名称按 Unicode 小写判重。根对象、预设项、曲线和频段均拒绝未知键。[预设结构和校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/resources.rs#L186-L201) · [文本与数量](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/resources.rs#L232-L285) · [频段对象](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L30-L48) · [曲线对象](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L101-L117)

`curve` 必须含长度恰好为 10 的 `bands` 和整数 `preamp_db`（`-12–8` dB）。每段用整数 `frequency_hz`（`20–20000` Hz）、`gain_cdb`（`-1200–1200`，单位 `0.01 dB`）、`q_centi`（`20–1200`，除以 100 得到 Q）。包必须声明 `audio.eq.peq`，库内采样率要与 `eq_sample_rate_hz` 相同。每段的 `frequency_hz` 须严格小于奈奎斯特频率，也就是采样率的一半。预设校验接受重复或乱序的中心频率。[频段与全局增益](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L30-L48) · [整条曲线校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L101-L117) · [预设能力、采样率与频率检查](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/resources.rs#L247-L280)

桌面「插件附带」分组可离线预览曲线。选择预设只更新预览，应用到设备须另点按钮，并有板载写入权限及可提交的设备会话。频响叠加十段峰值滤波和全局增益，按声明采样率计算，绘图区间上限取 `20000 Hz` 和奈奎斯特频率中的较小值。通用频响预览的备用采样率为 `48000 Hz`。预设库校验失败时，设置页显示「未能读取插件附带的预设」。[预览与应用](https://github.com/IZRINO/RigPanel/blob/main/crates/desktop/src/panel/controls/equalizer.rs#L647-L725) · [频响计算](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L119-L132) · [预览采样率](https://github.com/IZRINO/RigPanel/blob/main/crates/desktop/src/panel/controls/equalizer/preview.rs#L143-L159) · [绘图频率上限](https://github.com/IZRINO/RigPanel/blob/main/crates/desktop/src/panel/controls/equalizer/preview.rs#L273-L275) · [加载错误](https://github.com/IZRINO/RigPanel/blob/main/crates/desktop/src/panel/controls.rs#L536-L564)

将下列完整的合成预设存为 `demo-presets.json`（UTF-8 无 BOM），打包时放入 `presets/demo.json`。它声明 `48000 Hz`，在 `1000 Hz` 设置 `1.50 dB` 增益及 `Q = 1.00`。[预设解析](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/resources.rs#L232-L282) · [固定频段结构](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L30-L48) · [固定曲线结构](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-api/src/settings.rs#L101-L117)

```json
{
  "version": 1,
  "sample_rate_hz": 48000,
  "presets": [
    {
      "name": "示例曲线",
      "curve": {
        "bands": [
          { "frequency_hz": 31, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 62, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 125, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 250, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 500, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 1000, "gain_cdb": 150, "q_centi": 100 },
          { "frequency_hz": 2000, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 4000, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 8000, "gain_cdb": 0, "q_centi": 100 },
          { "frequency_hz": 16000, "gain_cdb": 0, "q_centi": 100 }
        ],
        "preamp_db": 0
      }
    }
  ]
}
```

## 将快速入门示例打成 v2 ZIP

在仓库根目录备好快速入门路径 B 的 `demo.rgp.luau`、`demo.fixture.json` 以及上面的 `demo-presets.json`。将可选的设备图放在同一目录，命名为 `demo-device.png`。在 PowerShell 中用 Python 3 运行下段命令，生成 `demo.rgp` 和 `demo-package.fixture.json`。脚本把原 Luau 正文移入 `plugin.luau`，增加只在合成夹具中使用的 PEQ 读值及用例，并将 `manifest.toml` 升到 v2。它声明预设路径、采样率和只读 PEQ，发现设备图时将其打包为 `assets/front.png` 并声明 `device_image`。[快速入门](Quickstart-First-Plugin) · [清单与 ZIP 文件布局](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L365-L443) · [离线夹具结构](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L189-L218) · [能力用例覆盖](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L301-L334)

```powershell
@'
import json
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

demo = Path('demo.rgp.luau').read_text(encoding='utf-8')
header, _, rest = demo.partition('\n')
manifest, closer, source = rest.partition('\n]]\n')
if header != '--[[rigpanel' or not closer:
    raise SystemExit('Use the original Quickstart demo.rgp.luau')

preset_bytes = Path('demo-presets.json').read_bytes()
library = json.loads(preset_bytes)
curve = library['presets'][0]['curve']
rate = library['sample_rate_hz']
image_path = Path('demo-device.png')
image_bytes = image_path.read_bytes() if image_path.is_file() else None
manifest = manifest.replace('schema_version = 1', 'schema_version = 2', 1)
manifest = manifest.replace('grant_version = 1', 'grant_version = 2', 1)
resource_fields = (
    f'version = "1.0.0"\neq_sample_rate_hz = {rate}\n'
    'eq_presets = "presets/demo.json"\n'
)
if image_bytes is not None:
    resource_fields += 'device_image = "assets/front.png"\n'
manifest = resource_fields + manifest
manifest = manifest.replace(
    'capabilities = [',
    'capabilities = [\n'
    '  { id = "audio.eq.peq", type = "peq", access = "read", readback = "exact" },',
    1,
)

body, module_return, tail = source.rpartition('return plugin')
if not module_return or tail.strip():
    raise SystemExit('Expected the Quickstart module to end with return plugin')
bands = '\n'.join(
    '                {{ frequency_hz = {frequency_hz}, '
    'gain_cdb = {gain_cdb}, q_centi = {q_centi} }},'.format(**band)
    for band in curve['bands']
)
source = body + f'''local original_read = plugin.read
plugin.read = function(hid, capability)
    if capability == "audio.eq.peq" then
        return {{
            bands = {{
{bands}
            }},
            preamp_db = {curve["preamp_db"]},
        }}
    end
    return original_read(hid, capability)
end
return plugin
'''

fixture = json.loads(Path('demo.fixture.json').read_text(encoding='utf-8'))
fixture['cases'].append({
    'capability': 'audio.eq.peq',
    'before': {'peq': curve},
    'exchanges': [],
})
archive_path = Path('demo.rgp')
fixture_path = Path('demo-package.fixture.json')
if archive_path.exists() or fixture_path.exists():
    raise SystemExit('Outputs already exist, move them aside before packing again')
with ZipFile(archive_path, 'x', compression=ZIP_DEFLATED, allowZip64=False) as archive:
    archive.writestr('manifest.toml', manifest + '\n')
    archive.writestr('plugin.luau', source)
    archive.writestr('presets/demo.json', preset_bytes)
    if image_bytes is not None:
        archive.writestr('assets/front.png', image_bytes)
with fixture_path.open('x', encoding='utf-8') as output:
    json.dump(fixture, output, indent=2)
    output.write('\n')
'@ | python -
```

`plugin check` 打印插件 ID、指纹和两项声明能力，覆盖静态包结构与 Luau 模块加载。`plugin test` 用假 HID 夹具核对原有固件用例和新增的合成 PEQ 读值。资源内容另在桌面加载时校验。导入这个 ZIP 后，可在「我的设备」点设备卡进入「插件附带」预览，无需连接设备。[CLI 输出](https://github.com/IZRINO/RigPanel/blob/main/crates/cli/src/plugin.rs#L5-L38) · [离线执行范围](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs#L125-L155) · [离线预设入口条件](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/lib.rs#L90-L95) · [设备卡入口](https://github.com/IZRINO/RigPanel/blob/main/crates/desktop/src/panel/cards.rs#L65-L107) · [预设加载](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/package_resources.rs#L49-L72)

```powershell
cargo run --locked -p rigpanel-cli -- plugin check .\demo.rgp
cargo run --locked -p rigpanel-cli -- plugin test .\demo.rgp --fixture .\demo-package.fixture.json
```

## ZIP 安全检查与容量

- 单文件和 ZIP 的原始分发文件上限均为 4 MiB，清单上限 64 KiB。ZIP 最多 128 个条目，计入目录条目，全部条目的实际解压总量最多 4 MiB。解压前核对声明大小，读取时限制字节数并核对实际大小。[容量常量](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L15-L19) · [包与清单限制](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L365-L425) · [解压检查](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L534-L571) · [条目计数](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L579-L605)
- 使用单卷 ZIP32，压缩方法限 Store（`0`）和 Deflate（`8`）。通用标志位只准置位 `1`、`2`（Deflate 参数）、`3`（数据描述符）、`11`（UTF-8）。拒绝加密、ZIP64 和 AES 扩展记录，截断或超长扩展记录也会被拒绝。[ZIP 布局与标志](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L575-L605) · [标志和压缩方法](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L655-L692) · [扩展记录检查](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L707-L721)
- 第一个本地文件头必须从偏移 `0` 开始。中央目录紧接结束记录，归档注释至多 `65535` 字节。每个条目的本地头与中央目录名字须逐字节相等，压缩方法和标志要一致，数据范围须在中央目录前且互不重叠。检查中央目录中的真实条目数并拒绝重复路径。[归档解码复核](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L508-L543) · [归档注释和布局](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L579-L605) · [本地头与数据范围](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L608-L704)
- 路径按 UTF-8、大小写敏感匹配，使用 `/`。除两个根文件，只接受 `assets/` 的小写 `png`、`webp`，`presets/` 的小写 `json`，以及这两棵目录下以 `/` 结尾的空目录。文件路径去掉资源根目录和最后的扩展名后，剩余部分至多 192 个 UTF-8 字节。每段不能为空，首尾不能有空白或点，拒绝连续两个点、控制字符和 `\ : * ? " < > |`。每段首个点前不能是 `CON`、`PRN`、`AUX`、`NUL`、`COM0`–`COM9`、`LPT0`–`LPT9`，检查忽略 ASCII 大小写。路径可含汉字和段内空格。[安全路径校验](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L723-L775) · [文件名测试](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/tests/loader.rs#L416-L438)
- 条目需为普通文件或零字节目录，拒绝符号链接、重解析点、特殊文件类型及与路径冲突的目录属性。加载器在内存中读取条目。磁盘上的插件文件和扫描目录也须是普通文件和普通目录。扫描只看目录的直接子级，最多 64 个候选包，解析成功的包累计保留的源码和附属字节至多 32 MiB。[条目类型](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L534-L572) · [条目属性](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L638-L654) · [磁盘文件与目录检查](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L214-L301) · [扫描计量](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L303-L333) · [保留字节](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L148-L155)

## 内容指纹与 v1 兼容

当前 `content_sha256` 对下列序列计算 SHA-256，输出 64 个小写十六进制字符。`F(x)` 表示先写 `x` 的字节数（小端 `u64`），再写 `x` 的字节。清单内容只做 CRLF 到 LF 转换，脚本和最后的分发字节原样计算。[当前指纹实现](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L422-L483) · [字段长度编码](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L503-L506)

```text
ASCII "RigPanel package fingerprint v1" + 0x00
F("manifest.toml") + F(清单)
F("plugin.luau") + F(脚本)
附属文件数（小端 u64）
按路径排序的每个附属文件：F(路径) + F(文件字节)
格式字节（单文件 0x01，ZIP 0x02）
F(完整分发文件字节)
```

`schema_version` 与指纹前缀里的 `v1` 各有用途。清单 v1、v2 都走上述指纹算法，旧 v1 单文件和 ZIP 的固定指纹已有兼容回归测试。包中的换行、资源、压缩内容或 ZIP 注释变化都会改变指纹，更新后须核对新指纹并重新授权。对文件直接算 SHA-256 得到的是原始文件摘要，授权比对使用 `plugin check` 输出的 `content_sha256`。[v1 指纹回归](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/tests/loader.rs#L721-L796) · [原始文件摘要](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs#L472-L474) · [授权记录](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/external.rs#L223-L242) · [CLI 校验输出](https://github.com/IZRINO/RigPanel/blob/main/crates/cli/src/plugin.rs#L5-L17)
