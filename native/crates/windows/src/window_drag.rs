//! Alt-drag window management — hold Alt and drag anywhere in a window to move
//! it, hold Alt and right-drag to resize it. This mirrors Hyprland's
//! `movewindow` / `resizewindow` mouse binds, applied to *any* window
//! system-wide.
//!
//! Windows: a low-level mouse hook (`WH_MOUSE_LL`) on a dedicated message-pump
//! thread watches for Alt + mouse button and swallows only the button events;
//! a separate mover thread polls the real cursor with `GetCursorPos` at ~200 Hz
//! and repositions the window with `SetWindowPos` (same architecture as
//! AltSnap/AltDrag). Mouse-move events are NEVER swallowed: an LL hook runs
//! *before* the system applies the input, so returning nonzero for a
//! WM_MOUSEMOVE discards it and the on-screen cursor does not move at all.
//! With relative (real-mouse) input every hardware packet is a delta applied
//! to the *current* cursor position — swallow the moves and that position never
//! advances, so each reported `pt` is just grab-point + one packet's delta
//! (±a few px) and snaps back to the grab point the instant the hand stops.
//! The modifier state is sampled with `GetAsyncKeyState`.
//!
//! The gesture is edge-aware like Hyprland: for a resize, the window is divided
//! into a 2×2 grid and the cursor's starting cell picks which edge(s) move
//! (there is no dead center).

/// Enable/disable Alt-drag window management. The frontend persists the choice
/// separately (`config.window_drag`); this call only starts/stops the OS hook.
pub fn set_window_drag(enabled: bool) -> Result<(), String> {
    if enabled {
        win::enable()
    } else {
        win::disable()
    }
}

/// Start the hook at launch when the user left the feature enabled. Best-effort:
/// a failure is logged, not fatal. The host passes the persisted
/// `config.window_drag.unwrap_or(false)` value.
pub fn apply_from_config(enabled: bool) {
    if enabled {
        if let Err(e) = win::enable() {
            eprintln!("window_drag: enable at startup failed: {e}");
        }
    }
}

// Windows is split by concern: win.rs (hook + drag lifecycle), win/snap.rs
// (snap/tiling geometry), win/hover.rs (hover overlay), win/mover.rs (mover
// thread).
mod win;
