---
status: accepted
---

# 设备插件统一由外部包提供

RigPanel `0.2.0` 起只从当前用户的本地插件包加载设备适配器。玩家可从插件源、安装包的离线快照或手头的包导入，再单独授予实机权限。PureAural 以 `nicehck.pureaural` 延续本机自定义预设。H6 Air 的 PnP / Core Audio 端点检查入口随槽 `1` 退役，PureAural 随附实现随槽 `2` 退役。两槽永久退役，宿主拒绝旧槽请求，也不再分配这两个编号。通用 PnP 发现和 Windows 基础音频继续运行。未来恢复 H6 Air 控制须另行设计外部非 HID 能力。

保留 H6 Air 只读入口能继续查看端点数量，但需要维护一条独立的设备分派和授权流程。统一后，断网首次使用 PureAural 须从同一安装器选装正式包，因此切换安装器必须带已验签的离线快照和通过验收的确切包字节。包回退在当前宿主内显式替换同 ID 的兼容包，并重新授权和绑定。手动安装旧宿主属于其自身的版本行为。

本决定取代 [ADR 0002](0002-bundled-workers-and-consent.md) 的随附分派，沿用 [ADR 0004](0004-shareable-luau-device-plugins.md) 的外部包隔离和 [ADR 0008](0008-static-plugin-sources-and-local-consent.md) 的分发机制。实机授权切换见 [ADR 0010](0010-single-scoped-direct-hid.md)，预设见 [ADR 0011](0011-grouped-plugin-presets.md)。[4B 发布切换](../milestone4-plugin-registry-and-decoupling.md#准入和发布切换) · [H6 Air 历史验收](../phase-one.md)
