//! GPUI-independent focus-loss/click-away safety boundaries.
//!
//! The palette and screenshot overlay both hide/cancel on focus loss unless
//! `COMMANDEER_NO_AUTOHIDE` is present (matching the reference's
//! `std::env::var_os(...).is_none()` test: any value, including an empty one,
//! disables auto-hide). A focus-loss event is only actionable when:
//!
//! 1. it belongs to the currently visible show generation,
//! 2. it is for the surface that actually owns focus, and
//! 3. that surface has observed focus for this generation, so a stale or
//!    pre-focus loss during a show transition cannot dismiss the new session.
//!
//! Dismissal is emitted once per generation. The composition root must route
//! the resulting [`DismissRequest`] through its single dismissal path, which
//! settles pending confirmations and clears transient feedback before hiding.

use std::ffi::OsStr;

pub const AUTOHIDE_DIAGNOSTIC_ENV: &str = "COMMANDEER_NO_AUTOHIDE";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoHidePolicy {
    Enabled,
    Disabled,
}

impl AutoHidePolicy {
    /// Match the reference diagnostic variable semantics: presence disables
    /// click-away dismissal.
    pub fn from_env_value(value: Option<&OsStr>) -> Self {
        if value.is_some() {
            Self::Disabled
        } else {
            Self::Enabled
        }
    }

    /// Convenience for the composition root; tests inject the value directly.
    pub fn from_process_env() -> Self {
        Self::from_env_value(std::env::var_os(AUTOHIDE_DIAGNOSTIC_ENV).as_deref())
    }

    pub fn allows_click_away(self) -> bool {
        self == Self::Enabled
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResidentSurface {
    Palette,
    ScreenshotOverlay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DismissalReason {
    ClickAway,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StayReason {
    FocusGained,
    AutoHideDisabled,
    NotVisible,
    StaleGeneration,
    NotFocused,
}

/// A typed request to dismiss one surface/session. The owner must settle
/// pending confirmations as false, clear transient feedback and perform
/// capture cancellation (for the screenshot surface) before hiding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DismissRequest {
    HidePalette {
        generation: u64,
        reason: DismissalReason,
    },
    CancelScreenshot {
        generation: u64,
        reason: DismissalReason,
    },
}

impl DismissRequest {
    pub fn surface(self) -> ResidentSurface {
        match self {
            Self::HidePalette { .. } => ResidentSurface::Palette,
            Self::CancelScreenshot { .. } => ResidentSurface::ScreenshotOverlay,
        }
    }

    pub fn generation(self) -> u64 {
        match self {
            Self::HidePalette { generation, .. } | Self::CancelScreenshot { generation, .. } => {
                generation
            }
        }
    }

    pub fn reason(self) -> DismissalReason {
        match self {
            Self::HidePalette { reason, .. } | Self::CancelScreenshot { reason, .. } => reason,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickAwayDecision {
    Stay(StayReason),
    Dismiss(DismissRequest),
}

/// Per-surface generation/focus tracker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickAwayBoundary {
    surface: ResidentSurface,
    policy: AutoHidePolicy,
    next_generation: u64,
    visible_generation: Option<u64>,
    focused: bool,
    armed: bool,
}

impl ClickAwayBoundary {
    pub fn new(surface: ResidentSurface, policy: AutoHidePolicy) -> Self {
        Self {
            surface,
            policy,
            next_generation: 0,
            visible_generation: None,
            focused: false,
            armed: false,
        }
    }

    pub fn surface(&self) -> ResidentSurface {
        self.surface
    }

    pub fn policy(&self) -> AutoHidePolicy {
        self.policy
    }

    pub fn visible_generation(&self) -> Option<u64> {
        self.visible_generation
    }

    /// Record a new show that has not observed focus yet. Call
    /// [`Self::focus_changed`] with the returned generation on the first focus
    /// gain, or use [`Self::shown_focused`] when focus is synchronous.
    pub fn shown(&mut self) -> u64 {
        self.advance_generation();
        let generation = self.next_generation;
        self.visible_generation = Some(generation);
        self.focused = false;
        self.armed = false;
        generation
    }

    /// Record a new show that is already focused and armed.
    pub fn shown_focused(&mut self) -> u64 {
        self.advance_generation();
        let generation = self.next_generation;
        self.visible_generation = Some(generation);
        self.focused = true;
        self.armed = true;
        generation
    }

    /// Mark the surface hidden/reset, ignoring all focus events for old
    /// generations.
    pub fn hidden(&mut self) {
        self.visible_generation = None;
        self.focused = false;
        self.armed = false;
    }

    /// Feed a focus change event tagged with the show generation that caused
    /// it. A focus loss for the current, previously focused generation emits a
    /// single dismiss request and closes the boundary until the next show.
    pub fn focus_changed(&mut self, generation: u64, focused: bool) -> ClickAwayDecision {
        let Some(visible) = self.visible_generation else {
            return ClickAwayDecision::Stay(StayReason::NotVisible);
        };
        if visible != generation {
            return ClickAwayDecision::Stay(StayReason::StaleGeneration);
        }
        if focused {
            self.focused = true;
            self.armed = true;
            return ClickAwayDecision::Stay(StayReason::FocusGained);
        }

        let was_focused = self.focused;
        self.focused = false;
        if !self.policy.allows_click_away() {
            return ClickAwayDecision::Stay(StayReason::AutoHideDisabled);
        }
        if !was_focused || !self.armed {
            return ClickAwayDecision::Stay(StayReason::NotFocused);
        }

        self.armed = false;
        self.visible_generation = None;
        let request = match self.surface {
            ResidentSurface::Palette => DismissRequest::HidePalette {
                generation,
                reason: DismissalReason::ClickAway,
            },
            ResidentSurface::ScreenshotOverlay => DismissRequest::CancelScreenshot {
                generation,
                reason: DismissalReason::ClickAway,
            },
        };
        ClickAwayDecision::Dismiss(request)
    }

    fn advance_generation(&mut self) {
        self.next_generation = self.next_generation.wrapping_add(1);
        if self.next_generation == 0 {
            self.next_generation = 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_value_semantics_match_reference() {
        assert_eq!(
            AutoHidePolicy::from_env_value(None),
            AutoHidePolicy::Enabled
        );
        assert_eq!(
            AutoHidePolicy::from_env_value(Some(OsStr::new(""))),
            AutoHidePolicy::Disabled
        );
        assert_eq!(
            AutoHidePolicy::from_env_value(Some(OsStr::new("1"))),
            AutoHidePolicy::Disabled
        );
        assert!(AutoHidePolicy::Enabled.allows_click_away());
        assert!(!AutoHidePolicy::Disabled.allows_click_away());
    }

    #[test]
    fn palette_focus_loss_requests_exactly_one_click_away_dismissal() {
        let mut boundary =
            ClickAwayBoundary::new(ResidentSurface::Palette, AutoHidePolicy::Enabled);
        assert_eq!(
            boundary.focus_changed(1, false),
            ClickAwayDecision::Stay(StayReason::NotVisible)
        );
        let generation = boundary.shown_focused();
        assert_eq!(
            boundary.focus_changed(generation, false),
            ClickAwayDecision::Dismiss(DismissRequest::HidePalette {
                generation,
                reason: DismissalReason::ClickAway,
            })
        );
        assert_eq!(boundary.visible_generation(), None);
        assert_eq!(
            boundary.focus_changed(generation, false),
            ClickAwayDecision::Stay(StayReason::NotVisible)
        );
    }

    #[test]
    fn screenshot_focus_loss_requests_cancel_not_palette_hide() {
        let mut boundary =
            ClickAwayBoundary::new(ResidentSurface::ScreenshotOverlay, AutoHidePolicy::Enabled);
        let generation = boundary.shown_focused();
        let request = boundary.focus_changed(generation, false);
        assert_eq!(
            request,
            ClickAwayDecision::Dismiss(DismissRequest::CancelScreenshot {
                generation,
                reason: DismissalReason::ClickAway,
            })
        );
        let ClickAwayDecision::Dismiss(request) = request else {
            panic!("expected dismiss, got {request:?}");
        };
        assert_eq!(request.surface(), ResidentSurface::ScreenshotOverlay);
        assert_eq!(request.generation(), generation);
        assert_eq!(request.reason(), DismissalReason::ClickAway);
    }

    #[test]
    fn disabled_auto_hide_never_dismisses_either_surface() {
        for surface in [ResidentSurface::Palette, ResidentSurface::ScreenshotOverlay] {
            let mut boundary = ClickAwayBoundary::new(surface, AutoHidePolicy::Disabled);
            let generation = boundary.shown_focused();
            assert_eq!(
                boundary.focus_changed(generation, false),
                ClickAwayDecision::Stay(StayReason::AutoHideDisabled)
            );
            assert_eq!(boundary.visible_generation(), Some(generation));
            // Focus was still recorded as lost; the next gain re-arms.
            assert_eq!(
                boundary.focus_changed(generation, true),
                ClickAwayDecision::Stay(StayReason::FocusGained)
            );
            assert_eq!(
                boundary.focus_changed(generation, false),
                ClickAwayDecision::Stay(StayReason::AutoHideDisabled)
            );
        }
    }

    #[test]
    fn pre_focus_and_duplicate_focus_losses_do_not_dismiss() {
        let mut boundary =
            ClickAwayBoundary::new(ResidentSurface::Palette, AutoHidePolicy::Enabled);
        let generation = boundary.shown();
        assert_eq!(
            boundary.focus_changed(generation, false),
            ClickAwayDecision::Stay(StayReason::NotFocused)
        );
        assert_eq!(
            boundary.focus_changed(generation, true),
            ClickAwayDecision::Stay(StayReason::FocusGained)
        );
        assert_eq!(
            boundary.focus_changed(generation, false),
            ClickAwayDecision::Dismiss(DismissRequest::HidePalette {
                generation,
                reason: DismissalReason::ClickAway,
            })
        );
        assert_eq!(
            boundary.focus_changed(generation, false),
            ClickAwayDecision::Stay(StayReason::NotVisible)
        );
    }

    #[test]
    fn duplicate_and_stale_generation_events_are_ignored() {
        let mut boundary =
            ClickAwayBoundary::new(ResidentSurface::Palette, AutoHidePolicy::Enabled);
        let first = boundary.shown_focused();
        boundary.hidden();
        let second = boundary.shown_focused();
        assert_ne!(first, second);
        assert_eq!(
            boundary.focus_changed(first, false),
            ClickAwayDecision::Stay(StayReason::StaleGeneration)
        );
        assert_eq!(boundary.visible_generation(), Some(second));
        assert_eq!(
            boundary.focus_changed(second, false),
            ClickAwayDecision::Dismiss(DismissRequest::HidePalette {
                generation: second,
                reason: DismissalReason::ClickAway,
            })
        );
    }

    #[test]
    fn rearm_after_focus_cycle_uses_new_generation() {
        let mut boundary =
            ClickAwayBoundary::new(ResidentSurface::ScreenshotOverlay, AutoHidePolicy::Enabled);
        let first = boundary.shown_focused();
        assert_eq!(
            boundary.focus_changed(first, true),
            ClickAwayDecision::Stay(StayReason::FocusGained)
        );
        let second = boundary.shown_focused();
        assert!(second > first);
        assert_eq!(
            boundary.focus_changed(second, false),
            ClickAwayDecision::Dismiss(DismissRequest::CancelScreenshot {
                generation: second,
                reason: DismissalReason::ClickAway,
            })
        );
    }
}
