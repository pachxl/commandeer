//! Reference `Toast.tsx` Default toasts.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, BoxShadow, Rgba, SharedString, div, ease_out_quint,
    prelude::*, px, relative, rgba,
};

use crate::{
    theme::{FONT_FAMILY, PaletteTheme},
    views::layout::ui_normal_line,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Error,
    Info,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastMessage {
    pub id: u64,
    pub message: String,
    pub kind: ToastKind,
}

fn kind_color(theme: &PaletteTheme, kind: ToastKind) -> Rgba {
    match kind {
        ToastKind::Success => theme.success,
        ToastKind::Error => theme.danger,
        ToastKind::Info => theme.foreground,
    }
}

pub fn toast(theme: &PaletteTheme, message: &str, kind: ToastKind) -> AnyElement {
    let color = kind_color(theme, kind);
    div()
        .px(px(12.))
        .py(px(6.))
        .rounded(px(6.))
        .bg(theme.opaque_elevated())
        .border_1()
        .border_color(theme.divider)
        .font_family(FONT_FAMILY)
        .text_size(px(13.))
        .line_height(px(ui_normal_line(13.)))
        .text_color(color)
        .shadow(vec![
            BoxShadow::new(px(0.), px(4.), rgba(0x0000002e).into()).blur_radius(px(20.)),
        ])
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .max_w(relative(0.9))
        .child(message.to_owned())
        .into_any_element()
}

pub fn toasts(theme: &PaletteTheme, messages: &[ToastMessage]) -> AnyElement {
    if messages.is_empty() {
        return div().into_any_element();
    }
    let mut container = div()
        .id("palette-toasts")
        .absolute()
        .top(px(8.))
        .left(px(0.))
        .right(px(0.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .px(px(12.));
    for message in messages {
        let color = kind_color(theme, message.kind);
        let toast = div()
            .px(px(12.))
            .py(px(6.))
            .rounded(px(6.))
            .bg(theme.opaque_elevated())
            .border_1()
            .border_color(theme.divider)
            .font_family(FONT_FAMILY)
            .text_size(px(13.))
            .line_height(px(ui_normal_line(13.)))
            .text_color(color)
            .shadow(vec![
                BoxShadow::new(px(0.), px(4.), rgba(0x0000002e).into()).blur_radius(px(20.)),
            ])
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .max_w(relative(0.9))
            .child(message.message.clone())
            .with_animation(
                SharedString::from(format!("toast-{}", message.id)),
                Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                |toast, progress| {
                    toast
                        .opacity(progress)
                        .relative()
                        .top(px(-8. * (1. - progress)))
                },
            );
        container = container.child(toast);
    }
    container.into_any_element()
}
