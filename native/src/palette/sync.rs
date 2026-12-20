//! Keeps the live GPUI entities (input, form, mixer, icons, detail pane and
//! window size) in step with the engine state and view model.

use std::rc::Rc;

use commandeer_core::{
    palette::{PaletteAction, StepKind},
    perf::{self, Mark},
};
use gpui::{AppContext, Context, Focusable, Window};

use crate::{
    palette::{ActiveStep, Palette, detail},
    views::{DetailContent, FormCancelled, FormSubmitted, FormView},
};

impl Palette {
    pub(crate) fn sync_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let vm = Rc::clone(&self.vm);
        perf::mark(Mark::Adopt, vm.rows.len() as i64, vm.selected_index as i64);
        let composing = self.input.read(cx).composing();
        if !composing {
            let query = self.state.query.clone();
            if self.input.read(cx).query() != query {
                self.input
                    .update(cx, |input, cx| input.set_query(query, window, cx));
            }
            let placeholder = vm.placeholder.clone();
            if placeholder != self.last_placeholder {
                self.last_placeholder = placeholder.clone();
                self.input
                    .update(cx, |input, cx| input.set_placeholder(&placeholder, cx));
            }
        }

        let current = self.state.current_step().cloned();
        let instance = self.state.current_step_instance();
        let identity = current.as_ref().and_then(|step| {
            instance.map(|instance| (step.id.clone(), instance, step.kind.clone()))
        });
        let changed = match (&self.active_step, &identity) {
            (None, None) => false,
            (Some(active), Some((id, instance, kind))) => {
                active.id != *id || active.instance != *instance || active.kind != *kind
            }
            _ => true,
        };
        if changed {
            self.active_step =
                identity.map(|(id, instance, kind)| ActiveStep { id, instance, kind });
            self.clear_form(cx);
            match self.active_step.as_ref().map(|step| step.kind.clone()) {
                Some(StepKind::Form {
                    fields,
                    submit_label,
                    ..
                }) => {
                    let theme = self.theme;
                    let form = cx.new(|cx| {
                        let mut form = FormView::new(fields, submit_label, cx);
                        form.set_theme(theme, cx);
                        form
                    });
                    let submitted = cx.subscribe_in(
                        &form,
                        window,
                        |this, _, event: &FormSubmitted, window, cx| {
                            this.on_form_submitted(event.0.clone(), window, cx);
                        },
                    );
                    let cancelled =
                        cx.subscribe_in(&form, window, |this, _, _: &FormCancelled, window, cx| {
                            this.on_form_cancelled(window, cx);
                        });
                    self.form = Some(form);
                    self.form_subs.push(submitted);
                    self.form_subs.push(cancelled);
                    self.mixer.update(cx, |mixer, _| mixer.hide());
                }
                Some(StepKind::VolumeMixer) => {
                    self.mixer.update(cx, |mixer, cx| mixer.show(window, cx));
                }
                _ => {
                    self.mixer.update(cx, |mixer, _| mixer.hide());
                }
            }
            self.focus_current_step(window, cx);
        }

        if self.visible {
            self.sync_icons(cx);
            self.sync_detail(window, cx);
        }
        self.sync_window_height(window, cx);
        cx.notify();
    }

    pub(crate) fn focus_current_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        match self.active_step.as_ref().map(|step| &step.kind) {
            Some(StepKind::Form { .. }) => {
                if let Some(form) = self.form.clone() {
                    form.update(cx, |form, cx| form.focus_first(window, cx));
                }
            }
            Some(StepKind::VolumeMixer) => {}
            Some(StepKind::Slider(_)) => {
                window.focus(&self.root_focus, cx);
            }
            _ => {
                let handle = self.input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
        }
    }

    fn on_form_submitted(
        &mut self,
        values: std::collections::BTreeMap<String, commandeer_core::palette::FormValue>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .active_step
            .as_ref()
            .is_some_and(|step| matches!(step.kind, StepKind::Form { .. }))
        {
            return;
        }
        let vm = self.engine.submit_form(&mut self.state, values);
        self.vm = Rc::new(vm);
        self.sync_ui(window, cx);
    }

    fn on_form_cancelled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .active_step
            .as_ref()
            .is_some_and(|step| matches!(step.kind, StepKind::Form { .. }))
        {
            return;
        }
        self.apply_user_action(PaletteAction::PopStep, window, cx);
    }

    fn sync_icons(&mut self, cx: &mut Context<Self>) {
        let rows = std::sync::Arc::clone(&self.vm.rows);
        if self.active_step.as_ref().is_some_and(|step| {
            matches!(
                step.kind,
                StepKind::Form { .. }
                    | StepKind::VolumeMixer
                    | StepKind::Slider(_)
                    | StepKind::Input
            )
        }) {
            return;
        }
        let signature = rows
            .iter()
            .map(|row| {
                format!(
                    "{}|{}|{}",
                    row.item.id.as_str(),
                    row.item.icon,
                    row.item.icon_path.as_deref().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        if signature == self.icon_request_signature {
            return;
        }
        self.icon_request_signature = signature;
        let Some((worker, receiver)) = self.icons.request(&rows, cx.background_executor()) else {
            return;
        };
        self.icon_worker = Some(worker);
        let task = cx.spawn(async move |this, cx| {
            while let Ok((key, icon)) = receiver.recv().await {
                if this
                    .update(cx, |palette, cx| {
                        perf::mark(Mark::IconBatch, 1, 0);
                        palette.icons.insert(&key, icon);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
        self.icon_task = Some(task);
    }

    fn sync_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = if self.vm.detail_visible {
            self.vm.selected_item.clone()
        } else {
            None
        };
        let Some(item) = selected else {
            if self.detail_item_id.is_some() || self.detail.has_content() {
                self.detail_item_id = None;
                self.detail_generation = self.detail_generation.wrapping_add(1);
                self.detail_task = None;
                self.detail = DetailContent::default();
            }
            return;
        };
        let id = item.id.as_str().to_owned();
        if self.detail_item_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.detail_item_id = Some(id);
        self.detail_generation = self.detail_generation.wrapping_add(1);
        let generation = self.detail_generation;
        self.detail = detail::base_content(&item);
        let worker = cx
            .background_executor()
            .spawn(async move { detail::load_detail(item) });
        let task = cx.spawn_in(window, async move |this, cx| {
            let content = worker.await;
            let _ = this.update_in(cx, |palette, window, cx| {
                if palette.detail_generation != generation {
                    return;
                }
                palette.detail = content;
                palette.sync_window_height(window, cx);
                cx.notify();
            });
        });
        self.detail_task = Some(task);
        cx.notify();
    }
}
