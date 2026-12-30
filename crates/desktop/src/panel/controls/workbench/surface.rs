//! Pure headless state machine for 2D multi-view `[input_surface]` hotspots.
//! Zero GPUI dependencies so hit-testing and keyboard navigation are unit-tested directly.

use rigpanel_platform::{CanonicalInputId, InputSurfaceSpec, InputTriggerSpec};

/// Epsilon for boundary-inclusive point-in-polygon checks in normalized `[0.0, 1.0]` space.
const BOUNDARY_EPS: f32 = 1e-5;

#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::panel::controls) struct SurfaceState {
    spec: Option<InputSurfaceSpec>,
    active_view_id: Option<String>,
    focused_trigger: Option<CanonicalInputId>,
    selected_trigger: Option<CanonicalInputId>,
}

impl SurfaceState {
    pub(in crate::panel::controls) fn set_spec(&mut self, spec: Option<InputSurfaceSpec>) {
        self.spec = spec;
        let Some(surface) = &self.spec else {
            self.active_view_id = None;
            self.focused_trigger = None;
            self.selected_trigger = None;
            return;
        };
        let keep_view = self
            .active_view_id
            .as_deref()
            .is_some_and(|id| surface.views.iter().any(|view| view.id == id));
        if !keep_view {
            self.active_view_id = surface.views.first().map(|view| view.id.clone());
        }
        let keep_selected = self
            .selected_trigger
            .as_ref()
            .is_some_and(|id| surface.trigger(id).is_some());
        if !keep_selected {
            self.selected_trigger = surface.triggers.first().map(|t| t.input.clone());
        }
        let keep_focused = self
            .focused_trigger
            .as_ref()
            .is_some_and(|id| surface.trigger(id).is_some());
        if !keep_focused {
            self.focused_trigger = self.selected_trigger.clone();
        }
    }

    pub(in crate::panel::controls) fn spec(&self) -> Option<&InputSurfaceSpec> {
        self.spec.as_ref()
    }

    pub(in crate::panel::controls) fn active_view_id(&self) -> Option<&str> {
        self.active_view_id.as_deref()
    }

    pub(in crate::panel::controls) fn focused_trigger(&self) -> Option<&CanonicalInputId> {
        self.focused_trigger.as_ref()
    }

    pub(in crate::panel::controls) fn selected_trigger(&self) -> Option<&CanonicalInputId> {
        self.selected_trigger.as_ref()
    }

    pub(in crate::panel::controls) fn all_triggers(&self) -> &[InputTriggerSpec] {
        self.spec
            .as_ref()
            .map_or(&[], |surface| surface.triggers.as_slice())
    }

    pub(in crate::panel::controls) fn triggers_for_active_view(&self) -> Vec<&InputTriggerSpec> {
        let Some(surface) = &self.spec else {
            return Vec::new();
        };
        if surface.views.is_empty() {
            return surface.triggers.iter().collect();
        }
        let Some(active) = self.active_view_id.as_deref() else {
            return Vec::new();
        };
        surface
            .triggers
            .iter()
            .filter(|trigger| trigger.view.as_deref() == Some(active))
            .collect()
    }

    pub(in crate::panel::controls) fn set_view(&mut self, view_id: &str) -> bool {
        let Some(surface) = &self.spec else {
            return false;
        };
        if !surface.views.iter().any(|view| view.id == view_id) {
            return false;
        }
        self.active_view_id = Some(view_id.to_owned());
        let focus_visible = self
            .focused_trigger
            .as_ref()
            .and_then(|id| surface.trigger(id))
            .is_some_and(|trigger| trigger.view.as_deref() == Some(view_id));
        if !focus_visible {
            self.focused_trigger = surface
                .triggers
                .iter()
                .find(|trigger| trigger.view.as_deref() == Some(view_id))
                .map(|trigger| trigger.input.clone());
        }
        true
    }

    pub(in crate::panel::controls) fn selected_spec(&self) -> Option<&InputTriggerSpec> {
        let surface = self.spec.as_ref()?;
        let id = self.selected_trigger.as_ref()?;
        surface.trigger(id)
    }

    pub(in crate::panel::controls) fn select_trigger(&mut self, input: &CanonicalInputId) -> bool {
        let Some(surface) = &self.spec else {
            return false;
        };
        let Some(trigger) = surface.trigger(input) else {
            return false;
        };
        self.selected_trigger = Some(input.clone());
        self.focused_trigger = Some(input.clone());
        if let Some(view) = trigger.view.as_deref()
            && surface.views.iter().any(|v| v.id == view)
        {
            self.active_view_id = Some(view.to_owned());
        }
        true
    }

    /// Cycle keyboard focus across triggers in the active view (or all views).
    pub(in crate::panel::controls) fn move_focus(
        &mut self,
        step: isize,
        all_views: bool,
    ) -> Option<&CanonicalInputId> {
        let candidates: Vec<&InputTriggerSpec> = if all_views {
            self.all_triggers().iter().collect()
        } else {
            self.triggers_for_active_view()
        };
        if candidates.is_empty() {
            return None;
        }
        let len = candidates.len() as isize;
        let current = self
            .focused_trigger
            .as_ref()
            .or(self.selected_trigger.as_ref())
            .and_then(|id| candidates.iter().position(|t| &t.input == id))
            .map_or(0_isize, |idx| idx as isize);
        let next = (current + step).rem_euclid(len) as usize;
        self.focused_trigger = Some(candidates[next].input.clone());
        self.focused_trigger.as_ref()
    }

    pub(in crate::panel::controls) fn select_focused(&mut self) -> Option<CanonicalInputId> {
        let focused = self.focused_trigger.clone()?;
        self.select_trigger(&focused).then_some(focused)
    }

    /// Deterministic `[0.0, 1.0]` point-in-polygon hit-test against triggers in
    /// the active view. Overlapping polygons resolve to the smallest area, with
    /// declaration order breaking ties.
    pub(in crate::panel::controls) fn hit_test(&self, u: f32, v: f32) -> Option<&InputTriggerSpec> {
        if !u.is_finite()
            || !v.is_finite()
            || !(0.0..=1.0).contains(&u)
            || !(0.0..=1.0).contains(&v)
        {
            return None;
        }
        let mut best: Option<(f64, usize, &InputTriggerSpec)> = None;
        for (order, trigger) in self.triggers_for_active_view().into_iter().enumerate() {
            let poly = trigger.hotspot_polygon.as_slice();
            if poly.len() < 3 || !point_in_polygon(u, v, poly) {
                continue;
            }
            let area = polygon_area(poly);
            let replace = match best {
                None => true,
                Some((best_area, best_order, _)) => {
                    area < best_area - 1e-9
                        || ((area - best_area).abs() <= 1e-9 && order < best_order)
                }
            };
            if replace {
                best = Some((area, order, trigger));
            }
        }
        best.map(|(_, _, trigger)| trigger)
    }
}

pub(in crate::panel::controls) fn polygon_area(points: &[[f32; 2]]) -> f64 {
    if points.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0_f64;
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        sum += f64::from(a[0]) * f64::from(b[1]) - f64::from(b[0]) * f64::from(a[1]);
    }
    0.5 * sum.abs()
}

pub(in crate::panel::controls) fn polygon_centroid(points: &[[f32; 2]]) -> [f32; 2] {
    if points.is_empty() {
        return [0.5, 0.5];
    }
    let mut sx = 0.0_f64;
    let mut sy = 0.0_f64;
    for p in points {
        sx += f64::from(p[0]);
        sy += f64::from(p[1]);
    }
    let n = points.len() as f64;
    [(sx / n) as f32, (sy / n) as f32]
}

fn point_on_segment(px: f32, py: f32, a: [f32; 2], b: [f32; 2]) -> bool {
    let min_x = a[0].min(b[0]) - BOUNDARY_EPS;
    let max_x = a[0].max(b[0]) + BOUNDARY_EPS;
    let min_y = a[1].min(b[1]) - BOUNDARY_EPS;
    let max_y = a[1].max(b[1]) + BOUNDARY_EPS;
    if px < min_x || px > max_x || py < min_y || py > max_y {
        return false;
    }
    let dx = f64::from(b[0] - a[0]);
    let dy = f64::from(b[1] - a[1]);
    let cross = (f64::from(px - a[0]) * dy - f64::from(py - a[1]) * dx).abs();
    let len = (dx * dx + dy * dy).sqrt();
    if len <= f64::from(BOUNDARY_EPS) {
        return true;
    }
    cross / len <= f64::from(BOUNDARY_EPS)
}

/// Ray-casting point-in-polygon check with boundary inclusion.
pub(in crate::panel::controls) fn point_in_polygon(px: f32, py: f32, polygon: &[[f32; 2]]) -> bool {
    if polygon.len() < 3 || !px.is_finite() || !py.is_finite() {
        return false;
    }
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[j];
        if point_on_segment(px, py, a, b) {
            return true;
        }
        let intersects = ((a[1] > py) != (b[1] > py))
            && (f64::from(px)
                < f64::from(b[0] - a[0]) * f64::from(py - a[1]) / f64::from(b[1] - a[1])
                    + f64::from(a[0]));
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Compute the aspect-contained render rectangle `(x, y, w, h)` inside a stage
/// box using the exact same uniform pixel padding on all four sides as the
/// image container (`div().p(px(padding_px))`).
pub(in crate::panel::controls) fn contained_rect_px(
    box_w: f32,
    box_h: f32,
    img_w: f32,
    img_h: f32,
    padding_px: f32,
) -> (f32, f32, f32, f32) {
    let pad = padding_px.max(0.0);
    let inner_w = (box_w - 2.0 * pad).max(1.0);
    let inner_h = (box_h - 2.0 * pad).max(1.0);
    let safe_img_w = img_w.max(1.0);
    let safe_img_h = img_h.max(1.0);
    let scale = (inner_w / safe_img_w).min(inner_h / safe_img_h);
    let w = safe_img_w * scale;
    let h = safe_img_h * scale;
    let x = (box_w - w) * 0.5;
    let y = (box_h - h) * 0.5;
    (x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigpanel_platform::{InputSurfaceView, TriggerSource};

    fn sample_surface() -> InputSurfaceSpec {
        InputSurfaceSpec {
            views: vec![
                InputSurfaceView {
                    id: "top".into(),
                    image: "assets/preview-top.png".into(),
                },
                InputSurfaceView {
                    id: "side".into(),
                    image: "assets/preview-side.png".into(),
                },
            ],
            triggers: vec![
                InputTriggerSpec {
                    input: CanonicalInputId::parse("mouse_left").unwrap(),
                    label: "左键".into(),
                    remappable: true,
                    source: TriggerSource::StandardHid,
                    view: Some("top".into()),
                    hotspot_polygon: vec![[0.2, 0.1], [0.5, 0.1], [0.5, 0.4], [0.2, 0.4]],
                },
                InputTriggerSpec {
                    input: CanonicalInputId::parse("mouse_middle").unwrap(),
                    label: "中键".into(),
                    remappable: true,
                    source: TriggerSource::StandardHid,
                    view: Some("top".into()),
                    // Smaller nested region overlapping mouse_left along x=0.45..0.5
                    hotspot_polygon: vec![[0.45, 0.15], [0.55, 0.15], [0.55, 0.30], [0.45, 0.30]],
                },
                InputTriggerSpec {
                    input: CanonicalInputId::parse("mouse_back").unwrap(),
                    label: "后退".into(),
                    remappable: true,
                    source: TriggerSource::StandardHid,
                    view: Some("side".into()),
                    hotspot_polygon: vec![[0.3, 0.3], [0.5, 0.3], [0.5, 0.5], [0.3, 0.5]],
                },
                InputTriggerSpec {
                    input: CanonicalInputId::parse("mouse_forward").unwrap(),
                    label: "前进".into(),
                    remappable: true,
                    source: TriggerSource::VendorReport,
                    view: Some("side".into()),
                    hotspot_polygon: vec![[0.52, 0.3], [0.7, 0.3], [0.7, 0.5], [0.52, 0.5]],
                },
            ],
        }
    }

    #[test]
    fn hit_test_checks_polygon_interior_boundary_overlap_and_bounds() {
        let mut state = SurfaceState::default();
        state.set_spec(Some(sample_surface()));
        assert_eq!(state.active_view_id(), Some("top"));

        // Interior hit on mouse_left.
        assert_eq!(
            state.hit_test(0.3, 0.2).map(|t| t.input.as_str()),
            Some("mouse_left")
        );
        // Exact boundary hit counts as inside.
        assert_eq!(
            state.hit_test(0.2, 0.1).map(|t| t.input.as_str()),
            Some("mouse_left")
        );
        // Overlapping area resolves deterministically to the smaller polygon.
        assert_eq!(
            state.hit_test(0.47, 0.20).map(|t| t.input.as_str()),
            Some("mouse_middle")
        );
        // Out-of-range and NaN coordinates always miss.
        for (u, v) in [
            (-0.1, 0.2),
            (1.1, 0.2),
            (0.3, f32::NAN),
            (f32::INFINITY, 0.2),
        ] {
            assert!(state.hit_test(u, v).is_none());
        }
        // Trigger on another view cannot be hit while viewing `top`.
        assert_ne!(
            state.hit_test(0.4, 0.4).map(|t| t.input.as_str()),
            Some("mouse_back")
        );

        assert!(state.set_view("side"));
        assert_eq!(
            state.hit_test(0.4, 0.4).map(|t| t.input.as_str()),
            Some("mouse_back")
        );
        assert_eq!(
            state.hit_test(0.6, 0.4).map(|t| t.input.as_str()),
            Some("mouse_forward")
        );
        assert!(!state.set_view("nonexistent"));
    }

    #[test]
    fn keyboard_focus_and_list_selection_cycle_and_sync_views() {
        let mut state = SurfaceState::default();
        state.set_spec(Some(sample_surface()));
        assert_eq!(
            state.focused_trigger().map(CanonicalInputId::as_str),
            Some("mouse_left")
        );
        // Cycle within active view (`top` has 2 triggers).
        assert_eq!(
            state.move_focus(1, false).map(CanonicalInputId::as_str),
            Some("mouse_middle")
        );
        assert_eq!(
            state.move_focus(1, false).map(CanonicalInputId::as_str),
            Some("mouse_left")
        );
        assert_eq!(
            state.move_focus(-1, false).map(CanonicalInputId::as_str),
            Some("mouse_middle")
        );
        // Cycle across all views and confirm selection auto-switches view.
        assert_eq!(
            state.move_focus(1, true).map(CanonicalInputId::as_str),
            Some("mouse_back")
        );
        assert_eq!(
            state
                .select_focused()
                .as_ref()
                .map(CanonicalInputId::as_str),
            Some("mouse_back")
        );
        assert_eq!(state.active_view_id(), Some("side"));
    }

    #[test]
    fn empty_views_surface_exposes_all_triggers_for_line_art_fallback() {
        let mut state = SurfaceState::default();
        state.set_spec(Some(InputSurfaceSpec {
            views: Vec::new(),
            triggers: vec![InputTriggerSpec {
                input: CanonicalInputId::parse("mouse_left").unwrap(),
                label: "左键".into(),
                remappable: true,
                source: TriggerSource::StandardHid,
                view: None,
                hotspot_polygon: Vec::new(),
            }],
        }));
        assert!(state.active_view_id().is_none());
        assert_eq!(state.triggers_for_active_view().len(), 1);
        assert!(state.hit_test(0.5, 0.5).is_none());
    }

    #[test]
    fn contained_rect_px_matches_uniform_padding_for_square_and_wide_images() {
        let (x, y, w, h) = contained_rect_px(400.0, 200.0, 800.0, 400.0, 20.0);
        assert!((x - 40.0).abs() < 1e-3);
        assert!((y - 20.0).abs() < 1e-3);
        assert!((w - 320.0).abs() < 1e-3);
        assert!((h - 160.0).abs() < 1e-3);

        // Wide 3:1 keyboard image in 650x280 stage with 22px uniform padding.
        let (wx, wy, ww, wh) = contained_rect_px(650.0, 280.0, 900.0, 300.0, 22.0);
        assert!((wx - 22.0).abs() < 1e-3);
        assert!((wy - 39.0).abs() < 1e-3);
        assert!((ww - 606.0).abs() < 1e-3);
        assert!((wh - 202.0).abs() < 1e-3);

        // Tall 1:2 image is height-constrained against (280 - 44 = 236).
        let (tx, ty, tw, th) = contained_rect_px(650.0, 280.0, 200.0, 400.0, 22.0);
        assert!((tw - 118.0).abs() < 1e-3);
        assert!((th - 236.0).abs() < 1e-3);
        assert!((tx - 266.0).abs() < 1e-3);
        assert!((ty - 22.0).abs() < 1e-3);
    }
}
