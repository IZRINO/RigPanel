//! Controlled navigation and single-choice controls for the desktop pages.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    IntoElement,
    base::{Radio, RadioGroup, Tab, Tabs},
    component::{
        Disableable,
        button::{Toggle, ToggleGroup, ToggleVariants},
    },
    prelude::*,
    *,
};

use crate::theme::{
    BODY, Palette, RADIUS_CONTROL,
    controls::{MOTION_DETENT, ease_out_quint},
    focus_outline,
};

mod policy;
pub(super) use policy::Arrows;
use policy::SingleSelection;

pub(super) struct Choice<V> {
    id: SharedString,
    label: SharedString,
    name: SharedString,
    value: V,
}

impl<V> Choice<V> {
    pub(super) fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        value: V,
    ) -> Self {
        let label = label.into();
        Self {
            id: id.into(),
            name: label.clone(),
            label,
            value,
        }
    }

    pub(super) fn named(mut self, name: impl Into<SharedString>) -> Self {
        self.name = name.into();
        self
    }
}

/// Use the page's current value as the only source of selection. A device
/// reading outside its published options has no editable radio group.
pub(super) struct ChoiceGroup<V> {
    id: SharedString,
    label: SharedString,
    items: Vec<Choice<V>>,
    selected: V,
    disabled: bool,
}

impl<V: PartialEq + 'static> ChoiceGroup<V> {
    pub(super) fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        items: impl IntoIterator<Item = Choice<V>>,
        selected: V,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            items: items.into_iter().collect(),
            selected,
            disabled: false,
        }
    }

    pub(super) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Kit Tabs supplies native TabList/Tab roles, roving focus and manual activation.
    pub(super) fn tabs(
        self,
        p: Palette,
        change: impl Fn(&V, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let change = Rc::new(change);
        let total = self.items.len();
        Tabs::new(self.id.clone())
            .accessibility_id(self.id)
            .aria_label(self.label)
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .children(self.items.into_iter().enumerate().map(|(index, item)| {
                let selected = item.value == self.selected;
                let change = change.clone();
                super::reveal_on_focus(
                    Tab::new(item.id.clone())
                        .accessibility_id(item.id)
                        .accessibility_label(item.name)
                        .selected(selected)
                        .set_position(index + 1, total)
                        .disabled(self.disabled)
                        .h(px(32.))
                        .px_3()
                        .max_w_full()
                        .rounded(RADIUS_CONTROL)
                        .border_1()
                        .border_color(if self.disabled {
                            p.control_border
                        } else if selected {
                            p.accent
                        } else {
                            p.control_border
                        })
                        .bg(if self.disabled {
                            p.canvas
                        } else if selected {
                            p.accent_subtle
                        } else {
                            p.well
                        })
                        .text_size(BODY)
                        .text_color(if self.disabled { p.muted } else { p.ink })
                        .when(self.disabled, |tab| {
                            tab.border_dashed().cursor_not_allowed()
                        })
                        .when(!self.disabled && !selected, |tab| {
                            tab.cursor_pointer()
                                .hover(move |s| s.bg(p.hover).border_color(p.ink))
                        })
                        .focus_visible(move |s| focus_outline(s, p))
                        .child(div().truncate().child(item.label))
                        .on_click(move |_, window, cx| {
                            if !selected {
                                change(&item.value, window, cx);
                            }
                        }),
                )
            }))
    }

    /// Secondary level-3 tabs rendered as an inset segmented well so they stay
    /// visually subordinate to primary page tabs while keeping full TabList/Tab ARIA.
    pub(super) fn inset_tabs(
        self,
        p: Palette,
        change: impl Fn(&V, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let change = Rc::new(change);
        let total = self.items.len();
        div().flex().child(
            Tabs::new(self.id.clone())
                .accessibility_id(self.id)
                .aria_label(self.label)
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .p_1()
                .rounded(RADIUS_CONTROL)
                .border_1()
                .border_color(p.border)
                .bg(p.well)
                .children(self.items.into_iter().enumerate().map(|(index, item)| {
                    let selected = item.value == self.selected;
                    let change = change.clone();
                    super::reveal_on_focus(
                        Tab::new(item.id.clone())
                            .accessibility_id(item.id)
                            .accessibility_label(item.name)
                            .selected(selected)
                            .set_position(index + 1, total)
                            .disabled(self.disabled)
                            .h(px(28.))
                            .px_3()
                            .max_w_full()
                            .rounded(crate::theme::RADIUS_SHARP)
                            .border_1()
                            .border_color(if selected && !self.disabled {
                                p.border_strong
                            } else {
                                transparent_black()
                            })
                            .bg(if selected && !self.disabled {
                                p.surface
                            } else {
                                transparent_black()
                            })
                            .text_size(crate::theme::CAPTION)
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if self.disabled || !selected {
                                p.muted
                            } else {
                                p.ink
                            })
                            .when(self.disabled, |tab| tab.cursor_not_allowed())
                            .when(!self.disabled && !selected, |tab| {
                                tab.cursor_pointer().hover(move |s| s.text_color(p.ink))
                            })
                            .focus_visible(move |s| focus_outline(s, p))
                            .child(div().truncate().child(item.label))
                            .on_click(move |_, window, cx| {
                                if !selected {
                                    change(&item.value, window, cx);
                                }
                            }),
                    )
                })),
        )
    }

    pub(super) fn radio(
        self,
        arrows: Arrows,
        change: impl Fn(&V, &mut Window, &mut App) + 'static,
    ) -> Option<impl IntoElement> {
        let selected = SingleSelection::new(
            self.items.len(),
            self.items
                .iter()
                .position(|item| item.value == self.selected),
        )?;
        let (items, values): (_, Vec<_>) = self
            .items
            .into_iter()
            .map(|item| ((item.id, item.label, item.name), item.value))
            .unzip();
        Some(SegmentedRadio {
            id: self.id,
            label: self.label,
            items,
            selected,
            disabled: self.disabled,
            arrows,
            change: Rc::new(move |index, window, cx| change(&values[index], window, cx)),
        })
    }
}

type Select = Rc<dyn Fn(usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
struct SegmentedRadio {
    id: SharedString,
    label: SharedString,
    items: Vec<(SharedString, SharedString, SharedString)>,
    selected: SingleSelection,
    disabled: bool,
    arrows: Arrows,
    change: Select,
}

impl RenderOnce for SegmentedRadio {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::new(cx);
        let disabled = self.disabled;
        let selected = self.selected;
        let count = self.items.len();
        let handles: Rc<Vec<_>> = Rc::new(
            self.items
                .iter()
                .map(|(id, _, _)| {
                    window
                        .use_keyed_state(format!("segment-focus:{id}"), cx, |_, cx| {
                            cx.focus_handle()
                        })
                        .read(cx)
                        .clone()
                })
                .collect(),
        );
        let entry = handles
            .iter()
            .position(|h| h.is_focused(window))
            .unwrap_or(selected.selected());
        let sel = selected.selected();
        let mut widths = Vec::with_capacity(count);
        let mut offsets = Vec::with_capacity(count);
        let mut displays = Vec::with_capacity(count);
        let mut total_width = px(0.);
        for (_, label, _) in &self.items {
            let display: SharedString = label.replace(['\n', '\r'], " ").into();
            let line = window.text_system().shape_line(
                display.clone(),
                BODY,
                &[window.text_style().to_run(display.len())],
                None,
            );
            let width = (line.width.ceil() + px(24.)).max(px(44.));
            offsets.push(total_width);
            widths.push(width);
            displays.push(display);
            total_width += width;
        }
        let slide_state =
            window.use_keyed_state(format!("segment-slide:{}", self.id), cx, |_, _| {
                (sel, sel, 0u32, None::<Instant>)
            });
        let (prev_idx, mut from_idx, mut seq, mut anim_until) = *slide_state.read(cx);
        let now = Instant::now();
        if !disabled && prev_idx != sel {
            from_idx = prev_idx.min(count.saturating_sub(1));
            seq = seq.wrapping_add(1).max(1);
            anim_until = Some(now + MOTION_DETENT + Duration::from_millis(16));
            slide_state.update(cx, |state, _| *state = (sel, from_idx, seq, anim_until));
        } else if prev_idx != sel {
            slide_state.update(cx, |state, _| *state = (sel, sel, seq, None));
        }
        let animating = !disabled
            && seq > 0
            && anim_until.is_some_and(|until| now < until)
            && from_idx < count
            && sel < count;
        let mut skin = ToggleGroup::new("segment-skin")
            .segmented()
            .outline()
            .disabled(true)
            .flex_wrap();
        let mut targets = div().flex().flex_wrap().items_center();
        for (index, ((id, _, name), (width, display))) in self
            .items
            .into_iter()
            .zip(widths.iter().copied().zip(displays))
            .enumerate()
        {
            let checked = sel == index;
            let static_selected = checked && !disabled && !animating;
            let has_left_edge = index == 0;
            let has_right_edge = index + 1 != sel || disabled || animating;
            let adjacent_left_of_selected = index + 1 == sel && !disabled && !animating;
            let adjacent_right_of_selected =
                index > 0 && index - 1 == sel && !disabled && !animating;
            let change = self.change.clone();
            let radio = Radio::new(id.clone())
                .relative()
                .accessibility_id(id)
                .accessibility_label(name)
                .set_position(index + 1, count)
                .checked(checked)
                .disabled(disabled)
                .track_focus(&handles[index])
                .tab_stop(entry == index)
                .on_change(move |_, _, window, cx| {
                    if let Some(target) = selected.activate(index) {
                        change(target, window, cx);
                    }
                })
                .flex()
                .items_center()
                .max_w_full()
                .h(px(32.))
                .flex_shrink_0()
                .focus_visible(move |s| focus_outline(s, p))
                .when(disabled, |s| s.cursor_not_allowed())
                .when(!disabled && !checked, |s| {
                    s.cursor_pointer().hover(move |s| {
                        let s = s.bg(p.hover).text_color(p.ink).border_t_1().border_b_1();
                        let s = if has_left_edge { s.border_l_1() } else { s };
                        let s = if has_right_edge { s.border_r_1() } else { s };
                        s.border_color(p.control_border)
                    })
                })
                .text_size(BODY)
                .text_color(if disabled { p.muted } else { p.ink })
                .occlude();
            let edge = if static_selected {
                p.accent
            } else {
                p.control_border
            };
            let face = if disabled {
                p.canvas
            } else if static_selected {
                p.accent_subtle
            } else {
                p.well
            };
            let tick_color = p.accent.opacity(0.65);
            skin = skin.child(
                Toggle::new(("segment-face", index))
                    .relative()
                    .checked(static_selected)
                    .w(width)
                    .max_w_full()
                    .h(px(32.))
                    .flex_shrink_0()
                    .when(static_selected, |s| s.border_1())
                    .when(adjacent_left_of_selected, |s| s.border_r_0())
                    .when(adjacent_right_of_selected, |s| s.border_l_0())
                    .border_color(edge)
                    .bg(face),
            );
            let radio = radio
                .w(width)
                .justify_center()
                .px_2()
                .when(disabled, |s| {
                    s.border_1().border_dashed().border_color(p.control_border)
                })
                .when(index == 0, |s| s.rounded_l(RADIUS_CONTROL))
                .when(index + 1 == count, |s| s.rounded_r(RADIUS_CONTROL))
                // GPUI paints an outset shadow across the face of a transparent
                // node. Repaint the segment above the focus ring and its gap.
                .focus_visible(move |s| {
                    focus_outline(s, p)
                        .bg(if checked && !disabled {
                            p.accent_subtle
                        } else {
                            face
                        })
                        .border_1()
                        .border_color(if checked && !disabled { p.accent } else { edge })
                })
                .when(static_selected, |s| {
                    s.child(
                        // Corner registration ticks sit 2–5px from edges, clear of
                        // the horizontal midpoint sampled by shared-radio-focus.
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                if bounds.size.width < px(24.) || bounds.size.height < px(16.) {
                                    return;
                                }
                                let l = bounds.origin.x + px(2.);
                                let r = bounds.origin.x + bounds.size.width - px(2.);
                                let t = bounds.origin.y + px(2.);
                                let b = bounds.origin.y + bounds.size.height - px(2.);
                                let arm = px(3.);
                                let stroke = px(1.);
                                for rect in [
                                    Bounds::new(point(l, t), size(arm, stroke)),
                                    Bounds::new(point(l, t), size(stroke, arm)),
                                    Bounds::new(point(r - arm, t), size(arm, stroke)),
                                    Bounds::new(point(r - stroke, t), size(stroke, arm)),
                                    Bounds::new(point(l, b - stroke), size(arm, stroke)),
                                    Bounds::new(point(l, b - arm), size(stroke, arm)),
                                    Bounds::new(point(r - arm, b - stroke), size(arm, stroke)),
                                    Bounds::new(point(r - stroke, b - arm), size(stroke, arm)),
                                ] {
                                    window.paint_quad(fill(rect, tick_color));
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                })
                .child(div().truncate().child(display));
            targets = targets.child(super::reveal_on_focus(radio));
        }
        let sliding_detent = animating.then(|| {
            let from_x = f32::from(offsets[from_idx]);
            let from_w = f32::from(widths[from_idx]);
            let to_x = f32::from(offsets[sel]);
            let to_w = f32::from(widths[sel]);
            let subtle = p.accent_subtle;
            let accent = p.accent;
            let anim_id = ElementId::Name(format!("segment-detent-{}-{seq}", self.id).into());
            div().absolute().inset_0().with_animation(
                anim_id,
                Animation::new(MOTION_DETENT).with_easing(ease_out_quint),
                move |slot, delta| {
                    let x = from_x + (to_x - from_x) * delta;
                    let w = from_w + (to_w - from_w) * delta;
                    slot.child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                // Only paint sliding detent when items sit on a single row.
                                if bounds.size.width + px(1.) < total_width {
                                    return;
                                }
                                let plate = Bounds::new(
                                    point(bounds.origin.x + px(x), bounds.origin.y),
                                    size(px(w), px(32.)),
                                );
                                window.paint_quad(
                                    fill(plate, subtle)
                                        .corner_radii(Corners::all(RADIUS_CONTROL))
                                        .border_color(accent)
                                        .border_widths(Edges::all(px(1.))),
                                );
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(
                                            plate.origin.x + px(4.),
                                            plate.origin.y + plate.size.height - px(2.),
                                        ),
                                        size((plate.size.width - px(8.)).max(px(0.)), px(2.)),
                                    ),
                                    accent,
                                ));
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                },
            )
        });
        let arrows = self.arrows;
        let change = self.change;
        // Kit 0.11's segmented group paints the joined ends and shared edges. Its
        // toggles expose Button and single() permits zero checks. Keep its skin
        // inert and hidden from UIA. Native radios own focus, hit testing and state.
        let decoration_id = format!("decoration:{}", self.id);
        RadioGroup::new(self.id.clone())
            .accessibility_id(self.id)
            .aria_label(self.label)
            .axis(Axis::Horizontal)
            .relative()
            .max_w_full()
            .min_w_0()
            .child(
                div()
                    .id(decoration_id)
                    .role(Role::Group)
                    .a11y_synthetic_children(|tree| tree.parent_node().set_hidden())
                    .absolute()
                    .inset_0()
                    .child(skin)
                    .children(sliding_detent),
            )
            .child(targets)
            .on_key_down(move |event, window, cx| {
                if disabled || event.keystroke.modifiers.modified() {
                    return;
                }
                let step = match event.keystroke.key.as_str() {
                    "right" | "down" => 1,
                    "left" | "up" => -1,
                    _ => return,
                };
                if let Some(index) = handles.iter().position(|h| h.is_focused(window)) {
                    let (focus, request) = selected.arrow(index, step, arrows);
                    window.focus(&handles[focus], cx);
                    if let Some(target) = request {
                        change(target, window, cx);
                    }
                    cx.stop_propagation();
                }
            })
    }
}
