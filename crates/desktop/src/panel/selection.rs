//! Controlled navigation and single-choice controls for the desktop pages.

use std::rc::Rc;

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

use crate::theme::{BODY, Palette, RADIUS_CONTROL, focus_outline};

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
    vertical: bool,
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
            vertical: false,
        }
    }

    pub(super) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Plain radio rows for a vertical preference/form, with the same exclusive semantics.
    pub(super) fn vertical(mut self) -> Self {
        self.vertical = true;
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
            vertical: self.vertical,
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
    vertical: bool,
    arrows: Arrows,
    change: Select,
}

impl RenderOnce for SegmentedRadio {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::new(cx);
        let disabled = self.disabled;
        let vertical = self.vertical;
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
        let mut skin = ToggleGroup::new("segment-skin")
            .segmented()
            .outline()
            .disabled(true)
            .flex_wrap();
        let mut targets = div()
            .flex()
            .when(vertical, |d| d.flex_col().items_start().gap_1())
            .when(!vertical, |d| d.flex_wrap().items_center());
        for (index, (id, label, name)) in self.items.into_iter().enumerate() {
            let checked = selected.selected() == index;
            let change = self.change.clone();
            let radio = Radio::new(id.clone())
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
                    s.cursor_pointer()
                        .hover(move |s| s.bg(p.hover).text_color(p.ink))
                })
                .text_size(BODY)
                .text_color(if disabled { p.muted } else { p.ink })
                .occlude();
            let radio = if vertical {
                radio
                    .px_1()
                    .gap_2()
                    .rounded(RADIUS_CONTROL)
                    .child(
                        div()
                            .size(px(16.))
                            .flex_shrink_0()
                            .rounded_full()
                            .border_1()
                            .border_color(if checked && !disabled {
                                p.accent
                            } else {
                                p.control_border
                            })
                            .when(disabled, |d| d.border_dashed())
                            .bg(if disabled { p.canvas } else { p.well })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(checked, |d| {
                                d.child(div().size(px(8.)).rounded_full().bg(if disabled {
                                    p.muted
                                } else {
                                    p.accent
                                }))
                            }),
                    )
                    .child(div().truncate().child(label))
            } else {
                // Both layers share the same logical widths, including padding.
                // UIA keeps the complete name even when a long label is clipped.
                let display: SharedString = label.replace(['\n', '\r'], " ").into();
                let line = window.text_system().shape_line(
                    display.clone(),
                    BODY,
                    &[window.text_style().to_run(display.len())],
                    None,
                );
                let width = (line.width.ceil() + px(24.)).max(px(44.));
                let edge = if checked && !disabled {
                    p.accent
                } else {
                    p.control_border
                };
                let face = if disabled {
                    p.canvas
                } else if checked {
                    p.accent_subtle
                } else {
                    p.well
                };
                skin = skin.child(
                    Toggle::new(("segment-face", index))
                        .checked(checked)
                        .w(width)
                        .max_w_full()
                        .h(px(32.))
                        .flex_shrink_0()
                        .when(checked && !disabled, |s| s.border_1())
                        .border_color(edge)
                        .bg(face),
                );
                radio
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
                        focus_outline(s, p).bg(face).border_1().border_color(edge)
                    })
                    .child(div().truncate().child(display))
            };
            targets = targets.child(super::reveal_on_focus(radio));
        }
        let arrows = self.arrows;
        let change = self.change;
        // Kit 0.11's segmented group paints the joined ends and shared edges. Its
        // toggles expose Button and single() permits zero checks. Keep its skin
        // inert and hidden from UIA. Native radios own focus, hit testing and state.
        RadioGroup::new(self.id.clone())
            .accessibility_id(self.id)
            .aria_label(self.label)
            .axis(if vertical {
                Axis::Vertical
            } else {
                Axis::Horizontal
            })
            .relative()
            .max_w_full()
            .min_w_0()
            .when(!vertical, |g| {
                g.child(
                    div()
                        .id("decoration")
                        .role(Role::Group)
                        .a11y_synthetic_children(|tree| tree.parent_node().set_hidden())
                        .absolute()
                        .inset_0()
                        .child(skin),
                )
            })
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
