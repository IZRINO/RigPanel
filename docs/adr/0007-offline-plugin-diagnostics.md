---
status: accepted
---

# 插件原始诊断限于离线开发

脚本自由文本、Luau VM 错误和 HID 报告都可能含有可辨识数据，字段过滤无法证明这些内容已经脱敏。原始诊断只进入 RGP0 本地开发流程，实机操作只提供宿主按白名单生成的结构化摘要。代价是实机问题的字节级诊断需要在离线夹具中复现，实机录制须在社区直通里程碑完成后独立评审。

本决定补充外部 Luau 插件的进程隔离以及社区直通的操作授权和会话物理绑定。桌面可在用户确认后复制离线原文，日常分享以白名单摘要为准。[ADR 0004](0004-shareable-luau-device-plugins.md) · [ADR 0006](0006-scoped-direct-hid-for-luau-plugins.md) · [离线开发命令](../plugin-development.md#离线开发命令)
