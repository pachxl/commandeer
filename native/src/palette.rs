//! The isolated GPUI migration palette and host effect boundary.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use commandeer_core::{
    palette::{
        AT_PREFIXES, CacheKey, Effect, ItemId, PaletteAction, PaletteState, RequestLane, Step,
        StepKind, build_fallback_items, encode_uri_component, initial_state,
    },
    ranking::{
        FrecencyStore, Overrides, SearchField, SearchRecord, SearchSource, WeightedField,
        apply_override, build_query_results, fuzzy_filter_fields,
    },
};
use commandeer_files::ExplorerSession;
use commandeer_runtime::{
    focus::AutoHidePolicy, intent::ActivationIntent, single_instance::PrimaryInstance,
};
use commandeer_services::{AppPaths, ConfigService};
use commandeer_tools::{LivePreview, ToolsContext, preview_at_query};
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use gpui::{
    AnyWindowHandle, App, Bounds, Context, Entity, FocusHandle, Focusable, KeyBinding, Role,
    SharedString, Task, Window, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, actions, div, img, prelude::*, px, rgb, size,
};

use crate::{
    apps, capture, file_actions, files,
    icons::Icons,
    input::{self, TextInput},
    mixer::{self, Mixer},
    profile::{PreferenceWriter, Profile},
    shell::{self, Foreground},
    theme::{PaletteTheme, ThemeChoices},
    tool_views::{self, ToolPage, ToolSources, ToolTheme, ToolViews},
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
        ToggleActions,
        BackActions,
        PickRevealAction,
        PickCopyAction,
        OpenSettings,
        Quit
    ]
);

const ROW_HEIGHT: i32 = 26;
const CHROME_HEIGHT: i32 = 64;
const MAX_ROWS: usize = 9;
const SETTINGS_ROOT: &str = "settings:root";
const CHOOSE_THEME: &str = "settings:choose-theme";
const SETTINGS_COMMAND: &str = "builtin:settings";
const ROOT_PLACEHOLDER: &str = "Search commands…";

enum VisibilityIntent {
    Opened(Option<Foreground>),
    Dismiss,
    Capture,
    External(ActivationIntent),
}

struct Palette {
    input: Entity<TextInput>,
    mixer: Entity<Mixer>,
    mixer_open: bool,
    tools: Entity<ToolViews>,
    tools_open: bool,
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
    theme_name: String,
    theme_choices: ThemeChoices,
    config: Arc<ConfigService>,
    theme_saving: bool,
    rate_cache: Option<commandeer_tools::CurrencyRates>,
    preference_writer: Option<PreferenceWriter>,
    layout_height: i32,
    desired_height: i32,
    resize_task: Option<Task<()>>,
    state: PaletteState,
    loading: bool,
    visible: bool,
    auto_hide: AutoHidePolicy,
    pending_navigation: Option<String>,
    action_focus: FocusHandle,
    action_target: Option<String>,
    notice: Option<&'static str>,
    launching: bool,
    previous: Option<Foreground>,
    overrides: Overrides,
    frecency: FrecencyStore,
}

impl Palette {
    fn new(window: &mut Window, paths: AppPaths, cx: &mut Context<Self>) -> Self {
        let input = cx.new(TextInput::new);
        let mixer = cx.new(Mixer::new);
        let sources = ToolSources::windows(paths.clone());
        let tools = cx.new(|cx| ToolViews::new(cx, sources));
        window.focus(&input.focus_handle(cx), cx);
        cx.subscribe_in(&mixer, window, |this, _, _: &mixer::Closed, window, cx| {
            this.mixer_open = false;
            this.mixer.update(cx, |mixer, _| mixer.hide());
            window.focus(&this.input.focus_handle(cx), cx);
            cx.notify();
        })
        .detach();
        cx.subscribe_in(
            &tools,
            window,
            |this, _, _: &tool_views::Closed, window, cx| {
                this.tools_open = false;
                this.tools.update(cx, |tools, _| tools.hide());
                window.focus(&this.input.focus_handle(cx), cx);
                cx.notify();
            },
        )
        .detach();
        cx.observe(&input, |this, input, cx| {
            let query = input.read(cx).query();
            if this.state.query != query {
                this.notice = None;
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
            if this.visible
                && this.auto_hide.allows_click_away()
                && shell::window_id(window).is_ok_and(|id| !shell::is_foreground(id))
            {
                this.dismiss(window, cx, false);
            }
        })
        .detach();
        Self {
            input,
            mixer,
            mixer_open: false,
            tools,
            tools_open: false,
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
            theme_name: "Tokyo Night".to_owned(),
            theme_choices: Vec::new(),
            config: Arc::new(ConfigService::new(paths)),
            theme_saving: false,
            rate_cache: None,
            preference_writer: None,
            layout_height: CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT,
            desired_height: CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT,
            resize_task: None,
            state: initial_state(),
            loading: true,
            visible: false,
            auto_hide: AutoHidePolicy::from_process_env(),
            pending_navigation: None,
            action_focus: cx.focus_handle(),
            action_target: None,
            notice: None,
            launching: false,
            previous: None,
            overrides: Overrides::new(),
            frecency: FrecencyStore::new(),
        }
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>, restore: bool) {
        let owned_focus = shell::window_id(window).is_ok_and(shell::is_foreground);
        self.visible = false;
        self.pending_navigation = None;
        self.action_target = None;
        self.notice = None;
        self.resize_task = None;
        self.layout_height = CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT;
        self.desired_height = self.layout_height;
        self.icon_task = None;
        self.icons.pause();
        self.mixer_open = false;
        self.mixer.update(cx, |mixer, _| mixer.hide());
        self.tools_open = false;
        self.tools.update(cx, |tools, _| tools.hide());
        window.focus(&self.input.focus_handle(cx), cx);
        self.launching = false;
        let effects = self.state.apply(PaletteAction::Reset);
        self.apply_file_effects(effects, cx);
        self.folder_records.clear();
        self.input.update(cx, |input, cx| {
            input.set_placeholder(ROOT_PLACEHOLDER, cx);
            input.reset(window, cx);
        });
        self.refresh_matches(cx);
        shell::hide(window);
        if let Some(previous) = self.previous.take().filter(|_| restore && owned_focus) {
            previous.restore();
        }
        cx.notify();
    }

    fn begin_session(&mut self, previous: Option<Foreground>, cx: &mut Context<Self>) {
        self.previous = previous;
        self.visible = true;
        self.explorer = ExplorerSession::new();
        self.explorer
            .capture_hwnd(previous.and_then(Foreground::id).unwrap_or_default());
        let effects = self.state.apply(PaletteAction::PaletteShown);
        self.apply_file_effects(effects, cx);
        self.schedule_icons(cx);
        cx.notify();
    }

    fn navigate_external(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        match id.as_str() {
            SETTINGS_COMMAND | SETTINGS_ROOT | "settings:open" => {
                self.open_settings(window, cx);
                return;
            }
            CHOOSE_THEME => {
                self.open_settings(window, cx);
                self.push_step(
                    Step::new(
                        CHOOSE_THEME,
                        "Choose Theme",
                        "Select a theme…",
                        StepKind::List,
                    ),
                    window,
                    cx,
                );
                return;
            }
            _ => {}
        }
        if self.loading {
            self.pending_navigation = Some(id);
            return;
        }
        if id == "volume:mixer" {
            self.open_mixer(window, cx);
            return;
        }
        if let Some(page) = ToolPage::from_command_id(&id) {
            self.open_tool_page(page, window, cx);
            return;
        }
        let Some(command) = self.apps.iter().find(|command| command.id == id) else {
            self.state.apply(PaletteAction::SetError {
                error: Some("This command is unavailable in the native palette".to_owned()),
            });
            cx.notify();
            return;
        };
        // External links can surface a command for explicit selection. They
        // never enter the trusted direct execution path used by a hotkey.
        let command = command.clone();
        self.close_actions(window, cx);
        self.mixer_open = false;
        self.mixer.update(cx, |mixer, _| mixer.hide());
        self.tools_open = false;
        self.tools.update(cx, |tools, _| tools.hide());
        window.focus(&self.input.focus_handle(cx), cx);
        self.state.apply(PaletteAction::SetError { error: None });
        self.input.update(cx, |input, cx| {
            input.set_query(command.label.clone(), window, cx)
        });
        self.matches.clear();
        self.matches.push(command);
        self.select(0, cx);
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
        if let Some(step) = self.state.current_step() {
            let rows: Vec<SearchRecord> = match step.id.as_str() {
                SETTINGS_ROOT => vec![SearchRecord {
                    id: CHOOSE_THEME.into(),
                    label: "Choose Theme…".into(),
                    sublabel: Some(self.theme_name.clone()),
                    search_text: Some("theme appearance colors".into()),
                    source: Some(SearchSource::System),
                }],
                CHOOSE_THEME => self
                    .theme_choices
                    .iter()
                    .map(|(name, _)| SearchRecord {
                        id: format!("theme:{name}"),
                        label: name.clone(),
                        sublabel: (name.to_lowercase() == self.theme_name.to_lowercase())
                            .then(|| "Current".into()),
                        search_text: None,
                        source: Some(SearchSource::System),
                    })
                    .collect(),
                _ => Vec::new(),
            };
            if query.is_empty() {
                self.matches = rows;
            } else {
                self.matches = fuzzy_filter_fields(
                    &rows,
                    query,
                    &[WeightedField {
                        field: SearchField::Label,
                        weight: 1.,
                    }],
                )
                .into_iter()
                .map(|hit| rows[hit.index].clone())
                .collect();
            }
        } else if mode.find_mode {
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
        if !self.visible || self.mixer_open || self.tools_open {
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
        if index != self.state.selected_index {
            self.notice = None;
        }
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
        if app.id == SETTINGS_COMMAND {
            self.open_settings(window, cx);
            return;
        }
        if app.id == CHOOSE_THEME {
            self.push_step(
                Step::new(
                    CHOOSE_THEME,
                    "Choose Theme",
                    "Select a theme…",
                    StepKind::List,
                ),
                window,
                cx,
            );
            return;
        }
        if let Some(name) = app.id.strip_prefix("theme:").map(str::to_owned) {
            self.apply_theme(name, window, cx);
            return;
        }
        if let Some(page) = ToolPage::from_command_id(&app.id) {
            self.open_tool_page(page, window, cx);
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
            self.run(window, cx, Some(id), None, move || {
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
        notice: Option<&'static str>,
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
                            if let Some(notice) = notice {
                                this.notice = Some(notice);
                                this.state.apply(PaletteAction::SetError { error: None });
                                cx.notify();
                            } else {
                                this.dismiss(window, cx, false);
                            }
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
            self.run(window, cx, None, None, move || {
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
    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible || self.input.read(cx).composing() {
            return;
        }
        while self
            .state
            .current_step()
            .is_some_and(|step| step.id.as_str() != SETTINGS_ROOT)
        {
            self.pop_step(window, cx);
        }
        if self.state.current_step().is_none() {
            self.push_step(
                Step::new(
                    SETTINGS_ROOT,
                    "Settings",
                    "Search settings…",
                    StepKind::List,
                ),
                window,
                cx,
            );
        }
    }

    fn push_step(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        self.close_actions(window, cx);
        self.tools_open = false;
        self.tools.update(cx, |tools, _| tools.hide());
        self.mixer_open = false;
        self.mixer.update(cx, |mixer, _| mixer.hide());
        let effects = self.state.apply(PaletteAction::PushStep { step });
        self.apply_file_effects(effects, cx);
        self.sync_step_input(window, cx);
    }

    fn pop_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let effects = self.state.apply(PaletteAction::PopStep);
        self.apply_file_effects(effects, cx);
        self.sync_step_input(window, cx);
    }

    fn sync_step_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        let placeholder = self
            .state
            .current_step()
            .map_or(ROOT_PLACEHOLDER, |step| step.placeholder.as_str());
        self.input.update(cx, |input, cx| {
            input.set_query(self.state.query.clone(), window, cx);
            input.set_placeholder(placeholder, cx);
        });
        window.focus(&self.input.focus_handle(cx), cx);
        self.refresh_matches(cx);
        cx.notify();
    }

    fn set_theme(&mut self, name: String, colors: PaletteTheme, cx: &mut Context<Self>) {
        self.theme = colors;
        self.theme_name = name;
        self.tools.update(cx, |tools, cx| {
            tools.set_theme(
                ToolTheme {
                    background: colors.background,
                    foreground: colors.foreground,
                    muted: colors.muted,
                    accent: colors.accent,
                    divider: colors.divider,
                    border: colors.border,
                    ..ToolTheme::default()
                },
                cx,
            );
        });
    }

    fn apply_theme(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_saving
            || !self
                .state
                .current_step()
                .is_some_and(|step| step.id.as_str() == CHOOSE_THEME)
        {
            return;
        }
        let Some((_, colors)) = self.theme_choices.iter().find(|(label, _)| *label == name) else {
            return;
        };
        let colors = *colors;
        let config = self.config.clone();
        let session = self.state.session_id;
        self.theme_saving = true;
        let save = cx.background_executor().spawn(async move {
            let result = config.update_config(|config| config.theme = Some(name.clone()));
            result.map(|_| name)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = save.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.theme_saving = false;
                match result {
                    Ok(name) => {
                        this.set_theme(name, colors, cx);
                        this.refresh_matches(cx);
                    }
                    Err(error) if this.state.session_id == session => {
                        this.state
                            .apply(PaletteAction::SetError { error: Some(error) });
                    }
                    Err(error) => eprintln!("Could not save theme: {error}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.action_panel.open {
            self.close_actions(window, cx);
        } else if self.visible && !self.launching && !self.input.read(cx).composing() {
            let Some(item) = self.matches.get(self.state.selected_index) else {
                return;
            };
            if item.id.starts_with("file:") {
                self.action_target = Some(item.id.clone());
                self.state.apply(PaletteAction::OpenActionPanel {
                    items: file_actions::menu(),
                });
                window.focus(&self.action_focus, cx);
                cx.notify();
            }
        }
    }

    fn close_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.action_target.take().is_some() {
            self.state.apply(PaletteAction::CloseActionPanel);
            window.focus(&self.input.focus_handle(cx), cx);
            cx.notify();
        }
    }

    fn move_selection(&mut self, delta: i64, cx: &mut Context<Self>) {
        if self.input.read(cx).composing() {
            return;
        }
        if self.state.action_panel.open {
            let panel = &self.state.action_panel;
            let index = (panel.effective_index() as i64 + delta)
                .clamp(0, panel.current_menu().len().saturating_sub(1) as i64);
            self.state
                .apply(PaletteAction::SetActionSelection { index });
            cx.notify();
        } else {
            self.select(
                (self.state.selected_index as i64 + delta).max(0) as usize,
                cx,
            );
        }
    }

    fn choose_action(
        &mut self,
        index: usize,
        rendered_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.visible
            || self.launching
            || !shell::window_id(window).is_ok_and(shell::is_foreground)
        {
            return;
        }
        let Some(id) = self
            .action_target
            .as_ref()
            .filter(|id| {
                self.matches
                    .get(self.state.selected_index)
                    .is_some_and(|item| &item.id == *id)
            })
            .cloned()
        else {
            self.close_actions(window, cx);
            return;
        };
        let Some(path) = id.strip_prefix("file:").map(str::to_owned) else {
            return;
        };
        if !self
            .state
            .action_panel
            .current_menu()
            .get(index)
            .is_some_and(|item| item.id == rendered_id)
        {
            return;
        }
        let effects = self.state.apply(PaletteAction::ActivateAction {
            index,
            selected_item_id: Some(ItemId::new(id.clone())),
        });
        let action = effects.into_iter().find_map(|effect| match effect {
            Effect::InvokeActionHandler { action_id, .. } => Some(action_id),
            _ => None,
        });
        if let Some(action) = action {
            self.close_actions(window, cx);
            match action.as_str() {
                "open" => self.launch(&id, window, cx),
                "reveal" => self.run(window, cx, Some(id), None, move || {
                    commandeer_services::reveal_path(&path).map_err(anyhow::Error::msg)
                }),
                _ => {
                    if let Some(text) = file_actions::copy_text(&action, &path) {
                        self.run(
                            window,
                            cx,
                            Some(id),
                            Some("Copied to clipboard"),
                            move || {
                                arboard::Clipboard::new()?.set_text(text)?;
                                Ok(())
                            },
                        );
                    }
                }
            }
        }
        cx.notify();
    }

    fn action_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = &self.state.action_panel;
        let theme = self.theme;
        div()
            .id("file-actions")
            .key_context("FileActions")
            .track_focus(&self.action_focus)
            .role(Role::Menu)
            .aria_label(panel.title().unwrap_or("Actions").to_owned())
            .absolute()
            .right(px(10.))
            .bottom(px(31.))
            .w(px(240.))
            .p(px(6.))
            .rounded(px(7.))
            .border_1()
            .border_color(theme.border)
            .bg(gpui::Rgba {
                a: 1.,
                ..theme.background
            })
            .shadow_lg()
            .child(
                div()
                    .px(px(8.))
                    .pb(px(3.))
                    .text_size(px(11.))
                    .child(panel.title().unwrap_or("Actions").to_owned()),
            )
            .children(
                panel
                    .current_menu()
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let id = SharedString::from(item.id.clone());
                        let chosen = index == panel.effective_index();
                        div()
                            .id(id.clone())
                            .role(Role::MenuItem)
                            .aria_label(item.label.clone())
                            .aria_selected(chosen)
                            .flex()
                            .items_center()
                            .justify_between()
                            .h(px(23.))
                            .px(px(8.))
                            .rounded(px(4.))
                            .text_size(px(12.))
                            .cursor_pointer()
                            .when(chosen, |row| row.bg(theme.accent).text_color(rgb(0xffffff)))
                            .child(item.label.clone())
                            .children(item.shortcut.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_action(index, &id, window, cx);
                            }))
                    }),
            )
    }

    fn open_tool_page(&mut self, page: ToolPage, window: &mut Window, cx: &mut Context<Self>) {
        self.close_actions(window, cx);
        self.mixer_open = false;
        self.mixer.update(cx, |mixer, _| mixer.hide());
        self.tools_open = true;
        self.tools
            .update(cx, |tools, cx| tools.show(page, window, cx));
        cx.notify();
    }

    fn open_mixer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mixer_open {
            return;
        }
        self.close_actions(window, cx);
        self.tools_open = false;
        self.tools.update(cx, |tools, _| tools.hide());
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
        if self.tools_open {
            self.resize_for_content(CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT, window, cx);
            return self.tools.clone().into_any_element();
        }
        let selected_index = self.state.selected_index;
        let rendered_id = self.matches.get(selected_index).map(|row| row.id.clone());
        let theme = rendered_id
            .as_deref()
            .and_then(|id| id.strip_prefix("theme:"))
            .and_then(|name| {
                self.theme_choices
                    .iter()
                    .find(|(label, _)| label == name)
                    .map(|(_, colors)| *colors)
            })
            .unwrap_or(self.theme);
        if self.action_target.is_some()
            && (self.action_target != rendered_id || !self.state.action_panel.open)
        {
            self.close_actions(window, cx);
        }
        let action_open = self.state.action_panel.open;
        let action_index = self.state.action_panel.effective_index();
        let action_id = self
            .state
            .action_panel
            .current_menu()
            .get(action_index)
            .map(|item| item.id.clone());
        let show_actions = rendered_id
            .as_ref()
            .is_some_and(|id| id.starts_with("file:"));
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
        let content_height = (row_height + status_height).max(if action_open { 106 } else { 0 });
        self.resize_for_content(CHROME_HEIGHT + content_height, window, cx);
        div()
            .id("palette")
            .role(Role::Application)
            .aria_label("Commandeer")
            .relative()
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
                if this.state.action_panel.open {
                    this.close_actions(window, cx);
                } else if !this.input.read(cx).composing() {
                    if this.state.current_step().is_some() {
                        this.pop_step(window, cx);
                    } else {
                        this.dismiss(window, cx, true);
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| {
                this.move_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                this.move_selection(1, cx);
            }))
            .on_action(cx.listener(move |this, _: &Launch, window, cx| {
                if this.state.action_panel.open {
                    if let Some(action) = &action_id {
                        this.choose_action(action_index, action, window, cx);
                    }
                } else if let Some(copy) = &rendered_copy {
                    this.copy_preview(copy.clone(), window, cx);
                } else if let Some(id) = &rendered_id {
                    this.launch(id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PasteQuery, window, cx| this.paste_query(window, cx)))
            .on_action(cx.listener(|this, _: &OpenMixer, window, cx| this.open_mixer(window, cx)))
            .on_action(
                cx.listener(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleActions, window, cx| this.toggle_actions(window, cx)),
            )
            .on_action(cx.listener(|this, _: &BackActions, _, cx| {
                this.state.apply(PaletteAction::PopActionSubmenu);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &PickRevealAction, window, cx| {
                this.choose_action(1, "reveal", window, cx);
            }))
            .on_action(cx.listener(|this, _: &PickCopyAction, window, cx| {
                this.choose_action(2, "copy", window, cx);
            }))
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
                    .children(status.map(|status| {
                        div()
                            .id("palette-status")
                            .role(Role::Status)
                            .aria_label(status.clone())
                            .p(px(8.))
                            .text_size(px(13.))
                            .child(status)
                    }))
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
                                            this.close_actions(window, cx);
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
                    .child(
                        self.notice.unwrap_or(if self.preview.is_some() {
                            "Copy result  Enter"
                        } else if self
                            .state
                            .current_step()
                            .is_some_and(|step| step.id.as_str() == CHOOSE_THEME)
                        {
                            "Apply Theme  Enter"
                        } else {
                            "Open  Enter"
                        }),
                    )
                    .when(show_actions, |footer| {
                        footer.child(
                            div()
                                .id("open-actions")
                                .cursor_pointer()
                                .child("Actions  Ctrl+K")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_actions(window, cx)
                                })),
                        )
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
            .when(action_open, |palette| palette.child(self.action_menu(cx)))
            .into_any_element()
    }
}

pub fn start(
    paths: AppPaths,
    instance: PrimaryInstance,
    initial_intent: ActivationIntent,
    cx: &mut App,
) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, None),
        KeyBinding::new("backspace", Dismiss, None),
        KeyBinding::new("up", SelectPrevious, None),
        KeyBinding::new("down", SelectNext, None),
        KeyBinding::new("enter", Launch, None),
        KeyBinding::new("ctrl-shift-v", PasteQuery, None),
        KeyBinding::new("ctrl-m", OpenMixer, None),
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("ctrl-k", ToggleActions, None),
        KeyBinding::new("left", BackActions, Some("FileActions")),
        KeyBinding::new("right", Launch, Some("FileActions")),
        KeyBinding::new("r", PickRevealAction, Some("FileActions")),
        KeyBinding::new("c", PickCopyAction, Some("FileActions")),
        KeyBinding::new("ctrl-q", Quit, None),
    ]);
    input::bind_keys(cx);
    mixer::bind_keys(cx);
    tool_views::bind_keys(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());

    let dimensions = size(
        px(shell::WIDTH as f32),
        px((CHROME_HEIGHT + MAX_ROWS as i32 * ROW_HEIGHT) as f32),
    );
    let bounds = Bounds::centered(None, dimensions, cx);
    let palette_paths = paths.clone();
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
        |window, cx| cx.new(|cx| Palette::new(window, palette_paths, cx)),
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
                    .chain([
                        SearchRecord {
                            id: "volume:mixer".into(),
                            label: "Volume Mixer".into(),
                            sublabel: Some(
                                "Adjust every app volume from one keyboard-first page".into(),
                            ),
                            search_text: Some("volume audio sound mixer application app".into()),
                            source: Some(SearchSource::System),
                        },
                        SearchRecord {
                            id: SETTINGS_COMMAND.into(),
                            label: "Settings".into(),
                            sublabel: None,
                            search_text: Some("settings preferences".into()),
                            source: Some(SearchSource::System),
                        },
                    ])
                    .chain(ToolPage::ALL.into_iter().map(|page| {
                        SearchRecord {
                            id: match page {
                                ToolPage::ClipboardHistory => "clipboard:history",
                                _ => page.command_id(),
                            }
                            .into(),
                            label: page.title().into(),
                            sublabel: None,
                            search_text: Some(
                                match page {
                                    ToolPage::SystemStats => "system stats cpu ram gpu usage",
                                    ToolPage::Processes => {
                                        "processes process list memory task manager"
                                    }
                                    ToolPage::ClipboardHistory => "clipboard history copied items",
                                }
                                .into(),
                            ),
                            source: Some(SearchSource::System),
                        }
                    }))
                    .collect()
            });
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
                    window.update(cx, |palette, window, cx| {
                        match profile {
                            Ok(profile) => {
                                palette.set_theme(profile.theme_name, profile.theme, cx);
                                palette.theme_choices = profile.themes;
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
                        if let Some(id) = palette.pending_navigation.take() {
                            palette.navigate_external(id, window, cx);
                        }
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
        let ipc_tx = tx.clone();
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

        // A normal initial launch starts the resident app with its palette
        // hidden. Explicit launch arguments still take the IPC route.
        if initial_intent != ActivationIntent::TogglePalette {
            let _ = ipc_tx.try_send(VisibilityIntent::External(initial_intent));
        }
        let forwarded = instance.receiver().clone();
        let _ipc = cx.spawn(async move |cx| {
            while let Ok(intent) = forwarded.recv().await {
                if ipc_tx
                    .send(VisibilityIntent::External(intent))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            eprintln!("Commandeer single-instance listener stopped");
            cx.update(|cx| cx.quit());
        });
        instance.mark_ready();

        while let Ok(intent) = rx.recv().await {
            cx.update(|cx| {
                if matches!(
                    intent,
                    VisibilityIntent::Capture
                        | VisibilityIntent::External(ActivationIntent::StartScreenshot)
                ) {
                    window.update(cx, |palette, window, cx| {
                        if palette.visible {
                            palette.dismiss(window, cx, true);
                        }
                    })?;
                    return overlay.update(cx, capture::Overlay::start);
                }
                window.update(cx, |palette, window, cx| match intent {
                    VisibilityIntent::Opened(previous) if shell::is_foreground(window_id) => {
                        palette.begin_session(previous, cx);
                    }
                    VisibilityIntent::Opened(_) => palette.dismiss(window, cx, false),
                    VisibilityIntent::Dismiss if palette.visible => {
                        palette.dismiss(window, cx, true)
                    }
                    VisibilityIntent::External(intent) => {
                        if intent == ActivationIntent::TogglePalette && palette.visible {
                            palette.dismiss(window, cx, true);
                            return;
                        }
                        if !palette.visible || !shell::is_foreground(window_id) {
                            match shell::show(window_id, palette.layout_height) {
                                Ok(previous) => palette.begin_session(previous, cx),
                                Err(error) => {
                                    if palette.visible {
                                        palette.dismiss(window, cx, false);
                                    }
                                    eprintln!("{error:#}");
                                    return;
                                }
                            }
                        }
                        if let ActivationIntent::NavigateCommand { command_id } = intent {
                            palette.navigate_external(command_id, window, cx);
                        }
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
