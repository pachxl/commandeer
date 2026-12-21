//! Palette orchestration engine connecting the pure reducer to typed providers
//! and injected services. GPUI-free.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use commandeer_core::palette::{
    ActivationSnapshot, CacheKey, Effect, FALLBACK_SEARCH_FOLDER_ID, FormValue, ItemId, Key,
    KeyEvent, KeyOutcome, LivePreview, OperationOutcome, PaletteAction, PaletteItem, PaletteState,
    PaletteView, PendingOperation, RequestId, RequestLane, RootScopeKind, SessionId, Step, StepId,
    StepInstanceId, StepResult,
};
use commandeer_core::ranking::js_trim;
use commandeer_providers::actions::ActionFlow;
use commandeer_providers::host::ProviderHost;
use commandeer_providers::model::{ProviderCommand, ProviderStep, ProviderStepResult, ToastTone};
use commandeer_providers::scripts::{InlineScript, inline_scripts};
use commandeer_providers::{
    ActionContext, FeatureFlags, FeatureToggle, build_item_actions, execute_action,
    execute_item_action, find_action, load_root_catalog,
};
use commandeer_services::CommandOverride as StoreCommandOverride;

use crate::catalog::Catalog;
use crate::host::{NativeHost, UiReply, UiRequest};
use crate::search_lane::{ProviderSnapshots, SearchContext, SearchLanes};
use crate::services::HostServices;
use crate::view_model::{
    ViewModel, ViewModelCache, ViewModelInput, ViewModelRevisions, ViewModelRow,
    compute_with_revisions, flat_cache_items, root_cache_items, root_tools_preview,
};

#[derive(Debug)]
pub enum EngineEvent {
    Action(PaletteAction),
    UiRequest(UiRequest),
    CatalogChanged {
        revision: u64,
    },
    InlineOutput {
        key: String,
        output: Result<String, String>,
    },
    SliderFailed {
        session: SessionId,
        step_id: StepId,
        step_instance: StepInstanceId,
        error: String,
    },
    FeaturesChanged(FeatureFlags),
    UsageChanged,
}

#[derive(Default)]
struct RequestState {
    flags: HashMap<RequestId, Arc<AtomicBool>>,
    latest: HashMap<RequestLane, RequestId>,
}

fn replaceable_lane(lane: RequestLane) -> bool {
    matches!(
        lane,
        RequestLane::StepLoad
            | RequestLane::FolderLoad
            | RequestLane::GlobalFind
            | RequestLane::InlineFiles
            | RequestLane::ProviderSearch
            | RequestLane::SliderLoad
    )
}

#[derive(Default)]
struct CatalogRefreshState {
    generation: u64,
    running: bool,
}

/// Tracks the UTC day of the loaded rates; the app can run for weeks.
#[derive(Default)]
struct RatesRefreshState {
    loaded_day: Option<u64>,
    running: bool,
}

const DAY_MS: u64 = 86_400_000;

enum InteractionOp {
    Highlight {
        instance: StepInstanceId,
        step: ProviderStep,
        item: Box<PaletteItem>,
    },
    Slider {
        session: SessionId,
        step_id: StepId,
        instance: StepInstanceId,
        step: ProviderStep,
        value: f64,
    },
    Exit {
        step: ProviderStep,
    },
}

struct InteractionState {
    queue: VecDeque<InteractionOp>,
    shutdown: bool,
}

struct InteractionLane {
    state: Arc<(Mutex<InteractionState>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl InteractionLane {
    fn new() -> Self {
        Self {
            state: Arc::new((
                Mutex::new(InteractionState {
                    queue: VecDeque::new(),
                    shutdown: false,
                }),
                Condvar::new(),
            )),
            worker: Mutex::new(None),
        }
    }

    fn start(&self, shared: &Arc<EngineShared>) {
        let state = Arc::clone(&self.state);
        let weak: Weak<EngineShared> = Arc::downgrade(shared);
        let handle = thread::Builder::new()
            .name("commandeer-interactions".into())
            .spawn(move || interaction_worker(weak, state))
            .ok();
        *self.worker.lock().unwrap_or_else(|e| e.into_inner()) = handle;
    }

    fn enqueue_highlight(&self, instance: StepInstanceId, step: ProviderStep, item: PaletteItem) {
        let (lock, cv) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(InteractionOp::Highlight {
            item: queued_item,
            step: queued_step,
            ..
        }) = state.queue.iter_mut().find(|op| {
            matches!(op, InteractionOp::Highlight { instance: queued, .. } if *queued == instance)
        }) {
            **queued_item = item;
            *queued_step = step;
        } else {
            state.queue.push_back(InteractionOp::Highlight {
                instance,
                step,
                item: Box::new(item),
            });
        }
        cv.notify_all();
    }

    fn enqueue_slider(
        &self,
        session: SessionId,
        step_id: StepId,
        instance: StepInstanceId,
        step: ProviderStep,
        value: f64,
    ) {
        let (lock, cv) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(InteractionOp::Slider {
            value: queued,
            step: queued_step,
            ..
        }) = state.queue.iter_mut().find(|op| {
            matches!(op, InteractionOp::Slider { instance: queued, .. } if *queued == instance)
        }) {
            *queued = value;
            *queued_step = step;
        } else {
            state.queue.push_back(InteractionOp::Slider {
                session,
                step_id,
                instance,
                step,
                value,
            });
        }
        cv.notify_all();
    }

    fn enqueue_exit(&self, instance: StepInstanceId, step: ProviderStep) {
        let (lock, cv) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.queue.retain(|op| {
            !(matches!(op, InteractionOp::Highlight { instance: queued, .. } if *queued == instance))
        });
        let _ = instance;
        state.queue.push_back(InteractionOp::Exit { step });
        cv.notify_all();
    }

    fn stop(&self) {
        {
            let (lock, cv) = &*self.state;
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            state.shutdown = true;
            cv.notify_all();
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

fn interaction_worker(weak: Weak<EngineShared>, lane: Arc<(Mutex<InteractionState>, Condvar)>) {
    let (lock, cv) = &*lane;
    loop {
        let op = {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(op) = state.queue.pop_front() {
                    break Some(op);
                }
                if state.shutdown {
                    break None;
                }
                state = cv.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(op) = op else { break };
        let Some(shared) = weak.upgrade() else { break };
        match op {
            InteractionOp::Highlight { step, item, .. } => {
                let mut host = shared.host.clone();
                let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    step.on_highlight(&item, &mut host);
                }));
            }
            InteractionOp::Slider {
                session,
                step_id,
                instance,
                step,
                value,
            } => {
                let mut host = shared.host.clone();
                let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    step.on_slider_change(value, &mut host)
                }));
                let result = match result {
                    Ok(result) => result,
                    Err(payload) => Err(format!(
                        "Provider panicked: {}",
                        crate::panic_text(payload.as_ref())
                    )),
                };
                if let Err(error) = result {
                    let _ = shared.emit(EngineEvent::SliderFailed {
                        session,
                        step_id,
                        step_instance: instance,
                        error,
                    });
                }
            }
            InteractionOp::Exit { step } => {
                let mut host = shared.host.clone();
                let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    step.on_exit(&mut host);
                }));
            }
        }
    }
}

struct InlinePollState {
    scripts: Vec<InlineScript>,
    visible: bool,
    next_due: HashMap<String, Instant>,
    shutdown: bool,
}

struct InlinePoller {
    state: Arc<(Mutex<InlinePollState>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl InlinePoller {
    fn new() -> Self {
        Self {
            state: Arc::new((
                Mutex::new(InlinePollState {
                    scripts: Vec::new(),
                    visible: false,
                    next_due: HashMap::new(),
                    shutdown: false,
                }),
                Condvar::new(),
            )),
            worker: Mutex::new(None),
        }
    }

    fn start(&self, shared: &Arc<EngineShared>) {
        let state = Arc::clone(&self.state);
        let weak = Arc::downgrade(shared);
        let handle = thread::Builder::new()
            .name("commandeer-inline-poller".into())
            .spawn(move || inline_poll_worker(weak, state))
            .ok();
        *self.worker.lock().unwrap_or_else(|e| e.into_inner()) = handle;
    }

    fn set_scripts(&self, scripts: Vec<InlineScript>) {
        let (lock, cv) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.scripts = scripts;
        state.next_due.clear();
        if state.visible {
            let now = Instant::now();
            let scripts = state.scripts.clone();
            for script in scripts {
                let jitter = hash_str(&script.path) % 500;
                state
                    .next_due
                    .insert(script.path.clone(), now + Duration::from_millis(jitter));
            }
        }
        cv.notify_all();
    }

    fn set_visible(&self, visible: bool) {
        let (lock, cv) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.visible = visible;
        state.next_due.clear();
        if visible {
            let now = Instant::now();
            let scripts = state.scripts.clone();
            for script in scripts {
                let jitter = hash_str(&script.path) % 500;
                state
                    .next_due
                    .insert(script.path.clone(), now + Duration::from_millis(jitter));
            }
        }
        cv.notify_all();
    }

    fn stop(&self) {
        {
            let (lock, cv) = &*self.state;
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            state.shutdown = true;
            cv.notify_all();
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

fn hash_str(value: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn inline_poll_worker(weak: Weak<EngineShared>, state: Arc<(Mutex<InlinePollState>, Condvar)>) {
    let (lock, cv) = &*state;
    loop {
        let due_paths: Vec<String> = {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if guard.shutdown {
                    return;
                }
                if !guard.visible || guard.scripts.is_empty() {
                    guard.next_due.clear();
                    guard = cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                let now = Instant::now();
                let earliest = guard.next_due.values().min().copied();
                let Some(earliest) = earliest else {
                    guard = cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                    continue;
                };
                if earliest <= now {
                    let scripts = guard.scripts.clone();
                    let mut due = Vec::new();
                    for script in scripts {
                        if guard
                            .next_due
                            .get(&script.path)
                            .is_some_and(|at| *at <= now)
                        {
                            due.push(script.path.clone());
                            guard.next_due.insert(
                                script.path,
                                now + Duration::from_secs(script.refresh_seconds.max(1)),
                            );
                        }
                    }
                    break due;
                }
                let timeout = earliest.saturating_duration_since(now);
                let (next, _) = cv
                    .wait_timeout(guard, timeout)
                    .unwrap_or_else(|e| e.into_inner());
                guard = next;
            }
        };
        let Some(shared) = weak.upgrade() else { return };
        for path in due_paths {
            shared.spawn_inline_refresh(path, false);
        }
    }
}

#[cfg(test)]
type ProviderSearchHook = Box<dyn FnOnce(&EngineShared) + Send>;

#[derive(Default)]
struct HighlightTracker {
    instance: Option<StepInstanceId>,
    ready: bool,
    last_item: Option<ItemId>,
}

pub(crate) struct EngineShared {
    pub(crate) services: HostServices,
    host: NativeHost,
    events: Sender<EngineEvent>,
    catalog: RwLock<Arc<Catalog>>,
    overrides: RwLock<Arc<HashMap<String, StoreCommandOverride>>>,
    frecency: RwLock<Arc<commandeer_core::ranking::FrecencyStore>>,
    last_command: RwLock<Option<String>>,
    features: RwLock<FeatureFlags>,
    inline_outputs: RwLock<Arc<HashMap<String, String>>>,
    inline_in_flight: Mutex<HashMap<String, usize>>,
    inline_scripts: RwLock<Vec<InlineScript>>,
    inline_poller: InlinePoller,
    interaction: InteractionLane,
    steps: Mutex<HashMap<StepInstanceId, ProviderStep>>,
    pending_steps: Mutex<HashMap<String, ProviderStep>>,
    pub(crate) provider_results: RwLock<Arc<Vec<Arc<ProviderCommand>>>>,
    pub(crate) search_context: Mutex<SearchContext>,
    pub(crate) snapshots: ProviderSnapshots,
    pub(crate) search_lanes: SearchLanes,
    request_state: Mutex<RequestState>,
    catalog_refresh: Mutex<CatalogRefreshState>,
    view_cache: Mutex<ViewModelCache>,
    pub(crate) rates: RwLock<Option<commandeer_tools::CurrencyRates>>,
    rates_refresh: Mutex<RatesRefreshState>,
    rates_refresh_done: Condvar,
    highlight_tracker: Mutex<HighlightTracker>,
    pref_writes: Mutex<Vec<JoinHandle<()>>>,
    revision: AtomicU64,
    overrides_revision: AtomicU64,
    frecency_revision: AtomicU64,
    #[cfg(test)]
    provider_search_hook: Mutex<Option<ProviderSearchHook>>,
}

impl Drop for EngineShared {
    fn drop(&mut self) {
        self.stop_lanes();
        self.join_preference_writes();
    }
}

impl EngineShared {
    fn stop_lanes(&self) {
        self.search_lanes.stop();
        self.inline_poller.stop();
        self.interaction.stop();
    }

    fn join_preference_writes(&self) {
        let handles =
            std::mem::take(&mut *self.pref_writes.lock().unwrap_or_else(|e| e.into_inner()));
        for handle in handles {
            let _ = handle.join();
        }
    }

    fn spawn_preference_write(
        self: &Arc<Self>,
        name: &'static str,
        task: impl FnOnce(Arc<dyn crate::services::PreferenceBackend>) + Send + 'static,
    ) {
        let preferences = Arc::clone(&self.services.preferences);
        let handle = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || task(preferences))
            .ok();
        if let Some(handle) = handle {
            let mut writes = self.pref_writes.lock().unwrap_or_else(|e| e.into_inner());
            writes.retain(|handle| !handle.is_finished());
            writes.push(handle);
        }
    }
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    crate::panic_text(payload)
}

/// Result of dispatching one keyboard event through the reducer.
pub struct KeyResult {
    pub handled: bool,
    pub view_model: ViewModel,
}

/// Command/item snapshots captured from the view model a key was dispatched
/// against. Effects triggered by that key resolve dynamic commands through
/// these snapshots instead of whatever provider search published last.
#[derive(Clone, Default)]
struct EffectContext {
    provider_results: Option<Arc<Vec<Arc<ProviderCommand>>>>,
    painted_rows: Option<Arc<Vec<ViewModelRow>>>,
    /// The target pinned by an open action panel, captured before the panel is
    /// closed by its own activation effect.
    action_panel_target: Option<Arc<PaletteItem>>,
}

impl EffectContext {
    fn from_shown(shown: &ViewModel) -> Self {
        Self {
            provider_results: Some(Arc::clone(&shown.provider_results)),
            painted_rows: Some(Arc::clone(&shown.rows)),
            action_panel_target: None,
        }
    }

    fn with_action_panel_target(mut self, target: Option<Arc<PaletteItem>>) -> Self {
        self.action_panel_target = target;
        self
    }

    fn provider_results(&self) -> Option<&[Arc<ProviderCommand>]> {
        self.provider_results.as_deref().map(Vec::as_slice)
    }
}

/// Public palette orchestration handle.
pub struct Engine {
    pub(crate) shared: Arc<EngineShared>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Stop the ordered lanes before releasing the strong handle so their
        // shutdown/join never runs on a lane thread holding the last Arc.
        self.shared.stop_lanes();
    }
}

impl Engine {
    pub fn new(services: HostServices) -> (Self, Receiver<EngineEvent>) {
        let (ui_tx, ui_rx) = async_channel::unbounded::<UiRequest>();
        let (events_tx, events_rx) = async_channel::unbounded::<EngineEvent>();
        let host = NativeHost::new(services.clone(), ui_tx, events_tx.clone());

        let suppressed = services
            .preferences
            .suppressed_confirms()
            .unwrap_or_default();
        host.seed_suppressed_confirms(suppressed);
        let frecency = services.preferences.frecency().unwrap_or_default();
        let last_command = services.preferences.last_command().unwrap_or(None);
        let features = services.preferences.read_features().unwrap_or_default();
        let overrides = services.store.read_overrides().unwrap_or_default();

        let shared = Arc::new(EngineShared {
            services: services.clone(),
            host: host.clone(),
            events: events_tx,
            catalog: RwLock::new(Arc::new(Catalog::empty(0))),
            overrides: RwLock::new(Arc::new(overrides)),
            frecency: RwLock::new(Arc::new(frecency)),
            last_command: RwLock::new(last_command),
            features: RwLock::new(features),
            inline_outputs: RwLock::new(Arc::new(HashMap::new())),
            inline_in_flight: Mutex::new(HashMap::new()),
            inline_scripts: RwLock::new(Vec::new()),
            inline_poller: InlinePoller::new(),
            interaction: InteractionLane::new(),
            steps: Mutex::new(HashMap::new()),
            pending_steps: Mutex::new(HashMap::new()),
            provider_results: RwLock::new(Arc::new(Vec::new())),
            search_context: Mutex::new(SearchContext::default()),
            snapshots: ProviderSnapshots::new(),
            search_lanes: SearchLanes::new(),
            request_state: Mutex::new(RequestState::default()),
            catalog_refresh: Mutex::new(CatalogRefreshState::default()),
            view_cache: Mutex::new(ViewModelCache::default()),
            rates: RwLock::new(None),
            rates_refresh: Mutex::new(RatesRefreshState::default()),
            rates_refresh_done: Condvar::new(),
            highlight_tracker: Mutex::new(HighlightTracker::default()),
            pref_writes: Mutex::new(Vec::new()),
            revision: AtomicU64::new(0),
            overrides_revision: AtomicU64::new(0),
            frecency_revision: AtomicU64::new(0),
            #[cfg(test)]
            provider_search_hook: Mutex::new(None),
        });

        shared.inline_poller.start(&shared);
        shared.interaction.start(&shared);
        shared.search_lanes.start(&shared);
        spawn_ui_forwarder(Arc::downgrade(&shared), ui_rx);

        shared.request_rates_refresh();
        shared.request_catalog_refresh();
        shared.refresh_snapshots_if_needed(true);
        (Self { shared }, events_rx)
    }

    pub fn catalog(&self) -> Arc<Catalog> {
        self.shared
            .catalog
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn features(&self) -> FeatureFlags {
        *self
            .shared
            .features
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn overrides(&self) -> HashMap<String, StoreCommandOverride> {
        self.shared
            .overrides
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .clone()
    }

    pub fn last_command(&self) -> Option<String> {
        self.shared
            .last_command
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn suppressed_confirms(&self) -> Vec<String> {
        self.shared.host.suppressed_confirms()
    }

    pub fn rates(&self) -> Option<commandeer_tools::CurrencyRates> {
        self.shared
            .rates
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn view_model(&self, state: &PaletteState) -> ViewModel {
        self.shared.view_model(state)
    }

    pub fn refresh_catalog(&self) {
        self.shared.request_catalog_refresh();
    }

    pub fn refresh_inline_scripts(&self) {
        self.shared.refresh_all_inline_scripts();
    }

    pub fn refresh_now(&self) {
        self.shared.refresh_all_inline_scripts();
        self.shared.request_catalog_refresh();
    }

    /// Clear any previous Explorer folder snapshot before reveal without
    /// resolving the new foreground window (that COM worker and all other
    /// open-time refreshes run from [`Self::palette_shown`] after reveal).
    pub fn prepare_palette_open(&self) {
        self.shared.services.files.capture_folder(None);
    }

    /// Run the post-reveal open work: capture the Explorer folder for the
    /// previously focused window (already captured before reveal), and start
    /// snapshot, rates and catalog refreshes.
    pub fn palette_shown(&self, foreground_hwnd: Option<isize>) {
        self.shared.services.files.capture_folder(foreground_hwnd);
        self.shared.inline_poller.set_visible(true);
        self.shared.snapshots.set_visible(true);
        self.shared.refresh_snapshots_on_show();
        self.shared.request_rates_refresh();
        self.shared.request_catalog_refresh();
    }

    pub fn palette_hidden(&self) {
        self.shared.inline_poller.set_visible(false);
        self.shared.snapshots.set_visible(false);
        self.shared.cancel_snapshot_refreshes();
        self.shared.search_lanes.inline_files.cancel_all();
    }

    pub fn apply_action(&self, state: &mut PaletteState, action: PaletteAction) -> ViewModel {
        let refresh_provider = matches!(action, PaletteAction::RefreshProviderSearch);
        let preserve_selection_id = refresh_provider
            .then(|| self.shared.selected_item_id())
            .flatten();
        let effects = state.apply(action);
        let vm = self
            .shared
            .dispatch_effects_mut(effects, state, preserve_selection_id, None);
        if refresh_provider {
            self.shared.clear_refresh_pending();
        }
        vm
    }

    pub fn dispatch(&self, effects: Vec<Effect>, state: &PaletteState) -> ViewModel {
        self.shared.dispatch_effects(effects, state)
    }

    pub fn observe(&self, state: &PaletteState) -> ViewModel {
        self.shared.dispatch_effects(Vec::new(), state)
    }

    /// Resolve a navigation key against a painted snapshot without projecting
    /// or adopting live async rows. The resulting selection effects are empty
    /// for pure list navigation; callers handle other outcomes normally.
    pub fn resolve_navigation_key(
        &self,
        state: &mut PaletteState,
        event: KeyEvent,
        shown: &ViewModel,
    ) -> KeyOutcome {
        let catalog = self.catalog();
        let commands = catalog.core_commands();
        let row_items = |index: usize| shown.rows.get(index).map(|row| &row.item);
        let mut view = PaletteView::from_row_items(shown.rows.len(), &row_items, &[], commands)
            .with_provider_commands(shown.provider_commands.as_slice());
        if let Some(preview) = shown.live_preview.as_ref() {
            view = view.with_live_preview(preview);
        }
        state.handle_key(event, &view)
    }

    /// Complete key dispatch: uses the view model the UI is currently showing,
    /// runs the pure reducer keyboard state machine, and dispatches the
    /// resulting effects. The freshly computed view model is returned so the
    /// UI never has to project state a second time.
    pub fn handle_key(
        &self,
        state: &mut PaletteState,
        event: KeyEvent,
        shown: &ViewModel,
    ) -> KeyResult {
        let action_panel_target = state.action_panel.target_item.clone();
        let mut action_items = Vec::new();
        if event.ctrl
            && let Key::Character(character) = event.key
            && character.eq_ignore_ascii_case(&'k')
            && let Some(selected) = shown.selected_item.as_ref()
        {
            action_items = self
                .shared
                .core_action_items(selected, &shown.provider_results)
                .into_iter()
                .map(|action| action.to_core_action_item())
                .collect();
        }
        let catalog = self.catalog();
        let commands = catalog.core_commands();
        let row_items = |index: usize| shown.rows.get(index).map(|row| &row.item);
        let mut view =
            PaletteView::from_row_items(shown.rows.len(), &row_items, &action_items, commands)
                .with_provider_commands(shown.provider_commands.as_slice());
        if let Some(preview) = shown.live_preview.as_ref() {
            view = view.with_live_preview(preview);
        }
        let outcome = state.handle_key(event, &view);
        let view_model =
            self.dispatch_with_shown(outcome.effects, state, shown, action_panel_target);
        KeyResult {
            handled: outcome.handled,
            view_model,
        }
    }

    /// Activate an explicitly identified painted row (pointer release) against
    /// the painted provider snapshots, returning `None` when the row or target
    /// surface no longer matches.
    pub fn activate_item(
        &self,
        state: &mut PaletteState,
        item_id: &ItemId,
        index: usize,
        shown: &ViewModel,
    ) -> Option<ViewModel> {
        let action_panel_target = state.action_panel.target_item.clone();
        let catalog = self.catalog();
        let commands = catalog.core_commands();
        let row_items = |row_index: usize| shown.rows.get(row_index).map(|row| &row.item);
        let mut view = PaletteView::from_row_items(shown.rows.len(), &row_items, &[], commands)
            .with_provider_commands(shown.provider_commands.as_slice());
        if let Some(preview) = shown.live_preview.as_ref() {
            view = view.with_live_preview(preview);
        }
        let effects = state.activate_row(item_id, index, &view)?;
        Some(self.dispatch_with_shown(effects, state, shown, action_panel_target))
    }

    /// Dispatch a direct palette action (pointer activation) against the same
    /// painted snapshots and pinned action-panel target keyboard dispatch uses.
    pub fn handle_action(
        &self,
        state: &mut PaletteState,
        action: PaletteAction,
        shown: &ViewModel,
    ) -> ViewModel {
        let action_panel_target = state.action_panel.target_item.clone();
        let effects = state.apply(action);
        self.dispatch_with_shown(effects, state, shown, action_panel_target)
    }

    fn dispatch_with_shown(
        &self,
        effects: Vec<Effect>,
        state: &mut PaletteState,
        shown: &ViewModel,
        action_panel_target: Option<Arc<PaletteItem>>,
    ) -> ViewModel {
        let context =
            EffectContext::from_shown(shown).with_action_panel_target(action_panel_target);
        self.shared
            .dispatch_effects_mut(effects, state, None, Some(&context))
    }

    /// Submit a mounted form step with its collected field values. The
    /// provider runs on a worker thread and completes through the reducer's
    /// pending step operation.
    pub fn submit_form(
        &self,
        state: &mut PaletteState,
        values: BTreeMap<String, FormValue>,
    ) -> ViewModel {
        let shared = Arc::clone(&self.shared);
        let Some(step) = state.current_step().cloned() else {
            return shared.observe_state(state);
        };
        if !step.is_form_step() || state.pending_operation.is_some() {
            return shared.observe_state(state);
        }
        let Some(instance) = state.current_step_instance() else {
            return shared.observe_state(state);
        };
        let request = RequestId::new(state.requests.next_id + 1);
        state.requests.next_id += 1;
        let snapshot = ActivationSnapshot {
            session: state.session_id,
            step_instance: Some(instance),
            query: state.query.clone(),
            selected_index: state.selected_index,
            item_id: None,
            view_generation: state.view_generation,
        };
        state.pending_operation = Some(PendingOperation::CommitQuery {
            request,
            session: state.session_id,
            snapshot,
            step_id: step.id.clone(),
            step_instance: instance,
            query: state.query.clone(),
        });
        let Some(provider_step) = shared.register_step(&step.id, instance) else {
            state.pending_operation = None;
            return self.apply_action(
                state,
                PaletteAction::SetError {
                    error: Some(format!("Step '{}' is unavailable", step.id)),
                },
            );
        };
        let worker_shared = Arc::clone(&shared);
        let _ = thread::Builder::new()
            .name("commandeer-form-submit".into())
            .spawn(move || {
                let shared = worker_shared;
                let mut host = shared.host.clone();
                let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    provider_step.on_submit(&values, &mut host)
                }));
                let result = match result {
                    Ok(result) => result,
                    Err(payload) => Err(format!(
                        "Provider panicked: {}",
                        panic_text(payload.as_ref())
                    )),
                };
                let outcome = match result {
                    Ok(result) => OperationOutcome::StepResult(shared.step_result_to_core(result)),
                    Err(error) => OperationOutcome::Failed(error),
                };
                let _ = shared.emit_action(PaletteAction::CompleteOperation { request, outcome });
                shared.refresh_overrides_from_host();
                shared.refresh_features_from_host();
                shared.finish_request(request, RequestLane::StepOperation);
            });
        shared.observe_state(state)
    }

    /// Flush scheduled configuration writes and pending preference writes.
    pub fn flush_writes(&self) {
        let _ = self.shared.host.flush_config_writes();
        self.shared.join_preference_writes();
    }

    pub fn refresh_features_async(&self) {
        let shared = Arc::clone(&self.shared);
        let _ = thread::Builder::new()
            .name("commandeer-refresh-features".into())
            .spawn(move || shared.refresh_features_from_host());
    }

    /// Trusted per-command global hotkey: run the command's action or push its
    /// root step, even while the palette is hidden.
    pub fn command_hotkey(&self, command_id: &str) {
        let shared = Arc::clone(&self.shared);
        shared.activate_command_hotkey(command_id.to_owned());
    }

    /// Untrusted external `commandeer://command/<id>` navigation.
    pub fn deep_link(&self, command_id: &str) {
        let shared = Arc::clone(&self.shared);
        shared.activate_deep_link(command_id.to_owned());
    }
}

fn spawn_ui_forwarder(weak: Weak<EngineShared>, ui_rx: Receiver<UiRequest>) {
    let _ = thread::Builder::new()
        .name("commandeer-ui-forwarder".into())
        .spawn(move || {
            while let Ok(request) = ui_rx.recv_blocking() {
                let Some(shared) = weak.upgrade() else {
                    request.fail("Engine is stopped");
                    continue;
                };
                match &request {
                    UiRequest::RefreshCommands { .. } => {
                        shared.request_catalog_refresh();
                    }
                    UiRequest::ReloadCurrentStep { .. } => {
                        if let Err(error) = shared
                            .events
                            .try_send(EngineEvent::Action(PaletteAction::ReloadStep))
                        {
                            drop(error);
                            request.fail("UI event receiver is closed");
                            continue;
                        }
                    }
                    _ => {}
                }
                if let Err(error) = shared.events.try_send(EngineEvent::UiRequest(request))
                    && let EngineEvent::UiRequest(request) = error.into_inner()
                {
                    request.fail("UI event receiver is closed");
                }
            }
        });
}

impl EngineShared {
    fn emit(&self, event: EngineEvent) -> bool {
        self.events.try_send(event).is_ok()
    }

    pub(crate) fn emit_action(&self, action: PaletteAction) -> bool {
        self.emit(EngineEvent::Action(action))
    }

    fn emit_ui_request(&self, make: impl FnOnce(UiReply<()>) -> UiRequest) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let request = make(UiReply::new(tx));
        let _ = self.emit(EngineEvent::UiRequest(request));
        drop(rx);
    }

    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn view_model(&self, state: &PaletteState) -> ViewModel {
        // Read the revisions before the data they describe. Writers store the
        // data first, so a race can only cause one extra rebuild, never old
        // data cached under a new revision.
        let revisions = ViewModelRevisions {
            overrides_revision: self.overrides_revision.load(Ordering::SeqCst),
            frecency_revision: self.frecency_revision.load(Ordering::SeqCst),
        };
        let catalog = self
            .catalog
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let overrides = self
            .overrides
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let frecency = self
            .frecency
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let inline_outputs = self
            .inline_outputs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let features = *self.features.read().unwrap_or_else(|e| e.into_inner());
        let live_preview = {
            let rates = self.rates.read().unwrap_or_else(|e| e.into_inner());
            self.current_preview(state, rates.as_ref())
        };
        let last_command = self.last_command.read().unwrap_or_else(|e| e.into_inner());
        // Clear stale provider results before projecting the view model so the
        // returned snapshot never carries rows from an inactive provider query.
        let root_provider_mode = state.current_step().is_none()
            && state.at_mode().at_raw.is_none()
            && !js_trim(&state.query).is_empty();
        if state.provider_commands.is_empty() && !root_provider_mode {
            self.clear_provider_results();
        }
        let provider_results = self.provider_results();
        let explorer_folder = self.services.files.explorer_folder();
        let mut cache = self.view_cache.lock().unwrap_or_else(|e| e.into_inner());
        compute_with_revisions(
            ViewModelInput {
                state,
                catalog: &catalog,
                overrides: overrides.as_ref(),
                frecency: frecency.as_ref(),
                now_ms: self.services.clock.now_ms() as f64,
                last_command: last_command.as_deref(),
                inline_outputs: inline_outputs.as_ref(),
                features,
                live_preview: live_preview.as_ref(),
                provider_results,
                explorer_folder: explorer_folder.as_deref(),
            },
            revisions,
            &mut cache,
        )
    }

    fn current_preview(
        &self,
        state: &PaletteState,
        rates: Option<&commandeer_tools::CurrencyRates>,
    ) -> Option<LivePreview> {
        if let Some(step) = state.current_step() {
            if step.capabilities.has_live_preview {
                let instance = state.current_step_instance()?;
                return self
                    .provider_step_for(&step.id, instance)?
                    .live_preview(&state.query, rates);
            }
            None
        } else {
            root_tools_preview(&state.query, rates)
        }
    }

    fn core_action_items(
        &self,
        item: &PaletteItem,
        provider_results: &[Arc<ProviderCommand>],
    ) -> Vec<commandeer_providers::actions::ItemAction> {
        let catalog = self
            .catalog
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let overrides = self.overrides.read().unwrap_or_else(|e| e.into_inner());
        let catalog_command = catalog.find(item.id.as_str());
        let provider_command = provider_results
            .iter()
            .find(|command| command.id == item.id.as_str())
            .map(Arc::as_ref);
        let command = catalog_command.or(provider_command);
        let override_ = overrides.get(item.id.as_str());
        build_item_actions(&ActionContext {
            item,
            command,
            is_root_command: catalog_command.is_some(),
            override_,
        })
    }

    #[cfg(test)]
    pub(crate) fn request_flag_count(&self) -> usize {
        self.request_state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .flags
            .len()
    }

    #[cfg(test)]
    pub(crate) fn set_provider_search_hook(
        &self,
        hook: impl FnOnce(&EngineShared) + Send + 'static,
    ) {
        *self
            .provider_search_hook
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(Box::new(hook));
    }

    #[cfg(test)]
    fn run_provider_search_hook(&self) {
        let hook = self
            .provider_search_hook
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(hook) = hook {
            hook(self);
        }
    }

    #[cfg(test)]
    pub(crate) fn wait_rates_refresh_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self
            .rates_refresh
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        while state.running {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (guard, _) = self
                .rates_refresh_done
                .wait_timeout(state, remaining)
                .unwrap_or_else(|error| error.into_inner());
            state = guard;
        }
        true
    }

    pub(crate) fn request_flag(&self, request: RequestId, lane: RequestLane) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        let mut state = self.request_state.lock().unwrap_or_else(|e| e.into_inner());
        if replaceable_lane(lane)
            && let Some(old) = state.latest.insert(lane, request)
            && old != request
            && let Some(old_flag) = state.flags.get(&old)
        {
            old_flag.store(true, Ordering::SeqCst);
        } else {
            state.latest.insert(lane, request);
        }
        state.flags.insert(request, Arc::clone(&flag));
        flag
    }

    fn cancel_request(&self, request: RequestId) {
        let state = self.request_state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(flag) = state.flags.get(&request) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub(crate) fn finish_request(&self, request: RequestId, lane: RequestLane) {
        let mut state = self.request_state.lock().unwrap_or_else(|e| e.into_inner());
        state.flags.remove(&request);
        if state.latest.get(&lane) == Some(&request) {
            state.latest.remove(&lane);
        }
    }

    /// Load exchange rates for calculator previews once per day. A failed load
    /// is tried again the next time the palette opens.
    fn request_rates_refresh(self: &Arc<Self>) {
        let today = self.services.clock.now_ms() / DAY_MS;
        {
            let mut state = self.rates_refresh.lock().unwrap_or_else(|e| e.into_inner());
            if state.running || state.loaded_day == Some(today) {
                return;
            }
            state.running = true;
        }
        let shared = Arc::downgrade(self);
        let backend = Arc::clone(&self.services.rates);
        let _ = thread::Builder::new()
            .name("commandeer-rates".into())
            .spawn(move || {
                let rates = std::panic::catch_unwind(AssertUnwindSafe(|| backend.get_rates()));
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                let mut updated = false;
                {
                    let mut state = shared
                        .rates_refresh
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if let Ok(Ok(rates)) = rates {
                        state.loaded_day = Some(today);
                        *shared.rates.write().unwrap_or_else(|e| e.into_inner()) = Some(rates);
                        updated = true;
                    }
                }
                if updated {
                    shared.snapshots.note_rates_changed();
                    shared.maybe_emit_provider_refresh(crate::search_lane::SnapshotSource::Rates);
                }
                let mut state = shared
                    .rates_refresh
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                state.running = false;
                shared.rates_refresh_done.notify_all();
            });
    }

    fn request_catalog_refresh(self: &Arc<Self>) {
        {
            let mut state = self
                .catalog_refresh
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.generation += 1;
            if state.running {
                return;
            }
            state.running = true;
        }
        let shared = Arc::clone(self);
        let _ = thread::Builder::new()
            .name("commandeer-catalog".into())
            .spawn(move || shared.catalog_refresh_loop());
    }

    fn catalog_refresh_loop(self: &Arc<Self>) {
        loop {
            let generation = {
                let state = self
                    .catalog_refresh
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                state.generation
            };
            let config = self.services.config.read_config().unwrap_or_default();
            let scripts = self
                .services
                .scripts
                .list_scripts(&config.scripts_dir)
                .unwrap_or_default();
            let mut host = self.host.clone();
            let commands_result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                load_root_catalog(&scripts, &mut host, &[])
            }));
            let commands = match commands_result {
                Ok(Ok(commands)) => Some(commands),
                Ok(Err(_)) | Err(_) => None,
            };
            if let Some(commands) = commands {
                let latest_generation = {
                    let state = self
                        .catalog_refresh
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    state.generation
                };
                if generation != latest_generation {
                    continue;
                }
                let features = self
                    .services
                    .preferences
                    .read_features()
                    .unwrap_or_else(|_| *self.features.read().unwrap_or_else(|e| e.into_inner()));
                let features_changed = {
                    let guard = self.features.read().unwrap_or_else(|e| e.into_inner());
                    *guard != features
                };
                let inline = inline_scripts(&scripts);
                let inline_changed = {
                    let guard = self
                        .inline_scripts
                        .read()
                        .unwrap_or_else(|e| e.into_inner());
                    *guard != inline
                };
                if inline_changed {
                    *self
                        .inline_scripts
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = inline.clone();
                    self.inline_poller.set_scripts(inline);
                }
                let current_catalog = self
                    .catalog
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let first_load = current_catalog.revision == 0;
                let commands_changed = current_catalog.commands != commands;
                let catalog_changed = first_load || commands_changed || features_changed;
                if catalog_changed {
                    let revision = self.next_revision();
                    let catalog = Arc::new(Catalog::build(commands, revision));
                    *self.catalog.write().unwrap_or_else(|e| e.into_inner()) = catalog.clone();
                    if features_changed {
                        *self.features.write().unwrap_or_else(|e| e.into_inner()) = features;
                    }
                    let overrides = self
                        .overrides
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let last = self
                        .last_command
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let root_items =
                        root_cache_items(&catalog, overrides.as_ref(), last.as_deref());
                    let flat_items = flat_cache_items(&catalog, overrides.as_ref());
                    let _ = self.emit_action(PaletteAction::SetItems {
                        target: CacheKey::Root,
                        items: root_items,
                        preserve_selection: true,
                    });
                    let _ = self.emit_action(PaletteAction::SetItems {
                        target: CacheKey::RootFlat,
                        items: flat_items,
                        preserve_selection: true,
                    });
                    let _ = self.emit(EngineEvent::CatalogChanged { revision });
                    if features_changed {
                        let _ = self.emit(EngineEvent::FeaturesChanged(features));
                    }
                }
            }
            let mut state = self
                .catalog_refresh
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if generation == state.generation {
                state.running = false;
                break;
            }
        }
    }

    fn refresh_overrides_from_host(&self) {
        let Ok(next) = self.services.store.read_overrides() else {
            return;
        };
        let next = Arc::new(next);
        let changed = {
            let mut guard = self.overrides.write().unwrap_or_else(|e| e.into_inner());
            if guard.as_ref() == next.as_ref() {
                false
            } else {
                *guard = Arc::clone(&next);
                true
            }
        };
        if !changed {
            return;
        }
        self.overrides_revision.fetch_add(1, Ordering::SeqCst);
        self.next_revision();
        let catalog = self
            .catalog
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let last = self
            .last_command
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let root_items = root_cache_items(&catalog, next.as_ref(), last.as_deref());
        let flat_items = flat_cache_items(&catalog, next.as_ref());
        let _ = self.emit_action(PaletteAction::SetItems {
            target: CacheKey::Root,
            items: root_items,
            preserve_selection: true,
        });
        let _ = self.emit_action(PaletteAction::SetItems {
            target: CacheKey::RootFlat,
            items: flat_items,
            preserve_selection: true,
        });
        let _ = self.emit(EngineEvent::CatalogChanged {
            revision: catalog.revision,
        });
    }

    fn refresh_features_from_host(&self) {
        let Ok(features) = self.services.preferences.read_features() else {
            return;
        };
        let changed = {
            let mut guard = self.features.write().unwrap_or_else(|e| e.into_inner());
            let changed = *guard != features;
            *guard = features;
            changed
        };
        if changed {
            let _ = self.emit(EngineEvent::FeaturesChanged(features));
        }
    }

    fn provider_step_for(
        &self,
        step_id: &StepId,
        instance: StepInstanceId,
    ) -> Option<ProviderStep> {
        if let Some(step) = self.provider_step(instance) {
            return Some(step);
        }
        self.register_step(step_id, instance)
    }

    fn prepare_step(&self, step: ProviderStep) -> Step {
        let core = step.to_core_step();
        self.pending_steps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(step.id.clone(), step);
        core
    }

    fn register_step(&self, step_id: &StepId, instance: StepInstanceId) -> Option<ProviderStep> {
        let mut steps = self.steps.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(step) = steps.get(&instance) {
            return Some(step.clone());
        }
        let pending = self
            .pending_steps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(step_id.as_str());
        if let Some(step) = pending {
            steps.insert(instance, step.clone());
            Some(step)
        } else {
            None
        }
    }

    fn provider_step(&self, instance: StepInstanceId) -> Option<ProviderStep> {
        self.steps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&instance)
            .cloned()
    }

    fn resolve_command(&self, id: &str) -> Option<ProviderCommand> {
        self.resolve_command_in(id, None)
    }

    fn resolve_command_in(
        &self,
        id: &str,
        provider_results: Option<&[Arc<ProviderCommand>]>,
    ) -> Option<ProviderCommand> {
        if let Some(command) = self
            .catalog
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .find(id)
            .cloned()
        {
            return Some(command);
        }
        match provider_results {
            Some(results) => results
                .iter()
                .find(|command| command.id == id)
                .map(|command| command.as_ref().clone()),
            None => self
                .provider_results()
                .iter()
                .find(|command| command.id == id)
                .map(|command| command.as_ref().clone()),
        }
    }

    fn record_use_direct(self: &Arc<Self>, id: &str) {
        let now = self.services.clock.now_ms() as f64;
        {
            let mut frecency = self.frecency.write().unwrap_or_else(|e| e.into_inner());
            let frecency = Arc::make_mut(&mut *frecency);
            frecency.record_use(id, now);
            frecency.prune_to_limit(now);
        }
        self.frecency_revision.fetch_add(1, Ordering::SeqCst);
        let id = id.to_string();
        self.spawn_preference_write("commandeer-pref-record", move |preferences| {
            let _ = preferences.record_use(&id, false, now);
        });
        let _ = self.emit(EngineEvent::UsageChanged);
    }

    fn record_last_command_direct(self: &Arc<Self>, id: &str) {
        *self.last_command.write().unwrap_or_else(|e| e.into_inner()) = Some(id.to_string());
        let id = id.to_string();
        self.spawn_preference_write("commandeer-pref-last", move |preferences| {
            let _ = preferences.record_last_command(&id);
        });
        let _ = self.emit(EngineEvent::UsageChanged);
    }

    fn spawn_inline_refresh(self: &Arc<Self>, path: String, manual: bool) {
        {
            let mut in_flight = self
                .inline_in_flight
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(waiters) = in_flight.get_mut(&path) {
                if manual {
                    *waiters += 1;
                }
                return;
            }
            in_flight.insert(path.clone(), usize::from(manual));
        }
        let shared = Arc::clone(self);
        let _ = thread::Builder::new()
            .name("commandeer-inline-refresh".into())
            .spawn(move || {
                let mut host = shared.host.clone();
                let result =
                    std::panic::catch_unwind(AssertUnwindSafe(|| host.run_script_capture(&path)));
                let result = match result {
                    Ok(result) => result,
                    Err(payload) => Err(format!(
                        "Provider panicked: {}",
                        panic_text(payload.as_ref())
                    )),
                };
                let changed = match &result {
                    Ok(output) => {
                        let mut outputs = shared
                            .inline_outputs
                            .write()
                            .unwrap_or_else(|e| e.into_inner());
                        let outputs = Arc::make_mut(&mut *outputs);
                        if outputs.get(&path) == Some(output) {
                            false
                        } else {
                            outputs.insert(path.clone(), output.clone());
                            true
                        }
                    }
                    Err(_) => {
                        let mut outputs = shared
                            .inline_outputs
                            .write()
                            .unwrap_or_else(|e| e.into_inner());
                        let outputs = Arc::make_mut(&mut *outputs);
                        if outputs.contains_key(&path) {
                            false
                        } else {
                            outputs.insert(path.clone(), "…".to_string());
                            true
                        }
                    }
                };
                if changed {
                    let _ = shared.emit(EngineEvent::InlineOutput {
                        key: path.clone(),
                        output: result.clone(),
                    });
                }
                let manual_waiters = shared
                    .inline_in_flight
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&path)
                    .unwrap_or(0);
                for _ in 0..manual_waiters {
                    match &result {
                        Ok(_) => shared.emit_ui_request(|reply| UiRequest::Toast {
                            message: "Refreshed".to_string(),
                            tone: ToastTone::Info,
                            reply,
                        }),
                        Err(error) => shared.emit_ui_request(|reply| UiRequest::Toast {
                            message: format!("Refresh failed: {error}"),
                            tone: ToastTone::Error,
                            reply,
                        }),
                    }
                }
            });
    }

    fn refresh_all_inline_scripts(self: &Arc<Self>) {
        let scripts = self
            .inline_scripts
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for script in scripts {
            self.spawn_inline_refresh(script.path, false);
        }
    }

    fn dispatch_effects(self: &Arc<Self>, effects: Vec<Effect>, state: &PaletteState) -> ViewModel {
        for effect in effects {
            self.handle_effect(effect, state, None);
        }
        let vm = self.view_model(state);
        self.observe_with_vm(state, vm)
    }

    fn dispatch_effects_mut(
        self: &Arc<Self>,
        effects: Vec<Effect>,
        state: &mut PaletteState,
        preserve_selection_id: Option<ItemId>,
        context: Option<&EffectContext>,
    ) -> ViewModel {
        let mut queue: VecDeque<Effect> = effects.into();
        let mut searched_query: Option<String> = None;
        while let Some(effect) = queue.pop_front() {
            match effect {
                Effect::SearchProviders {
                    request,
                    session: _,
                    query,
                } => {
                    let computation = self.compute_provider_search(&query);
                    #[cfg(test)]
                    self.run_provider_search_hook();
                    let follow_up = state.apply(PaletteAction::CompleteProviderSearch {
                        request,
                        result: computation.result,
                    });
                    let root_query = if state.current_step().is_none()
                        && state.at_mode().at_raw.is_none()
                        && !js_trim(&state.query).is_empty()
                    {
                        Some(state.query.clone())
                    } else {
                        None
                    };
                    let selected_item_id = self.selected_item_id();
                    self.update_search_context(
                        root_query,
                        Arc::clone(&state.provider_commands),
                        selected_item_id,
                        Some(computation.revisions),
                    );
                    self.recheck_provider_refresh();
                    searched_query = Some(query);
                    for effect in follow_up.into_iter().rev() {
                        queue.push_front(effect);
                    }
                }
                other => self.handle_effect(other, state, context),
            }
        }
        let mut vm = self.view_model(state);
        if let Some(anchor) = preserve_selection_id
            && !vm
                .selected_item
                .as_ref()
                .is_some_and(|item| item.id == anchor)
            && let Some(index) = vm.rows.iter().position(|row| row.item.id == anchor)
            && state.selected_index != index
        {
            state.selected_index = index;
            state.view_generation = state.view_generation.wrapping_add(1);
            vm = self.view_model(state);
        }
        if let Some(anchor) = state.selection_anchor.take()
            && let Some(index) = vm.rows.iter().position(|row| row.item.id == anchor)
            && (state.selected_index != index || vm.selected_index != index)
        {
            state.selected_index = index;
            state.view_generation = state.view_generation.wrapping_add(1);
            vm = self.view_model(state);
        }
        let vm = self.observe_with_vm(state, vm);
        if let Some(query) = searched_query {
            self.refresh_after_provider_query(&query);
        }
        vm
    }

    fn observe_state(self: &Arc<Self>, state: &PaletteState) -> ViewModel {
        let vm = self.view_model(state);
        self.observe_with_vm(state, vm)
    }

    fn observe_with_vm(self: &Arc<Self>, state: &PaletteState, vm: ViewModel) -> ViewModel {
        // Drop provider steps that are no longer on the stack.
        {
            let mut steps = self.steps.lock().unwrap_or_else(|e| e.into_inner());
            steps.retain(|instance, _| state.step_instances.contains(instance));
        }
        let root_provider_mode = state.current_step().is_none()
            && state.at_mode().at_raw.is_none()
            && !js_trim(&state.query).is_empty();
        self.update_search_context(
            root_provider_mode.then(|| state.query.clone()),
            Arc::clone(&state.provider_commands),
            vm.selected_item.as_ref().map(|item| item.id.clone()),
            None,
        );
        self.recheck_provider_refresh();
        if vm.selection_needs_reconcile {
            let _ = self.emit_action(PaletteAction::ReconcileSelection {
                visible_len: vm.rows.len(),
            });
        }
        // Highlight lifecycle (first highlight after step mount is skipped).
        let current_instance = state.current_step_instance();
        if let Some(instance) = current_instance {
            let provider_step = self.provider_step(instance);
            let has_highlight = provider_step
                .as_ref()
                .is_some_and(|step| step.capabilities().has_on_highlight);
            let selected = vm.selected_item.as_ref().filter(|_| has_highlight).cloned();
            let mut tracker = self
                .highlight_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if tracker.instance != Some(instance) {
                tracker.instance = Some(instance);
                tracker.ready = false;
                tracker.last_item = None;
            }
            if let Some(item) = selected {
                if !tracker.ready {
                    tracker.ready = true;
                    tracker.last_item = Some(item.id.clone());
                } else if tracker.last_item.as_ref() != Some(&item.id) {
                    tracker.last_item = Some(item.id.clone());
                    drop(tracker);
                    if let Some(step) = provider_step {
                        self.interaction.enqueue_highlight(instance, step, item);
                    }
                }
            }
        } else {
            let mut tracker = self
                .highlight_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.instance = None;
            tracker.ready = false;
            tracker.last_item = None;
        }
        vm
    }

    fn handle_effect(
        self: &Arc<Self>,
        effect: Effect,
        state: &PaletteState,
        context: Option<&EffectContext>,
    ) {
        match effect {
            Effect::HidePalette => {
                self.inline_poller.set_visible(false);
                self.snapshots.set_visible(false);
                self.cancel_snapshot_refreshes();
                self.search_lanes.inline_files.cancel_all();
                self.emit_ui_request(|reply| UiRequest::HidePalette { reply });
            }
            Effect::LoadStepItems {
                request,
                step_id,
                step_instance,
                ..
            } => {
                let Some(step) = self.register_step(&step_id, step_instance) else {
                    let _ = self.emit_action(PaletteAction::CompleteStepLoad {
                        request,
                        result: Err(format!("Step '{}' is unavailable", step_id)),
                    });
                    return;
                };
                let flag = self.request_flag(request, RequestLane::StepLoad);
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-step-load".into())
                    .spawn(move || {
                        if flag.load(Ordering::SeqCst) {
                            shared.finish_request(request, RequestLane::StepLoad);
                            return;
                        }
                        let mut host = shared.host.clone();
                        let result =
                            std::panic::catch_unwind(AssertUnwindSafe(|| step.load(&mut host)));
                        let result = match result {
                            Ok(result) => result,
                            Err(payload) => Err(format!(
                                "Provider panicked: {}",
                                panic_text(payload.as_ref())
                            )),
                        };
                        if !flag.load(Ordering::SeqCst) {
                            let _ = shared
                                .emit_action(PaletteAction::CompleteStepLoad { request, result });
                        }
                        shared.finish_request(request, RequestLane::StepLoad);
                    });
            }
            Effect::LoadFolderItems { request, .. } => {
                let flag = self.request_flag(request, RequestLane::FolderLoad);
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-folder-load".into())
                    .spawn(move || {
                        if flag.load(Ordering::SeqCst) {
                            shared.finish_request(request, RequestLane::FolderLoad);
                            return;
                        }
                        let result = shared.services.files.list_folder();
                        if !flag.load(Ordering::SeqCst) {
                            let _ = shared
                                .emit_action(PaletteAction::CompleteFolderLoad { request, result });
                        }
                        shared.finish_request(request, RequestLane::FolderLoad);
                    });
            }
            Effect::LoadGlobalFiles { request, query, .. } => {
                let flag = self.request_flag(request, RequestLane::GlobalFind);
                let _ = self
                    .search_lanes
                    .global_find
                    .enqueue(crate::search_lane::GlobalFindJob { request, query }, flag);
            }
            Effect::LoadInlineFiles {
                request,
                session,
                query,
                query_revision,
            } => {
                let flag = self.request_flag(request, RequestLane::InlineFiles);
                let _ = self.search_lanes.inline_files.enqueue(
                    crate::search_lane::InlineFileJob {
                        request,
                        session,
                        query,
                        query_revision,
                    },
                    flag,
                );
            }
            Effect::SearchProviders {
                request,
                session: _,
                query,
            } => {
                let computation = self.compute_provider_search(&query);
                let _ = self.emit_action(PaletteAction::CompleteProviderSearch {
                    request,
                    result: computation.result,
                });
                self.refresh_after_provider_query(&query);
            }
            Effect::LoadSliderValue {
                request,
                step_id,
                step_instance,
                ..
            } => {
                let Some(step) = self.provider_step_for(&step_id, step_instance) else {
                    let _ = self.emit_action(PaletteAction::CompleteSliderLoad {
                        request,
                        result: Err(format!("Step '{}' is unavailable", step_id)),
                    });
                    return;
                };
                let flag = self.request_flag(request, RequestLane::SliderLoad);
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-slider-load".into())
                    .spawn(move || {
                        let mut host = shared.host.clone();
                        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                            step.load_slider_value(&mut host)
                        }));
                        let result = match result {
                            Ok(result) => result,
                            Err(payload) => Err(format!(
                                "Provider panicked: {}",
                                panic_text(payload.as_ref())
                            )),
                        };
                        if !flag.load(Ordering::SeqCst) {
                            let _ = shared
                                .emit_action(PaletteAction::CompleteSliderLoad { request, result });
                        }
                        shared.finish_request(request, RequestLane::SliderLoad);
                    });
            }
            Effect::CancelRequest { request, lane } => {
                self.cancel_request(request);
                match lane {
                    RequestLane::GlobalFind => self.search_lanes.global_find.wake(),
                    RequestLane::InlineFiles => self.search_lanes.inline_files.wake(),
                    _ => {}
                }
            }
            Effect::StepExited { step_instance, .. } => {
                let step = self
                    .steps
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&step_instance);
                if let Some(step) = step {
                    self.interaction.enqueue_exit(step_instance, step);
                }
            }
            Effect::SelectStepItem {
                request,
                step_id,
                step_instance,
                item_id,
                ..
            } => {
                let item = state
                    .cached_items(&CacheKey::Step(step_id.clone()))
                    .iter()
                    .find(|item| item.id == item_id)
                    .cloned();
                let Some(step) = self.provider_step_for(&step_id, step_instance) else {
                    let _ = self.emit_action(PaletteAction::CompleteOperation {
                        request,
                        outcome: OperationOutcome::Failed(format!(
                            "Step '{}' is unavailable",
                            step_id
                        )),
                    });
                    return;
                };
                let Some(item) = item else {
                    let _ = self.emit_action(PaletteAction::CompleteOperation {
                        request,
                        outcome: OperationOutcome::Failed("Selected item is unavailable".into()),
                    });
                    return;
                };
                let flag = self.request_flag(request, RequestLane::StepOperation);
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-step-select".into())
                    .spawn(move || {
                        let mut host = shared.host.clone();
                        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                            step.on_select(&item, &mut host)
                        }));
                        let result = match result {
                            Ok(result) => result,
                            Err(payload) => Err(format!(
                                "Provider panicked: {}",
                                panic_text(payload.as_ref())
                            )),
                        };
                        let outcome = match result {
                            Ok(result) => {
                                if matches!(
                                    step.behavior,
                                    commandeer_providers::StepBehavior::DeepLink { .. }
                                ) {
                                    shared.record_use_direct(item.id.as_str());
                                }
                                OperationOutcome::StepResult(shared.step_result_to_core(result))
                            }
                            Err(error) => OperationOutcome::Failed(error),
                        };
                        if !flag.load(Ordering::SeqCst) {
                            let _ = shared
                                .emit_action(PaletteAction::CompleteOperation { request, outcome });
                            shared.refresh_overrides_from_host();
                            shared.refresh_features_from_host();
                        }
                        shared.finish_request(request, RequestLane::StepOperation);
                    });
            }
            Effect::CommitQuery {
                request,
                step_id,
                step_instance,
                query,
                ..
            } => {
                let Some(step) = self.provider_step_for(&step_id, step_instance) else {
                    let _ = self.emit_action(PaletteAction::CompleteOperation {
                        request,
                        outcome: OperationOutcome::Failed(format!(
                            "Step '{}' is unavailable",
                            step_id
                        )),
                    });
                    return;
                };
                let flag = self.request_flag(request, RequestLane::StepOperation);
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-commit-query".into())
                    .spawn(move || {
                        let mut host = shared.host.clone();
                        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                            step.on_commit_query(&query, &mut host)
                        }));
                        let result = match result {
                            Ok(result) => result,
                            Err(payload) => Err(format!(
                                "Provider panicked: {}",
                                panic_text(payload.as_ref())
                            )),
                        };
                        let outcome = match result {
                            Ok(result) => {
                                OperationOutcome::StepResult(shared.step_result_to_core(result))
                            }
                            Err(error) => OperationOutcome::Failed(error),
                        };
                        if !flag.load(Ordering::SeqCst) {
                            let _ = shared
                                .emit_action(PaletteAction::CompleteOperation { request, outcome });
                            shared.refresh_overrides_from_host();
                            shared.refresh_features_from_host();
                        }
                        shared.finish_request(request, RequestLane::StepOperation);
                    });
            }
            Effect::RunCommandAction {
                request,
                command_id,
                ..
            } => {
                let provider_results = context.and_then(EffectContext::provider_results);
                let Some(command) = self.resolve_command_in(command_id.as_str(), provider_results)
                else {
                    let _ = self.emit_action(PaletteAction::CompleteOperation {
                        request,
                        outcome: OperationOutcome::Failed(format!(
                            "Command '{}' is unavailable",
                            command_id
                        )),
                    });
                    return;
                };
                let flag = self.request_flag(request, RequestLane::CommandAction);
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-command-action".into())
                    .spawn(move || {
                        let mut host = shared.host.clone();
                        let result =
                            std::panic::catch_unwind(AssertUnwindSafe(|| match &command.action {
                                Some(action) => execute_action(action, &mut host),
                                None => Err("Command has no action".to_string()),
                            }));
                        let result = match result {
                            Ok(result) => result,
                            Err(payload) => Err(format!(
                                "Provider panicked: {}",
                                panic_text(payload.as_ref())
                            )),
                        };
                        let outcome = match result {
                            Ok(()) => OperationOutcome::Succeeded,
                            Err(error) => OperationOutcome::Failed(error),
                        };
                        if !flag.load(Ordering::SeqCst) {
                            let _ = shared
                                .emit_action(PaletteAction::CompleteOperation { request, outcome });
                            shared.refresh_features_from_host();
                        }
                        shared.finish_request(request, RequestLane::CommandAction);
                    });
            }
            Effect::CreateRootStep { command_id, .. } => {
                let provider_results = context.and_then(EffectContext::provider_results);
                let Some(command) = self.resolve_command_in(command_id.as_str(), provider_results)
                else {
                    return;
                };
                if let Some(factory) = command.root_step.as_ref() {
                    let provider_step = factory.build();
                    let core = self.prepare_step(provider_step);
                    let _ = self.emit_action(PaletteAction::PushStep { step: core });
                }
            }
            Effect::OpenUrl { request, url, .. } => {
                let flag = self.request_flag(request, RequestLane::ExternalAction);
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-open-url".into())
                    .spawn(move || {
                        let mut host = shared.host.clone();
                        let result =
                            std::panic::catch_unwind(AssertUnwindSafe(|| host.open_url(&url)));
                        let result = match result {
                            Ok(result) => result,
                            Err(payload) => Err(format!(
                                "Provider panicked: {}",
                                panic_text(payload.as_ref())
                            )),
                        };
                        let outcome = match result {
                            Ok(()) => OperationOutcome::Succeeded,
                            Err(error) => OperationOutcome::Failed(error),
                        };
                        if !flag.load(Ordering::SeqCst) {
                            let _ = shared
                                .emit_action(PaletteAction::CompleteOperation { request, outcome });
                        }
                        shared.finish_request(request, RequestLane::ExternalAction);
                    });
            }
            Effect::OpenFile {
                request, item_id, ..
            } => {
                let path = state
                    .item_cache
                    .values()
                    .flat_map(|items| items.iter())
                    .find(|item| item.id == item_id)
                    .map(|item| match &item.data {
                        commandeer_core::palette::ItemPayload::Text(path) => path.clone(),
                        _ => item.id.as_str().trim_start_matches("file:").to_string(),
                    })
                    .unwrap_or_else(|| item_id.as_str().trim_start_matches("file:").to_string());
                let flag = self.request_flag(request, RequestLane::ExternalAction);
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-open-file".into())
                    .spawn(move || {
                        let mut host = shared.host.clone();
                        let result =
                            std::panic::catch_unwind(AssertUnwindSafe(|| host.open_path(&path)));
                        let result = match result {
                            Ok(result) => result,
                            Err(payload) => Err(format!(
                                "Provider panicked: {}",
                                panic_text(payload.as_ref())
                            )),
                        };
                        let outcome = match result {
                            Ok(()) => OperationOutcome::Succeeded,
                            Err(error) => OperationOutcome::Failed(error),
                        };
                        if !flag.load(Ordering::SeqCst) {
                            let _ = shared
                                .emit_action(PaletteAction::CompleteOperation { request, outcome });
                        }
                        shared.finish_request(request, RequestLane::ExternalAction);
                    });
            }
            Effect::RefreshInlineOutput { key } => {
                self.spawn_inline_refresh(key, true);
            }
            Effect::CopyText { text } => {
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-copy-text".into())
                    .spawn(move || {
                        let mut host = shared.host.clone();
                        let result =
                            std::panic::catch_unwind(AssertUnwindSafe(|| host.copy_text(&text)));
                        let result = match result {
                            Ok(result) => result,
                            Err(payload) => Err(format!(
                                "Provider panicked: {}",
                                panic_text(payload.as_ref())
                            )),
                        };
                        match result {
                            Ok(()) => {
                                shared.emit_ui_request(|reply| UiRequest::Toast {
                                    message: "Copied to clipboard".to_string(),
                                    tone: ToastTone::Success,
                                    reply,
                                });
                            }
                            Err(error) => {
                                let _ = shared
                                    .emit_action(PaletteAction::SetError { error: Some(error) });
                            }
                        }
                    });
            }
            Effect::RecordUse { item_id } => {
                self.record_use_direct(item_id.as_str());
            }
            Effect::RecordLastCommand { command_id } => {
                self.record_last_command_direct(command_id.as_str());
            }
            Effect::ConfirmationResolved { accepted, .. } => {
                self.host.resolve_pending_confirm(accepted);
            }
            Effect::PersistSuppressedConfirm { key } => {
                self.host.add_suppressed_confirm(&key);
                self.spawn_preference_write("commandeer-pref-confirm", move |preferences| {
                    let _ = preferences.suppress_confirm(&key);
                });
            }
            Effect::InvokeActionHandler {
                selected_item_id,
                action_id,
                menu_path,
            } => {
                let provider_results =
                    match context.and_then(|context| context.provider_results.as_ref()) {
                        Some(results) => Arc::clone(results),
                        None => self.provider_results(),
                    };
                let painted_rows = context.and_then(|context| context.painted_rows.as_ref());
                let pinned_target = context
                    .and_then(|context| context.action_panel_target.as_deref())
                    .cloned();
                let selected = pinned_target.or_else(|| {
                    selected_item_id.as_ref().and_then(|id| {
                        painted_rows
                            .and_then(|rows| {
                                rows.iter()
                                    .find(|row| row.item.id == *id)
                                    .map(|row| row.item.clone())
                            })
                            .or_else(|| {
                                let vm = self.view_model(state);
                                vm.selected_item
                                    .as_ref()
                                    .filter(|item| item.id == *id)
                                    .cloned()
                                    .or_else(|| {
                                        vm.rows
                                            .iter()
                                            .find(|row| row.item.id == *id)
                                            .map(|row| row.item.clone())
                                    })
                                    .or_else(|| {
                                        state
                                            .item_cache
                                            .values()
                                            .flat_map(|items| items.iter())
                                            .find(|item| item.id == *id)
                                            .cloned()
                                    })
                            })
                    })
                });
                let Some(item) = selected else {
                    return;
                };
                let actions = self.core_action_items(&item, &provider_results);
                let Some(action) = find_action(&actions, &menu_path, &action_id).cloned() else {
                    return;
                };
                let current_step_id = state.current_step().map(|step| step.id.clone());
                let current_instance = state.current_step_instance();
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-item-action".into())
                    .spawn(move || {
                        let mut host = shared.host.clone();
                        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                            execute_item_action(&action, &mut host)
                        }));
                        let result = match result {
                            Ok(result) => result,
                            Err(payload) => Err(format!(
                                "Provider panicked: {}",
                                panic_text(payload.as_ref())
                            )),
                        };
                        match result {
                            Ok(flow) => {
                                shared.apply_action_flow(
                                    flow,
                                    &item,
                                    current_step_id,
                                    current_instance,
                                    Some(provider_results),
                                );
                            }
                            Err(error) => {
                                let _ = shared
                                    .emit_action(PaletteAction::SetError { error: Some(error) });
                            }
                        }
                        shared.refresh_overrides_from_host();
                        shared.refresh_features_from_host();
                    });
            }
            Effect::SliderChanged {
                session,
                step_id,
                step_instance,
                value,
            } => {
                if let Some(step) = self.provider_step(step_instance) {
                    self.interaction
                        .enqueue_slider(session, step_id, step_instance, step, value);
                } else {
                    let _ = self.emit(EngineEvent::SliderFailed {
                        session,
                        step_id,
                        step_instance,
                        error: "Slider step is no longer active".to_string(),
                    });
                }
            }
            Effect::ToggleGameMode => {
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-toggle-game-mode".into())
                    .spawn(move || {
                        let features = *shared.features.read().unwrap_or_else(|e| e.into_inner());
                        let next = !features.game_mode;
                        let mut host = shared.host.clone();
                        let result = host.set_feature(FeatureToggle::GameMode, next);
                        if let Err(error) = result {
                            let _ =
                                shared.emit_action(PaletteAction::SetError { error: Some(error) });
                        }
                        shared.refresh_features_from_host();
                    });
            }
            Effect::OpenSettings => {
                if let Some(command) =
                    self.resolve_command(commandeer_core::palette::SETTINGS_COMMAND_ID)
                    && let Some(factory) = command.root_step.as_ref()
                {
                    let core = self.prepare_step(factory.build());
                    let _ = self.emit_action(PaletteAction::PushStep { step: core });
                }
            }
            Effect::OpenVolumeMixer => {
                if let Some(command) =
                    self.resolve_command(commandeer_core::palette::VOLUME_MIXER_COMMAND_ID)
                    && let Some(factory) = command.root_step.as_ref()
                {
                    let core = self.prepare_step(factory.build());
                    let _ = self.emit_action(PaletteAction::PushStep { step: core });
                }
            }
        }
    }

    fn step_result_to_core(&self, result: ProviderStepResult) -> StepResult {
        match result {
            ProviderStepResult::Done => StepResult::Done,
            ProviderStepResult::Stay => StepResult::Stay,
            ProviderStepResult::Pop => StepResult::Pop,
            ProviderStepResult::Push(step) => StepResult::Push(self.prepare_step(step)),
            ProviderStepResult::Replace(step) => StepResult::Replace(self.prepare_step(step)),
        }
    }

    fn apply_action_flow(
        self: &Arc<Self>,
        flow: ActionFlow,
        item: &PaletteItem,
        current_step_id: Option<StepId>,
        current_instance: Option<StepInstanceId>,
        provider_results: Option<Arc<Vec<Arc<ProviderCommand>>>>,
    ) {
        match flow {
            ActionFlow::Stay => {}
            ActionFlow::Close => {
                let _ = self.emit_action(PaletteAction::Reset);
                self.emit_ui_request(|reply| UiRequest::HidePalette { reply });
            }
            ActionFlow::Push(step) => {
                let core = self.prepare_step(*step);
                let _ = self.emit_action(PaletteAction::PushStep { step: core });
            }
            ActionFlow::ActivateCommand => {
                let snapshot = provider_results.as_deref().map(Vec::as_slice);
                let Some(command) = self.resolve_command_in(item.id.as_str(), snapshot) else {
                    return;
                };
                let shared = Arc::clone(self);
                let _ = thread::Builder::new()
                    .name("commandeer-action-activate".into())
                    .spawn(move || {
                        let mut host = shared.host.clone();
                        let result =
                            std::panic::catch_unwind(AssertUnwindSafe(|| match &command.action {
                                Some(action) => execute_action(action, &mut host),
                                None => Err("Command has no action".to_string()),
                            }));
                        let result = match result {
                            Ok(result) => result,
                            Err(payload) => Err(format!(
                                "Provider panicked: {}",
                                panic_text(payload.as_ref())
                            )),
                        };
                        match result {
                            Ok(()) => {
                                if !command.no_close {
                                    let _ = shared.emit_action(PaletteAction::Reset);
                                    shared
                                        .emit_ui_request(|reply| UiRequest::HidePalette { reply });
                                }
                            }
                            Err(error) => {
                                let _ = shared
                                    .emit_action(PaletteAction::SetError { error: Some(error) });
                            }
                        }
                        shared.refresh_overrides_from_host();
                        shared.refresh_features_from_host();
                    });
            }
            ActionFlow::SelectItem => {
                let shared = Arc::clone(self);
                let item = item.clone();
                let _ = thread::Builder::new()
                    .name("commandeer-action-select".into())
                    .spawn(move || {
                        shared.select_item_standalone(
                            item,
                            current_step_id,
                            current_instance,
                            provider_results,
                        );
                    });
            }
        }
    }

    fn select_item_standalone(
        self: &Arc<Self>,
        item: PaletteItem,
        current_step_id: Option<StepId>,
        current_instance: Option<StepInstanceId>,
        provider_results: Option<Arc<Vec<Arc<ProviderCommand>>>>,
    ) {
        let mut host = self.host.clone();
        if let Some(step_id) = current_step_id {
            let Some(instance) = current_instance else {
                return;
            };
            let Some(step) = self.provider_step(instance) else {
                return;
            };
            let result =
                std::panic::catch_unwind(AssertUnwindSafe(|| step.on_select(&item, &mut host)));
            let result = match result {
                Ok(result) => result,
                Err(payload) => Err(format!(
                    "Provider panicked: {}",
                    panic_text(payload.as_ref())
                )),
            };
            match result {
                Ok(result) => {
                    if matches!(
                        step.behavior,
                        commandeer_providers::StepBehavior::DeepLink { .. }
                    ) {
                        self.record_use_direct(item.id.as_str());
                    }
                    let preserve = matches!(
                        &result,
                        ProviderStepResult::Replace(next) if next.id == step_id.as_str()
                    );
                    let action = match result {
                        ProviderStepResult::Done => PaletteAction::Dismiss,
                        ProviderStepResult::Stay => return,
                        ProviderStepResult::Pop => PaletteAction::PopStep,
                        ProviderStepResult::Push(next) => PaletteAction::PushStep {
                            step: self.prepare_step(next),
                        },
                        ProviderStepResult::Replace(next) => PaletteAction::ReplaceStep {
                            step: self.prepare_step(next),
                            preserve_selection: preserve,
                        },
                    };
                    let _ = self.emit_action(action);
                }
                Err(error) => {
                    let _ = self.emit_action(PaletteAction::SetError { error: Some(error) });
                }
            }
            self.refresh_overrides_from_host();
            self.refresh_features_from_host();
            return;
        }

        let id = item.id.as_str().to_owned();
        if id == "calc:result" || id == "time:result" {
            let text = match &item.data {
                commandeer_core::palette::ItemPayload::Text(text) => text.clone(),
                _ => item.label.clone(),
            };
            let _ = host.copy_text(&text);
            self.emit_ui_request(|reply| UiRequest::Toast {
                message: "Copied to clipboard".to_string(),
                tone: ToastTone::Success,
                reply,
            });
            return;
        }
        if id.starts_with("web:") {
            let query = match &item.data {
                commandeer_core::palette::ItemPayload::WebQuery(query)
                | commandeer_core::palette::ItemPayload::Text(query) => query.clone(),
                _ => id.trim_start_matches("web:").to_owned(),
            };
            let url = format!(
                "https://www.google.com/search?q={}",
                commandeer_core::palette::encode_uri_component(&query)
            );
            if let Err(error) = host.open_url(&url) {
                let _ = self.emit_action(PaletteAction::SetError { error: Some(error) });
            } else {
                let _ = self.emit_action(PaletteAction::Dismiss);
            }
            return;
        }
        if id.starts_with("file:") {
            let path = match &item.data {
                commandeer_core::palette::ItemPayload::Text(path) => path.clone(),
                _ => id.trim_start_matches("file:").to_owned(),
            };
            match host.open_path(&path) {
                Ok(()) => {
                    self.record_use_direct(&id);
                    let _ = self.emit_action(PaletteAction::Dismiss);
                }
                Err(error) => {
                    let _ = self.emit_action(PaletteAction::SetError { error: Some(error) });
                }
            }
            return;
        }
        if let Some(key) = item.live_output_key.clone() {
            self.spawn_inline_refresh(key, true);
            return;
        }
        if id.starts_with("fallback:") {
            if let commandeer_core::palette::ItemPayload::Fallback { kind, query } = &item.data {
                match kind {
                    commandeer_core::palette::FallbackKind::Files => {
                        let kind = if id == FALLBACK_SEARCH_FOLDER_ID {
                            RootScopeKind::Folder
                        } else {
                            RootScopeKind::Files
                        };
                        let _ = self.emit_action(PaletteAction::EnterRootScope {
                            kind,
                            query: query.clone(),
                            return_selected_id: Some(item.id.clone()),
                        });
                    }
                    commandeer_core::palette::FallbackKind::Web
                    | commandeer_core::palette::FallbackKind::GitHub => {
                        let url = match kind {
                            commandeer_core::palette::FallbackKind::GitHub => format!(
                                "https://github.com/search?q={}",
                                commandeer_core::palette::encode_uri_component(query)
                            ),
                            _ => format!(
                                "https://www.google.com/search?q={}",
                                commandeer_core::palette::encode_uri_component(query)
                            ),
                        };
                        match host.open_url(&url) {
                            Ok(()) => {
                                self.record_use_direct(&id);
                                let _ = self.emit_action(PaletteAction::Dismiss);
                            }
                            Err(error) => {
                                let _ = self
                                    .emit_action(PaletteAction::SetError { error: Some(error) });
                            }
                        }
                    }
                }
            }
            return;
        }
        let snapshot = provider_results.as_deref().map(Vec::as_slice);
        let Some(command) = self.resolve_command_in(&id, snapshot) else {
            return;
        };
        if let Some(action) = command.action.as_ref() {
            match execute_action(action, &mut host) {
                Ok(()) => {
                    if !command.no_close {
                        let _ = self.emit_action(PaletteAction::Dismiss);
                    }
                }
                Err(error) => {
                    let _ = self.emit_action(PaletteAction::SetError { error: Some(error) });
                }
            }
            return;
        }
        if let Some(factory) = command.root_step.as_ref() {
            let core = self.prepare_step(factory.build());
            let _ = self.emit_action(PaletteAction::PushStep { step: core });
        }
    }

    fn activate_command_hotkey(self: &Arc<Self>, command_id: String) {
        let Some(command) = self.resolve_command(&command_id) else {
            return;
        };
        let shared = Arc::clone(self);
        let _ = thread::Builder::new()
            .name("commandeer-command-hotkey".into())
            .spawn(move || {
                if let Some(action) = command.action.as_ref() {
                    let mut host = shared.host.clone();
                    match execute_action(action, &mut host) {
                        Ok(()) => {
                            shared.record_use_direct(&command.id);
                            if !command.no_close {
                                let _ = shared.emit_action(PaletteAction::Reset);
                                shared.emit_ui_request(|reply| UiRequest::HidePalette { reply });
                            }
                        }
                        Err(error) => {
                            let _ =
                                shared.emit_action(PaletteAction::SetError { error: Some(error) });
                        }
                    }
                    return;
                }
                if let Some(factory) = command.root_step.as_ref() {
                    shared.record_use_direct(&command.id);
                    let core = shared.prepare_step(factory.build());
                    let _ = shared.emit_action(PaletteAction::Reset);
                    let _ = shared.emit_action(PaletteAction::PushStep { step: core });
                }
            });
    }

    fn activate_deep_link(self: &Arc<Self>, command_id: String) {
        let Some(command) = self.resolve_command(&command_id) else {
            return;
        };
        let Some(provider_step) = command.deep_link_step() else {
            return;
        };
        let core = self.prepare_step(provider_step);
        let _ = self.emit_action(PaletteAction::Reset);
        let _ = self.emit_action(PaletteAction::PushStep { step: core });
    }
}
