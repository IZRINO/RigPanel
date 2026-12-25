//! Optional Settings-page interactive 3D viewport backed by offscreen D3D11 + GPUI `img(frame)`.
//!
//! Guarantees:
//! - Strictly lazy: zero D3D11 resources are created on Home or for plugins without `[device_model]`.
//! - Runs `.rgp` GLB extraction and parsing off the UI thread.
//! - Zero HWND airspace issues: GPUI dialogs, dropdowns, and notices layer naturally above `img(frame)`.
//! - Idle 0% GPU: damping loop stops automatically once camera converges.
//! - Seamless fallback to `preview.webp` / category line art (`illustrations::stage`) on any GLB or D3D11 error.
//! - Immediate resource release on leaving `SettingsPanel` or hiding window to tray.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::{Disableable, Selectable, Sizable, label::Label};
use gpui_kit::{prelude::*, *};
use rigpanel_platform::DeviceModelSpec;

use crate::panel::illustrations;
use crate::theme::controls::{Button, chamfer_backdrop, section_heading};
use crate::theme::{
    CAPTION, LH_CAPTION, Palette, RADIUS_CHAMFER, RADIUS_SHARP, focus_outline, mono_font,
};
use crate::viewport3d::{
    AdapterPreference, CameraPreset, DEFAULT_STAGE_HEIGHT, DEFAULT_STAGE_WIDTH, LoadedScene,
    OrbitCamera, SceneMode, TickMode, ViewportBridge, load_glb_bytes, pick_hotspot,
    screen_uv_to_ray,
};

use super::{SettingsPanel, Tab};

const DAMP_INTERVAL: Duration = Duration::from_millis(16);
const DRAG_ORBIT_RAD_PER_PX: f32 = 0.008;
const KEY_ORBIT_STEP_RAD: f32 = 0.14;
const DRAG_CLICK_THRESHOLD_PX: f32 = 4.0;
const VIEWPORT_HEIGHT_PX: f32 = 280.0;

enum ViewportStatus {
    Hidden,
    Loading,
    Active,
    Fallback { reason: &'static str },
}

enum LoadedOutcome {
    NotDeclared,
    Ready {
        spec: DeviceModelSpec,
        scene: Arc<LoadedScene>,
    },
    Failed(&'static str),
}

struct DragState {
    last_pos: Point<Pixels>,
    start_pos: Point<Pixels>,
    moved: bool,
}

pub(super) struct DeviceViewport {
    status: ViewportStatus,
    focus: FocusHandle,
    camera: OrbitCamera,
    presets: Vec<CameraPreset>,
    scene: Option<Arc<LoadedScene>>,
    bridge: Option<ViewportBridge>,
    fallback_image: Option<Arc<RenderImage>>,
    selected_hotspot: Option<usize>,
    dragging: Option<DragState>,
    last_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    last_tick: Option<Instant>,
    anim_task: Option<Task<()>>,
    load_revision: u64,
    _load_task: Option<Task<()>>,
}

impl DeviceViewport {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            status: ViewportStatus::Hidden,
            focus: cx.focus_handle(),
            camera: OrbitCamera::default(),
            presets: CameraPreset::list_for_spec(None),
            scene: None,
            bridge: None,
            fallback_image: None,
            selected_hotspot: None,
            dragging: None,
            last_bounds: Rc::new(Cell::new(None)),
            last_tick: None,
            anim_task: None,
            load_revision: 0,
            _load_task: None,
        }
    }

    pub(super) fn set_fallback_image(&mut self, image: Option<Arc<RenderImage>>) {
        self.fallback_image = image;
    }

    pub(super) fn is_visible(&self) -> bool {
        matches!(
            self.status,
            ViewportStatus::Active | ViewportStatus::Fallback { .. }
        )
    }

    pub(super) fn release_gpu(&mut self, cx: &mut App) {
        self.anim_task = None;
        self.dragging = None;
        self.last_tick = None;
        if let Some(bridge) = self.bridge.as_mut() {
            bridge.release_gpu_resources(|old| cx.drop_image(old, None));
        }
    }

    fn enter_fallback(&mut self, reason: &'static str, cx: &mut App) {
        self.release_gpu(cx);
        self.bridge = None;
        self.status = ViewportStatus::Fallback { reason };
    }

    fn ensure_bridge(&mut self) -> Option<&mut ViewportBridge> {
        let scene = self.scene.as_ref()?.clone();
        if self.bridge.is_none() {
            let mut bridge = ViewportBridge::new_capped(
                AdapterPreference::HardwareThenWarp,
                DEFAULT_STAGE_WIDTH,
                DEFAULT_STAGE_HEIGHT,
            );
            if bridge.set_scene(Some(scene)).is_err() {
                return None;
            }
            self.bridge = Some(bridge);
        }
        self.bridge.as_mut()
    }

    fn render_frame_now(&mut self, mode: TickMode, cx: &mut App) -> bool {
        if !matches!(self.status, ViewportStatus::Active) {
            return false;
        }
        let pose = self.camera.pose();
        let highlighted = self.selected_hotspot;
        let Some(bridge) = self.ensure_bridge() else {
            self.enter_fallback("无法初始化 3D 视口，已回退为设备预览图。", cx);
            return false;
        };
        bridge.mark_dirty();
        let effective_mode = if bridge.current_frame().is_none() {
            TickMode::Synchronous
        } else {
            mode
        };
        match bridge.tick(
            SceneMode::LoadedModel {
                camera: pose,
                highlighted_hotspot: highlighted,
            },
            effective_mode,
            |old| cx.drop_image(old, None),
        ) {
            Ok(_) => true,
            Err(_) => {
                self.enter_fallback("3D 渲染不可用，已回退为设备预览图。", cx);
                false
            }
        }
    }
}

impl SettingsPanel {
    pub(super) fn start_viewport_load(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(sha256) = self.state.row.content_sha256.clone() else {
            return;
        };
        let Some(platform_ctx) = self.platform_ctx.clone() else {
            return;
        };
        let plugin_id = self.state.row.plugin_id.clone();
        self.viewport.load_revision = self.viewport.load_revision.wrapping_add(1);
        let revision = self.viewport.load_revision;
        self.viewport.status = ViewportStatus::Loading;

        let work = cx.background_executor().spawn(async move {
            let Some(model) = rigpanel_platform::load_plugin_device_model_with(
                &platform_ctx,
                &plugin_id,
                &sha256,
            ) else {
                return LoadedOutcome::NotDeclared;
            };
            match load_glb_bytes(&model.glb_bytes, &model.hotspots) {
                Ok(scene) => LoadedOutcome::Ready {
                    spec: model.spec,
                    scene: Arc::new(scene),
                },
                Err(_) => LoadedOutcome::Failed("3D 模型解析失败，已回退为设备预览图。"),
            }
        });

        self.viewport._load_task = Some(cx.spawn_in(window, async move |view, cx| {
            let outcome = work.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.viewport.load_revision != revision {
                    return;
                }
                match outcome {
                    LoadedOutcome::NotDeclared => {
                        view.viewport.status = ViewportStatus::Hidden;
                    }
                    LoadedOutcome::Failed(reason) => {
                        view.viewport.enter_fallback(reason, cx);
                        cx.notify();
                    }
                    LoadedOutcome::Ready { spec, scene } => {
                        view.viewport.camera = OrbitCamera::from_model_spec(Some(&spec));
                        view.viewport.presets = CameraPreset::list_for_spec(Some(&spec));
                        view.viewport.scene = Some(scene);
                        view.viewport.selected_hotspot = None;
                        view.viewport.status = ViewportStatus::Active;
                        if window.is_visible() {
                            view.viewport.render_frame_now(TickMode::Synchronous, cx);
                        }
                        cx.notify();
                    }
                }
            });
        }));
    }

    pub(in crate::panel) fn release_viewport_gpu(&mut self, cx: &mut Context<Self>) {
        self.viewport.release_gpu(cx);
    }

    pub(in crate::panel) fn set_viewport_fallback_image(
        &mut self,
        image: Option<Arc<RenderImage>>,
    ) {
        self.viewport.set_fallback_image(image);
    }

    fn ensure_viewport_animation(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.viewport.anim_task.is_some() || !self.viewport.camera.is_dirty() {
            return;
        }
        if !matches!(self.viewport.status, ViewportStatus::Active) {
            return;
        }
        self.viewport.last_tick = Some(Instant::now());
        let executor = cx.background_executor().clone();
        self.viewport.anim_task = Some(cx.spawn_in(window, async move |view, cx| {
            loop {
                executor.timer(DAMP_INTERVAL).await;
                let keep_running = view
                    .update_in(cx, |view, window, cx| {
                        if !window.is_visible()
                            || !matches!(view.viewport.status, ViewportStatus::Active)
                        {
                            view.viewport.release_gpu(cx);
                            return false;
                        }
                        let now = Instant::now();
                        let dt = view.viewport.last_tick.replace(now).map_or(0.016, |prev| {
                            now.saturating_duration_since(prev).as_secs_f32()
                        });
                        let moved = view.viewport.camera.step(dt);
                        if !moved {
                            view.viewport.anim_task = None;
                            return false;
                        }
                        let settled = !view.viewport.camera.is_dirty();
                        let mode = if settled {
                            TickMode::Synchronous
                        } else {
                            TickMode::Pipelined
                        };
                        let ok = view.viewport.render_frame_now(mode, cx);
                        cx.notify();
                        if !ok || settled {
                            view.viewport.anim_task = None;
                            false
                        } else {
                            true
                        }
                    })
                    .unwrap_or(false);
                if !keep_running {
                    break;
                }
            }
        }));
    }

    fn activate_hotspot(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(target) = self
            .viewport
            .scene
            .as_ref()
            .and_then(|scene| scene.hotspots.get(idx))
            .map(|h| h.target.clone())
        else {
            return;
        };
        self.viewport.selected_hotspot = Some(idx);
        if target == "audio.eq.peq" && self.has_equalizer() {
            self.state.tab = Tab::Equalizer;
        } else if self.has_adjust_tab() {
            self.state.tab = Tab::Adjust;
        }
        self.viewport.render_frame_now(TickMode::Synchronous, cx);
        cx.notify();
    }

    fn handle_viewport_click(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(bounds) = self.viewport.last_bounds.get() else {
            return;
        };
        let Some(scene) = self.viewport.scene.as_ref() else {
            return;
        };
        if scene.hotspots.is_empty() {
            return;
        }
        let (render_w, render_h) = self
            .viewport
            .bridge
            .as_ref()
            .map(|b| b.active_dimensions())
            .unwrap_or((DEFAULT_STAGE_WIDTH, DEFAULT_STAGE_HEIGHT));
        let aspect = (render_w as f32) / (render_h.max(1) as f32);
        let Some(uv) = contained_uv(position, bounds, aspect) else {
            return;
        };
        let ray = screen_uv_to_ray(uv, &self.viewport.camera, aspect);
        let volumes = scene.hotspot_volumes();
        if let Some(hit) = pick_hotspot(&ray, &volumes) {
            self.activate_hotspot(hit, cx);
        }
    }

    pub(super) fn render_device_viewport(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.viewport.is_visible() {
            return None;
        }

        let palette = Palette::new(cx);
        let active_frame = if matches!(self.viewport.status, ViewportStatus::Active) {
            if window.is_visible()
                && self
                    .viewport
                    .bridge
                    .as_ref()
                    .and_then(ViewportBridge::current_frame)
                    .is_none()
            {
                self.viewport.render_frame_now(TickMode::Synchronous, cx);
            }
            self.viewport
                .bridge
                .as_ref()
                .and_then(ViewportBridge::current_frame)
                .cloned()
        } else {
            None
        };

        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(section_heading("device-viewport-heading", "设备外观", cx))
            .when_some(
                self.viewport
                    .selected_hotspot
                    .and_then(|idx| self.viewport.scene.as_ref()?.hotspots.get(idx)),
                |row, hotspot| {
                    row.child(
                        div()
                            .id("viewport-selected-hotspot")
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .px_2()
                            .py_0p5()
                            .rounded(RADIUS_SHARP)
                            .bg(palette.accent_subtle)
                            .border_1()
                            .border_color(palette.accent)
                            .child(
                                Label::new(hotspot.label.clone())
                                    .text_size(CAPTION)
                                    .line_height(LH_CAPTION)
                                    .text_color(palette.ink),
                            )
                            .child(
                                Label::new(hotspot.target.clone())
                                    .font(mono_font(cx))
                                    .text_size(CAPTION)
                                    .line_height(LH_CAPTION)
                                    .text_color(palette.accent_ink),
                            ),
                    )
                },
            );

        let stage_el: AnyElement = match (&self.viewport.status, active_frame) {
            (ViewportStatus::Active, Some(frame)) => {
                let bounds_cell = Rc::clone(&self.viewport.last_bounds);
                let stage_bg = linear_gradient(
                    180.,
                    linear_color_stop(palette.stage_glow, 0.),
                    linear_color_stop(palette.stage, 1.),
                );
                div()
                    .id("device-viewport-stage")
                    .accessibility_id("device-viewport-stage")
                    .role(Role::Image)
                    .aria_label(format!(
                        "{} · 交互 3D 视口（拖拽旋转，滚轮缩放，方向键旋转，R 重置）",
                        self.state.row.name
                    ))
                    .track_focus(&self.viewport.focus)
                    .tab_index(0)
                    .relative()
                    .w_full()
                    .h(px(VIEWPORT_HEIGHT_PX))
                    .rounded(RADIUS_SHARP)
                    .border_1()
                    .border_color(palette.border)
                    .bg(stage_bg)
                    .overflow_hidden()
                    .cursor_grab()
                    .focus_visible(move |style| focus_outline(style, palette))
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                bounds_cell.set(Some(bounds));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
                    .child(img(frame).w_full().h_full().object_fit(ObjectFit::Contain))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &MouseDownEvent, window, cx| {
                            view.viewport.focus.focus(window, cx);
                            view.viewport.dragging = Some(DragState {
                                last_pos: event.position,
                                start_pos: event.position,
                                moved: false,
                            });
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
                        let Some(drag) = view.viewport.dragging.as_mut() else {
                            return;
                        };
                        if !event.dragging() {
                            view.viewport.dragging = None;
                            return;
                        }
                        let dx = f32::from(event.position.x - drag.last_pos.x);
                        let dy = f32::from(event.position.y - drag.last_pos.y);
                        drag.last_pos = event.position;
                        let total_dist = (f32::from(event.position.x - drag.start_pos.x)).abs()
                            + (f32::from(event.position.y - drag.start_pos.y)).abs();
                        if total_dist > DRAG_CLICK_THRESHOLD_PX {
                            drag.moved = true;
                        }
                        if dx != 0.0 || dy != 0.0 {
                            view.viewport
                                .camera
                                .orbit_by(-dx * DRAG_ORBIT_RAD_PER_PX, dy * DRAG_ORBIT_RAD_PER_PX);
                            view.ensure_viewport_animation(window, cx);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|view, event: &MouseUpEvent, _, cx| {
                            let drag = view.viewport.dragging.take();
                            if drag.is_some_and(|d| !d.moved) {
                                view.handle_viewport_click(event.position, cx);
                            }
                        }),
                    )
                    .on_scroll(cx.listener(|view, event: &ScrollEvent, window, cx| {
                        let lines = match event.delta {
                            ScrollDelta::Lines(delta) => delta.y,
                            ScrollDelta::Pixels(delta) => f32::from(delta.y) / 24.0,
                        };
                        if lines != 0.0 {
                            view.viewport.camera.zoom_wheel(lines);
                            view.ensure_viewport_animation(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        let key = event.keystroke.key.as_str();
                        let handled = match key {
                            "left" => {
                                view.viewport.camera.orbit_by(KEY_ORBIT_STEP_RAD, 0.0);
                                true
                            }
                            "right" => {
                                view.viewport.camera.orbit_by(-KEY_ORBIT_STEP_RAD, 0.0);
                                true
                            }
                            "up" => {
                                view.viewport.camera.orbit_by(0.0, KEY_ORBIT_STEP_RAD);
                                true
                            }
                            "down" => {
                                view.viewport.camera.orbit_by(0.0, -KEY_ORBIT_STEP_RAD);
                                true
                            }
                            "=" | "+" => {
                                view.viewport.camera.zoom_scale(0.88);
                                true
                            }
                            "-" | "_" => {
                                view.viewport.camera.zoom_scale(1.14);
                                true
                            }
                            "r" | "0" => {
                                view.viewport.camera.reset();
                                true
                            }
                            _ => false,
                        };
                        if handled {
                            view.ensure_viewport_animation(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .into_any_element()
            }
            (ViewportStatus::Fallback { reason }, _) => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(illustrations::stage(
                    &self.state.row,
                    self.viewport.fallback_image.clone(),
                    palette,
                ))
                .child(
                    Label::new(*reason)
                        .id("device-viewport-fallback-reason")
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .text_color(palette.muted),
                )
                .into_any_element(),
            _ => return None,
        };

        let controls_row = matches!(self.viewport.status, ViewportStatus::Active).then(|| {
            let presets = self.viewport.presets.clone();
            let hotspots: Vec<(usize, String, String)> = self
                .viewport
                .scene
                .as_ref()
                .map(|scene| {
                    scene
                        .hotspots
                        .iter()
                        .enumerate()
                        .map(|(i, h)| (i, h.label.clone(), h.target.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let selected = self.viewport.selected_hotspot;

            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .children(presets.into_iter().enumerate().map(|(idx, preset)| {
                            let id = format!("viewport-preset-item-{idx}");
                            let preset_for_click = preset.clone();
                            Button::new(id.clone())
                                .accessibility_id(id)
                                .small()
                                .outline()
                                .label(preset.label)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.viewport.camera.apply_preset(&preset_for_click);
                                    view.ensure_viewport_animation(window, cx);
                                }))
                        }))
                        .child(
                            Button::new("viewport-preset-reset")
                                .accessibility_id("viewport-preset-reset")
                                .small()
                                .ghost()
                                .label("重置")
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.viewport.camera.reset();
                                    view.ensure_viewport_animation(window, cx);
                                })),
                        ),
                )
                .when(!hotspots.is_empty(), |col| {
                    col.child(
                        div()
                            .id("viewport-hotspot-list")
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Label::new("交互热点")
                                    .text_size(CAPTION)
                                    .line_height(LH_CAPTION)
                                    .text_color(palette.muted),
                            )
                            .children(hotspots.into_iter().map(|(idx, label, target)| {
                                let id = format!("viewport-hotspot-{idx}");
                                Button::new(id.clone())
                                    .accessibility_id(id)
                                    .aria_description(format!("定位至 {target}"))
                                    .small()
                                    .selected(selected == Some(idx))
                                    .label(label)
                                    .disabled(false)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.activate_hotspot(idx, cx);
                                    }))
                            })),
                    )
                })
        });

        Some(
            div()
                .id("device-viewport-card")
                .relative()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .child(chamfer_backdrop(
                    palette.panel_background(),
                    palette.border,
                    RADIUS_CHAMFER,
                ))
                .child(header)
                .child(stage_el)
                .children(controls_row)
                .into_any_element(),
        )
    }
}

/// Maps window mouse position to `[0, 1]^2` UV inside an `ObjectFit::Contain` rendered frame.
fn contained_uv(
    position: Point<Pixels>,
    bounds: Bounds<Pixels>,
    image_aspect: f32,
) -> Option<[f32; 2]> {
    let bw = f32::from(bounds.size.width);
    let bh = f32::from(bounds.size.height);
    if bw <= 1.0 || bh <= 1.0 || !image_aspect.is_finite() || image_aspect <= 0.0 {
        return None;
    }
    let box_aspect = bw / bh;
    let (img_w, img_h) = if box_aspect > image_aspect {
        (bh * image_aspect, bh)
    } else {
        (bw, bw / image_aspect)
    };
    let origin_x = f32::from(bounds.origin.x) + (bw - img_w) * 0.5;
    let origin_y = f32::from(bounds.origin.y) + (bh - img_h) * 0.5;
    let u = (f32::from(position.x) - origin_x) / img_w;
    let v = (f32::from(position.y) - origin_y) / img_h;
    if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
        Some([u, v])
    } else {
        None
    }
}
