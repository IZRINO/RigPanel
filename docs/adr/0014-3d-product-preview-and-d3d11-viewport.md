---
status: accepted
---

# 建模渲染预览图与原生 Direct3D 11 交互 3D 视口

主页设备卡片默认展示的矢量线稿辨识度有限；玩家希望在主页看到由高精度产品建模导出的透明渲染预览图，并在设备设置页内直接旋转、缩放与操作 3D 产品模型，同时为鼠标可视化改键、磁轴键盘行程显示与耳机/DAC 状态联动奠定基础。引入 WebView2/Three.js 会带来上百兆常驻内存与跨进程渲染开销，不符合资源约束。

决定：建立“建模单一事实来源 + 原生 Direct3D 11 PBR 视口”的资产与渲染方案。

1. **单一来源资产管线**：由外设建模工程（如 Blender 脚本工程）统一导出两类静态资产并随 `.rgp` 清单 v4 声明：
   - `device_image`（`assets/preview.webp`）：透明背景 RGBA WebP（推荐 `960×480`，带柔和接触阴影、兼容明暗主题，体积约 40–80 KiB），用于主页产品大卡片；无预览图时回退至线稿。
   - `device_model`（`assets/model.glb`）：经 LOD 优化与顶点量化的 glTF 2.0 二进制模型（目标 15k–30k 三角形，约 200–500 KiB），保留 PBR 金属/粗糙度材质与语义部件节点名（如 `model_hotspots` 映射侧键、鼠标按键、指示灯、接口）。
2. **原生 Direct3D 11 PBR 渲染器**：复用 Windows 端 GPUI 已静态链接的 `d3d11.dll` / `dxgi.dll`，内置轻量化 HLSL PBR Metallic-Roughness + Studio IBL + 4× MSAA + AgX 色调映射管线。离线渲染至 4× MSAA 目标后经双缓冲 Staging 提交为 GPUI `RenderImage`，确保弹窗、菜单、圆角、滚动与无障碍层完美合成且零 Airspace 遮挡问题（后续可平滑演进为 DXGI 共享纹理零拷贝）。
3. **按需渲染与托盘显存回收**：仅在相机拖拽/惯性阻尼、视角切换或硬件联动材质（LED/RGB/按键高亮）变化时渲染帧，静止时 0% GPU 占用；窗口最小化至托盘时主动释放 3D 显存资源。模型解析与边界限额独立于插件代码指纹，畸形或超限 GLB 优雅降级为静态预览图，不阻塞设备控制。

代价是需维护独立的轻量化 D3D11 PBR 渲染模块与 Blender 导出脚本；换取的是零浏览器依赖、~250 KiB 二进制增量、交互 120 FPS 流畅度与静止零功耗。

本决定扩展 `.rgp` 包内静态资源边界，配合 [ADR 0012](0012-dedicated-persistent-worker-and-event-bus.md) 的代码/资产摘要分离与 [ADR 0015](0015-universal-peripheral-plugin-platform.md) 的清单 v4 契约。
