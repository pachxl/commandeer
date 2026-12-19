import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { openPath as tauriOpenPath, openUrl as tauriOpenUrl } from '@tauri-apps/plugin-opener'
import type { FileSource } from './appEvents'
import type { AppConfig } from '../types'

export interface ScriptArgument {
  index: number
  arg_type: string
  placeholder: string | null
  optional: boolean
  data: [string, string][]
}

export interface ScriptMetadata {
  title: string | null
  description: string | null
  icon_name: string | null
  icon_name_dark: string | null
  mode: string | null
  keywords: string[]
  needs_confirmation: boolean
  author: string | null
  package_name: string | null
  current_directory_path: string | null
  refresh_seconds: number | null
  arguments: ScriptArgument[]
}

export interface ScriptInfo {
  name: string
  path: string
  ext: string
  icon: string | null
  folder: string | null
  is_folder: boolean
  metadata: ScriptMetadata | null
}

export const readConfig = () => invoke<AppConfig>('read_config')

// All callers rewrite the same config file. Keep one process-wide queue so a
// slower earlier invoke can never land after a newer settings change.
let configWriteTail: Promise<void> = Promise.resolve()
export const writeConfig = (config: AppConfig) => {
  const snapshot: AppConfig = {
    ...config,
    search_paths: config.search_paths ? [...config.search_paths] : undefined,
  }
  const write = configWriteTail.then(() => invoke<void>('write_config', { config: snapshot }))
  // A rejected write is still returned to its caller, but must not poison the
  // queue and prevent later settings from being persisted.
  configWriteTail = write.catch(() => {})
  return write
}

export const listScripts = (scriptsDir: string) => invoke<ScriptInfo[]>('list_scripts', { scriptsDir })

export const runScript = (path: string) => invoke<void>('run_script', { path })

// Run a script and capture its first line of stdout. Used by inline scripts
// (@vicinae.mode inline) whose output becomes a live-refreshing palette row.
// Errors (non-capturable file type, timeout >10s, no output) surface as
// rejections — the frontend shows "…" until a refresh succeeds.
export const runScriptCapture = (path: string) => invoke<string>('run_script_capture', { path })

export const setGameMode = (enabled: boolean) => invoke<void>('set_game_mode', { enabled })

export interface ClaudeLimit {
  kind: string // 'session' | 'weekly_all' | 'weekly_scoped'
  percent: number
  severity: string // 'normal' | 'warning' | ...
  resets_at: string
  scope: { model?: { display_name?: string | null } | null } | null
}

export interface ClaudeUsageData {
  limits?: ClaudeLimit[]
}

export const claudeUsage = () => invoke<ClaudeUsageData>('claude_usage')

export interface CodexRateLimitWindow {
  used_percent: number
  limit_window_seconds?: number | null
  reset_at?: number | null
}

export interface CodexRateLimit {
  allowed: boolean
  limit_reached: boolean
  primary_window?: CodexRateLimitWindow | null
  secondary_window?: CodexRateLimitWindow | null
}

export interface CodexAdditionalRateLimit {
  limit_name: string
  metered_feature: string
  rate_limit: CodexRateLimit
}

export interface CodexUsageData {
  plan_type?: string | null
  rate_limit?: CodexRateLimit | null
  additional_rate_limits: CodexAdditionalRateLimit[]
  credits?: {
    has_credits: boolean
    unlimited: boolean
    balance?: string | null
  } | null
}

export const codexUsage = () => invoke<CodexUsageData>('codex_usage')

export interface AntigravityLimit {
  id: string
  /** `5h` or `weekly`, as reported by `agy usage`. */
  window: string
  percent_used: number
  /** RFC 3339; empty when the bucket has no usage yet. */
  resets_at: string
}

export interface AntigravityGroup {
  name: string
  models: string
  limits: AntigravityLimit[]
}

export interface AntigravityUsageData {
  groups: AntigravityGroup[]
}

export const antigravityUsage = () => invoke<AntigravityUsageData>('antigravity_usage')

export const openUrl = (url: string) => tauriOpenUrl(url)

export const openPath = (path: string) => tauriOpenPath(path)

/** Reveal a file/folder selected in Finder / File Explorer / the Linux file manager. */
export const revealPath = (path: string) => invoke<void>('reveal_path', { path })

export const dataDir = () => invoke<string>('data_dir')

export interface Quicklink {
  id: string
  name: string
  url: string
  icon: string | null
}

export const readQuicklinks = () => invoke<Quicklink[]>('read_quicklinks')

export const writeQuicklinks = (quicklinks: Quicklink[]) => invoke<void>('write_quicklinks', { quicklinks })

export interface Note {
  id: string
  title: string
  content: string
}

export const readNotes = () => invoke<Note[]>('read_notes')

export const writeNotes = (notes: Note[]) => invoke<void>('write_notes', { notes })

export interface Bookmark {
  name: string
  url: string
  browser: string
}

export const onCommandSourcesChanged = (callback: (source: FileSource | 'all') => void) =>
  listen<FileSource | 'all'>('command-source-changed', event => callback(event.payload))

export const watchCommandSources = () => invoke<boolean>('watch_command_sources')

export const listBookmarks = () => invoke<Bookmark[]>('list_bookmarks')

export interface ClipboardItem {
  id: string
  text: string
  copied_at: string
}

export const readClipboardHistory = () => invoke<ClipboardItem[]>('read_clipboard_history')

export const clearClipboardHistory = () => invoke<void>('clear_clipboard_history')

export const writeClipboardText = (text: string) => invoke<void>('write_clipboard_text', { text })

// Daily-cached FX rates for calculator currency conversions. Refreshes at most
// once per day on the Rust side and serves a stale cache when offline.
export const getRates = () => invoke<import('./math').CurrencyRates>('get_rates')

// Per-command user overrides (alias, pinned, hotkey), keyed by command id
export interface CommandOverride {
  alias?: string
  pinned?: boolean
  hotkey?: string
  showAtRoot?: boolean
}

export const readOverrides = () => invoke<Record<string, CommandOverride>>('read_overrides')

export const writeOverrides = (overrides: Record<string, CommandOverride>) =>
  invoke<void>('write_overrides', { overrides })

// Configurable global hotkeys (base + game mode) and per-command shortcuts
export const setGlobalHotkey = (hotkey: string, gameHotkey: string | null, gameMode: boolean) =>
  invoke<void>('set_global_hotkey', { update: { hotkey, game_hotkey: gameHotkey }, gameMode })

// Global hotkey that starts the region screenshot (Windows/macOS; default 'Insert'
// on Windows, none on macOS because PrintScreen keys don't exist). Rejects (throws)
// if the binding string doesn't parse.
export const setScreenshotHotkey = (hotkey: string) => invoke<void>('set_screenshot_hotkey', { hotkey })

// Alt-drag window management (Windows/macOS): hold Alt to move any window, Alt +
// right-drag to resize. Enabling just starts the OS hook; the frontend persists
// the preference in config.window_drag. Rejects (throws) if the hook can't start
// (e.g. macOS Accessibility permission not granted).
export const setWindowDrag = (enabled: boolean) => invoke<void>('set_window_drag', { enabled })

export interface PermissionStatus {
  supported: boolean
  screen_recording: boolean | null
  accessibility: boolean | null
}

export const getPermissionStatus = () => invoke<PermissionStatus>('permission_status')

export type MacPermission = 'screen-recording' | 'accessibility' | 'automation'

export const openPermissionSettings = (permission: MacPermission) =>
  invoke<void>('open_permission_settings', { permission })

// Windows-only replacement for Alt+Tab that filters candidates to the monitor
// under the mouse cursor. The frontend persists the preference only after
// this command successfully starts/stops the native hook service.
export const setPerMonitorAltTab = (enabled: boolean) => invoke<void>('set_per_monitor_alt_tab', { enabled })

export interface AltTabTheme {
  background: [number, number, number]
  card: [number, number, number]
  selected: [number, number, number]
  border: [number, number, number]
  text: [number, number, number]
  accent: [number, number, number]
  dark: boolean
}

/** Keep the native Windows switcher synchronized with the active CSS theme. */
export const setAltTabTheme = (theme: AltTabTheme) => invoke<void>('set_alt_tab_theme', { theme })

export const setCommandHotkey = (commandId: string, hotkey: string | null) =>
  invoke<void>('set_command_hotkey', { commandId, hotkey })

// Wayland-only: change the layer-shell size request in place (client setSize is
// ignored by cosmic-comp; see CLAUDE.md "Window sizing/positioning").
export const resizePalette = (height: number, width?: number) => invoke<void>('resize_palette', { height, width })

// macOS Onix: resize the native borderless window with its top edge fixed so
// the compact search lens physically grows into the panel instead of popping
// to a full transparent host around a CSS-only reveal.
export const resizePaletteWindow = (width: number, height: number, animated: boolean) =>
  invoke<void>('resize_palette_window', { width, height, animated, window: getCurrentWindow() })

// Re-center the palette on its current monitor after a width change (Rust reads
// the live window size, so no frontend DPI/position races).
export const recenterPalette = () => invoke<void>('recenter_palette')

// Keep the platform-native backing material and corner geometry synchronized
// with Onix's compact-search / expanded-panel states. macOS 26 uses genuine
// Liquid Glass, Windows clips its Acrylic substrate, and Linux is a native no-op.
export const setPaletteSurface = (style: string | undefined, expanded: boolean, scale: number) =>
  invoke<void>('set_palette_surface', {
    style: style ?? 'Default',
    expanded,
    scale,
    window: getCurrentWindow(),
  })

export const setAutostart = (enabled: boolean) => invoke<void>('set_autostart', { enabled })

export const setDarkMode = (enabled: boolean) => invoke<void>('set_dark_mode', { enabled })

export const getAutostart = () => invoke<boolean>('get_autostart')

// A registered per-command global shortcut fired; payload is the command id.
// This is a trusted direct-execution path and deliberately stays separate from
// external deep-link navigation.
export const onCommandHotkey = (callback: (commandId: string) => void) =>
  listen<string>('command-hotkey', event => callback(event.payload))

// An external commandeer://command/<id> URI requested navigation to a command.
// The palette must show/select it or open its root step, never invoke its action.
export const onCommandDeepLink = (callback: (commandId: string) => void) =>
  listen<string>('command-deep-link', event => callback(event.payload))

// Region screenshot (Lightshot-style). start → Rust freezes the screen and
// emits screenshot-frame to the overlay window; the overlay reports the
// selected region (in frame-image pixels) via finish, or cancels.
export interface ScreenshotFrame {
  path: string
  width: number
  height: number
}

export interface ScreenshotRegion {
  x: number
  y: number
  w: number
  h: number
}

// A freehand red marker stroke painted in the overlay's annotate stage. All
// values are frame-image pixels; points is the [x, y] polyline the mouse
// traced, stroke the line width. Rust burns these into the cropped image on
// finish.
export interface StrokeAnnotation {
  points: [number, number][]
  stroke: number
}

export const startScreenshot = (delayMs?: number) => invoke<void>('start_screenshot', { delayMs: delayMs ?? null })

export const showScreenshotOverlay = () => invoke<void>('show_screenshot_overlay')

export const revealScreenshotOverlay = () => invoke<void>('reveal_screenshot_overlay')

// copyColor (an '#RRGGBB' string from pickFrameColor) switches the clipboard
// side of finishing: the color text is copied instead of the image. The
// cropped PNG is saved to Pictures/Screenshots either way.
export const finishScreenshot = (region: ScreenshotRegion, annotations: StrokeAnnotation[], copyColor?: string) =>
  invoke<string>('finish_screenshot', { region, annotations, copyColor: copyColor ?? null })

// Sample one pixel of the frozen frame (frame-image px) as '#RRGGBB' — the
// raw capture, unaffected by the overlay's veil or annotation strokes. Backs
// the Alt color-pick tooltip in the annotate stage.
export const pickFrameColor = (x: number, y: number) => invoke<string>('pick_frame_color', { x, y })

export const cancelScreenshot = () => invoke<void>('cancel_screenshot')

// Linux only: hide the overlay window after the webview has painted a cleared
// (transparent) frame — the composite WebKitGTK replays at the next map then
// shows nothing instead of the previous capture.
export const hideScreenshotOverlay = () => invoke<void>('hide_screenshot_overlay')

export const onScreenshotFrame = (callback: (frame: ScreenshotFrame) => void) =>
  listen<ScreenshotFrame>('screenshot-frame', event => callback(event.payload))

// Linux only: Rust asks the visible overlay to clear itself before a
// re-triggered capture (it then hides via hideScreenshotOverlay).
export const onScreenshotClear = (callback: () => void) => listen<void>('screenshot-clear', () => callback())

// Resolves to true when the paste keystroke was delivered to the previous
// window; false means copy-only (Linux without an input synthesizer) and the
// caller should tell the user to press Ctrl+V themselves.
export const pasteToPrevious = (text: string) => invoke<boolean>('paste_to_previous', { text })

export interface SystemStats {
  cpu: number
  mem_used: number
  mem_total: number
  mem_percent: number
  gpu: number | null
}

export const systemStats = () => invoke<SystemStats>('system_stats')

export interface FileEntry {
  name: string
  path: string
  rel: string
  is_dir: boolean
}

// Folder open in the Explorer window focused before the palette was shown
export const explorerLocation = () => invoke<string | null>('explorer_location')

export const listFilesRecursive = (path: string, max: number) =>
  invoke<FileEntry[]>('list_files_recursive', { path, max })

// Global file search: FTS5 index → Everything → walkdir fallback (Rust side)
export interface FileResult {
  name: string
  path: string
  icon: string | null
}

export const searchFiles = (query: string, paths: string[]) => invoke<FileResult[]>('search_files', { query, paths })

export interface FileInfo {
  size: number
  modified: string | null
  is_dir: boolean
  thumbnail: string | null
}

export const fileInfo = (path: string) => invoke<FileInfo>('file_info', { path })

// Shell icon for a path as a PNG data URL; cached per extension on both sides
export const pathIcon = (path: string) => invoke<string | null>('path_icon', { path })

// Plain-text preview of a file (first 32 KB / 80 lines); binary files error out
export const readTextPreview = (path: string) => invoke<string>('read_text_preview', { path })

// Installed applications (shell AppsFolder: win32 + UWP/Store), or Start-Menu
// shortcut paths when COM enumeration is unavailable
export interface AppInfo {
  name: string
  path: string
}

export const listApps = () => invoke<AppInfo[]>('list_apps')

// Subset of installed-app `path`s (same identity as list_apps) whose process is
// currently running — powers the running-app indicator dot in the root list.
export const runningAppPaths = () => invoke<string[]>('running_app_paths')

export const runApp = (path: string) => invoke<void>('run_app', { path })

export interface ProcessInfo {
  pid: number
  name: string
  memory_bytes: number
  exe_path: string | null
}

export const listProcesses = () => invoke<ProcessInfo[]>('list_processes')

export const killProcess = (pid: number) => invoke<void>('kill_process', { pid })

// System power/session actions, dispatched as direct Win32 calls (no shell)
export type SystemActionId = 'lock' | 'sleep' | 'hibernate' | 'shutdown' | 'restart' | 'logout' | 'empty-trash'

export const systemAction = (action: SystemActionId) => invoke<void>('system_action', { action })

// An active audio output device; id is the endpoint id the volume calls take
export interface AudioDevice {
  id: string
  name: string
  is_default: boolean
}

export const listAudioDevices = () => invoke<AudioDevice[]>('list_audio_devices')

// Master volume of a device (omit for the default output), as a 0.0–1.0 scalar
export const getVolume = (device?: string) => invoke<number>('get_volume', { device: device ?? null })

export const setVolume = (level: number, device?: string) =>
  invoke<void>('set_volume', { level, device: device ?? null })

// Atomically flips a device's mute and returns the new state
export const toggleMute = (device?: string) => invoke<boolean>('toggle_mute', { device: device ?? null })

export interface AudioSession {
  id: string
  name: string
  volume: number
  muted: boolean
  active: boolean
  pid: number
  exe_path: string | null
}

export const listAudioSessions = () => invoke<AudioSession[]>('list_audio_sessions')

export const setAudioSessionVolume = (id: string, level: number) =>
  invoke<void>('set_audio_session_volume', { id, level })

export const toggleAudioSessionMute = (id: string) => invoke<boolean>('toggle_audio_session_mute', { id })

// Monitor input switching over DDC/CI (Windows; MCCS VCP 0x60). Only monitors
// that advertise input select are listed, so this is empty for most setups.
export interface MonitorInput {
  value: number
  label: string
}

export interface MonitorInputs {
  id: string
  name: string
  // Desk position from the Windows layout, e.g. "Main · Left" or "Right"
  position: string
  current: number | null
  inputs: MonitorInput[]
}

// Last probe result, no DDC traffic (current is always null); cheap enough for
// root command assembly. Triggers a background re-probe when stale.
export const cachedMonitorInputs = () => invoke<MonitorInputs[]>('cached_monitor_inputs')

// Fresh listing including each monitor's current input (slower: talks DDC/CI)
export const listMonitorInputs = () => invoke<MonitorInputs[]>('list_monitor_inputs')

export const setMonitorInput = (id: string, value: number) => invoke<void>('set_monitor_input', { id, value })

export interface Theme {
  name: string
  variables: Record<string, string>
}

export const readThemes = () => invoke<Theme[]>('read_themes')

export const IS_LINUX = typeof navigator !== 'undefined' && navigator.userAgent.includes('Linux')
export const IS_MAC = typeof navigator !== 'undefined' && navigator.userAgent.includes('Mac')
export const IS_WINDOWS = typeof navigator !== 'undefined' && navigator.userAgent.includes('Windows')

// Runtime environment facts from the backend (Wayland vs X11 can't be sniffed
// from the user agent). Fetched once and cached for the session.
export interface EnvInfo {
  os: string
  wayland: boolean
  desktop: string
  home: string
}

let envInfoPromise: Promise<EnvInfo> | null = null
export const envInfo = () => (envInfoPromise ??= invoke<EnvInfo>('env_info'))

export const setWindowTransparency = (transparency: number) => {
  if (IS_LINUX) {
    // Wayland/cosmic-comp has no whole-window alpha (and GTK3 toplevel opacity
    // is a no-op there). The window background is already fully transparent,
    // so fading the webview root is visually equivalent to the Windows
    // layered-window alpha. macOS instead sets the native NSWindow alphaValue
    // (see set_window_transparency in commands/window.rs).
    const t = Math.min(1, Math.max(0, transparency))
    document.documentElement.style.opacity = String(1 - t)
    return Promise.resolve()
  }
  const win = getCurrentWindow()
  return invoke<void>('set_window_transparency', { transparency, window: win })
}
