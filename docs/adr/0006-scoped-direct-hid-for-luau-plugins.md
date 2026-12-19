---
status: superseded
---

# 外部 Luau 插件的受限 HID 直通

`0.2.0` 的实机准入由 [ADR 0010](0010-single-scoped-direct-hid.md) 取代。本决定建立的直通传输约束继续适用。

原方案要求作者为十段 PEQ 等复杂协议分别编写 Luau 和声明式规则，宿主也要维护两套引擎。强制公钥体系（PKI）增加了本地自写插件的调试成本。本决定撤回第二套协议引擎和强制 PKI。外部插件由 Luau 实现协议编解码，宿主负责授权、会话物理绑定和传输约束。直通准入基于包指纹与用户的风险确认，发布者签名可留作未来的可选增强。

- **内置 / 已核验协议（Verified）**包括随附插件和由唯一内置 `ExternalHidPolicy` 覆盖相应操作的外部插件。外部的已核验路径继续逐字节复核查询和写入，并独立解码回复。
- **社区 / 本地直通（Direct HID）**供 `.rgp.luau` 和 `.rgp` 接入缺少内置策略覆盖的型号或操作。用户确认完整内容 SHA-256 和目标设备风险后，计划中的 `ScopedDirectHidTransport` 在宿主可唯一绑定的 HID 集合上提供免编译接入。核验失败或策略匹配含混时拒绝操作。直通许可须明确授予。

宿主将实机授权绑定到当前用户及 `(plugin_id, grant_version, content_sha256, scope)`。包变化、同 ID 替换或撤销使受影响的授权立即失效。直通同样在单进程 Windows Job Object 监督的 `--rigpanel-worker` 中运行，Luau 堆上限 16 MiB，执行期限最长 3400 ms。脚本只获得当前集合的受限传输接口，文件、网络、命令、设备枚举与音频路径均在访问范围之外。[ADR 0001](0001-keep-control-off-the-audio-path.md)

宿主按精确 VID:PID、接口、UsagePage/Usage 和双向报告 ID 及长度绑定唯一控制集合，逐帧检查 ID、长度和调用预算，并按 `ValueSpec` 检查插件解释后的值。`hid.send` 限预检后的写入阶段。`hid.query` 也会发送输出报告，帧边界与次数限制约束的是传输，命令的实际副作用和响应的含义取决于插件。这项风险由目标范围隔离、内容指纹与用户明确同意共同约束。写入仍须通过快照、`SessionBinding` 复核和同句柄读回。结果不明时停写并使绑定失效，软件禁止自动重放。

本决定扩展 [ADR 0004](0004-shareable-luau-device-plugins.md) 的实机准入方式。先用 PureAural `0.5` 的外部完整 PEQ 验证直通，再用此前未内置支持的新实物验收免编译接入。[单机直通试点记录](../pureaural-development.md#2026-12-06-里程碑-3-单机试点)
