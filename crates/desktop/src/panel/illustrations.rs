use std::borrow::Cow;

use gpui_kit::{
    AnyElement, AssetSource, Hsla, IntoElement, ObjectFit, ParentElement, SharedString, Styled,
    StyledImage, div, img, px, svg,
};
use rigpanel_platform::{DeviceCategory, ModelRow};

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

pub(super) fn stage(row: &ModelRow, ink: Hsla) -> impl IntoElement + use<> {
    let category = row.category;
    let figure = match declared_image(row) {
        Some(key) => img(key)
            .w(px(224.))
            .max_w_full()
            .h(px(104.))
            .object_fit(ObjectFit::Contain)
            .with_loading(move || line_art(category, ink))
            .with_fallback(move || line_art(category, ink))
            .into_any_element(),
        None => line_art(category, ink),
    };
    div()
        .h(px(112.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .opacity(if row.connected { 1. } else { 0.42 })
        .child(figure)
}
