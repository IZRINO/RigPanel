use gpui_kit::{
    AnyElement, App, Div, ElementId, Entity, Focusable, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, Role, SharedString, Stateful, StatefulInteractiveElement,
    StyleRefinement, Styled, TextAlign, Window,
    base::{NumberInput, StyledExt},
    component::{
        Disableable, Sizable, Size, StyleSized,
        input::{Input, InputState},
    },
    div,
    prelude::FluentBuilder,
};

use super::{Palette, RADIUS_SM, focus_outline};

/// Paint one frame for the text editor or spinbutton. Kit's styled NumberInput
/// reduces opacity on its entire disabled subtree, including text and its edge.
#[derive(IntoElement)]
pub(crate) struct Field {
    state: Entity<InputState>,
    id: Option<ElementId>,
    accessibility_id: Option<SharedString>,
    number: bool,
    label: Option<SharedString>,
    size: Size,
    disabled: bool,
    style: StyleRefinement,
}

impl Field {
    pub(crate) fn text(state: &Entity<InputState>) -> Self {
        Self {
            state: state.clone(),
            id: None,
            accessibility_id: None,
            number: false,
            label: None,
            size: Size::Medium,
            disabled: false,
            style: StyleRefinement::default(),
        }
    }

    /// The number editor keeps the Kit spinbutton's typed value, arrow-key
    /// stepping and accessibility action routing. These compact editors have
    /// no separate increment/decrement buttons.
    pub(crate) fn number(state: &Entity<InputState>) -> Self {
        Self {
            number: true,
            ..Self::text(state)
        }
    }

    pub(crate) fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub(crate) fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    pub(crate) fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub(crate) fn accessibility_label(self, label: impl Into<SharedString>) -> Self {
        self.aria_label(label)
    }

    /// gpui-base 0.11's disabled editor multiplies value and placeholder ink by
    /// 0.5. Render the frozen value as a read-only UIA field with its exact ink.
    pub(in crate::theme) fn disabled_style<S: Styled>(frame: S, p: Palette) -> S {
        frame
            .bg(p.canvas)
            .text_color(p.muted)
            .border_1()
            .border_color(p.control_border)
            .border_dashed()
    }

    fn disabled_readout(self, p: Palette, cx: &mut App) -> Stateful<Div> {
        self.state
            .update(cx, |state, cx| state.set_disabled(true, cx));
        let state = self.state.read(cx);
        let value = state.value();
        let presentation = state.presentation();
        let placeholder = presentation.placeholder().clone();
        let masked = presentation.is_masked();
        let role = if masked {
            Role::PasswordInput
        } else if self.number {
            Role::SpinButton
        } else {
            Role::TextInput
        };
        let display = if value.is_empty() {
            placeholder.clone()
        } else if masked {
            "•".repeat(value.chars().count()).into()
        } else {
            value.clone()
        };
        let id = self
            .id
            .unwrap_or_else(|| ("input", self.state.entity_id()).into());
        let frame = div()
            .id(id)
            .role(role)
            .when_some(self.accessibility_id, |s, id| s.accessibility_id(id))
            .when_some(self.label, |s, label| s.aria_label(label))
            .when(!placeholder.is_empty(), |s| s.aria_placeholder(placeholder))
            .when(!masked, |s| s.aria_value(value.clone()))
            .when(role == Role::SpinButton, |s| {
                s.when_some(value.parse::<f64>().ok(), |s, v| s.aria_numeric_value(v))
            })
            .a11y_synthetic_children(|tree| {
                tree.parent_node().set_disabled();
                tree.parent_node().set_read_only();
            })
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .input_h(self.size)
            .input_px(self.size)
            .rounded(RADIUS_SM)
            .when(self.number, |s| s.justify_center())
            .refine_style(&self.style)
            .capture_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(div().min_w_0().truncate().child(display));
        Self::disabled_style(frame, p)
    }
}

impl Styled for Field {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Disableable for Field {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Sizable for Field {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for Field {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = Palette::new(cx);
        if self.disabled {
            return self.disabled_readout(p, cx).into_any_element();
        }
        let focused =
            window.last_input_was_keyboard() && self.state.focus_handle(cx).is_focused(window);
        let editor = Input::new(&self.state)
            .appearance(false)
            .when_some(self.id, |s, id| s.id(id))
            .when_some(self.accessibility_id, |s, id| s.accessibility_id(id))
            .when_some(self.label.clone(), |s, label| s.aria_label(label))
            .with_size(self.size)
            .h_full()
            .text_color(p.ink);
        let content: AnyElement = if self.number {
            NumberInput::new(&self.state)
                .size_full()
                .when_some(self.label, |input, name| input.accessibility_label(name))
                .stepper(false)
                .input(editor.text_align(TextAlign::Center))
                .into_any_element()
        } else {
            editor.into_any_element()
        };
        crate::panel::reveal_on_focus(
            div()
                .flex_1()
                .input_h(self.size)
                .rounded(RADIUS_SM)
                .border_1()
                .border_color(p.control_border)
                .bg(p.raised)
                .refine_style(&self.style)
                .when(focused, |s| focus_outline(s, p))
                .child(content),
        )
        .into_any_element()
    }
}
