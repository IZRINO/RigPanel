use gpui_kit::{
    AnyElement, App, ElementId, Entity, Focusable, IntoElement, ParentElement, RenderOnce,
    SharedString, StyleRefinement, Styled, TextAlign, Window,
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
    editor: Input,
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
            editor: Input::new(state).appearance(false),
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
        self.editor = self.editor.id(id);
        self
    }

    pub(crate) fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.editor = self.editor.accessibility_id(id);
        self
    }

    pub(crate) fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.editor = self.editor.aria_label(label.clone());
        self.label = Some(label);
        self
    }

    pub(crate) fn accessibility_label(self, label: impl Into<SharedString>) -> Self {
        self.aria_label(label)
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
        let focused = !self.disabled
            && window.last_input_was_keyboard()
            && self.state.focus_handle(cx).is_focused(window);
        let editor = self
            .editor
            .with_size(self.size)
            .disabled(self.disabled)
            .h_full()
            .text_color(if self.disabled { p.muted } else { p.ink });
        let content: AnyElement = if self.number {
            NumberInput::new(&self.state)
                .size_full()
                .disabled(self.disabled)
                .when_some(self.label, |input, name| input.accessibility_label(name))
                .stepper(false)
                .input(editor.text_align(TextAlign::Center))
                .into_any_element()
        } else {
            editor.into_any_element()
        };
        div()
            .flex_1()
            .input_h(self.size)
            .rounded(RADIUS_SM)
            .border_1()
            .border_color(p.control_border)
            .bg(p.raised)
            .refine_style(&self.style)
            .when(self.disabled, |s| {
                s.bg(p.canvas)
                    .border_color(p.control_border)
                    .border_dashed()
            })
            .when(focused, |s| focus_outline(s, p))
            .child(content)
    }
}
