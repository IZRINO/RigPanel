# 10 分钟写出第一个 RigPanel 插件

这个例子用合成 VID/PID 和 HID 报文模拟固件版本 `0.1`，全程可以拔着设备完成。使用 Windows 11 x64 上带「插件管理」的 RigPanel 桌面版，或在 RigPanel 源码仓库根目录用 Cargo 调用 CLI。实际设备开发应按已核实的型号与 HID 集合声明清单。 [插件管理实现](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management.rs)

## 路径 A · 用桌面模板开始（推荐）

1. 在「我的设备」点「插件」进入「插件管理」，再点「新建模板」。设备名称填 `RigPanel Wiki Demo`，VID 填 `FFFF`，PID 填 `0001`，选择设备品类和供电方式后点「生成模板」。VID/PID 在表单里各填四位非零十六进制数字。 [模板表单](https://github.com/IZRINO/RigPanel/blob/main/crates/desktop/src/panel/plugin_management/view.rs)
2. 点「打开目录」。生成的 `local.usb-ffff-0001.rgp.luau`（重名时带数字后缀）和 `rigpanel.d.luau` 在插件目录 `%LOCALAPPDATA%\RigPanel\plugins\`。模板已进入外部插件列表。它能通过模块校验，初始回调和 HID 字段还需填写。 [模板生成器](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/template.rs)
3. 用 VS Code 打开该文件夹，安装 **Luau Language Server**（扩展 ID `JohnnyMorganz.luau-lsp`）。将以下配置合入工作区的 `.vscode/settings.json`，`rigpanel.d.luau` 路径以打开的文件夹为准。重新打开 `.rgp.luau`，输入 `rigpanel.` 查看补全。 [类型声明](https://github.com/IZRINO/RigPanel/blob/main/docs/rigpanel.d.luau) · [扩展配置](https://github.com/JohnnyMorganz/luau-lsp/blob/main/editors/code/package.json)

```json
{
  "luau-lsp.platform.type": "standard",
  "luau-lsp.types.definitionFiles": {
    "rigpanel": "rigpanel.d.luau"
  }
}
```

4. 把模板的 `[hid]` 表及 `]]` 之后的脚本换成下面对应的两段。保留生成的 `plugin_id`、`schema_version = 2`、`version` 及已有的固件能力声明。保存后返回「我的设备」，重新进入「插件管理」以读取修改后的包。

## 路径 B · 手写一个单文件插件

把以下内容保存为 `demo.rgp.luau`。用 UTF-8 无 BOM，第一行直接写 `--[[rigpanel`。这里用清单 v1 让示例保持最小，打包页会把它升级到 v2。 `read` 发起一次模拟的固件查询。固件检查默认复用 `read`，只读插件也要导出 `encode`，这里返回 `unsupported_operation`。 [单文件加载器](https://github.com/IZRINO/RigPanel/blob/main/crates/plugin-luau/src/loader.rs) · [回调契约](Luau-API-and-Sandbox)

```luau
--[[rigpanel
schema_version = 1
grant_version = 1
plugin_id = "example.wiki-demo"
device = "RigPanel Wiki Demo"
short_name = "Wiki Demo"
category = "dac_amp"
power_source = "wired_only"
capabilities = [
    { id = "device.firmware_version", type = "firmware_version", access = "read", readback = "exact" },
]

[match]
vid = 0xffff
pid = 0x0001
connection = "usb"

[hid]
interface = 0
usage_page = 0xff00
usage = 1
input_bytes = 4
output_bytes = 4
input_report_id = 1
output_report_id = 1
]]
--!strict

local function read(hid: HidHandle, capability: string): (RigPanelValue, RigPanelReadContext?)
    if capability ~= "device.firmware_version" then
        return rigpanel.err("unsupported_capability")
    end
    local request = buffer.fromstring(string.char(0x01, 0x10))
    local reply = hid.query(request, function(report)
        return buffer.readu8(report, 1) == 0x10
    end)
    return string.format("%d.%d", buffer.readu8(reply, 2), buffer.readu8(reply, 3)), nil
end

local plugin: RigPanelPlugin = {
    read = read,
    encode = function()
        return rigpanel.err("unsupported_operation")
    end,
}
return plugin
```

## 编写夹具

两条路径都使用下面的 `demo.fixture.json`。`0110` 是完整的模拟查询请求，首字节 `01` 是报告 ID。夹具先回一个操作码不匹配的报告 `01110000`，再回能解出 `0.1` 的完整四字节报告 `01100001`。 `reject` 验证固件文本 `0.` 会被拒绝。 [夹具执行器](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management/offline.rs)

```json
{
  "version": 1,
  "cases": [
    {
      "capability": "device.firmware_version",
      "before": { "firmware_version": "0.1" },
      "reject": [{ "firmware_version": "0." }],
      "exchanges": [
        {
          "query": {
            "request": "0110",
            "replies": ["01110000", "01100001"]
          }
        }
      ]
    }
  ]
}
```

## 用 CLI 校验和测试

在 RigPanel 源码仓库根目录执行这两条命令。示例假定两份文件也在当前目录。走模板路线时将 `.\demo.rgp.luau` 换成生成的模板路径，夹具路径也按保存位置填写。使用安装包附带的 CLI 时，可从安装目录调用 `.\rigpanel-cli.exe`，接上从 `plugin` 开始的命令和相应文件路径。 [CLI 实现](https://github.com/IZRINO/RigPanel/blob/main/crates/cli/src/plugin.rs) · [安装包文件清单](https://github.com/IZRINO/RigPanel/blob/main/installer/rigpanel.iss)

```powershell
cargo run --locked -p rigpanel-cli -- plugin check .\demo.rgp.luau
cargo run --locked -p rigpanel-cli -- plugin test .\demo.rgp.luau --fixture .\demo.fixture.json
```

`check` 初始化模块并列出 `plugin_id`、`content_sha256` 和声明能力。对路径 B 应看到 `example.wiki-demo` 和 `device.firmware_version`。`test` 用假 HID 跑回调，成功时显示 `device.firmware_version：通过`，退出码为 `0`。 [输出实现](https://github.com/IZRINO/RigPanel/blob/main/crates/cli/src/plugin.rs)

## 在桌面导入和测试

1. 手写的包点「插件管理 → 导入插件」，选择 `demo.rgp.luau`。在「导入预览」核对 `example.wiki-demo`、VID/PID、声明能力和完整 SHA-256。指纹应与 `check` 的 `content_sha256` 一致。点「确认导入」。确认时保存预览中捕获的包，若在预览期间改过源文件，请重新选择。模板生成的插件可直接进入下一步。 [导入预览](https://github.com/IZRINO/RigPanel/blob/main/crates/desktop/src/panel/plugin_management/view.rs) · [导入快照](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management.rs#L473-L525)
2. 在该外部插件条目点「校验」，应看到「离线校验通过」。再点「运行离线测试」，选择 `demo.fixture.json`，应看到「离线测试通过」。这两个动作可用于显示「仅供离线验证」的插件。 [桌面运行流程](https://github.com/IZRINO/RigPanel/blob/main/crates/desktop/src/panel/plugin_management.rs)
3. 更新时编辑插件目录之外的分发副本，例如给脚本加一行注释，保持 `plugin_id` 不变。再次导入会显示新 SHA-256，点「替换插件」可原子替换现有包。旧操作授权随替换失效，导入同 ID 且指纹相同的包时会保留现有包和授权。替换后再跑一次校验和夹具。 [替换实现](https://github.com/IZRINO/RigPanel/blob/main/crates/platform/src/plugin_management.rs)

用同一份脚本和夹具可继续打包含 EQ 预设的 `.rgp`。需要写入断言时，参考仓库的 PureAural 示例。 [打包步骤](Manifest-and-Packaging#将快速入门示例打成-v2-zip) · [PureAural 脚本](https://github.com/IZRINO/RigPanel/blob/main/plugins/examples/pureaural-demo.rgp.luau) · [PureAural 夹具](https://github.com/IZRINO/RigPanel/blob/main/plugins/examples/pureaural-demo.fixture.json)
