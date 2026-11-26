# 控制平台不承载游戏的声音

原厂界面卡死与整机断声同时出现，但没有故障时证据确定因果。RigPanel 的主程序和控制插件不接管、转发或独占系统音频；独立工作进程失败后游戏不应需要 RigPanel 帮它恢复出声。先在不装任何索尼软件、驱动或 APO 的 Windows 11 验证系统音频路径。

这使纯软件全局 EQ / DRC 不可能仅靠增加几个控制按钮实现。优先验证硬件或标准系统能力。若确需进入音频处理图，须另立决定，限定到该盒、验证实时安全与旁路，并交付回滚；日常控制进程不能变成音频处理器。无法证明安全或原厂等效，就标为未实现或独立效果，不偷偷退回厂商栈。

原因之一：[Microsoft 的 APO 实现说明](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/implementing-audio-processing-objects)指出自定义 APO 是进入音频处理图的进程内 COM 对象。控制插件的进程隔离不会自动保护这条路径。
