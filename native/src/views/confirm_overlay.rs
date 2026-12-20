//! Reference `ConfirmOverlay.tsx` Default modal.

use std::rc::Rc;

use commandeer_core::palette::{ConfirmFocus, ConfirmOptions};
use gpui::{
    AnyElement, BoxShadow, CursorStyle, FocusHandle, FontWeight, Role, Toggled, div, prelude::*,
    rgba,
};

use crate::views::layout::scaled_px as px;
use crate::{
    theme::{FONT_FAMILY, PaletteTheme},
    views::{footer::ActionCallback, layout::ui_normal_line},
};

pub type ResolveCallback = Rc<dyn Fn(bool, &mut gpui::Window, &mut gpui::App)>;

/// Focus handles owned by the palette for the confirmation controls. They move
/// real focus inside the dialog and restore it when the dialog closes.
#[derive(Clone)]
pub struct ConfirmFocusHandles {
    pub confirm: FocusHandle,
    pub cancel: FocusHandle,
}

pub fn confirm_overlay(
    theme: &PaletteTheme,
    options: &ConfirmOptions,
    remember: bool,
    focus: ConfirmFocus,
    focus_handles: Option<&ConfirmFocusHandles>,
    on_toggle_remember: ActionCallback,
    on_resolve: ResolveCallback,
) -> AnyElement {
    let confirm_focused = focus == ConfirmFocus::Confirm;
    let cancel_focused = focus == ConfirmFocus::Cancel;
    let confirm_bg = if confirm_focused {
        if options.danger {
            theme.danger
        } else {
            theme.accent
        }
    } else {
        rgba(0x00000000)
    };
    let confirm_fg = if confirm_focused {
        rgba(0xffffffff)
    } else if options.danger {
        theme.danger
    } else {
        theme.foreground
    };
    let confirm_border = if options.danger {
        theme.danger
    } else {
        theme.accent
    };

    let mut card = div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(360.))
        .min_w(px(0.))
        .gap(px(14.))
        .p(px(18.))
        .rounded(px(12.))
        .bg(theme.opaque_elevated())
        .border_1()
        .border_color(theme.divider)
        .shadow(vec![
            BoxShadow::new(px(0.), px(10.), rgba(0x00000066).into()).blur_radius(px(40.)),
        ])
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .font_family(FONT_FAMILY)
                        .text_size(px(15.))
                        .line_height(px(ui_normal_line(15.)))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(options.message.clone()),
                )
                .when_some(options.detail.clone(), |column, detail| {
                    column.child(
                        div()
                            .font_family(FONT_FAMILY)
                            .text_size(px(12.))
                            .line_height(px(ui_normal_line(12.)))
                            .text_color(theme.muted)
                            .child(detail),
                    )
                }),
        );

    if options.has_key() {
        card = card.child(
            div()
                .id("confirm-remember")
                .debug_selector(|| "confirm-remember".into())
                .role(Role::CheckBox)
                .aria_label("Don't ask again")
                .aria_toggled(if remember {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor(CursorStyle::PointingHand)
                .on_click(move |_, window, cx| on_toggle_remember(window, cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .size(px(15.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(if remember {
                            theme.accent
                        } else {
                            rgba(0x00000000)
                        })
                        .font_family(FONT_FAMILY)
                        .text_size(px(11.))
                        .line_height(px(15.))
                        .text_color(rgba(0xffffffff))
                        .child(if remember { "✓" } else { "" }),
                )
                .child(
                    div()
                        .font_family(FONT_FAMILY)
                        .text_size(px(12.))
                        .line_height(px(ui_normal_line(12.)))
                        .text_color(theme.muted)
                        .child("Don't ask again"),
                ),
        );
    }

    let cancel_label = options
        .cancel_label
        .clone()
        .unwrap_or_else(|| "Cancel".to_owned());
    let confirm_label = options
        .confirm_label
        .clone()
        .unwrap_or_else(|| "Confirm".to_owned());
    let resolve_cancel = on_resolve.clone();
    let resolve_confirm = on_resolve;
    let mut cancel = div()
        .id("confirm-cancel")
        .debug_selector(|| "confirm-cancel".into())
        .role(Role::Button)
        .aria_label(cancel_label.clone())
        .px(px(14.))
        .py(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(theme.divider)
        .cursor(CursorStyle::PointingHand)
        .font_family(FONT_FAMILY)
        .text_size(px(13.))
        .line_height(px(ui_normal_line(13.)))
        .text_color(theme.foreground)
        .bg(if cancel_focused {
            theme.background_select
        } else {
            rgba(0x00000000)
        });
    if let Some(handles) = focus_handles {
        cancel = cancel.track_focus(&handles.cancel);
    }
    let cancel = cancel
        .on_click(move |_, window, cx| resolve_cancel(false, window, cx))
        .child(cancel_label);
    let mut confirm = div()
        .id("confirm-confirm")
        .debug_selector(|| "confirm-confirm".into())
        .role(Role::Button)
        .aria_label(confirm_label.clone())
        .px(px(14.))
        .py(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(confirm_border)
        .cursor(CursorStyle::PointingHand)
        .font_family(FONT_FAMILY)
        .text_size(px(13.))
        .line_height(px(ui_normal_line(13.)))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(confirm_fg)
        .bg(confirm_bg);
    if let Some(handles) = focus_handles {
        confirm = confirm.track_focus(&handles.confirm);
    }
    let confirm = confirm
        .on_click(move |_, window, cx| resolve_confirm(true, window, cx))
        .child(confirm_label);
    card = card.child(
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .child(cancel)
            .child(confirm),
    );

    div()
        .id("confirm-overlay")
        .debug_selector(|| "confirm-overlay".into())
        // The rows behind the dialog must not see its clicks or hovers.
        .occlude()
        .role(Role::Dialog)
        .aria_label(options.message.clone())
        .when_some(options.detail.clone(), |overlay, detail| {
            overlay.aria_description(detail)
        })
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .flex()
        .items_center()
        .justify_center()
        .p(px(20.))
        .bg(theme.overlay_backdrop())
        .child(card)
        .into_any_element()
}
