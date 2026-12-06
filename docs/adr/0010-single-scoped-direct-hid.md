---
status: accepted
---

# 实机 Luau 插件统一使用受限 HID 直通

RigPanel `0.2.0` 移除 `ExternalHidPolicy` 和 `Verified` 的运行路由，由 Luau 实现设备协议及固件写入兼容判断。继续保留两条路由可让宿主独立复核 PureAural 的固件、音量与输出增益，代价是每个已覆盖操作都要维护两份协议语义。单轨把这部分判断交给同一插件。宿主验证输出是否符合传输约束，并比对插件解码后符合值域的读回和期望值。玩家授权时看见直通读取也会发送输出报告的风险。官方验签、实物验收与本机操作授权各自确认。

宿主继续拥有唯一 HID 控制集合与会话物理绑定。Job Object、Luau 沙箱、报告 ID、长度、帧和时限预算、授权代次、写前快照、预检和同句柄读回继续约束直通操作。结果不明时停写并废弃绑定，等待 worker 退出后由玩家发起新的只读核查。实机日志和剪贴板沿用结构化白名单。 [3A 帧与时限](../milestone3-direct-hid-and-custom-settings.md#帧时序与预算)

旧随附授权与 `Verified` 授权在切换宿主失效。旧直通记录只有在 ID、包指纹、授权版本与代次仍匹配，且能证明原授权所及操作集合未扩大时才可接续。其余记录须重新确认，旧绑定随之失效。托盘后台电量查询另需玩家按包开启，已有读取许可和全局托盘设置只满足各自的条件。

本决定取代 [ADR 0004](0004-shareable-luau-device-plugins.md) 与 [ADR 0006](0006-scoped-direct-hid-for-luau-plugins.md) 的双层准入，以及 [ADR 0008](0008-static-plugin-sources-and-local-consent.md) 关于迁移后保留独立协议策略的决定。专属设置仍沿用 [ADR 0005](0005-plugin-specific-device-settings.md)，诊断沿用 [ADR 0007](0007-offline-plugin-diagnostics.md)。[外部插件能力拉齐](../external-plugin-parity-design.md)
