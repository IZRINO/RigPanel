use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use gpui_kit::{
    AnyElement, App, AssetSource, Background, Bounds, Context, Hsla, Image, ImageFormat,
    InteractiveElement, IntoElement, ObjectFit, ParentElement, RenderImage, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, SvgRenderer, accesskit::Role, canvas, div,
    fill, hsla, img, linear_color_stop, linear_gradient, point, px, relative, size, svg,
};
use rigpanel_platform::{
    DeviceCategory, ModelRow, PluginDeviceImage, PluginImageFormat, load_plugin_device_images_with,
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

gpui_kit::assets::icon_assets!(
    RigPanelIcons,
    [
        ArrowLeft,
        Battery,
        BatteryCharging,
        BatteryLow,
        BatteryWarning,
        Check,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        CircleAlert,
        CircleCheck,
        CircleX,
        Close,
        Copy,
        Ellipsis,
        Eye,
        EyeOff,
        FolderOpen,
        Inbox,
        Info,
        Layers,
        LayoutGrid,
        Loader,
        Minus,
        Plug,
        Plus,
        Redo2,
        RefreshCw,
        RotateCcw,
        Search,
        Settings,
        Shield,
        TriangleAlert,
        Undo2,
        WindowClose,
        WindowMaximize,
        WindowMinimize,
        WindowRestore,
        Workflow,
    ]
);

pub(crate) struct DeviceAssets;

impl AssetSource for DeviceAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(data) = asset(DRAWINGS, path) {
            return Ok(Some(Cow::Borrowed(data)));
        }
        RigPanelIcons.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = RigPanelIcons.list(path)?;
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

pub(super) fn line_art(category: DeviceCategory, ink: Hsla) -> AnyElement {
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

pub(super) const MAX_CACHED_IMAGES: usize = 16;
pub(super) const MAX_CACHED_DECODED_BYTES: usize = 16 * 1024 * 1024;

pub(super) type ImageKey = (String, String);

struct CachedImage<V> {
    value: V,
    bytes: usize,
}

pub(super) struct ImageCache<V> {
    pub(super) revision: u64,
    pub(super) in_flight: bool,
    ready: HashMap<ImageKey, CachedImage<V>>,
    order: VecDeque<ImageKey>,
    total_bytes: usize,
}

impl<V> Default for ImageCache<V> {
    fn default() -> Self {
        Self {
            revision: 0,
            in_flight: false,
            ready: HashMap::new(),
            order: VecDeque::new(),
            total_bytes: 0,
        }
    }
}

impl<V> ImageCache<V> {
    pub(super) fn get(&self, key: &ImageKey) -> Option<&V> {
        self.ready.get(key).map(|entry| &entry.value)
    }

    fn touch(&mut self, key: &ImageKey) {
        if let Some(pos) = self.order.iter().position(|existing| existing == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.clone());
    }

    fn remove_entry(&mut self, key: &ImageKey) -> Option<V> {
        let entry = self.ready.remove(key)?;
        self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
        Some(entry.value)
    }

    pub(super) fn insert(
        &mut self,
        key: ImageKey,
        value: V,
        bytes: usize,
        mut on_drop: impl FnMut(V),
    ) {
        if bytes > MAX_CACHED_DECODED_BYTES {
            on_drop(value);
            return;
        }
        if let Some(previous) = self.remove_entry(&key) {
            on_drop(previous);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.ready.insert(key.clone(), CachedImage { value, bytes });
        self.touch(&key);
        while self.ready.len() > MAX_CACHED_IMAGES || self.total_bytes > MAX_CACHED_DECODED_BYTES {
            let Some(evicted) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.remove_entry(&evicted) {
                on_drop(old);
            }
        }
    }

    fn retain_requested(&mut self, requested: &[ImageKey], mut on_drop: impl FnMut(V)) {
        let removed: Vec<ImageKey> = self
            .ready
            .keys()
            .filter(|key| !requested.contains(key))
            .cloned()
            .collect();
        for key in removed {
            if let Some(old) = self.remove_entry(&key) {
                on_drop(old);
            }
        }
        self.order.retain(|key| self.ready.contains_key(key));
        for key in requested {
            if self.ready.contains_key(key) {
                self.touch(key);
            }
        }
    }

    pub(super) fn release_all(&mut self, mut on_drop: impl FnMut(V)) -> bool {
        self.revision = self.revision.wrapping_add(1);
        let had_work = !self.ready.is_empty() || self.in_flight;
        self.in_flight = false;
        self.order.clear();
        self.total_bytes = 0;
        for (_, entry) in self.ready.drain() {
            on_drop(entry.value);
        }
        had_work
    }
}

#[derive(Default)]
pub(super) struct DeviceImages {
    cache: ImageCache<Arc<RenderImage>>,
}

impl DeviceImages {
    pub(super) fn get(&self, row: &ModelRow) -> Option<Arc<RenderImage>> {
        let hash = row.content_sha256.as_ref()?;
        self.cache
            .get(&(row.plugin_id.clone(), hash.clone()))
            .cloned()
    }

    fn insert(&mut self, key: ImageKey, image: Arc<RenderImage>, bytes: usize, cx: &mut App) {
        self.cache
            .insert(key, image, bytes, |old| cx.drop_image(old, None));
    }

    pub(super) fn release_all(&mut self, cx: &mut App) -> bool {
        self.cache.release_all(|old| cx.drop_image(old, None))
    }
}

#[derive(Default)]
pub(super) struct SurfaceImages {
    pub(super) cache: ImageCache<Arc<RenderImage>>,
}

impl SurfaceImages {
    pub(super) fn get(
        &self,
        plugin_id: &str,
        view_id: &str,
        sha256: &str,
    ) -> Option<Arc<RenderImage>> {
        self.cache
            .get(&(format!("{plugin_id}#{view_id}"), sha256.to_owned()))
            .cloned()
    }

    pub(super) fn insert(
        &mut self,
        key: ImageKey,
        image: Arc<RenderImage>,
        bytes: usize,
        cx: &mut App,
    ) {
        self.cache
            .insert(key, image, bytes, |old| cx.drop_image(old, None));
    }

    pub(super) fn release_all(&mut self, cx: &mut App) -> bool {
        self.cache.release_all(|old| cx.drop_image(old, None))
    }
}

pub(super) fn decode_raw_image(
    key: ImageKey,
    format: PluginImageFormat,
    expected_width: u32,
    expected_height: u32,
    bytes: Vec<u8>,
    svg_renderer: &SvgRenderer,
) -> Option<(ImageKey, Arc<RenderImage>, usize)> {
    let format = match format {
        PluginImageFormat::Png => ImageFormat::Png,
        PluginImageFormat::Webp => ImageFormat::Webp,
    };
    let raster = Image::from_bytes(format, bytes)
        .to_image_data(svg_renderer.clone())
        .ok()?;
    let size = raster.size(0);
    let width = u32::try_from(size.width.0).ok()?;
    let height = u32::try_from(size.height.0).ok()?;
    let decoded = (width, height);
    if raster.frame_count() != 1
        || (decoded != (expected_width, expected_height)
            && decoded != (expected_height, expected_width))
    {
        return None;
    }
    let bytes = decoded_image_bytes(&raster)?;
    if bytes > MAX_CACHED_DECODED_BYTES {
        return None;
    }
    Some((key, raster, bytes))
}

impl Panel {
    pub(super) fn load_device_images(&mut self, cx: &mut Context<Self>) {
        let cache = &mut self.device_images.cache;
        cache.revision = cache.revision.wrapping_add(1);
        let revision = cache.revision;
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
        cache.retain_requested(&requested, |old| cx.drop_image(old, None));
        let missing: Vec<_> = requested
            .into_iter()
            .filter(|id| !cache.ready.contains_key(id))
            .collect();
        if missing.is_empty() {
            cache.in_flight = false;
            return;
        }
        cache.in_flight = true;
        let svg_renderer = cx.svg_renderer();
        let platform_ctx = self.platform_ctx.clone();
        let work = cx.background_executor().spawn(async move {
            let Some(ctx) = platform_ctx.as_ref() else {
                return Vec::new();
            };
            load_plugin_device_images_with(ctx, &missing)
                .into_iter()
                .filter_map(|image| decode_package_image(image, &svg_renderer))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |view, cx| {
            let ready = work.await;
            let _ = view.update(cx, |view, cx| {
                if view.device_images.cache.revision == revision {
                    view.device_images.cache.in_flight = false;
                    // Insert in reverse order so the earliest dashboard cards stay MRU
                    // if the aggregate decoded footprint exceeds MAX_CACHED_DECODED_BYTES.
                    for (key, image, bytes) in ready.into_iter().rev() {
                        view.device_images.insert(key, image, bytes, cx);
                    }
                    cx.notify();
                } else {
                    for (_, image, _) in ready {
                        cx.drop_image(image, None);
                    }
                }
            });
        })
        .detach();
    }
}

fn decoded_image_bytes(raster: &RenderImage) -> Option<usize> {
    let mut total = 0usize;
    for frame in 0..raster.frame_count() {
        let size = raster.size(frame);
        let width = usize::try_from(size.width.0).ok()?;
        let height = usize::try_from(size.height.0).ok()?;
        if width == 0 || height == 0 {
            return None;
        }
        let frame_bytes = width.checked_mul(height)?.checked_mul(4)?;
        total = total.checked_add(frame_bytes)?;
    }
    Some(total)
}

fn decode_package_image(
    image: PluginDeviceImage,
    svg_renderer: &SvgRenderer,
) -> Option<(ImageKey, Arc<RenderImage>, usize)> {
    decode_raw_image(
        (image.plugin_id, image.content_sha256),
        image.format,
        image.width,
        image.height,
        image.bytes,
        svg_renderer,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StageFigureKind {
    PluginImage,
    CategoryLineArt,
}

fn resolve_stage_figure(has_image: bool) -> (StageFigureKind, &'static str) {
    if has_image {
        (StageFigureKind::PluginImage, "插件设备图")
    } else {
        (StageFigureKind::CategoryLineArt, "设备线稿")
    }
}

/// Soft anti-blend stage backdrop. GPUI 0.3 exposes only 2-stop linear gradients
/// (no radial gradient), so approximate DESIGN.md's `#162028 -> #0B1014` dark /
/// `#DAE2E8 -> #E6EBEF` light lift with a restrained vertical sheen.
pub(super) fn stage_backdrop(p: Palette) -> Background {
    linear_gradient(
        180.,
        linear_color_stop(p.stage_glow, 0.),
        linear_color_stop(p.stage, 1.),
    )
}

pub(super) fn optical_reticle(active: bool, connected: bool, p: Palette) -> AnyElement {
    let is_dark = p.mode.is_dark();
    let inner_shadow = if is_dark {
        hsla(0., 0., 0., 0.45)
    } else {
        p.ink.opacity(0.08)
    };
    let dot_color = p.ink.opacity(if is_dark { 0.04 } else { 0.06 });
    let bracket_color = if active && connected {
        p.accent
    } else {
        p.control_border
            .opacity(if connected { 0.55 } else { 0.35 })
    };
    let side_tick_color = p.control_border.opacity(0.42);
    let center_tick_color = if active && connected {
        p.accent.opacity(0.85)
    } else {
        p.control_border.opacity(0.65)
    };
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x0 = bounds.origin.x;
            let y0 = bounds.origin.y;
            let w = bounds.size.width;
            let h = bounds.size.height;
            if w <= px(16.) || h <= px(16.) {
                return;
            }
            let right = x0 + w;
            let bottom = y0 + h;

            // Top 1px inner bay shadow edge.
            window.paint_quad(fill(
                Bounds::new(point(x0, y0), size(w, px(1.))),
                inner_shadow,
            ));

            // 16px optical calibration dot matrix.
            let mut y = y0 + px(16.);
            while y <= bottom - px(14.) {
                let mut x = x0 + px(16.);
                while x <= right - px(12.) {
                    window.paint_quad(fill(
                        Bounds::new(point(x, y), size(px(1.), px(1.))),
                        dot_color,
                    ));
                    x += px(16.);
                }
                y += px(16.);
            }

            // Four 6px L-brackets inset 6px from stage edges.
            let inset = px(6.);
            let arm = px(6.);
            let t = px(1.);
            let l = x0 + inset;
            let r = right - inset;
            let top = y0 + inset;
            let bot = bottom - inset;
            for rect in [
                Bounds::new(point(l, top), size(arm, t)),
                Bounds::new(point(l, top), size(t, arm)),
                Bounds::new(point(r - arm, top), size(arm, t)),
                Bounds::new(point(r - t, top), size(t, arm)),
                Bounds::new(point(l, bot - t), size(arm, t)),
                Bounds::new(point(l, bot - arm), size(t, arm)),
                Bounds::new(point(r - arm, bot - t), size(arm, t)),
                Bounds::new(point(r - t, bot - arm), size(t, arm)),
            ] {
                window.paint_quad(fill(rect, bracket_color));
            }

            // Sparse 3-point bottom datum ticks (quarter 3px + center 5px).
            let tick_base = bottom - px(2.);
            for (frac, tick_h, color) in [
                (0.25_f32, px(3.), side_tick_color),
                (0.50_f32, px(5.), center_tick_color),
                (0.75_f32, px(3.), side_tick_color),
            ] {
                let tx = (x0 + w * frac).round();
                window.paint_quad(fill(
                    Bounds::new(point(tx, tick_base - tick_h), size(px(1.), tick_h)),
                    color,
                ));
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

pub(super) fn stage(
    row: &ModelRow,
    image: Option<Arc<RenderImage>>,
    active: bool,
    p: Palette,
) -> impl IntoElement + use<> {
    let category = row.category;
    let (figure_kind, image_label) = resolve_stage_figure(image.is_some());
    let figure = match (figure_kind, image) {
        (StageFigureKind::PluginImage, Some(image)) => {
            // Reserve >= 10% safe padding on all edges inside the 124px stage (96px max height => 14px / 11.3%).
            img(image)
                .w_full()
                .max_w(relative(0.80))
                .h(px(96.))
                .object_fit(ObjectFit::Contain)
                .into_any_element()
        }
        _ => line_art(category, p.muted),
    };
    div()
        .id("device-figure")
        .relative()
        .overflow_hidden()
        .role(Role::Image)
        .aria_label(format!("{} · {image_label}", row.name))
        .w_full()
        .h(px(124.))
        .flex_shrink_0()
        .rounded(RADIUS_SHARP)
        .border_1()
        .border_color(p.border.opacity(0.55))
        .bg(stage_backdrop(p))
        .flex()
        .items_center()
        .justify_center()
        .child(optical_reticle(active, row.connected, p))
        .child(
            div()
                .w_full()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .opacity(if row.connected { 1. } else { 0.58 })
                .child(figure),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: &str) -> ImageKey {
        (id.to_owned(), "a".repeat(64))
    }

    // Verified 2x3 lossless transparent VP8L WebP fixture (same bytes as plugin-luau resources tests).
    fn tiny_transparent_webp() -> Vec<u8> {
        vec![
            0x52, 0x49, 0x46, 0x46, 0x1e, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50,
            0x38, 0x4c, 0x11, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x80, 0x00, 0x10, 0x07, 0x50, 0xaa,
            0x6e, 0x54, 0xbb, 0xbe, 0x81, 0x88, 0xe8, 0x7f, 0x00, 0x00,
        ]
    }

    // Verified 2x3 lossy VP8X + ALPH + VP8 WebP fixture (same bytes as plugin-luau resources tests).
    fn tiny_alpha_lossy_webp() -> Vec<u8> {
        vec![
            0x52, 0x49, 0x46, 0x46, 0x5e, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50,
            0x38, 0x58, 0x0a, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x02,
            0x00, 0x00, 0x41, 0x4c, 0x50, 0x48, 0x07, 0x00, 0x00, 0x00, 0x00, 0xbe, 0xbe, 0xbe,
            0xbe, 0xbe, 0xbe, 0x00, 0x56, 0x50, 0x38, 0x20, 0x30, 0x00, 0x00, 0x00, 0xf0, 0x01,
            0x00, 0x9d, 0x01, 0x2a, 0x02, 0x00, 0x03, 0x00, 0x01, 0x40, 0x26, 0x25, 0xa0, 0x02,
            0x74, 0xba, 0x01, 0xf8, 0x00, 0x05, 0xf4, 0x00, 0x00, 0xfe, 0xf1, 0x4d, 0xaf, 0xfd,
            0xc1, 0xc7, 0xb0, 0x71, 0xec, 0x1c, 0x7e, 0xf5, 0xbf, 0xfc, 0xc1, 0x2b, 0xf2, 0x0d,
            0xca, 0x80, 0x00, 0x00,
        ]
    }

    #[test]
    fn manifest_v3_transparent_webp_takes_priority_over_line_art() {
        let renderer = SvgRenderer::new(Arc::new(DeviceAssets));
        for (id, payload) in [
            ("fixture.preview.vp8l", tiny_transparent_webp()),
            ("fixture.preview.vp8_alpha", tiny_alpha_lossy_webp()),
        ] {
            let image = PluginDeviceImage {
                plugin_id: id.into(),
                content_sha256: "b".repeat(64),
                format: PluginImageFormat::Webp,
                width: 2,
                height: 3,
                bytes: payload,
            };
            let decoded = decode_package_image(image, &renderer);
            let Some((decoded_key, raster, bytes)) = decoded else {
                panic!("valid transparent WebP ({id}) must decode");
            };
            assert_eq!(decoded_key, (id.into(), "b".repeat(64)));
            assert_eq!(bytes, 2 * 3 * 4);
            assert_eq!(raster.frame_count(), 1);
        }
        assert_eq!(
            resolve_stage_figure(true),
            (StageFigureKind::PluginImage, "插件设备图")
        );
    }

    #[test]
    fn missing_and_corrupted_webp_downgrade_safely_to_line_art() {
        assert_eq!(
            resolve_stage_figure(false),
            (StageFigureKind::CategoryLineArt, "设备线稿")
        );
        let renderer = SvgRenderer::new(Arc::new(DeviceAssets));
        let damaged_vp8l = vec![
            0x52, 0x49, 0x46, 0x46, 0x12, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50,
            0x38, 0x4c, 0x05, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x80, 0x00, 0x10, 0x00,
        ];
        let mut truncated = tiny_transparent_webp();
        truncated.truncate(truncated.len() - 4);
        let cases = vec![
            Vec::new(),
            b"RIFF\x04\x00\x00\x00WEBP".to_vec(),
            damaged_vp8l,
            truncated,
            b"not a webp payload at all".to_vec(),
        ];
        for payload in cases {
            let image = PluginDeviceImage {
                plugin_id: "fixture.bad".into(),
                content_sha256: "c".repeat(64),
                format: PluginImageFormat::Webp,
                width: 2,
                height: 3,
                bytes: payload,
            };
            assert!(decode_package_image(image, &renderer).is_none());
        }
        assert_eq!(
            resolve_stage_figure(None::<Arc<RenderImage>>.is_some()),
            (StageFigureKind::CategoryLineArt, "设备线稿")
        );
    }

    #[test]
    fn lru_evicts_by_count_cap_and_invokes_drop_hook() {
        let mut cache = ImageCache::<u32>::default();
        let mut dropped = Vec::new();
        for i in 0..MAX_CACHED_IMAGES as u32 {
            cache.insert(key(&format!("p{i}")), i, 1024, |v| dropped.push(v));
        }
        assert_eq!(cache.ready.len(), MAX_CACHED_IMAGES);
        assert!(dropped.is_empty());

        // Touch p0 so p1 becomes the least recently used entry.
        cache.touch(&key("p0"));
        cache.insert(key("p16"), 16, 1024, |v| dropped.push(v));

        assert_eq!(cache.ready.len(), MAX_CACHED_IMAGES);
        assert_eq!(dropped, vec![1]);
        assert_eq!(cache.get(&key("p0")), Some(&0));
        assert_eq!(cache.get(&key("p1")), None);
        assert_eq!(cache.get(&key("p16")), Some(&16));
    }

    #[test]
    fn lru_evicts_by_decoded_byte_budget_and_drops_oversized_entry() {
        let four_mib = 4 * 1024 * 1024;
        let mut cache = ImageCache::<u32>::default();
        let mut dropped = Vec::new();
        for i in 0..4u32 {
            cache.insert(key(&format!("big{i}")), i, four_mib, |v| dropped.push(v));
        }
        assert_eq!(cache.total_bytes, MAX_CACHED_DECODED_BYTES);
        assert!(dropped.is_empty());

        // Fifth 4 MiB entry pushes total to 20 MiB -> evicts big0 back down to 16 MiB.
        cache.insert(key("big4"), 4, four_mib, |v| dropped.push(v));
        assert_eq!(cache.total_bytes, MAX_CACHED_DECODED_BYTES);
        assert_eq!(cache.ready.len(), 4);
        assert_eq!(dropped, vec![0]);
        assert_eq!(cache.get(&key("big0")), None);
        assert_eq!(cache.get(&key("big4")), Some(&4));

        // Single entry above 16 MiB is rejected immediately without evicting valid entries.
        cache.insert(key("huge"), 99, MAX_CACHED_DECODED_BYTES + 4, |v| {
            dropped.push(v)
        });
        assert_eq!(dropped, vec![0, 99]);
        assert_eq!(cache.ready.len(), 4);
        assert_eq!(cache.total_bytes, MAX_CACHED_DECODED_BYTES);
    }

    #[test]
    fn release_all_clears_cache_bumps_revision_and_allows_reload() {
        let mut cache = ImageCache::<u32>::default();
        let mut dropped = Vec::new();
        cache.insert(key("a"), 1, 2048, |v| dropped.push(v));
        cache.insert(key("b"), 2, 4096, |v| dropped.push(v));
        cache.in_flight = true;
        let before = cache.revision;

        assert!(cache.release_all(|v| dropped.push(v)));
        dropped.sort();
        assert_eq!(dropped, vec![1, 2]);
        assert!(cache.ready.is_empty());
        assert!(cache.order.is_empty());
        assert_eq!(cache.total_bytes, 0);
        assert!(!cache.in_flight);
        assert_eq!(cache.revision, before.wrapping_add(1));

        // Second release on empty idle cache returns false.
        assert!(!cache.release_all(|v| dropped.push(v)));

        // Reload rebuilds entries cleanly.
        dropped.clear();
        cache.insert(key("a"), 10, 2048, |v| dropped.push(v));
        cache.insert(key("b"), 20, 4096, |v| dropped.push(v));
        assert_eq!(cache.get(&key("a")), Some(&10));
        assert_eq!(cache.get(&key("b")), Some(&20));
        assert_eq!(cache.total_bytes, 6144);
        assert!(dropped.is_empty());
    }
}
