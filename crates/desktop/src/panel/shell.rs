use crate::theme::controls::Button;
use gpui_kit::{component::IconName, prelude::*, *};

/// One frame measured from the client area for headers, notices and scroll bodies.
/// A scroll port cannot recenter the body when it acquires a scrollbar.
#[derive(Clone, Copy)]
pub(super) struct PageShell {
    left: Pixels,
    width: Pixels,
    padding: Pixels,
}

impl PageShell {
    pub(super) fn for_width(client: Pixels) -> Self {
        let width = client.min(px(1200.));
        Self {
            left: (client - width) / 2.,
            width,
            padding: if client < px(640.) { px(16.) } else { px(24.) },
        }
    }

    pub(super) fn band(self) -> Div {
        div().ml(self.left).w(self.width).px(self.padding)
    }

    pub(super) fn scroll(self, id: &'static str, body: impl IntoElement) -> Stateful<Div> {
        div()
            .id(id)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(self.band().child(body))
    }
}

pub(super) fn back_button(id: &'static str, destination: &'static str) -> Button {
    Button::new(id)
        .accessibility_id(id)
        .icon(IconName::ArrowLeft)
        .label("返回")
        .accessibility_label(destination)
        .tooltip(format!("{destination} (Esc)"))
}

#[cfg(test)]
mod tests {
    use super::{PageShell, px};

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
            (1440., 144., 1296.),
        ] {
            let shell = PageShell::for_width(px(client));
            assert_eq!(shell.left + shell.padding, px(expected_left));
            assert_eq!(shell.left + shell.width - shell.padding, px(expected_right));
        }
    }
}
