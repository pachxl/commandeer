//! Reference `FormView.tsx`: a GPUI entity owning one `TextInput` per
//! text/textarea field plus checkbox/dropdown state.

use std::collections::BTreeMap;

use commandeer_core::palette::{FormField, FormFieldType, FormValue};
use gpui::{
    App, Context, CursorStyle, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    KeyBinding, MouseButton, Role, Window, actions, div, prelude::*,
};

use crate::theme::font_family_mono;
use crate::views::layout::scaled_px as px;
use crate::{
    input::TextInput,
    theme::{FONT_FAMILY, PaletteTheme},
    views::layout::{
        FORM_CHECKBOX_ROW_HEIGHT, FORM_DROPDOWN_HEIGHT, FORM_FIELD_GAP, FORM_FIELD_RADIUS,
        FORM_GAP, FORM_PADDING_X, FORM_PADDING_Y, FORM_SUBMIT_HEIGHT, FORM_SUBMIT_MARGIN_TOP,
        FORM_TEXT_INPUT_HEIGHT, FORM_TEXTAREA_HEIGHT, mono_normal_line, ui_normal_line,
    },
};

actions!(
    form_view,
    [
        NextField,
        NextFieldTab,
        PreviousField,
        PreviousFieldTab,
        SubmitOrNext,
        SubmitForm,
        CancelForm,
    ]
);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormSubmitted(pub BTreeMap<String, FormValue>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormCancelled;

/// Convert a `FormValue` to the string a reference form control displays.
pub fn form_value_to_string(value: &FormValue) -> String {
    match value {
        FormValue::Null => String::new(),
        FormValue::Text(text) => text.clone(),
        FormValue::Bool(value) => value.to_string(),
    }
}

/// `Boolean(values[field.id] ?? field.defaultValue ?? false)`.
pub fn form_value_to_bool(value: &FormValue) -> bool {
    match value {
        FormValue::Null => false,
        FormValue::Text(text) => !text.is_empty(),
        FormValue::Bool(value) => *value,
    }
}

/// Reference Palette.tsx form-default initialization for a pushed form step.
pub fn default_form_values(fields: &[FormField]) -> BTreeMap<String, FormValue> {
    let mut values = BTreeMap::new();
    for field in fields {
        let value = if let Some(default) = &field.default_value {
            default.clone()
        } else {
            match field.field_type {
                FormFieldType::Checkbox => FormValue::Bool(false),
                FormFieldType::Dropdown => {
                    if let Some(first) = field.options.first() {
                        FormValue::Text(first.value.clone())
                    } else {
                        FormValue::Text(String::new())
                    }
                }
                FormFieldType::Text | FormFieldType::Textarea => FormValue::Text(String::new()),
            }
        };
        values.insert(field.id.clone(), value);
    }
    values
}

fn value_text(field: &FormField, values: &BTreeMap<String, FormValue>) -> String {
    values
        .get(&field.id)
        .map(form_value_to_string)
        .unwrap_or_else(|| form_value_to_string(&FormValue::Text(String::new())))
}

fn value_bool(field: &FormField, values: &BTreeMap<String, FormValue>) -> bool {
    values
        .get(&field.id)
        .map(form_value_to_bool)
        .unwrap_or(false)
}

/// Build the submit payload from collected control state. `FormView::values`
/// and the tests share this exact mapping.
pub fn form_submit_values(
    fields: &[FormField],
    text_values: &BTreeMap<String, String>,
    checkbox_values: &BTreeMap<String, bool>,
    dropdown_indices: &BTreeMap<String, usize>,
) -> BTreeMap<String, FormValue> {
    let mut values = BTreeMap::new();
    for field in fields {
        let value = match field.field_type {
            FormFieldType::Text | FormFieldType::Textarea => {
                FormValue::Text(text_values.get(&field.id).cloned().unwrap_or_default())
            }
            FormFieldType::Checkbox => {
                FormValue::Bool(checkbox_values.get(&field.id).copied().unwrap_or(false))
            }
            FormFieldType::Dropdown => {
                let selected = dropdown_indices.get(&field.id).copied().unwrap_or(0);
                FormValue::Text(
                    field
                        .options
                        .get(selected)
                        .map(|option| option.value.clone())
                        .unwrap_or_default(),
                )
            }
        };
        values.insert(field.id.clone(), value);
    }
    values
}

fn dropdown_index(field: &FormField, values: &BTreeMap<String, FormValue>) -> Option<usize> {
    let current = value_text(field, values);
    field
        .options
        .iter()
        .position(|option| option.value == current)
        .or_else(|| (!field.options.is_empty()).then_some(0))
}

pub struct FormView {
    fields: Vec<FormField>,
    submit_label: String,
    theme: PaletteTheme,
    inputs: Vec<Option<Entity<TextInput>>>,
    checkboxes: Vec<bool>,
    dropdowns: Vec<usize>,
    dropdown_open: Option<usize>,
    root_focus: FocusHandle,
    focused_index: usize,
    take_initial_focus: bool,
}

impl EventEmitter<FormSubmitted> for FormView {}
impl EventEmitter<FormCancelled> for FormView {}

impl FormView {
    pub fn new(
        fields: Vec<FormField>,
        submit_label: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let values = default_form_values(&fields);
        Self::with_values(fields, submit_label, &values, cx)
    }

    pub fn with_values(
        fields: Vec<FormField>,
        submit_label: Option<String>,
        values: &BTreeMap<String, FormValue>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut inputs = Vec::with_capacity(fields.len());
        let mut checkboxes = Vec::with_capacity(fields.len());
        let mut dropdowns = Vec::with_capacity(fields.len());
        for field in &fields {
            match field.field_type {
                FormFieldType::Text | FormFieldType::Textarea => {
                    let multiline = field.field_type == FormFieldType::Textarea;
                    let initial = value_text(field, values);
                    let placeholder = field.placeholder.clone().unwrap_or_default();
                    let aria_label = field.label.clone();
                    let input = cx.new(|cx| {
                        let mut input = TextInput::new(cx);
                        let font_size = if multiline { 13. } else { 14. };
                        let line_height = if multiline {
                            px(13. * 1.45)
                        } else {
                            px(ui_normal_line(14.))
                        };
                        input.configure(
                            multiline,
                            &placeholder,
                            font_size,
                            line_height,
                            &aria_label,
                        );
                        input.set_initial_value(&initial);
                        input
                    });
                    inputs.push(Some(input));
                    checkboxes.push(false);
                    dropdowns.push(0);
                }
                FormFieldType::Checkbox => {
                    inputs.push(None);
                    checkboxes.push(value_bool(field, values));
                    dropdowns.push(0);
                }
                FormFieldType::Dropdown => {
                    inputs.push(None);
                    checkboxes.push(false);
                    dropdowns.push(dropdown_index(field, values).unwrap_or(0));
                }
            }
        }
        Self {
            submit_label: submit_label.unwrap_or_else(|| "Submit".into()),
            fields,
            theme: PaletteTheme::default(),
            inputs,
            checkboxes,
            dropdowns,
            dropdown_open: None,
            root_focus: cx.focus_handle(),
            focused_index: 0,
            take_initial_focus: true,
        }
    }

    pub fn set_theme(&mut self, theme: PaletteTheme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    fn dropdown_text(&self, index: usize) -> String {
        let Some(field) = self.fields.get(index) else {
            return String::new();
        };
        let selected = self.dropdowns.get(index).copied().unwrap_or(0);
        field
            .options
            .get(selected)
            .map(|option| option.label.clone())
            .unwrap_or_default()
    }

    /// Current values for every field, ready for `FormSubmitted`.
    pub fn values(&self, cx: &App) -> BTreeMap<String, FormValue> {
        let mut texts = BTreeMap::new();
        let mut checks = BTreeMap::new();
        let mut dropdowns = BTreeMap::new();
        for (index, field) in self.fields.iter().enumerate() {
            match field.field_type {
                FormFieldType::Text | FormFieldType::Textarea => {
                    let text = self
                        .inputs
                        .get(index)
                        .and_then(|input| input.as_ref())
                        .map(|input| input.read(cx).query().to_owned())
                        .unwrap_or_default();
                    texts.insert(field.id.clone(), text);
                }
                FormFieldType::Checkbox => {
                    checks.insert(
                        field.id.clone(),
                        self.checkboxes.get(index).copied().unwrap_or(false),
                    );
                }
                FormFieldType::Dropdown => {
                    dropdowns.insert(
                        field.id.clone(),
                        self.dropdowns.get(index).copied().unwrap_or(0),
                    );
                }
            }
        }
        form_submit_values(&self.fields, &texts, &checks, &dropdowns)
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) {
        let values = self.values(cx);
        cx.emit(FormSubmitted(values));
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(FormCancelled);
    }

    fn handle_for(&self, index: usize, cx: &App) -> FocusHandle {
        match self
            .fields
            .get(index)
            .map(|field| field.field_type)
            .filter(|kind| matches!(kind, FormFieldType::Text | FormFieldType::Textarea))
        {
            Some(_) => self
                .inputs
                .get(index)
                .and_then(|input| input.as_ref())
                .map(|input| input.focus_handle(cx))
                .unwrap_or_else(|| self.root_focus.clone()),
            None => self.root_focus.clone(),
        }
    }

    pub fn focus_field(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let index = index.min(self.fields.len());
        self.focused_index = index;
        if self.dropdown_open != Some(index) {
            self.dropdown_open = None;
        }
        let handle = self.handle_for(index, cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub fn focus_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_field(0, window, cx);
    }

    fn activate_field(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.dropdown_open.is_some() && self.dropdown_open != Some(index) {
            self.dropdown_open = None;
        }
        self.focused_index = index;
        let handle = self.handle_for(index, cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    fn move_dropdown_open(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(index) = self.dropdown_open else {
            return;
        };
        let Some(field) = self.fields.get(index) else {
            return;
        };
        if field.options.is_empty() {
            return;
        }
        let current = self.dropdowns[index] as isize;
        let next = (current + delta).clamp(0, field.options.len() as isize - 1) as usize;
        if next != self.dropdowns[index] {
            self.dropdowns[index] = next;
            cx.notify();
        }
    }

    fn next_field(&mut self, _: &NextField, window: &mut Window, cx: &mut Context<Self>) {
        if self.dropdown_open.is_some() {
            self.move_dropdown_open(1, cx);
            return;
        }
        let next = (self.focused_index + 1).min(self.fields.len());
        self.focus_field(next, window, cx);
    }

    fn next_field_tab(&mut self, _: &NextFieldTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.dropdown_open.take().is_some() {
            cx.notify();
        }
        let count = self.fields.len() + 1;
        let next = (self.focused_index + 1) % count;
        self.focus_field(next, window, cx);
    }

    fn previous_field(&mut self, _: &PreviousField, window: &mut Window, cx: &mut Context<Self>) {
        if self.dropdown_open.is_some() {
            self.move_dropdown_open(-1, cx);
            return;
        }
        let previous = self.focused_index.saturating_sub(1);
        self.focus_field(previous, window, cx);
    }

    fn previous_field_tab(
        &mut self,
        _: &PreviousFieldTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dropdown_open.take().is_some() {
            cx.notify();
        }
        let count = self.fields.len() + 1;
        let previous = if self.focused_index == 0 {
            count - 1
        } else {
            self.focused_index - 1
        };
        self.focus_field(previous, window, cx);
    }

    fn submit_or_next(&mut self, _: &SubmitOrNext, window: &mut Window, cx: &mut Context<Self>) {
        if self.dropdown_open.take().is_some() {
            cx.notify();
            return;
        }
        if self.focused_index >= self.fields.len() {
            self.submit(cx);
        } else {
            let next = (self.focused_index + 1).min(self.fields.len());
            self.focus_field(next, window, cx);
        }
    }

    fn submit_form(&mut self, _: &SubmitForm, _window: &mut Window, cx: &mut Context<Self>) {
        if self.dropdown_open.take().is_some() {
            cx.notify();
            return;
        }
        self.submit(cx);
    }

    fn cancel_form(&mut self, _: &CancelForm, _window: &mut Window, cx: &mut Context<Self>) {
        if self.dropdown_open.take().is_some() {
            cx.notify();
            return;
        }
        self.cancel(cx);
    }

    fn toggle_checkbox(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(value) = self.checkboxes.get_mut(index) {
            *value = !*value;
        }
        self.focused_index = index;
        self.dropdown_open = None;
        window.focus(&self.root_focus, cx);
        cx.notify();
    }

    fn toggle_dropdown(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.dropdown_open == Some(index) {
            self.dropdown_open = None;
        } else {
            self.dropdown_open = Some(index);
        }
        self.focused_index = index;
        window.focus(&self.root_focus, cx);
        cx.notify();
    }

    fn select_option(
        &mut self,
        index: usize,
        option_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(selected) = self.dropdowns.get_mut(index) {
            *selected = option_index;
        }
        self.focused_index = index;
        self.dropdown_open = None;
        window.focus(&self.root_focus, cx);
        cx.notify();
    }

    fn field_control(
        &self,
        index: usize,
        field: &FormField,
        theme: &PaletteTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let focused_handle = self.handle_for(index, cx);
        let focused = focused_handle.is_focused(window);
        let border_color = if focused { theme.accent } else { theme.divider };
        match field.field_type {
            FormFieldType::Text | FormFieldType::Textarea => {
                let multiline = field.field_type == FormFieldType::Textarea;
                let debug_id = format!("form-text-{}", field.id);
                let input = self.inputs[index].clone();
                let (height, px_pad, py_pad, font_size, line_height) = if multiline {
                    (FORM_TEXTAREA_HEIGHT, 10.0, 8.0, 13.0, 13.0 * 1.45)
                } else {
                    (FORM_TEXT_INPUT_HEIGHT, 10.0, 6.0, 14.0, ui_normal_line(14.))
                };
                div()
                    .debug_selector(move || debug_id)
                    .w_full()
                    .h(px(height))
                    .px(px(px_pad))
                    .py(px(py_pad))
                    .rounded(px(FORM_FIELD_RADIUS))
                    .border_1()
                    .border_color(border_color)
                    .bg(theme.form_field_bg)
                    .overflow_hidden()
                    .font_family(FONT_FAMILY)
                    .text_size(px(font_size))
                    .line_height(px(line_height))
                    .text_color(theme.foreground)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.activate_field(index, window, cx);
                        }),
                    )
                    .when_some(input, |container, input| container.child(input))
                    .into_any_element()
            }
            FormFieldType::Dropdown => {
                let open = self.dropdown_open == Some(index);
                let label = self.dropdown_text(index);
                let options = field.options.clone();
                let dropdown_debug = format!("form-dropdown-{}", field.id);
                let mut stack = div().relative().w_full().child(
                    div()
                        .id(gpui::SharedString::from(format!("form-field-{}", field.id)))
                        .debug_selector(move || dropdown_debug)
                        .role(Role::ComboBox)
                        .aria_label(field.label.clone())
                        .aria_expanded(open)
                        .aria_value(label.clone())
                        .flex()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .h(px(FORM_DROPDOWN_HEIGHT))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(FORM_FIELD_RADIUS))
                        .border_1()
                        .border_color(border_color)
                        .bg(theme.form_field_bg)
                        .cursor(CursorStyle::PointingHand)
                        .font_family(FONT_FAMILY)
                        .text_size(px(14.))
                        .line_height(px(ui_normal_line(14.)))
                        .text_color(theme.foreground)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.toggle_dropdown(index, window, cx);
                        }))
                        .child(label)
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(10.))
                                .line_height(px(10.))
                                .text_color(theme.muted)
                                .child("▾"),
                        ),
                );
                if open && !options.is_empty() {
                    let mut menu = div()
                        .id(gpui::SharedString::from(format!(
                            "form-dropdown-menu-{}",
                            field.id
                        )))
                        .debug_selector(|| "form-dropdown-menu".into())
                        .occlude()
                        .role(Role::ListBox)
                        .aria_label(field.label.clone())
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .top(px(FORM_DROPDOWN_HEIGHT + 2.))
                        .flex()
                        .flex_col()
                        .p(px(4.))
                        .rounded(px(FORM_FIELD_RADIUS))
                        .border_1()
                        .border_color(theme.divider)
                        .bg(theme.opaque_elevated());
                    for (option_index, option) in options.iter().enumerate() {
                        let selected = self.dropdowns.get(index).copied() == Some(option_index);
                        let option_debug = format!("form-option-{}-{option_index}", field.id);
                        menu = menu.child(
                            div()
                                .id(gpui::SharedString::from(format!(
                                    "form-option-{}-{option_index}",
                                    field.id
                                )))
                                .debug_selector(move || option_debug)
                                .role(Role::ListBoxOption)
                                .aria_label(option.label.clone())
                                .aria_selected(selected)
                                .w_full()
                                .truncate()
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(4.))
                                .font_family(FONT_FAMILY)
                                .text_size(px(13.))
                                .line_height(px(ui_normal_line(13.)))
                                .text_color(theme.foreground)
                                .when(selected, |row| row.bg(theme.background_select))
                                .cursor(CursorStyle::PointingHand)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select_option(index, option_index, window, cx);
                                }))
                                .child(option.label.clone()),
                        );
                    }
                    stack = stack.child(gpui::deferred(menu));
                }
                stack.into_any_element()
            }
            FormFieldType::Checkbox => {
                let checked = self.checkboxes.get(index).copied().unwrap_or(false);
                let label = field
                    .placeholder
                    .clone()
                    .unwrap_or_else(|| "Enable".to_owned());
                let checkbox_debug = format!("form-checkbox-{}", field.id);
                div()
                    .id(gpui::SharedString::from(format!("form-field-{}", field.id)))
                    .debug_selector(move || checkbox_debug)
                    .role(Role::CheckBox)
                    .aria_label(label.clone())
                    .aria_toggled(if checked {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(FORM_CHECKBOX_ROW_HEIGHT))
                    .py(px(4.))
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_checkbox(index, window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .size(px(13.))
                            .rounded(px(2.))
                            .border_1()
                            .border_color(if checked { theme.accent } else { theme.border })
                            .bg(if checked {
                                theme.accent
                            } else {
                                gpui::rgb(0xffffffff)
                            })
                            .font_family(FONT_FAMILY)
                            .text_size(px(10.))
                            .line_height(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(gpui::rgb(0xffffffff))
                            .child(if checked { "✓" } else { "" }),
                    )
                    .child(
                        div()
                            .font_family(FONT_FAMILY)
                            .text_size(px(13.))
                            .line_height(px(ui_normal_line(13.)))
                            .text_color(theme.foreground)
                            .child(label),
                    )
                    .into_any_element()
            }
        }
    }
}

impl Focusable for FormView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.root_focus.clone()
    }
}

impl Render for FormView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.take_initial_focus {
            self.take_initial_focus = false;
            let handle = self.handle_for(self.focused_index, cx);
            window.focus(&handle, cx);
        }
        let theme = self.theme;
        let fields = self.fields.clone();
        let submit_focused =
            self.focused_index == fields.len() && self.root_focus.is_focused(window);
        let submit_label = self.submit_label.clone();

        let mut root = div()
            .id("palette-form")
            .debug_selector(|| "palette-form".into())
            .role(Role::Group)
            .aria_label("Form")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_h(px(0.))
            .w_full()
            .overflow_y_scroll()
            .px(px(FORM_PADDING_X))
            .py(px(FORM_PADDING_Y))
            .gap(px(FORM_GAP))
            .font_family(FONT_FAMILY)
            .track_focus(&self.root_focus)
            .key_context("FormView")
            .on_action(cx.listener(Self::next_field))
            .on_action(cx.listener(Self::next_field_tab))
            .on_action(cx.listener(Self::previous_field))
            .on_action(cx.listener(Self::previous_field_tab))
            .on_action(cx.listener(Self::submit_or_next))
            .on_action(cx.listener(Self::submit_form))
            .on_action(cx.listener(Self::cancel_form));

        for (index, field) in fields.iter().enumerate() {
            let control = self.field_control(index, field, &theme, window, cx);
            let mut wrapper = div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(FORM_FIELD_GAP))
                .child(
                    div()
                        .font_family(font_family_mono())
                        .text_size(px(11.))
                        .line_height(px(mono_normal_line(11.)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted)
                        .child(field.label.clone()),
                )
                .child(control);
            if let Some(description) = &field.description {
                wrapper = wrapper.child(
                    div()
                        .w_full()
                        .font_family(font_family_mono())
                        .text_size(px(11.))
                        .line_height(px(11. * 1.4))
                        .text_color(theme.muted)
                        .child(description.clone()),
                );
            }
            root = root.child(wrapper);
        }

        let submit = div()
            .id("form-submit")
            .debug_selector(|| "form-submit".into())
            .role(Role::Button)
            .aria_label(submit_label.clone())
            .mt(px(FORM_SUBMIT_MARGIN_TOP))
            .h(px(FORM_SUBMIT_HEIGHT))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(FORM_FIELD_RADIUS))
            .border_1()
            .border_color(if submit_focused {
                theme.accent
            } else {
                theme.divider
            })
            .bg(if submit_focused {
                theme.accent
            } else {
                theme.form_field_bg
            })
            .font_family(font_family_mono())
            .text_size(px(13.))
            .line_height(px(mono_normal_line(13.)))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if submit_focused {
                theme.background
            } else {
                theme.foreground
            })
            .cursor(CursorStyle::PointingHand)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focused_index = this.fields.len();
                window.focus(&this.root_focus, cx);
                this.submit(cx);
                cx.notify();
            }))
            .child(submit_label);
        root = root.child(submit);
        root.into_any_element()
    }
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NextFieldTab, Some("FormView")),
        KeyBinding::new("shift-tab", PreviousFieldTab, Some("FormView")),
        KeyBinding::new("down", NextField, Some("FormView")),
        KeyBinding::new("up", PreviousField, Some("FormView")),
        KeyBinding::new("ctrl-n", NextField, Some("FormView")),
        KeyBinding::new("ctrl-p", PreviousField, Some("FormView")),
        KeyBinding::new("enter", SubmitOrNext, Some("FormView")),
        KeyBinding::new("ctrl-enter", SubmitForm, Some("FormView")),
        KeyBinding::new("escape", CancelForm, Some("FormView")),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use commandeer_core::palette::FormFieldOption;
    use gpui::{Modifiers, VisualTestContext};
    use std::sync::{Arc, Mutex};

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    fn center(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Point<gpui::Pixels> {
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing debug bounds for {selector}"))
            .center()
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let point = center(cx, selector);
        cx.simulate_click(point, Modifiers::default());
    }

    fn options() -> Vec<FormFieldOption> {
        vec![
            FormFieldOption {
                label: "One".into(),
                value: "1".into(),
            },
            FormFieldOption {
                label: "Two".into(),
                value: "2".into(),
            },
        ]
    }

    #[test]
    fn defaults_follow_palette_reference_rules() {
        let fields = vec![
            FormField {
                id: "name".into(),
                label: "Name".into(),
                field_type: FormFieldType::Text,
                placeholder: None,
                description: None,
                default_value: Some(FormValue::Text("Alex".into())),
                options: Vec::new(),
            },
            FormField {
                id: "roots".into(),
                label: "Roots".into(),
                field_type: FormFieldType::Textarea,
                placeholder: None,
                description: None,
                default_value: None,
                options: Vec::new(),
            },
            FormField {
                id: "enabled".into(),
                label: "Enabled".into(),
                field_type: FormFieldType::Checkbox,
                placeholder: Some("Enable feature".into()),
                description: None,
                default_value: None,
                options: Vec::new(),
            },
            FormField {
                id: "mode".into(),
                label: "Mode".into(),
                field_type: FormFieldType::Dropdown,
                placeholder: None,
                description: None,
                default_value: None,
                options: options(),
            },
            FormField {
                id: "fixed".into(),
                label: "Fixed".into(),
                field_type: FormFieldType::Checkbox,
                placeholder: None,
                description: None,
                default_value: Some(FormValue::Bool(true)),
                options: Vec::new(),
            },
        ];
        let values = default_form_values(&fields);
        assert_eq!(values["name"], FormValue::Text("Alex".into()));
        assert_eq!(values["roots"], FormValue::Text(String::new()));
        assert_eq!(values["enabled"], FormValue::Bool(false));
        assert_eq!(values["mode"], FormValue::Text("1".into()));
        assert_eq!(values["fixed"], FormValue::Bool(true));
    }

    #[test]
    fn value_conversions_match_javascript_coercion() {
        assert_eq!(form_value_to_string(&FormValue::Null), "");
        assert_eq!(form_value_to_string(&FormValue::Text("hi".into())), "hi");
        assert_eq!(form_value_to_string(&FormValue::Bool(true)), "true");
        assert!(!form_value_to_bool(&FormValue::Null));
        assert!(!form_value_to_bool(&FormValue::Text(String::new())));
        assert!(form_value_to_bool(&FormValue::Text("x".into())));
        assert!(form_value_to_bool(&FormValue::Bool(true)));
    }

    #[test]
    fn submit_values_collect_text_checkbox_and_dropdown_fields() {
        let fields = vec![
            FormField {
                id: "name".into(),
                label: "Name".into(),
                field_type: FormFieldType::Text,
                placeholder: None,
                description: None,
                default_value: None,
                options: Vec::new(),
            },
            FormField {
                id: "roots".into(),
                label: "Roots".into(),
                field_type: FormFieldType::Textarea,
                placeholder: None,
                description: None,
                default_value: None,
                options: Vec::new(),
            },
            FormField {
                id: "enabled".into(),
                label: "Enabled".into(),
                field_type: FormFieldType::Checkbox,
                placeholder: None,
                description: None,
                default_value: None,
                options: Vec::new(),
            },
            FormField {
                id: "mode".into(),
                label: "Mode".into(),
                field_type: FormFieldType::Dropdown,
                placeholder: None,
                description: None,
                default_value: None,
                options: options(),
            },
        ];
        let texts = BTreeMap::from([
            ("name".to_string(), "Open Project".to_string()),
            ("roots".to_string(), "C:\\A\nD:\\B".to_string()),
        ]);
        let checks = BTreeMap::from([("enabled".to_string(), true)]);
        let dropdowns = BTreeMap::from([("mode".to_string(), 1usize)]);
        let submitted = form_submit_values(&fields, &texts, &checks, &dropdowns);
        assert_eq!(submitted["name"], FormValue::Text("Open Project".into()));
        assert_eq!(submitted["roots"], FormValue::Text("C:\\A\nD:\\B".into()));
        assert_eq!(submitted["enabled"], FormValue::Bool(true));
        assert_eq!(submitted["mode"], FormValue::Text("2".into()));
    }

    #[gpui::test]
    fn real_pointer_events_drive_fields_dropdown_checkbox_and_submit(
        cx: &mut gpui::TestAppContext,
    ) {
        let fields = vec![
            FormField {
                id: "name".into(),
                label: "Name".into(),
                field_type: FormFieldType::Text,
                placeholder: None,
                description: None,
                default_value: None,
                options: Vec::new(),
            },
            FormField {
                id: "notes".into(),
                label: "Notes".into(),
                field_type: FormFieldType::Textarea,
                placeholder: None,
                description: None,
                default_value: None,
                options: Vec::new(),
            },
            FormField {
                id: "mode".into(),
                label: "Mode".into(),
                field_type: FormFieldType::Dropdown,
                placeholder: None,
                description: None,
                default_value: None,
                options: options(),
            },
            FormField {
                id: "enabled".into(),
                label: "Enabled".into(),
                field_type: FormFieldType::Checkbox,
                placeholder: Some("Enable feature".into()),
                description: None,
                default_value: None,
                options: Vec::new(),
            },
        ];
        let (form, cx) = cx.add_window_view(|_, cx| FormView::new(fields, Some("Save".into()), cx));
        let submitted: Arc<Mutex<Option<BTreeMap<String, FormValue>>>> = Arc::new(Mutex::new(None));
        let submitted_events = Arc::clone(&submitted);
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&form, move |_, event: &FormSubmitted, _| {
                *submitted_events.lock().unwrap() = Some(event.0.clone());
            })
        });
        draw(cx);

        click(cx, "form-text-name");
        cx.simulate_input("Alpha");
        draw(cx);
        assert_eq!(
            cx.read(|app| form.read(app).values(app)["name"].clone()),
            FormValue::Text("Alpha".into())
        );

        click(cx, "form-text-notes");
        cx.simulate_input("Note");
        draw(cx);
        assert_eq!(
            cx.read(|app| form.read(app).values(app)["notes"].clone()),
            FormValue::Text("Note".into())
        );

        click(cx, "form-dropdown-mode");
        draw(cx);
        click(cx, "form-option-mode-1");
        draw(cx);
        assert_eq!(
            cx.read(|app| form.read(app).values(app)["mode"].clone()),
            FormValue::Text("2".into())
        );
        // The absolute dropdown menu overlays the checkbox below it; selecting
        // an option must not also click the control behind the menu.
        assert_eq!(
            cx.read(|app| form.read(app).values(app)["enabled"].clone()),
            FormValue::Bool(false)
        );

        click(cx, "form-checkbox-enabled");
        draw(cx);
        assert_eq!(
            cx.read(|app| form.read(app).values(app)["enabled"].clone()),
            FormValue::Bool(true)
        );

        click(cx, "form-submit");
        cx.run_until_parked();
        let values = submitted.lock().unwrap().clone().expect("form submitted");
        assert_eq!(values["name"], FormValue::Text("Alpha".into()));
        assert_eq!(values["notes"], FormValue::Text("Note".into()));
        assert_eq!(values["mode"], FormValue::Text("2".into()));
        assert_eq!(values["enabled"], FormValue::Bool(true));
    }

    #[test]
    fn dropdown_index_falls_back_to_first_option() {
        let field = FormField {
            id: "mode".into(),
            label: "Mode".into(),
            field_type: FormFieldType::Dropdown,
            placeholder: None,
            description: None,
            default_value: None,
            options: options(),
        };
        let mut values = BTreeMap::new();
        values.insert("mode".to_string(), FormValue::Text("2".into()));
        assert_eq!(dropdown_index(&field, &values), Some(1));
        values.insert("mode".to_string(), FormValue::Text("missing".into()));
        assert_eq!(dropdown_index(&field, &values), Some(0));
    }
}
