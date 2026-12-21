//! GPUI view for the palette: the ViewModel drives every visible row, label,
//! selection, footer action, action panel and overlay.

use std::{rc::Rc, sync::Arc};

use commandeer_core::{
    palette::{Effect, PaletteAction, StepKind},
    perf::{self, Mark},
};
use gpui::{App, Context, Role, SharedString, div, prelude::*};

use crate::{
    palette::Palette,
    theme::FONT_FAMILY,
    views::{
        ActionCallback, FooterNavigation, FooterProps, ResolveCallback, RowSelectCallback,
        SliderChangeCallback, StateKind, action_panel, breadcrumb, confirm_overlay, detail_pane,
        footer, hud,
        layout::{GRID_COLUMNS, scaled_px as px},
        search_bar, slider_input, state_panel, toasts,
    },
};

impl gpui::Render for Palette {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> impl gpui::IntoElement {
        let vm = Rc::clone(&self.vm);
        perf::mark(
            Mark::RenderStart,
            vm.rows.len() as i64,
            vm.selected_index as i64,
        );
        if perf::enabled() {
            window.on_next_frame(|_, _| perf::mark(Mark::Frame, 0, 0));
        }
        self.shown_vm = Rc::clone(&vm);
        self.rendered_vm = Rc::clone(&vm);

        let theme = self.theme;
        let a11y_active = window.is_a11y_active();
        // GPUI takes the window out of its slot while it dispatches an event, so
        // these listeners must use the window they are given, never `update_in`.
        let weak = cx.entity().downgrade();
        let geometry = Rc::clone(&self.geometry);
        let results_height = geometry.results_height();
        let borders = geometry.section_borders();

        let pointer_weak = weak.clone();
        let release_weak = weak.clone();
        let release_out_weak = weak.clone();
        let mut root = div()
            .id("palette")
            .role(Role::Application)
            .aria_label("Commandeer")
            .key_context("Palette")
            .track_focus(&self.root_focus)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .rounded(px(8.))
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(FONT_FAMILY)
            .on_mouse_up(gpui::MouseButton::Left, move |_, _window, cx| {
                let _ = release_weak.update(cx, |palette, _| {
                    palette.cancel_row_press();
                });
            })
            .on_mouse_up_out(gpui::MouseButton::Left, move |_, _window, cx| {
                let _ = release_out_weak.update(cx, |palette, _| {
                    palette.cancel_row_press();
                });
            })
            .on_mouse_move(move |_: &gpui::MouseMoveEvent, window, cx| {
                let position = window.mouse_position();
                let _ = pointer_weak.update(cx, |palette, _| {
                    palette.record_pointer_position(position);
                });
            });

        // Header: slider, search bar, or none for form/mixer steps.
        if vm.is_slider_step
            && let Some(slider) = vm.slider.as_ref()
        {
            let weak = weak.clone();
            let on_change: SliderChangeCallback = Rc::new(move |value, window, cx| {
                let _ = weak.update(cx, |palette, cx| {
                    palette.apply_user_action(PaletteAction::SetSliderValue { value }, window, cx);
                });
            });
            let label_text = self
                .state
                .current_step()
                .map(|step| step.label.as_str())
                .filter(|label| !label.is_empty())
                .unwrap_or("Value");
            if self.redraw.slider_label.as_ref() != label_text {
                self.redraw.slider_label = SharedString::from(label_text);
            }
            let slider_label = self.redraw.slider_label.clone();
            root = root.child(slider_input(
                &theme,
                slider_label,
                slider.value,
                slider.min,
                slider.max,
                slider.step,
                slider.icon.as_deref().unwrap_or("eye"),
                on_change,
                borders.header_bottom,
            ));
        } else if !vm.is_form_step && !vm.is_volume_mixer_step {
            root = root.child(search_bar(
                &theme,
                self.input.clone(),
                self.state.loading,
                vm.live_preview.as_ref(),
                borders.header_bottom,
            ));
        }

        if let Some(error) = vm.error.as_ref() {
            root = root.child(state_panel(
                &theme,
                StateKind::Error,
                &error.title,
                Some(&error.message),
                a11y_active,
                borders.error_bottom,
            ));
        }
        if !vm.breadcrumb.is_empty() {
            let labels: Vec<String> = vm
                .breadcrumb
                .iter()
                .map(|entry| entry.label.clone())
                .collect();
            root = root.child(breadcrumb(&theme, &labels));
        }
        if let Some(loading) = vm.loading.as_ref() {
            root = root.child(state_panel(
                &theme,
                StateKind::Loading,
                &loading.title,
                Some(&loading.message),
                a11y_active,
                borders.loading_bottom,
            ));
        }
        if let Some(empty) = vm.empty.as_ref() {
            root = root.child(state_panel(
                &theme,
                StateKind::Empty,
                &empty.title,
                Some(&empty.message),
                a11y_active,
                borders.empty_bottom,
            ));
        }

        if self.visible {
            self.sync_icons(cx);
        }
        let show_results = !vm.is_input_step
            && !vm.is_slider_step
            && !vm.is_form_step
            && !vm.is_volume_mixer_step
            && !vm.rows.is_empty();
        if show_results {
            let columns =
                vm.is_grid_step
                    .then(|| match self.state.current_step().map(|step| &step.kind) {
                        Some(StepKind::Grid { columns }) => columns.unwrap_or(GRID_COLUMNS).max(1),
                        _ => GRID_COLUMNS,
                    });
            let scroll_to_selection = self.scroll_gate(&vm, results_height, columns);
            let displays = self.row_displays(&vm.rows);
            let icons = self.icons.icon_map(&vm.rows);
            let on_select: RowSelectCallback = {
                let weak = weak.clone();
                Rc::new(move |index, window, cx| {
                    let _ = weak.update(cx, |palette, cx| {
                        palette.on_row_press(index, window, cx);
                    });
                })
            };
            let on_release: RowSelectCallback = {
                let weak = weak.clone();
                Rc::new(move |index, window, cx| {
                    let _ = weak.update(cx, |palette, cx| {
                        palette.on_row_release(index, window, cx);
                    });
                })
            };
            let on_hover: RowSelectCallback = {
                let weak = weak.clone();
                Rc::new(move |index, window, cx| {
                    let _ = weak.update(cx, |palette, cx| {
                        palette.on_row_hover(index, window, cx);
                    });
                })
            };
            let list_element = if vm.is_grid_step {
                crate::views::results_grid_with_release(
                    &theme,
                    &vm.rows,
                    &displays,
                    vm.selected_index,
                    columns,
                    &icons,
                    on_select,
                    on_release,
                    on_hover,
                    &self.grid_scroll,
                    scroll_to_selection,
                )
            } else {
                crate::views::results_list_with_release(
                    Arc::clone(&vm.rows),
                    displays,
                    vm.selected_index,
                    theme,
                    icons,
                    on_select,
                    on_release,
                    on_hover,
                    &self.list_scroll,
                    scroll_to_selection,
                )
            };
            let mut results_row = div()
                .id("palette-results")
                .flex()
                .flex_shrink_0()
                .w_full()
                .h(px(results_height))
                .min_h(px(0.))
                .child(div().flex_1().min_w(px(0.)).child(list_element));
            if vm.detail_visible && self.detail.has_content() {
                results_row = results_row.child(detail_pane(&theme, &self.detail));
            }
            root = root.child(results_row);
        } else {
            self.reset_scroll_gate();
        }

        if vm.is_volume_mixer_step {
            let mixer_height = geometry.mixer_height();
            root = root.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .w_full()
                    .h(px(mixer_height))
                    .child(self.mixer.clone()),
            );
        }
        if vm.is_form_step
            && let Some(form) = self.form.clone()
        {
            root = root.child(form);
        }

        // During a typing shrink hold the window keeps its previous height for
        // SHRINK_DEBOUNCE; content stays top-aligned at its natural height and
        // the unused strip below the footer is plain window background, matching
        // the Tauri reference. No flexible spacer or section may stretch.
        // Usage panels render between the body and the footer.
        root = root.child(self.usage_panels.clone());

        let shared_footer = self.shared_footer(&vm.footer);
        let footer_props = FooterProps {
            selected_icon: shared_footer.selected_icon,
            primary_action: shared_footer.primary_action,
            actions_hint: false,
            settings_visible: vm.footer.settings_visible,
            on_open_settings: Some({
                let weak = weak.clone();
                Rc::new(move |window: &mut gpui::Window, cx: &mut App| {
                    let _ = weak.update(cx, |palette, cx| {
                        palette.on_footer_effect(Effect::OpenSettings, window, cx);
                    });
                })
            }),
            mixer_visible: vm.footer.volume_mixer_visible,
            on_open_mixer: Some({
                let weak = weak.clone();
                Rc::new(move |window: &mut gpui::Window, cx: &mut App| {
                    let _ = weak.update(cx, |palette, cx| {
                        palette.on_footer_effect(Effect::OpenVolumeMixer, window, cx);
                    });
                })
            }),
            game_mode_enabled: vm.footer.game_mode_enabled,
            on_toggle_game_mode: Some({
                let weak = weak.clone();
                Rc::new(move |window: &mut gpui::Window, cx: &mut App| {
                    let _ = weak.update(cx, |palette, cx| {
                        palette.on_footer_effect(Effect::ToggleGameMode, window, cx);
                    });
                })
            }),
            navigation: shared_footer
                .navigation_title
                .map(|title| FooterNavigation {
                    title,
                    icon: shared_footer.navigation_icon,
                }),
        };
        root = root.child(footer(&theme, &footer_props));

        if let Some(panel) = vm.action_panel.as_ref() {
            let on_back: Option<ActionCallback> = Some({
                let weak = weak.clone();
                Rc::new(move |window: &mut gpui::Window, cx: &mut App| {
                    let _ = weak.update(cx, |palette, cx| {
                        palette.on_action_back(window, cx);
                    });
                })
            });
            let on_select: RowSelectCallback = {
                let weak = weak.clone();
                Rc::new(move |index, window, cx| {
                    let _ = weak.update(cx, |palette, cx| {
                        palette.on_action_click(index, window, cx);
                    });
                })
            };
            let on_hover: RowSelectCallback = {
                let weak = weak.clone();
                Rc::new(move |index, window, cx| {
                    let _ = weak.update(cx, |palette, cx| {
                        palette.on_action_hover(index, window, cx);
                    });
                })
            };
            root = root.child(action_panel(
                &theme,
                &panel.items,
                panel.effective_index,
                panel.title.as_deref(),
                on_back,
                on_select,
                on_hover,
                &self.action_scroll,
            ));
        }

        root = root.child(toasts(&theme, &self.toasts, a11y_active));
        if let Some(hud_state) = self.hud.as_ref() {
            root = root.child(hud(
                &theme,
                &hud_state.message,
                hud_state.icon.as_deref(),
                a11y_active,
            ));
        }
        if let Some(confirm) = vm.confirm.as_ref() {
            let on_toggle: ActionCallback = {
                let weak = weak.clone();
                Rc::new(move |window: &mut gpui::Window, cx: &mut App| {
                    let _ = weak.update(cx, |palette, cx| {
                        palette.on_toggle_confirm_remember(window, cx);
                    });
                })
            };
            let on_resolve: ResolveCallback = {
                let weak = weak.clone();
                Rc::new(move |accepted, window, cx| {
                    let _ = weak.update(cx, |palette, cx| {
                        palette.on_resolve_confirm(accepted, window, cx);
                    });
                })
            };
            root = root.child(confirm_overlay(
                &theme,
                &confirm.options,
                confirm.remember,
                confirm.focus,
                self.redraw.confirm_handles.as_ref(),
                on_toggle,
                on_resolve,
            ));
        }
        perf::mark(Mark::RenderEnd, 0, 0);
        root
    }
}
