# RigPanel 开发约定

先读 [架构 2.0 演进蓝图](docs/architecture-v2-blueprint.md) 和 [架构](docs/architecture.md)。当前主线按 **架构 2.0 演进路线**（`P0` 基准契约 → `P1` 底座拆分与 Manifest v3 预览图 → `P2` 内容缓存/按需 Worker/内核事件 → `P3` 状态机收口 → `P4` 证据驱动全外设 v4 → `P5` Windows 10/11 任务栏电量 → `P6` 分阶段 D3D11 3D 视口/工作台/自动化，配合分阶段真机验证）推进，PureAural 历史基线与实测证据见 [PureAural 开发记录](docs/pureaural-development.md)。只发布有证据的功能，基础播放和采集须独立验收。

- Windows 10（2004 / Build 19041+）/ Windows 11 x64、普通用户、Rust + GPUI Kit。桌面线程只呈现状态，不等待 Win32 枚举或子进程。根 `Cargo.lock` 随代码提交。
- 不依赖任何厂商软件；不复制厂商二进制或专有数据。不给断开设备、未知型号或默认音频端点试写。厂商相关逻辑放在设备插件，不塞进 UI。
- 先用只读证据与失败测试确定行为，再改代码。软件测试不等价于硬件验证。不要为了测试移除本机驱动、停服务、换默认设备、改用户音量或开麦克风。
- 按 [测试指南](docs/testing.md) 验证。公开材料只用型号级证据；不要提交实例串、序列号、录音、设备日志、账户路径或凭据。

## Agent skills

### Issue tracker
使用 GitHub Issues。参见 [docs/agents/issue-tracker.md](docs/agents/issue-tracker.md)。

### Domain docs
本项目只有一套领域术语；词汇表位于根目录，架构决策在 `docs/adr/`。参见 [docs/agents/domain.md](docs/agents/domain.md)。
