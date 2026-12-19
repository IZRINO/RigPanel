---
status: accepted
---

# 设备设置页允许插件专属设置

`0.2.0` 的实机准入统一为受限 HID 直通。专属设置的设备范围沿用本决定。 [ADR 0010](0010-single-scoped-direct-hid.md)

厂商特有的开关、数值和档位可由插件在自身范围内声明，由主软件在设备设置页生成控件。主软件校验值和操作授权。实机读写遵循既有内置策略或经用户显式确认的社区直通授权。跨设备配置、应用联动和托盘电量使用主软件定义的标准能力。[ADR 0006](0006-scoped-direct-hid-for-luau-plugins.md)

这种分工允许插件描述特有设置，代价是专属设置的含义与兼容性由对应插件承担。此决定补充 [ADR 0003](0003-canonical-capabilities-and-protocol-adapters.md) 关于标准能力和主软件职责的约定。专属控件与对应设备操作一起验收。[清单 v3 专属设置说明](../plugin-development.md#清单-v3-插件专属设置)
