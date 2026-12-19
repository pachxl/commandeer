//! The isolated GPUI migration palette and host effect boundary.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use commandeer_core::{
    palette::{
        AT_PREFIXES, CacheKey, Effect, PaletteAction, PaletteState, RequestLane,
        build_fallback_items, encode_uri_component, initial_state,
    },
    ranking::{
        FrecencyStore, Overrides, SearchField, SearchRecord, SearchSource, WeightedField,
        apply_override, build_query_results, fuzzy_filter_fields,
    },
};
use commandeer_files::ExplorerSession;
use commandeer_tools::{LivePreview, ToolsContext, preview_at_query};
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use gpui::{
    AnyWindowHandle, App, Bounds, Context, Entity, Focusable, KeyBinding, Role, SharedString, Task,
    Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, actions, div, img,
    prelude::*, px, rgb, size,
};

use crate::{
    apps, capture, files,
    icons::Icons,
    input::{self, TextInput},
    mixer::{self, Mixer},
    profile::{self, PreferenceWriter, Profile},
    shell::{self, Foreground},
    theme::PaletteTheme,
};

actions!(
    palette,
    [
        Dismiss,
        SelectPrevious,
        SelectNext,
        Launch,
        PasteQuery,
        OpenMixer,
        Quit
    ]
);

const ROW_HEIGHT: i32 = 26;
const CHROME_HEIGHT: i32 = 64;
const MAX_ROWS: usize = 9;

enum VisibilityIntent {
    Opened(Option<Foreground>),
    Dismiss,
    Capture,
}

struct Palette {
    input: Entity<TextInput>,
    mixer: Entity<Mixer>,
    mixer_open: bool,
    apps: Vec<SearchRecord>,
    matches: Vec<SearchRecord>,
    files: Option<Arc<files::Files>>,
    explorer: ExplorerSession,
    folder_records: Vec<SearchRecord>,
    folder_task: Option<Task<()>>,
    global_task: Option<Task<()>>,
    preview: Option<LivePreview>,
    icons: Icons,
    icon_task: Option<Task<()>>,
    theme: PaletteTheme,
    rate_cache: Option<commandeer_tools::CurrencyRates>,
    preference_writer: Option<PreferenceWriter>,
    layout_height: i32,
    desired_height: i32,
    resize_task: Option<Task<()>>,
    state: PaletteState,
    loading: bool,
    visible: bool,
    launching: bool,
    previous: Option<Foreground>,
    overrides: Overrides,
    frecency: FrecencyStore,
}

impl Palette {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(TextInput::new);
        let mixer = cx.new(Mixer::new);
        window.focus(&input.focus_handle(cx), cx);
        cx.subscribe_in(&mixer, window, |this, _, _: &mixer::Closed, window, cx| {
            this.mixer_open = false;
            this.mixer.update(cx, |mixer, _| mixer.hide());
            window.focus(&this.input.focus_handle(cx), cx);
            cx.notify();
        })
        .detach();
        cx.observe(&input, |this, input, cx| {
            let query = input.read(cx).query();
            if this.state.query != query {
                let effects = this.state.apply(PaletteAction::SetQuery {
                    query: query.to_owned(),
                });
                this.apply_file_effects(effects, cx);
                this.refresh_matches(cx);
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if this.visible && shell::window_id(window).is_ok_and(|id| !shell::is_foreground(id)) {
                this.dismiss(window, cx, false);
            }
        })
        .detach();
        Self {
            input,
            mixer,
            mixer_open: false,
            apps: Vec::new(),
            matches: Vec::new(),
            files: None,
            explorer: ExplorerSession::new(),
            folder_records: Vec::new(),
            folder_task: None,
            global_task: None,
            preview: None,
            icons: Icons::new(),
            icon_task: None,
            theme: PaletteTheme::default(),
            rate_cache: None,
            preference_writer: None,
            layout_height: CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT,
            desired_height: CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT,
            resize_task: None,
            state: initial_state(),
            loading: true,
            visible: false,
            launching: false,
            previous: None,
            overrides: Overrides::new(),
            frecency: FrecencyStore::new(),
        }
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>, restore: bool) {
        let owned_focus = shell::window_id(window).is_ok_and(shell::is_foreground);
        self.visible = false;
        self.resize_task = None;
        self.layout_height = CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT;
        self.desired_height = self.layout_height;
        self.icon_task = None;
        self.icons.pause();
        self.mixer_open = false;
        self.mixer.update(cx, |mixer, _| mixer.hide());
        window.focus(&self.input.focus_handle(cx), cx);
        self.launching = false;
        let effects = self.state.apply(PaletteAction::Reset);
        self.apply_file_effects(effects, cx);
        self.folder_records.clear();
        self.input.update(cx, |input, cx| input.reset(window, cx));
        self.refresh_matches(cx);
        shell::hide(window);
        if let Some(previous) = self.previous.take().filter(|_| restore && owned_focus) {
            previous.restore();
        }
        cx.notify();
    }

    fn refresh_matches(&mut self, cx: &mut Context<Self>) {
        self.matches.clear();
        let query = self.state.query.trim();
        let mode = self.state.at_mode();
        self.preview = if mode.calc_mode || mode.time_mode {
            preview_at_query(query, &ToolsContext::system(), self.rate_cache.as_ref())
        } else {
            None
        };
        if mode.find_mode {
            if !self.state.loading && self.state.error.is_none() {
                self.matches.extend(
                    self.state
                        .cached_items(&CacheKey::Global)
                        .iter()
                        .take(50)
                        .map(files::record),
                );
            }
        } else if mode.folder_mode {
            if mode.folder_query.is_empty() {
                self.matches
                    .extend(self.folder_records.iter().take(50).cloned());
            } else {
                self.matches.extend(
                    fuzzy_filter_fields(
                        &self.folder_records,
                        &mode.folder_query,
                        &[WeightedField {
                            field: SearchField::SearchText,
                            weight: 1.,
                        }],
                    )
                    .into_iter()
                    .take(50)
                    .map(|hit| self.folder_records[hit.index].clone()),
                );
            }
        } else if mode.at_suggest_mode {
            let token = mode.at_token.unwrap_or_default();
            self.matches.extend(
                AT_PREFIXES
                    .iter()
                    .filter(|prefix| prefix.token.starts_with(&token))
                    .map(|prefix| SearchRecord {
                        id: format!("at:{}", prefix.token),
                        label: prefix.token.into(),
                        sublabel: Some(prefix.description.into()),
                        search_text: None,
                        source: None,
                    }),
            );
        } else if mode.calc_mode || mode.time_mode {
            // These modes show their result in the input bar.
        } else if mode.web_mode {
            if !mode.web_query.is_empty() {
                self.matches.push(SearchRecord {
                    id: "web:search".into(),
                    label: format!("Search Google for \"{}\"", mode.web_query),
                    sublabel: Some("Web search".into()),
                    search_text: None,
                    source: None,
                });
            }
        } else if query.is_empty() {
            self.matches.extend(self.apps.iter().take(50).cloned());
        } else {
            self.matches.extend(
                build_query_results(&self.apps, query, &self.overrides, &self.frecency, now_ms())
                    .into_iter()
                    .take(50)
                    .map(|result| self.apps[result.index].clone()),
            );
            if self.matches.is_empty() {
                self.matches
                    .extend(
                        build_fallback_items(query)
                            .into_iter()
                            .map(|item| SearchRecord {
                                id: item.id.as_str().to_owned(),
                                label: item.label,
                                sublabel: item.sublabel,
                                search_text: None,
                                source: None,
                            }),
                    );
            }
        }
        self.state.apply(PaletteAction::ReconcileSelection {
            visible_len: self.matches.len(),
        });
        self.schedule_icons(cx);
    }

    fn schedule_icons(&mut self, cx: &mut Context<Self>) {
        if !self.visible || self.mixer_open {
            return;
        }
        let start = self.state.selected_index.saturating_sub(MAX_ROWS - 1);
        let end = self.matches.len().min(start + MAX_ROWS);
        let Some((worker, results)) = self
            .icons
            .request(&self.matches[start..end], cx.background_executor())
        else {
            return;
        };
        self.icon_task = Some(cx.spawn(async move |this, cx| {
            // Keep the worker alive while receiving its visible-row results.
            let _worker = worker;
            while let Ok((id, icon)) = results.recv().await {
                if this
                    .update(cx, |this, cx| {
                        this.icons.insert(id, icon);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    fn apply_file_effects(&mut self, effects: Vec<Effect>, cx: &mut Context<Self>) {
        for effect in effects {
            match effect {
                Effect::LoadGlobalFiles { request, query, .. } => {
                    let service = self.files.clone();
                    let worker = cx.background_executor().clone();
                    self.global_task = Some(cx.spawn(async move |this, cx| {
                        let started = Instant::now();
                        worker.timer(Duration::from_millis(16)).await;
                        let result = if let Some(service) = service {
                            let indexed = service.clone();
                            let indexed_query = query.clone();
                            if let Some(results) = worker
                                .spawn(async move { indexed.indexed(&indexed_query) })
                                .await
                            {
                                Ok(results)
                            } else {
                                // Keep expensive fallback work behind the reference debounce.
                                worker
                                    .timer(
                                        Duration::from_millis(120)
                                            .saturating_sub(started.elapsed()),
                                    )
                                    .await;
                                worker.spawn(async move { service.global(&query) }).await
                            }
                        } else {
                            Err("File search is still starting".to_owned())
                        };
                        let _ = this.update(cx, |this, cx| {
                            this.state
                                .apply(PaletteAction::CompleteGlobalFind { request, result });
                            this.refresh_matches(cx);
                            cx.notify();
                        });
                    }));
                }
                Effect::LoadFolderItems { request, .. } => {
                    let snapshot = self.explorer.clone();
                    let task = cx
                        .background_executor()
                        .spawn(async move { files::folder(&snapshot) });
                    self.folder_task = Some(cx.spawn(async move |this, cx| {
                        let result = task.await;
                        let _ = this.update(cx, |this, cx| {
                            this.state
                                .apply(PaletteAction::CompleteFolderLoad { request, result });
                            this.folder_records = this
                                .state
                                .cached_items(&CacheKey::Folder)
                                .iter()
                                .map(files::record)
                                .collect();
                            this.refresh_matches(cx);
                            cx.notify();
                        });
                    }));
                }
                Effect::CancelRequest {
                    lane: RequestLane::GlobalFind,
                    ..
                } => self.global_task = None,
                Effect::CancelRequest {
                    lane: RequestLane::FolderLoad,
                    ..
                } => self.folder_task = None,
                _ => {}
            }
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        let index = index.min(self.matches.len().saturating_sub(1));
        self.state.apply(PaletteAction::SetSelection {
            index: index as i64,
        });
        self.schedule_icons(cx);
        cx.notify();
    }

    fn launch(&mut self, rendered_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible
            || self.launching
            || self.input.read(cx).composing()
            || !shell::window_id(window).is_ok_and(shell::is_foreground)
        {
            return;
        }
        let Some(app) = self.matches.get(self.state.selected_index) else {
            return;
        };
        if app.id != rendered_id {
            return;
        }
        if app.id == "volume:mixer" {
            self.open_mixer(window, cx);
            return;
        }
        if let Some(prefix) = app.id.strip_prefix("at:") {
            let query = format!("{prefix} ");
            self.input
                .update(cx, |input, cx| input.set_query(query, window, cx));
            return;
        }
        if app.id == "fallback:files" {
            let query = format!("@find {}", self.state.query.trim());
            self.input
                .update(cx, |input, cx| input.set_query(query, window, cx));
            return;
        }
        let path = app
            .id
            .strip_prefix("app:")
            .or_else(|| app.id.strip_prefix("file:"))
            .map(str::to_owned);
        let id = app.id.clone();
        let url = match id.as_str() {
            "web:search" | "fallback:web" => {
                let mode = self.state.at_mode();
                let query = if mode.web_mode {
                    &mode.web_query
                } else {
                    self.state.query.trim()
                };
                Some(format!(
                    "https://www.google.com/search?q={}",
                    encode_uri_component(query)
                ))
            }
            "fallback:github" => Some(format!(
                "https://github.com/search?q={}",
                encode_uri_component(self.state.query.trim())
            )),
            _ => None,
        };
        if path.is_some() || url.is_some() {
            self.run(window, cx, Some(id), move || {
                if let Some(path) = path {
                    apps::launch(&path)
                } else if let Some(url) = url {
                    apps::open_url(&url)
                } else {
                    Ok(())
                }
            });
        }
    }

    fn run(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        item: Option<String>,
        callback: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
    ) {
        let session = self.state.session_id;
        self.launching = true;
        let task = cx.background_executor().spawn(async move { callback() });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.visible && this.state.session_id == session {
                    this.launching = false;
                    match result {
                        Ok(()) => {
                            if let Some(id) = item {
                                this.frecency.record_use(&id, now_ms());
                                if let Some(writer) = &this.preference_writer {
                                    writer.record(id);
                                }
                            }
                            this.dismiss(window, cx, false);
                        }
                        Err(error) => {
                            this.state.apply(PaletteAction::SetError {
                                error: Some(error.to_string()),
                            });
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn copy_preview(&mut self, copy: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible
            && !self.launching
            && !self.input.read(cx).composing()
            && self
                .preview
                .as_ref()
                .is_some_and(|preview| preview.copy == copy)
        {
            self.run(window, cx, None, move || {
                arboard::Clipboard::new()?.set_text(copy)?;
                Ok(())
            });
        }
    }

    fn paste_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(previous) = self.previous else {
            return;
        };
        let query = self.input.read(cx).query();
        if query.is_empty() || self.input.read(cx).composing() || !self.visible {
            return;
        }
        let query = query.to_owned();
        self.dismiss(window, cx, true);
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = previous.paste(query) {
                    eprintln!("paste to previous window: {error:#}");
                }
            })
            .detach();
    }
}

impl Palette {
    fn open_mixer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mixer_open {
            return;
        }
        self.mixer_open = true;
        self.mixer.update(cx, |mixer, cx| mixer.show(window, cx));
        cx.notify();
    }

    fn resize_for_content(&mut self, height: i32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible || self.desired_height == height {
            return;
        }
        self.desired_height = height;
        let delay = if height < self.layout_height { 100 } else { 0 };
        let timer = cx.background_executor().timer(Duration::from_millis(delay));
        self.resize_task = Some(cx.spawn_in(window, async move |this, cx| {
            timer.await;
            let _ = this.update_in(cx, |this, window, _| {
                if this.visible && this.desired_height == height {
                    match shell::resize_height(window, height) {
                        Ok(()) => this.layout_height = height,
                        Err(error) => eprintln!("Palette resize: {error:#}"),
                    }
                }
            });
        }));
    }
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.mixer_open {
            self.resize_for_content(CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT, window, cx);
            return self.mixer.clone().into_any_element();
        }
        let selected_index = self.state.selected_index;
        let theme = self.theme;
        let rendered_id = self.matches.get(selected_index).map(|row| row.id.clone());
        let preview = self.preview.clone();
        let rendered_copy = preview.as_ref().map(|preview| preview.copy.clone());
        let first = selected_index.saturating_sub(MAX_ROWS - 1);
        let status = self
            .state
            .error
            .clone()
            .map(SharedString::from)
            .or_else(|| {
                if self.state.loading {
                    Some("Loading files…".into())
                } else if self.loading {
                    Some("Loading applications…".into())
                } else if self.matches.is_empty() && preview.is_none() {
                    Some("No matching results".into())
                } else {
                    None
                }
            });
        let row_height = ROW_HEIGHT * self.matches.len().min(MAX_ROWS) as i32;
        let status_height = if status.is_some() { 32 } else { 0 };
        self.resize_for_content(CHROME_HEIGHT + row_height + status_height, window, cx);
        div()
            .id("palette")
            .role(Role::Application)
            .aria_label("Commandeer")
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family("Segoe UI")
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if !this.input.read(cx).composing() {
                    this.dismiss(window, cx, true);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| {
                if !this.input.read(cx).composing() {
                    this.select(this.state.selected_index.saturating_sub(1), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                if !this.input.read(cx).composing() {
                    this.select(this.state.selected_index + 1, cx);
                }
            }))
            .on_action(cx.listener(move |this, _: &Launch, window, cx| {
                if let Some(copy) = &rendered_copy {
                    this.copy_preview(copy.clone(), window, cx);
                } else if let Some(id) = &rendered_id {
                    this.launch(id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PasteQuery, window, cx| this.paste_query(window, cx)))
            .on_action(cx.listener(|this, _: &OpenMixer, window, cx| this.open_mixer(window, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(36.))
                    .px(px(14.))
                    .gap(px(10.))
                    .border_b_1()
                    .border_color(theme.divider)
                    .child(div().text_color(theme.accent).child("⌕"))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .h(px(20.))
                            .child(self.input.clone()),
                    )
                    .children(preview.map(|preview| {
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(15.))
                            .id("query-preview")
                            .role(Role::Label)
                            .aria_label(SharedString::from(preview.label.clone()))
                            .child(div().px(px(5.)).child(preview.label))
                            .children(preview.sublabel.map(|note| {
                                div().text_size(px(11.)).text_color(theme.muted).child(note)
                            }))
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .px(px(6.))
                    .children(status.map(|status| div().p(px(8.)).text_size(px(13.)).child(status)))
                    .children(
                        self.matches
                            .iter()
                            .enumerate()
                            .skip(first)
                            .take(MAX_ROWS)
                            .map(|(row, item)| {
                                let selected = row == selected_index;
                                let app_id = SharedString::from(item.id.clone());
                                div()
                                    .id(app_id.clone())
                                    .role(Role::ListBoxOption)
                                    .aria_label(SharedString::from(item.label.clone()))
                                    .aria_selected(selected)
                                    .flex()
                                    .items_center()
                                    .h(px(ROW_HEIGHT as f32))
                                    .gap(px(8.))
                                    .px(px(10.))
                                    .rounded(px(5.))
                                    .text_size(px(13.))
                                    .when(selected, |div| {
                                        div.bg(theme.accent).text_color(rgb(0xffffff))
                                    })
                                    .truncate()
                                    .child(div().size(px(18.)).flex_shrink_0().children(
                                        self.icons.icon(&item.id).map(|icon| img(icon).size_full()),
                                    ))
                                    .child(
                                        div()
                                            .min_w(px(0.))
                                            .truncate()
                                            .child(SharedString::from(item.label.clone())),
                                    )
                                    .children(item.sublabel.clone().map(|label| {
                                        div()
                                            .ml_auto()
                                            .max_w(px(380.))
                                            .truncate()
                                            .text_size(px(11.))
                                            .child(label)
                                    }))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if this
                                            .matches
                                            .get(row)
                                            .is_some_and(|item| item.id.as_str() == app_id.as_ref())
                                        {
                                            this.select(row, cx);
                                            this.launch(&app_id, window, cx);
                                        }
                                    }))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(26.))
                    .px(px(10.))
                    .border_t_1()
                    .border_color(theme.divider)
                    .font_family("Consolas")
                    .text_size(px(11.))
                    .child(if self.preview.is_some() {
                        "Copy result  Enter"
                    } else {
                        "Open  Enter"
                    })
                    .child(
                        div()
                            .id("open-mixer")
                            .cursor_pointer()
                            .child("Mixer  Ctrl+M")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_mixer(window, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }
}

pub fn start(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, None),
        KeyBinding::new("backspace", Dismiss, None),
        KeyBinding::new("up", SelectPrevious, None),
        KeyBinding::new("down", SelectNext, None),
        KeyBinding::new("enter", Launch, None),
        KeyBinding::new("ctrl-shift-v", PasteQuery, None),
        KeyBinding::new("ctrl-m", OpenMixer, None),
        KeyBinding::new("ctrl-q", Quit, None),
    ]);
    input::bind_keys(cx);
    mixer::bind_keys(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());

    let dimensions = size(
        px(shell::WIDTH as f32),
        px((CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT) as f32),
    );
    let bounds = Bounds::centered(None, dimensions, cx);
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            kind: WindowKind::PopUp,
            show: false,
            focus: false,
            titlebar: None,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Blurred,
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Palette::new(window, cx)),
    );
    let opening_capture = capture::open(cx);
    cx.spawn(async move |cx| {
        let window = opening.await?;
        let overlay = opening_capture.await?;
        let window_id = cx.update(|cx| {
            // Install the query's platform input handler while the window is
            // still hidden. First activation has no editor construction cost.
            let handle: AnyWindowHandle = window.into();
            handle.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
            let catalogue = cx.background_executor().spawn(async {
                apps::installed_apps()
                    .into_iter()
                    .map(|app| SearchRecord {
                        id: format!("app:{}", app.path),
                        label: app.name,
                        sublabel: Some("Application".into()),
                        search_text: None,
                        source: Some(SearchSource::App),
                    })
                    .chain([SearchRecord {
                        id: "volume:mixer".into(),
                        label: "Volume Mixer".into(),
                        sublabel: Some(
                            "Adjust every app volume from one keyboard-first page".into(),
                        ),
                        search_text: Some("volume audio sound mixer application app".into()),
                        source: Some(SearchSource::System),
                    }])
                    .collect()
            });
            let paths = profile::paths();
            let profile_paths = paths.clone();
            let file_service = cx
                .background_executor()
                .spawn(async { files::Files::start(paths) });
            let profile = cx
                .background_executor()
                .spawn(async { Profile::load(profile_paths) });
            cx.spawn(async move |cx| {
                let apps: Vec<SearchRecord> = catalogue.await;
                let profile = profile.await;
                cx.update(|cx| {
                    window.update(cx, |palette, _, cx| {
                        match profile {
                            Ok(profile) => {
                                palette.theme = profile.theme;
                                palette.frecency = profile.frecency;
                                palette
                                    .state
                                    .confirmation
                                    .suppressed_keys
                                    .extend(profile.suppressed);
                                palette.overrides = profile.overrides;
                                palette.rate_cache = profile.rate_cache;
                                palette.preference_writer = Some(profile.writer);
                            }
                            Err(error) => {
                                palette.state.apply(PaletteAction::SetError {
                                    error: Some(format!(
                                        "Could not load native preferences: {error}"
                                    )),
                                });
                            }
                        }
                        palette.apps = apps
                            .into_iter()
                            .map(|row: SearchRecord| {
                                apply_override(&row, palette.overrides.get(&row.id))
                            })
                            .collect();
                        palette.loading = false;
                        palette.refresh_matches(cx);
                        cx.notify();
                    })
                })?;
                let files = file_service.await;
                cx.update(|cx| {
                    window.update(cx, |palette, _, _| match files {
                        Ok(files) => palette.files = Some(Arc::new(files)),
                        Err(error) => eprintln!("file search: {error}"),
                    })
                })?;
                anyhow::Ok(())
            })
            .detach_and_log_err(cx);
            handle.update(cx, |_, window, _| shell::window_id(window))?
        })?;
        shell::prepare(window_id, CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT)?;

        let (tx, rx) = async_channel::unbounded();
        let hotkey = HotKey::new(Some(Modifiers::CONTROL), Code::Space);
        let screenshot = HotKey::new(None, Code::Insert);
        let manager = GlobalHotKeyManager::new()?;
        let id = hotkey.id();
        let screenshot_id = screenshot.id();
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state != HotKeyState::Pressed {
                return;
            }
            if event.id == screenshot_id {
                let _ = tx.try_send(VisibilityIntent::Capture);
                return;
            }
            if event.id != id {
                return;
            }
            // The Windows hotkey's message window belongs to the GUI thread.
            // Acquire foreground before returning to its message pump so input
            // need not wait for a second foreground-executor dispatch.
            let event = if shell::is_visible(window_id) {
                VisibilityIntent::Dismiss
            } else {
                match shell::show(window_id, CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT) {
                    Ok(previous) => VisibilityIntent::Opened(previous),
                    Err(error) => {
                        eprintln!("{error:#}");
                        return;
                    }
                }
            };
            let _ = tx.try_send(event);
        }));
        if let Err(error) = manager.register(hotkey) {
            eprintln!("Could not register Ctrl+Space: {error}");
            cx.update(|cx| cx.quit());
            return Ok(());
        }
        if let Err(error) = manager.register(screenshot) {
            eprintln!("Could not register Insert: {error}");
        }

        while let Ok(intent) = rx.recv().await {
            cx.update(|cx| {
                if matches!(intent, VisibilityIntent::Capture) {
                    window.update(cx, |palette, window, cx| {
                        if palette.visible {
                            palette.dismiss(window, cx, true);
                        }
                    })?;
                    return overlay.update(cx, capture::Overlay::start);
                }
                window.update(cx, |palette, window, cx| match intent {
                    VisibilityIntent::Opened(previous) if shell::is_foreground(window_id) => {
                        palette.previous = previous;
                        palette.visible = true;
                        palette.explorer = ExplorerSession::new();
                        palette
                            .explorer
                            .capture_hwnd(previous.and_then(Foreground::id).unwrap_or_default());
                        let effects = palette.state.apply(PaletteAction::PaletteShown);
                        palette.apply_file_effects(effects, cx);
                        palette.schedule_icons(cx);
                        cx.notify();
                    }
                    VisibilityIntent::Opened(_) => palette.dismiss(window, cx, false),
                    VisibilityIntent::Dismiss if palette.visible => {
                        palette.dismiss(window, cx, true)
                    }
                    VisibilityIntent::Dismiss | VisibilityIntent::Capture => {}
                })
            })?;
        }
        drop(manager);
        anyhow::Ok(())
    })
    .detach_and_log_err(cx);
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.
}
