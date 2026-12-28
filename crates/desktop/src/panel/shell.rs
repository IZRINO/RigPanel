use crate::theme::controls::Button;
use gpui_kit::{IntoElement, component::IconName, prelude::*, *};
use std::{cell::RefCell, ops::Range, rc::Rc};

/// One frame measured from the client area for headers, notices and scroll bodies.
/// A scroll port cannot recenter the body when it acquires a scrollbar.
#[derive(Clone, Copy)]
pub(super) struct PageShell {
    left: Pixels,
    width: Pixels,
    padding: Pixels,
}

impl PageShell {
    /// Measure a page band against the full client width (`viewport_width`) while
    /// reserving `rail_width` for the persistent left channel rail. Breakpoint
    /// gutters (`<640px -> 16px`, `>=640px -> 24px`) follow `viewport_width` so
    /// the 64px rail never shifts responsive breakpoints.
    pub(super) fn for_viewport(viewport_width: Pixels, rail_width: Pixels) -> Self {
        let available = (viewport_width - rail_width).max(px(0.));
        let width = available.min(px(1440.));
        Self {
            left: (available - width) / 2.,
            width,
            padding: if viewport_width < px(640.) {
                px(16.)
            } else {
                px(24.)
            },
        }
    }

    #[cfg(test)]
    pub(super) fn for_width(client: Pixels) -> Self {
        Self::for_viewport(client, px(0.))
    }

    pub(super) fn band(self) -> Div {
        div().ml(self.left).w(self.width).px(self.padding)
    }

    pub(super) fn scroll(self, id: &'static str, body: impl IntoElement) -> impl IntoElement {
        PageScroll {
            id,
            content: self.band().child(body).into_any_element(),
        }
    }
}

fn focus_scroll_offset(
    offset: Pixels,
    max_offset: Pixels,
    viewport: Range<Pixels>,
    item: Range<Pixels>,
    scale_factor: f32,
) -> Pixels {
    // The 2px ring and its 1px gap paint onto whole device pixels; keep 3px extra
    // breathing room so focused controls never graze viewport clip boundaries.
    let clearance = (px(6.) * scale_factor).ceil() / scale_factor;
    let top = item.start - clearance;
    let bottom = item.end + clearance;
    let delta = if top < viewport.start || bottom - top > viewport.end - viewport.start {
        viewport.start - top
    } else if bottom > viewport.end {
        viewport.end - bottom
    } else {
        px(0.)
    };
    (offset + delta).clamp(-max_offset, px(0.))
}

#[derive(IntoElement)]
struct PageScroll {
    id: &'static str,
    content: AnyElement,
}

#[derive(Default)]
struct ScrollPort {
    scroll: ScrollHandle,
    last_focus: RefCell<Option<FocusHandle>>,
}

impl RenderOnce for PageScroll {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let port = window
            .use_keyed_state(self.id, cx, |_, _| Rc::new(ScrollPort::default()))
            .read(cx)
            .clone();
        let element = div()
            .id(self.id)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&port.scroll)
            .child(self.content);
        FocusBounds {
            child: element.into_any_element(),
            port: Some(port),
        }
    }
}

/// Track this control's original layout and focus node through GPUI prepaint.
/// PageScroll consumes its bounds when keyboard navigation enters the control.
pub(crate) fn reveal_on_focus(element: impl IntoElement) -> impl IntoElement {
    FocusBounds {
        child: element.into_any_element(),
        port: None,
    }
}

struct FocusBounds {
    child: AnyElement,
    port: Option<Rc<ScrollPort>>,
}

impl Element for FocusBounds {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.port.is_some() {
            window.take_autoscroll();
        }
        let focus = self.child.prepaint(window, cx);
        if let Some(port) = &self.port {
            let item = window.take_autoscroll();
            let mut previous = port.last_focus.borrow_mut();
            if *previous != focus
                && focus.is_some()
                && window.last_input_was_keyboard()
                && let Some(item) = item
            {
                let old = port.scroll.offset();
                let y = focus_scroll_offset(
                    old.y,
                    port.scroll.max_offset().y,
                    bounds.top()..bounds.bottom(),
                    item.top()..item.bottom(),
                    window.scale_factor(),
                );
                if y != old.y {
                    port.scroll.set_offset(point(old.x, y));
                    // refresh() is ignored during prepaint. Schedule the new
                    // bounds so the focused control is visible before another key.
                    window.on_next_frame(|window, _| window.refresh());
                }
            }
            *previous = focus;
        } else if focus.is_some() && window.last_input_was_keyboard() {
            window.request_autoscroll(bounds);
        }
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

pub(super) fn back_button(id: &'static str, destination: &'static str) -> Button {
    Button::new(id)
        .accessibility_id(id)
        .icon(IconName::ArrowLeft)
        .label("返回")
        .accessibility_label(destination)
        .tooltip(format!("{destination} · Esc"))
}

#[cfg(test)]
mod tests {
    use super::{PageShell, px};

    #[test]
    fn keyboard_focus_reveals_the_whole_ring_with_the_smallest_scroll_in_either_direction() {
        use super::focus_scroll_offset;
        // Viewport runs from y=80 to y=280, with 900px of scrollable overflow.
        let scroll = |offset, top, bottom| {
            focus_scroll_offset(
                px(offset),
                px(900.),
                px(80.)..px(280.),
                px(top)..px(bottom),
                1.,
            )
        };
        assert_eq!(scroll(0., 310., 342.), px(-68.));
        assert_eq!(scroll(-160., 42., 74.), px(-116.));
        assert_eq!(scroll(-160., 86., 274.), px(-160.));
        assert_eq!(scroll(-880., 310., 342.), px(-900.));
    }

    #[test]
    fn fractional_dpi_keeps_every_physical_focus_pixel_in_view() {
        use super::focus_scroll_offset;
        // The 1px gap and 2px ring cover five physical rows at 150% DPI.
        for scale in [1.25_f32, 1.5] {
            let offset = focus_scroll_offset(
                px(0.),
                px(900.),
                px(0.)..px(400.),
                px(410.)..px(442.),
                scale,
            );
            let last_edge = ((px(442.) + offset) * scale).round();
            assert!((px(400.) * scale) - last_edge >= (px(3.) * scale).ceil());
        }
    }

    #[test]
    fn content_edges_follow_the_client_width_at_every_breakpoint() {
        // Left and right content edges in client coordinates, including wide windows.
        for (client, expected_left, expected_right) in [
            (520., 16., 504.),
            (639., 16., 623.),
            (640., 24., 616.),
            (960., 24., 936.),
            (1040., 24., 1016.),
            (1120., 24., 1096.),
            (1200., 24., 1176.),
            (1440., 24., 1416.),
            (1600., 104., 1496.),
        ] {
            let shell = PageShell::for_width(px(client));
            assert_eq!(shell.left + shell.padding, px(expected_left));
            assert_eq!(shell.left + shell.width - shell.padding, px(expected_right));
        }

        // With the 64px rail active at >=640px, padding still switches at 640px client width.
        let narrow = PageShell::for_viewport(px(639.), px(0.));
        assert_eq!(narrow.padding, px(16.));
        assert_eq!(narrow.width, px(639.));

        let at_640 = PageShell::for_viewport(px(640.), px(64.));
        assert_eq!(at_640.padding, px(24.));
        assert_eq!(at_640.width, px(576.));
        assert_eq!(at_640.left, px(0.));

        let wide = PageShell::for_viewport(px(1600.), px(64.));
        assert_eq!(wide.padding, px(24.));
        assert_eq!(wide.width, px(1440.));
        assert_eq!(wide.left, px(48.));
    }
}
