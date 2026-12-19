---
status: accepted
---

# Blender 透明产品预览图与分阶段原生 Direct3D 11 交互 3D 视口

主页设备卡片默认展示的矢量线稿辨识度有限；玩家希望主页展示高质感透明产品渲染图，并在设备设置页内交互查看与操作外设 3D 模型（为鼠标 3D 改键、磁轴键盘和耳机状态联动提供载体）。同时，引入 WebView2/Three.js 或重型游戏引擎（如 Bevy）会带来过高内存与依赖负担。

但经 `gpui 0.3.0` 与 `gpui_renderer_d3d11 0.3.0` 源码复核，必须纠正两项关键平台事实：
1. **仓库现已支持 PNG/WebP 插件设备图**：`crates/desktop/src/panel/illustrations.rs` 已实现 `device_image` 后台异步解码、缓存与 `cx.drop_image` 释放，透明渲染预览图**无需等待 Manifest v4 或 3D 渲染器**，可直接基于现有 Manifest v3 优先交付；
2. **GPUI `0.3.0` Windows 端渲染语义**：
   - `gpui/src/color.rs:25-34`（`swap_rgba_pa_to_bgra`）显式解除预乘，且 `gpui_renderer_d3d11/src/directx_renderer.rs:1058-1064, 1555-1564` 对 `polychrome_sprite` 使用 `D3D11_BLEND_SRC_ALPHA` + `D3D11_BLEND_INV_SRC_ALPHA`；因此 **GPUI `RenderImage` 必须输入非预乘（Straight）BGRA（sRGB）**，绝不能输入预乘 Alpha（否则透明边缘与软阴影出现二次乘 Alpha 发暗黑边）；
   - `gpui 0.3.0` 的 `paint_surface` 仅在 macOS/iOS 可用，Windows 端无零拷贝 DXGI 共享纹理原语；`DirectXAtlas` 对 `> 512 px` 图像分配独立 `ID3D11Texture2D`（`DXGI_FORMAT_B8G8R8A8_UNORM`）且无原地更新接口，连续换帧必须显式 `drop_image` 旧帧，且 120 FPS 全帧预算为 **8.33 ms**（须把 GPU 绘制、Staging 回读、CPU 拷贝、GPUI 上传与呈现分开实测）。

决定：采用“预览图先行交付 + D3D11 视口先原型验证后完整落地”的两轨分阶段方案。

1. **第一轨（立即基于 Manifest v3 交付）：Blender 单源透明预览图与主页大卡片**
   - 提供参数化后台导出脚本 `scripts/export-device-model.py`（通过 `--blender` / `BLENDER_EXE` / `--blend` 传参，零硬编码个人路径），产出透明背景 `assets/preview.webp`（推荐 `960×480`、兼容明暗主题）；
   - 直接沿用 Manifest v3 `device_image = "assets/preview.webp"` 升级主页设备大卡片视觉舞台，补齐有界 LRU 解码缓存与最小化至托盘时主动 `drop_image` 释放显存，无预览图插件平滑回退线稿。
2. **第二轨阶段 1（D3D11 → GPUI 桥接原型门禁，不提前冻结参数）**
   - 复用 `Cargo.lock` 已锁定的 `windows = "0.62"`（`Win32_Graphics_Direct3D11` / `Dxgi` / `Fxc`）、`image = "0.25"`、`smallvec = "1"`、`bytemuck = "1.25"` 实现最小离屏 D3D11 桥接原型，输出 **非预乘 BGRA** 至 `RenderImage`；
   - 在集成显卡与独立显卡上分别实测：透明边缘与抗锯齿质量、GPU 绘制 / Staging 异步回读 / CPU 拷贝 / GPUI 纹理上传的分段耗时（对比 8.33 ms 全帧预算）、连续换帧与切页 50 次显存不泄漏、缩进托盘资源归零与静止态 0% GPU；基于实测数据再确定分辨率上限与 Staging 缓冲深度（不预先写死 720p 或 3 缓冲）。
3. **第二轨阶段 2（原型通过后落地）：`.rgp` v4 模型契约、PBR 渲染与语义热点**
   - 仅引入 2 个极简运行期 crate：`glam = "0.34"`（数学/相机/射线）与 `gltf = { version = "1.4", default-features = false, features = ["utils", "names", "KHR_materials_emissive_strength"] }`（**严禁启用默认 `import` feature**，屏蔽一切文件/网络/外部 URI 加载，仅解析内存 `.glb` 切片）；
   - **压缩与量化显式契约**：`gltf 1.4` 不支持 Draco；导出脚本严禁启用 Draco，采用标准未量化 `F32` 网格（剔除纯色部件冗余 UV/切线并用 `U16` 索引控制体积）或由 C1/C3 共用自研 ~50 行 `KHR_mesh_quantization` `accessor` 反量化器，并在 `plugin check` 中通过扩展白名单强制拦截不支持的扩展、超限体积（硬限 `2 MiB`）或畸形头；
   - 补齐 Studio IBL + Metallic-Roughness PBR + AgX 色调映射、阻尼轨球相机、语义热点（`model_hotspots`）射线拾取与设置联动、`DXGI_ERROR_DEVICE_REMOVED` 重建、畸形模型自动降级为 `preview.webp`，以及离页/缩进托盘立即释放全部 D3D11 资源。

代价是 3D 视口在 GPUI Windows 端缺乏共享纹理前需经由离屏 Staging 回读桥接，且先做原型门禁会增加一个显式评审节点；换取的是零浏览器依赖、规避 Alpha 通道错误与显存泄漏风险，并让高质感主页预览图立刻交付而零阻塞。

本决定配合 [ADR 0012](0012-dedicated-persistent-worker-and-event-bus.md) 的资产懒加载摘要分离与 [ADR 0015](0015-universal-peripheral-plugin-platform.md) 的清单 v4 契约。
