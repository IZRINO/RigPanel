---
status: accepted
---

# 静态插件源与本机操作授权分离

`0.2.0` 的设备分派、实机准入和包内预设见 [ADR 0009](0009-external-only-device-plugins.md)、[ADR 0010](0010-single-scoped-direct-hid.md) 和 [ADR 0011](0011-grouped-plugin-presets.md)。静态源的协议和发布身份继续按本决定核验。

设备插件需要可独立发布、镜像和离线选装。采用静态 HTTPS 索引及不可变制品，宿主从本地缓存匹配外设，用户确认所选制品后复用本机导入与授权。代价是发布方要保持制品地址和字节可复核，客户端要处理缓存过期、来源冲突以及显式回退。安装包快照是同一分发流程的离线候选。

官方网络源与显式选定的官方镜像使用宿主内置公钥验证 Ed25519，并共用索引序号防回退。第三方与本地开发沿用完整包指纹的用户确认。发布身份、已核验协议、物理会话绑定与操作授权分别验证。PureAural 迁移后，现有独立协议核验从内置设备目录拆出，继续逐字节复核已覆盖操作。

本决定补充 [ADR 0002](0002-bundled-workers-and-consent.md)、[ADR 0004](0004-shareable-luau-device-plugins.md) 和 [ADR 0006](0006-scoped-direct-hid-for-luau-plugins.md) 的分发边界。控制面、专属设置及实机诊断继续沿用 [ADR 0001](0001-keep-control-off-the-audio-path.md)、[ADR 0005](0005-plugin-specific-device-settings.md) 和 [ADR 0007](0007-offline-plugin-diagnostics.md)。 [里程碑 4 规格与验收](../milestone4-plugin-registry-and-decoupling.md)
