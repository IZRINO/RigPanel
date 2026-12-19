---
status: superseded
---

# 可分享 Luau 设备插件

`0.2.0` 的分派和实机准入分别由 [ADR 0009](0009-external-only-device-plugins.md) 与 [ADR 0010](0010-single-scoped-direct-hid.md) 取代。以下记录外部包与沙箱的初始决定。

用户可将 `.rgp.luau` 或 `.rgp` 放到当前用户的插件目录。发现只读取静态清单，并生成包的内容指纹。外部插件沿用标准能力模型，授权按插件 ID、授权版本、完整内容指纹和操作范围绑定。用户选定的版本经宿主与 worker 分别核验，提交首笔写入前再次核验。

Luau 脚本在 Windows Job Object 监督的短命 worker 内运行。内存、时间及可调用接口均有上限。Rust 宿主拥有并复核 HID 句柄、物理会话绑定、写前快照和写后读回。HID 查询会先发送输出报告，因此经受审的 Rust 策略独立验证查询报文、响应值、固件及发送字节。只有恰好一个可信策略适用时，外部包才能访问实物。新增型号和能力可先用假 HID 开发，连接实物需追加型号证据和验证规则。

本决定扩展 [ADR 0002](0002-bundled-workers-and-consent.md) 的运行形式，并沿用 [ADR 0003](0003-canonical-capabilities-and-protocol-adapters.md) 的职责划分。可信策略和随附插件使用静态注册。用户本地确认的指纹用于同意该内容，发布者身份认证仍待独立设计。基础播放和采集继续按 [ADR 0001](0001-keep-control-off-the-audio-path.md) 独立验收。

上述实机准入描述当前的已核验路径。后续增加由用户确认风险、由宿主限定传输范围的社区直通路径。[ADR 0006](0006-scoped-direct-hid-for-luau-plugins.md)
