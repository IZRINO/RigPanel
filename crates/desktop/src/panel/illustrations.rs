use std::{borrow::Cow, collections::HashMap, sync::Arc};

use gpui_kit::{
    AnyElement, AssetSource, Context, Hsla, Image, ImageFormat, InteractiveElement, IntoElement,
    ObjectFit, ParentElement, RenderImage, SharedString, StatefulInteractiveElement, Styled,
    StyledImage, SvgRenderer, accesskit::Role, div, img, px, svg,
};
use rigpanel_platform::{
    DeviceCategory, ModelRow, PluginDeviceImage, PluginImageFormat, load_plugin_device_images,
};

use super::Panel;

include!(concat!(env!("OUT_DIR"), "/hardware_assets.rs"));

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

pub(super) struct DeviceAssets;

impl AssetSource for DeviceAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(data) = asset(DRAWINGS, path).or_else(|| asset(HARDWARE_ASSETS, path)) {
            return Ok(Some(Cow::Borrowed(data)));
        }
        if matches!(
            path,
            "icons/battery.svg"
                | "icons/battery-charging.svg"
                | "icons/battery-low.svg"
                | "icons/battery-warning.svg"
                | "icons/plug.svg"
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
                .chain(HARDWARE_ASSETS)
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

fn declared_image(row: &ModelRow) -> Option<String> {
    let key = format!("hardware/{}/{}", row.plugin_id, row.image_asset?);
    asset(HARDWARE_ASSETS, &key).map(|_| key)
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

type ImageKey = (String, String);

#[derive(Default)]
pub(super) struct DeviceImages {
    revision: u64,
    ready: HashMap<ImageKey, Arc<RenderImage>>,
}

impl DeviceImages {
    pub(super) fn get(&self, row: &ModelRow) -> Option<Arc<RenderImage>> {
        let hash = row.content_sha256.as_ref()?;
        self.ready
            .get(&(row.plugin_id.clone(), hash.clone()))
            .cloned()
    }
}

impl Panel {
    pub(super) fn load_device_images(&mut self, cx: &mut Context<Self>) {
        let images = &mut self.device_images;
        images.revision = images.revision.wrapping_add(1);
        let revision = images.revision;
        let requested: Vec<_> = self
            .dashboard
            .iter()
            .flat_map(|dashboard| &dashboard.devices)
            .filter(|row| row.package_image_declared)
            .filter_map(|row| Some((row.plugin_id.clone(), row.content_sha256.clone()?)))
            .collect();
        images.ready.retain(|key, image| {
            let keep = requested.contains(key);
            if !keep {
                cx.drop_image(image.clone(), None);
            }
            keep
        });
        let missing: Vec<_> = requested
            .into_iter()
            .filter(|id| !images.ready.contains_key(id))
            .collect();
        if missing.is_empty() {
            return;
        }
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
                    view.device_images.ready.extend(ready);
                    cx.notify();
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

pub(super) fn stage(
    row: &ModelRow,
    image: Option<Arc<RenderImage>>,
    ink: Hsla,
) -> impl IntoElement + use<> {
    let category = row.category;
    let image_label = if image.is_some() {
        "插件设备图"
    } else if declared_image(row).is_some() {
        "设备图"
    } else {
        "设备线稿"
    };
    let figure = if let Some(image) = image {
        img(image)
            .w(px(224.))
            .max_w_full()
            .h(px(104.))
            .object_fit(ObjectFit::Contain)
            .into_any_element()
    } else {
        match declared_image(row) {
            Some(key) => img(key)
                .w(px(224.))
                .max_w_full()
                .h(px(104.))
                .object_fit(ObjectFit::Contain)
                .with_loading(move || line_art(category, ink))
                .with_fallback(move || line_art(category, ink))
                .into_any_element(),
            None => line_art(category, ink),
        }
    };
    div()
        .id("device-figure")
        .role(Role::Image)
        .aria_label(format!("{} · {image_label}", row.name))
        .h(px(112.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .opacity(if row.connected { 1. } else { 0.42 })
        .child(figure)
}
