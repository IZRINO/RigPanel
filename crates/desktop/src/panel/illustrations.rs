use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use gpui_kit::{
    AnyElement, App, AssetSource, Background, Context, Hsla, Image, ImageFormat,
    InteractiveElement, IntoElement, ObjectFit, ParentElement, RenderImage, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, SvgRenderer, accesskit::Role, div, img,
    linear_color_stop, linear_gradient, px, relative, svg,
};
use rigpanel_platform::{
    DeviceCategory, ModelRow, PluginDeviceImage, PluginImageFormat, load_plugin_device_images,
};

use super::Panel;
use crate::theme::{Palette, RADIUS_SHARP};

const DAC: &str = "rigpanel/illustrations/dac-amp.svg";
const BOX: &str = "rigpanel/illustrations/audio-box.svg";
const MOUSE: &str = "rigpanel/illustrations/mouse.svg";
const KEYBOARD: &str = "rigpanel/illustrations/keyboard.svg";
const DRAWINGS: &[(&str, &[u8])] = &[
    (
        DAC,
        include_bytes!("../../assets/illustrations/dac-amp.svg"),
    ),
    (
        BOX,
        include_bytes!("../../assets/illustrations/audio-box.svg"),
    ),
    (
        MOUSE,
        include_bytes!("../../assets/illustrations/mouse.svg"),
    ),
    (
        KEYBOARD,
        include_bytes!("../../assets/illustrations/keyboard.svg"),
    ),
];

pub(crate) struct DeviceAssets;

impl AssetSource for DeviceAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(data) = asset(DRAWINGS, path) {
            return Ok(Some(Cow::Borrowed(data)));
        }
        if matches!(
            path,
            "icons/battery.svg"
                | "icons/battery-charging.svg"
                | "icons/battery-low.svg"
                | "icons/battery-warning.svg"
                | "icons/layout-grid.svg"
                | "icons/plug.svg"
                | "icons/redo-2.svg"
                | "icons/rotate-ccw.svg"
                | "icons/shield.svg"
                | "icons/undo-2.svg"
        ) {
            return gpui_kit::assets::AllAssets.load(path);
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(
            DRAWINGS
                .iter()
                .filter_map(|(key, _)| key.starts_with(path).then_some((*key).into())),
        );
        Ok(paths)
    }
}

fn asset(assets: &[(&str, &'static [u8])], path: &str) -> Option<&'static [u8]> {
    assets
        .iter()
        .find(|(key, _)| *key == path)
        .map(|(_, data)| *data)
}

fn line_art(category: DeviceCategory, ink: Hsla) -> AnyElement {
    let name = match category {
        DeviceCategory::DacAmp => DAC,
        DeviceCategory::AudioBox => BOX,
        DeviceCategory::Mouse => MOUSE,
        DeviceCategory::Keyboard => KEYBOARD,
    };
    svg()
        .path(name)
        .w(px(192.))
        .h(px(96.))
        .text_color(ink)
        .into_any_element()
}

const MAX_CACHED_IMAGES: usize = 24;

type ImageKey = (String, String);

#[derive(Default)]
pub(super) struct DeviceImages {
    revision: u64,
    in_flight: bool,
    ready: HashMap<ImageKey, Arc<RenderImage>>,
    order: VecDeque<ImageKey>,
}

impl DeviceImages {
    pub(super) fn get(&self, row: &ModelRow) -> Option<Arc<RenderImage>> {
        let hash = row.content_sha256.as_ref()?;
        self.ready
            .get(&(row.plugin_id.clone(), hash.clone()))
            .cloned()
    }

    fn touch(&mut self, key: &ImageKey) {
        if let Some(pos) = self.order.iter().position(|existing| existing == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.clone());
    }

    fn insert(&mut self, key: ImageKey, image: Arc<RenderImage>, cx: &mut App) {
        if let Some(previous) = self.ready.insert(key.clone(), image) {
            cx.drop_image(previous, None);
        }
        self.touch(&key);
        while self.ready.len() > MAX_CACHED_IMAGES {
            let Some(evicted) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.ready.remove(&evicted) {
                cx.drop_image(old, None);
            }
        }
    }

    pub(super) fn release_all(&mut self, cx: &mut App) -> bool {
        self.revision = self.revision.wrapping_add(1);
        let had_work = !self.ready.is_empty() || self.in_flight;
        self.in_flight = false;
        self.order.clear();
        for (_, image) in self.ready.drain() {
            cx.drop_image(image, None);
        }
        had_work
    }
}

impl Panel {
    pub(super) fn load_device_images(&mut self, cx: &mut Context<Self>) {
        let images = &mut self.device_images;
        images.revision = images.revision.wrapping_add(1);
        let revision = images.revision;
        let mut requested = Vec::<ImageKey>::new();
        for row in self
            .dashboard
            .iter()
            .flat_map(|dashboard| &dashboard.devices)
            .filter(|row| row.package_image_declared)
        {
            let Some(hash) = row.content_sha256.as_ref() else {
                continue;
            };
            let key = (row.plugin_id.clone(), hash.clone());
            if !requested.contains(&key) {
                requested.push(key);
                if requested.len() >= MAX_CACHED_IMAGES {
                    break;
                }
            }
        }
        images.ready.retain(|key, image| {
            let keep = requested.contains(key);
            if !keep {
                cx.drop_image(image.clone(), None);
            }
            keep
        });
        images.order.retain(|key| images.ready.contains_key(key));
        for key in &requested {
            if images.ready.contains_key(key) {
                images.touch(key);
            }
        }
        let missing: Vec<_> = requested
            .into_iter()
            .filter(|id| !images.ready.contains_key(id))
            .collect();
        if missing.is_empty() {
            images.in_flight = false;
            return;
        }
        images.in_flight = true;
        let svg_renderer = cx.svg_renderer();
        let work = cx.background_executor().spawn(async move {
            load_plugin_device_images(&missing)
                .into_iter()
                .filter_map(|image| decode_package_image(image, &svg_renderer))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |view, cx| {
            let ready = work.await;
            let _ = view.update(cx, |view, cx| {
                if view.device_images.revision == revision {
                    view.device_images.in_flight = false;
                    for (key, image) in ready {
                        view.device_images.insert(key, image, cx);
                    }
                    cx.notify();
                } else {
                    for (_, image) in ready {
                        cx.drop_image(image, None);
                    }
                }
            });
        })
        .detach();
    }
}

fn decode_package_image(
    image: PluginDeviceImage,
    svg_renderer: &SvgRenderer,
) -> Option<(ImageKey, Arc<RenderImage>)> {
    let format = match image.format {
        PluginImageFormat::Png => ImageFormat::Png,
        PluginImageFormat::Webp => ImageFormat::Webp,
    };
    let raster = Image::from_bytes(format, image.bytes)
        .to_image_data(svg_renderer.clone())
        .ok()?;
    let size = raster.size(0);
    let decoded = (size.width.0 as u32, size.height.0 as u32);
    if raster.frame_count() != 1
        || (decoded != (image.width, image.height) && decoded != (image.height, image.width))
    {
        return None;
    }
    Some(((image.plugin_id, image.content_sha256), raster))
}

/// Soft anti-blend stage backdrop. GPUI 0.3 exposes only 2-stop linear gradients
/// (no radial gradient), so approximate DESIGN.md's `#162028 -> #0B1014` dark /
/// `#DAE2E8 -> #E6EBEF` light lift with a restrained vertical sheen.
fn stage_backdrop(p: Palette) -> Background {
    linear_gradient(
        180.,
        linear_color_stop(p.stage_glow, 0.),
        linear_color_stop(p.stage, 1.),
    )
}

pub(super) fn stage(
    row: &ModelRow,
    image: Option<Arc<RenderImage>>,
    p: Palette,
) -> impl IntoElement + use<> {
    let category = row.category;
    let image_label = if image.is_some() {
        "插件设备图"
    } else {
        "设备线稿"
    };
    let figure = if let Some(image) = image {
        // Reserve >= 10% safe padding on all edges inside the 124px stage (96px max height => 14px / 11.3%).
        img(image)
            .w_full()
            .max_w(relative(0.80))
            .h(px(96.))
            .object_fit(ObjectFit::Contain)
            .into_any_element()
    } else {
        line_art(category, p.muted)
    };
    div()
        .id("device-figure")
        .role(Role::Image)
        .aria_label(format!("{} · {image_label}", row.name))
        .w_full()
        .h(px(124.))
        .flex_shrink_0()
        .rounded(RADIUS_SHARP)
        .border_1()
        .border_color(p.border)
        .bg(stage_backdrop(p))
        .opacity(if row.connected { 1. } else { 0.42 })
        .flex()
        .items_center()
        .justify_center()
        .child(figure)
}
