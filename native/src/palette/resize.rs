//! Pure resize controller for the palette window.
//!
//! No GPUI or Win32 types live here: callers pass a monotonic time and execute
//! the returned decision through [`NativeResize`]. Growth, width changes,
//! scale/DPI changes, explicit layout changes (step or panel visibility) and
//! initial show apply immediately. Typing-driven shrink waits for one hold
//! window; an unchanged pending shrink keeps its original deadline and changed
//! shrink targets keep the same bounded deadline.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct LogicalSize {
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct PhysicalSize {
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct PhysicalBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub monitor: isize,
}

impl PhysicalBounds {
    fn size(self) -> PhysicalSize {
        PhysicalSize {
            width: self.width,
            height: self.height,
        }
    }
}

impl LogicalSize {
    pub(crate) fn physical(self, dpi: u32) -> PhysicalSize {
        PhysicalSize {
            width: logical_to_physical(self.width, dpi),
            height: logical_to_physical(self.height, dpi),
        }
    }
}

/// Round a logical measurement to physical pixels the same way the window
/// adapter does at `dpi` (96 = 100%).
pub(crate) fn logical_to_physical(logical: i32, dpi: u32) -> i32 {
    let dpi = i64::from(dpi.max(96));
    let logical = i64::from(logical.max(1));
    ((logical * dpi + 48) / 96) as i32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResizeToken {
    pub session: u64,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResizeDecision {
    ApplyNow(PhysicalSize),
    WaitUntil {
        deadline: Instant,
        token: ResizeToken,
    },
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResizeOutcome {
    Applied(PhysicalBounds),
    Unchanged,
    Failed,
}

pub(crate) trait NativeResize {
    fn resize(&mut self, target: PhysicalSize) -> ResizeOutcome;
}

/// In-process adapter for tests and headless windows. It models an applied
/// window without touching Win32.
pub(crate) struct VirtualResize {
    bounds: PhysicalBounds,
    known: bool,
}

impl VirtualResize {
    pub(crate) fn new() -> Self {
        Self {
            bounds: PhysicalBounds::default(),
            known: false,
        }
    }
}

impl NativeResize for VirtualResize {
    fn resize(&mut self, target: PhysicalSize) -> ResizeOutcome {
        if self.known
            && self.bounds.width == target.width
            && (self.bounds.height - target.height).abs() < 2
        {
            return ResizeOutcome::Unchanged;
        }
        self.bounds.width = target.width;
        self.bounds.height = target.height;
        self.known = true;
        ResizeOutcome::Applied(self.bounds)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    Hold,
    Retry,
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    target: PhysicalSize,
    deadline: Instant,
    token: ResizeToken,
    kind: PendingKind,
}

/// A target the OS clamped to a different physical size. Do not retry it until
/// the target, DPI, monitor, or actual bounds change.
#[derive(Clone, Copy, Debug)]
struct Adjusted {
    requested: PhysicalSize,
    delivered: PhysicalSize,
    dpi: u32,
    monitor: isize,
}

#[derive(Clone, Copy, Debug)]
struct FailedTarget {
    target: PhysicalSize,
    dpi: u32,
    monitor: isize,
    attempts: u32,
}

const MAX_WRITE_ATTEMPTS: u32 = 3;

pub(crate) struct ResizeController {
    hold: Duration,
    desired_logical: LogicalSize,
    dpi: u32,
    confirmed: PhysicalBounds,
    confirmed_known: bool,
    pending: Option<Pending>,
    adjusted: Option<Adjusted>,
    failed: Option<FailedTarget>,
    visible: bool,
    session: u64,
    generation: u64,
}

impl ResizeController {
    pub(crate) fn new(hold: Duration) -> Self {
        Self {
            hold,
            desired_logical: LogicalSize::default(),
            dpi: 96,
            confirmed: PhysicalBounds::default(),
            confirmed_known: false,
            pending: None,
            adjusted: None,
            failed: None,
            visible: false,
            session: 1,
            generation: 0,
        }
    }

    pub(crate) fn dpi(&self) -> u32 {
        self.dpi
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.visible
    }

    pub(crate) fn desired_logical(&self) -> LogicalSize {
        self.desired_logical
    }

    pub(crate) fn confirmed_bounds(&self) -> Option<PhysicalBounds> {
        self.confirmed_known.then_some(self.confirmed)
    }

    #[cfg(test)]
    pub(crate) fn is_holding(&self) -> bool {
        self.pending.is_some_and(|pending| {
            self.confirmed_known
                && pending.target.width == self.confirmed.width
                && pending.target.height + 1 < self.confirmed.height
        })
    }

    pub(crate) fn token_is_current(&self, token: ResizeToken) -> bool {
        self.visible && token.session == self.session && token.generation == self.generation
    }

    fn physical_target(&self) -> PhysicalSize {
        self.desired_logical.physical(self.dpi)
    }

    fn is_growth(&self, target: PhysicalSize) -> bool {
        !self.confirmed_known
            || target.width != self.confirmed.width
            || target.height > self.confirmed.height
    }

    fn needs_write(&self, target: PhysicalSize) -> bool {
        if !self.confirmed_known {
            return true;
        }
        target.width != self.confirmed.width || (target.height - self.confirmed.height).abs() >= 2
    }

    fn monitor(&self) -> isize {
        if self.confirmed_known {
            self.confirmed.monitor
        } else {
            0
        }
    }

    fn is_adjusted_to(&self, target: PhysicalSize) -> bool {
        let Some(adjusted) = self.adjusted else {
            return false;
        };
        self.confirmed_known
            && adjusted.requested == target
            && adjusted.dpi == self.dpi
            && adjusted.monitor == self.confirmed.monitor
            && adjusted.delivered == self.confirmed.size()
    }

    fn is_exhausted_for(&self, target: PhysicalSize) -> bool {
        let Some(failed) = self.failed else {
            return false;
        };
        failed.target == target
            && failed.dpi == self.dpi
            && failed.monitor == self.monitor()
            && failed.attempts >= MAX_WRITE_ATTEMPTS
    }

    fn cancel_pending(&mut self) {
        if self.pending.take().is_some() {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    fn schedule_pending(
        &mut self,
        target: PhysicalSize,
        deadline: Instant,
        kind: PendingKind,
    ) -> ResizeDecision {
        self.generation = self.generation.wrapping_add(1);
        let token = ResizeToken {
            session: self.session,
            generation: self.generation,
        };
        self.pending = Some(Pending {
            target,
            deadline,
            token,
            kind,
        });
        ResizeDecision::WaitUntil { deadline, token }
    }

    fn reconcile(&mut self, immediate: bool, now: Instant) -> ResizeDecision {
        let target = self.physical_target();
        if !self.needs_write(target) {
            self.cancel_pending();
            return ResizeDecision::Nothing;
        }
        if self.is_adjusted_to(target) || self.is_exhausted_for(target) {
            self.cancel_pending();
            return ResizeDecision::Nothing;
        }
        if immediate {
            self.cancel_pending();
            return ResizeDecision::ApplyNow(target);
        }
        let growth = self.is_growth(target);
        if let Some(pending) = self.pending.as_mut() {
            if pending.target == target {
                if pending.kind == PendingKind::Hold && growth {
                    self.cancel_pending();
                    return ResizeDecision::ApplyNow(target);
                }
                if pending.deadline <= now {
                    return ResizeDecision::ApplyNow(target);
                }
                return ResizeDecision::WaitUntil {
                    deadline: pending.deadline,
                    token: pending.token,
                };
            }
            if growth {
                self.cancel_pending();
                return ResizeDecision::ApplyNow(target);
            }
            pending.target = target;
            let deadline = pending.deadline;
            let token = pending.token;
            if deadline <= now {
                return ResizeDecision::ApplyNow(target);
            }
            return ResizeDecision::WaitUntil { deadline, token };
        }
        if growth {
            return ResizeDecision::ApplyNow(target);
        }
        let deadline = now + self.hold;
        self.schedule_pending(target, deadline, PendingKind::Hold)
    }

    pub(crate) fn set_target(&mut self, target: LogicalSize, now: Instant) -> ResizeDecision {
        self.desired_logical = target;
        if !self.visible {
            self.cancel_pending();
            return ResizeDecision::Nothing;
        }
        self.reconcile(false, now)
    }

    pub(crate) fn layout_changed(&mut self, target: LogicalSize, now: Instant) -> ResizeDecision {
        self.desired_logical = target;
        if !self.visible {
            self.cancel_pending();
            return ResizeDecision::Nothing;
        }
        self.reconcile(true, now)
    }

    pub(crate) fn scale_dpi_changed(
        &mut self,
        target: LogicalSize,
        dpi: u32,
        now: Instant,
    ) -> ResizeDecision {
        self.desired_logical = target;
        if dpi != 0 {
            self.dpi = dpi;
        }
        if !self.visible {
            self.cancel_pending();
            return ResizeDecision::Nothing;
        }
        self.reconcile(true, now)
    }

    pub(crate) fn shown(
        &mut self,
        bounds: Option<PhysicalBounds>,
        dpi: u32,
        now: Instant,
    ) -> ResizeDecision {
        self.visible = true;
        if dpi != 0 {
            self.dpi = dpi;
        }
        if let Some(bounds) = bounds {
            self.confirmed = bounds;
            self.confirmed_known = true;
        }
        self.cancel_pending();
        self.reconcile(true, now)
    }

    pub(crate) fn hidden(&mut self) -> ResizeDecision {
        self.visible = false;
        self.session = self.session.wrapping_add(1);
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
        ResizeDecision::Nothing
    }

    pub(crate) fn external_resize(
        &mut self,
        bounds: PhysicalBounds,
        dpi: u32,
        now: Instant,
    ) -> ResizeDecision {
        let dpi_changed = dpi != 0 && dpi != self.dpi;
        if dpi_changed {
            self.dpi = dpi;
        }
        if let Some(adjusted) = self.adjusted
            && (dpi_changed
                || bounds.monitor != adjusted.monitor
                || bounds.size() != adjusted.delivered)
        {
            self.adjusted = None;
        }
        if let Some(failed) = self.failed
            && (dpi_changed || bounds.monitor != failed.monitor)
        {
            self.failed = None;
        }
        self.confirmed = bounds;
        self.confirmed_known = true;
        if !self.visible {
            self.cancel_pending();
            return ResizeDecision::Nothing;
        }
        if dpi_changed {
            self.cancel_pending();
            return self.reconcile(true, now);
        }
        self.reconcile(false, now)
    }

    pub(crate) fn deadline_reached(&mut self, token: ResizeToken, now: Instant) -> ResizeDecision {
        if !self.token_is_current(token) {
            return ResizeDecision::Nothing;
        }
        let Some(pending) = self.pending else {
            return ResizeDecision::Nothing;
        };
        if now < pending.deadline {
            return ResizeDecision::WaitUntil {
                deadline: pending.deadline,
                token: pending.token,
            };
        }
        if !self.needs_write(pending.target) {
            self.cancel_pending();
            return ResizeDecision::Nothing;
        }
        ResizeDecision::ApplyNow(pending.target)
    }

    pub(crate) fn apply_result(
        &mut self,
        target: PhysicalSize,
        outcome: ResizeOutcome,
        now: Instant,
    ) -> ResizeDecision {
        match outcome {
            ResizeOutcome::Applied(bounds) => {
                let delivered = bounds.size();
                self.confirmed = bounds;
                self.confirmed_known = true;
                self.failed = None;
                self.adjusted = (delivered != target).then_some(Adjusted {
                    requested: target,
                    delivered,
                    dpi: self.dpi,
                    monitor: bounds.monitor,
                });
                self.cancel_pending();
                ResizeDecision::Nothing
            }
            ResizeOutcome::Unchanged => {
                if !self.confirmed_known {
                    self.confirmed.x = 0;
                    self.confirmed.y = 0;
                    self.confirmed.monitor = 0;
                }
                self.confirmed.width = target.width;
                self.confirmed.height = target.height;
                self.confirmed_known = true;
                self.adjusted = None;
                self.failed = None;
                self.cancel_pending();
                ResizeDecision::Nothing
            }
            ResizeOutcome::Failed => {
                if !self.visible {
                    self.cancel_pending();
                    return ResizeDecision::Nothing;
                }
                let retry_target = self.physical_target();
                let attempts = match self.failed {
                    Some(failed)
                        if failed.target == retry_target
                            && failed.dpi == self.dpi
                            && failed.monitor == self.monitor() =>
                    {
                        failed.attempts.saturating_add(1)
                    }
                    _ => 1,
                };
                self.failed = Some(FailedTarget {
                    target: retry_target,
                    dpi: self.dpi,
                    monitor: self.monitor(),
                    attempts,
                });
                if attempts >= MAX_WRITE_ATTEMPTS {
                    self.cancel_pending();
                    return ResizeDecision::Nothing;
                }
                let deadline = now + self.hold.max(Duration::from_millis(1));
                self.schedule_pending(retry_target, deadline, PendingKind::Retry)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOLD: Duration = Duration::from_millis(100);

    fn logical(height: i32) -> LogicalSize {
        LogicalSize { width: 669, height }
    }

    fn bounds(width: i32, height: i32) -> PhysicalBounds {
        PhysicalBounds {
            x: 100,
            y: 50,
            width,
            height,
            monitor: 0,
        }
    }

    struct FakeNative {
        bounds: Option<PhysicalBounds>,
        writes: Vec<PhysicalBounds>,
        attempts: usize,
        fail_next: usize,
        clamp_height: Option<i32>,
    }

    impl FakeNative {
        fn new(width: i32, height: i32) -> Self {
            Self {
                bounds: Some(bounds(width, height)),
                writes: Vec::new(),
                attempts: 0,
                fail_next: 0,
                clamp_height: None,
            }
        }

        fn pump(
            &mut self,
            controller: &mut ResizeController,
            mut decision: ResizeDecision,
            now: Instant,
        ) -> ResizeDecision {
            loop {
                match decision {
                    ResizeDecision::ApplyNow(target) => {
                        let outcome = self.resize(target);
                        decision = controller.apply_result(target, outcome, now);
                    }
                    other => return other,
                }
            }
        }
    }

    impl NativeResize for FakeNative {
        fn resize(&mut self, target: PhysicalSize) -> ResizeOutcome {
            self.attempts += 1;
            if self.fail_next > 0 {
                self.fail_next -= 1;
                return ResizeOutcome::Failed;
            }
            if let Some(current) = self.bounds
                && current.width == target.width
                && (current.height - target.height).abs() < 2
            {
                return ResizeOutcome::Unchanged;
            }
            let origin = self.bounds.unwrap_or_default();
            let delivered_height = self
                .clamp_height
                .map_or(target.height, |max| target.height.min(max));
            let next = PhysicalBounds {
                x: origin.x,
                y: origin.y,
                width: target.width,
                height: delivered_height,
                monitor: origin.monitor,
            };
            self.bounds = Some(next);
            self.writes.push(next);
            ResizeOutcome::Applied(next)
        }
    }

    fn setup(height: i32, dpi: u32) -> (ResizeController, FakeNative, Instant) {
        let base = Instant::now();
        let size = logical(height);
        let physical = size.physical(dpi);
        let native = FakeNative::new(physical.width, physical.height);
        let mut controller = ResizeController::new(HOLD);
        assert_eq!(
            controller.scale_dpi_changed(size, dpi, base),
            ResizeDecision::Nothing
        );
        assert_eq!(
            controller.shown(native.bounds, dpi, base),
            ResizeDecision::Nothing
        );
        (controller, native, base)
    }

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn unchanged_shrink_survives_repaints_and_applies_once_at_original_deadline() {
        let (mut controller, mut native, base) = setup(360, 96);
        let decision = controller.set_target(logical(180), at(base, 0));
        let ResizeDecision::WaitUntil { deadline, token } = decision else {
            panic!("expected shrink hold, got {decision:?}");
        };
        assert_eq!(deadline, at(base, 100));
        for ms in (8..100).step_by(8) {
            let now = at(base, ms);
            assert_eq!(
                controller.set_target(logical(180), now),
                ResizeDecision::WaitUntil { deadline, token },
                "repaint at {ms} ms must keep the original deadline"
            );
            assert!(native.writes.is_empty());
        }
        let decision = controller.deadline_reached(token, at(base, 100));
        let ResizeDecision::ApplyNow(target) = decision else {
            panic!("expected deadline apply, got {decision:?}");
        };
        assert_eq!(
            target,
            PhysicalSize {
                width: 669,
                height: 180
            }
        );
        assert_eq!(
            native.pump(&mut controller, decision, at(base, 100)),
            ResizeDecision::Nothing
        );
        assert_eq!(native.writes.len(), 1);
        for ms in (104..=200).step_by(8) {
            assert_eq!(
                controller.set_target(logical(180), at(base, ms)),
                ResizeDecision::Nothing
            );
        }
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, 180);
    }

    #[test]
    fn recovery_to_current_size_cancels_pending_shrink() {
        let (mut controller, native, base) = setup(360, 96);
        let decision = controller.set_target(logical(180), base);
        let ResizeDecision::WaitUntil { token, .. } = decision else {
            panic!("expected shrink hold");
        };
        assert_eq!(
            controller.set_target(logical(360), at(base, 40)),
            ResizeDecision::Nothing
        );
        assert!(!controller.token_is_current(token));
        assert_eq!(
            controller.deadline_reached(token, at(base, 120)),
            ResizeDecision::Nothing
        );
        assert!(native.writes.is_empty());
    }

    #[test]
    fn growth_is_immediate_and_later_shrink_holds() {
        let (mut controller, mut native, base) = setup(180, 96);
        let decision = controller.set_target(logical(360), base);
        assert_eq!(
            decision,
            ResizeDecision::ApplyNow(PhysicalSize {
                width: 669,
                height: 360
            })
        );
        assert_eq!(
            native.pump(&mut controller, decision, base),
            ResizeDecision::Nothing
        );
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, 360);

        let decision = controller.set_target(logical(220), at(base, 10));
        let ResizeDecision::WaitUntil { deadline, token } = decision else {
            panic!("expected shrink hold");
        };
        assert_eq!(deadline, at(base, 110));
        let decision = controller.deadline_reached(token, deadline);
        assert_eq!(
            decision,
            ResizeDecision::ApplyNow(PhysicalSize {
                width: 669,
                height: 220
            })
        );
        native.pump(&mut controller, decision, deadline);
        let heights: Vec<_> = native.writes.iter().map(|b| b.height).collect();
        assert_eq!(heights, [360, 220]);
    }

    #[test]
    fn repeated_same_size_events_do_not_write_or_restart_the_timer() {
        let (mut controller, mut native, base) = setup(360, 96);
        for ms in (0..=80).step_by(8) {
            assert_eq!(
                controller.set_target(logical(360), at(base, ms)),
                ResizeDecision::Nothing
            );
        }
        assert!(native.writes.is_empty());
        let decision = controller.set_target(logical(180), at(base, 90));
        let ResizeDecision::WaitUntil { deadline, token } = decision else {
            panic!("expected shrink hold");
        };
        for ms in (98..160).step_by(8) {
            assert_eq!(
                controller.set_target(logical(180), at(base, ms)),
                ResizeDecision::WaitUntil { deadline, token }
            );
        }
        assert_eq!(deadline, at(base, 190));
        assert!(native.writes.is_empty());
        let decision = controller.deadline_reached(token, deadline);
        native.pump(&mut controller, decision, deadline);
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, 180);
    }

    #[test]
    fn rapid_reversals_coalesce_to_latest_shrink_target() {
        let (mut controller, mut native, base) = setup(180, 96);
        let decision = controller.set_target(logical(360), at(base, 0));
        native.pump(&mut controller, decision, at(base, 0));
        let decision = controller.set_target(logical(220), at(base, 10));
        let ResizeDecision::WaitUntil { token: first, .. } = decision else {
            panic!("expected hold");
        };
        assert_eq!(
            controller.set_target(logical(360), at(base, 20)),
            ResizeDecision::Nothing
        );
        assert!(!controller.token_is_current(first));
        let decision = controller.set_target(logical(220), at(base, 40));
        let ResizeDecision::WaitUntil { deadline, token } = decision else {
            panic!("expected hold");
        };
        assert_eq!(deadline, at(base, 140));
        assert_eq!(
            controller.set_target(logical(180), at(base, 50)),
            ResizeDecision::WaitUntil { deadline, token }
        );
        assert_eq!(
            controller.deadline_reached(token, at(base, 100)),
            ResizeDecision::WaitUntil { deadline, token }
        );
        let decision = controller.deadline_reached(token, deadline);
        assert_eq!(
            decision,
            ResizeDecision::ApplyNow(PhysicalSize {
                width: 669,
                height: 180
            })
        );
        native.pump(&mut controller, decision, deadline);
        let heights: Vec<_> = native.writes.iter().map(|b| b.height).collect();
        assert_eq!(heights, [360, 180]);
    }

    #[test]
    fn continuously_changing_shrink_targets_keep_one_bounded_deadline() {
        let (mut controller, mut native, base) = setup(360, 96);
        let decision = controller.set_target(logical(350), base);
        let ResizeDecision::WaitUntil { deadline, token } = decision else {
            panic!("expected hold");
        };
        assert_eq!(deadline, at(base, 100));
        for (step, ms) in (8..=96).step_by(8).enumerate() {
            let target = logical(340 - step as i32);
            assert_eq!(
                controller.set_target(target, at(base, ms)),
                ResizeDecision::WaitUntil { deadline, token },
                "changed shrink target must not move the bounded deadline"
            );
        }
        assert!(native.writes.is_empty());
        let expected = controller.desired_logical().physical(96);
        let decision = controller.deadline_reached(token, deadline);
        assert_eq!(decision, ResizeDecision::ApplyNow(expected));
        native.pump(&mut controller, decision, deadline);
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, expected.height);
    }

    #[test]
    fn sub_dead_band_changes_do_not_write() {
        let (mut controller, mut native, base) = setup(360, 96);
        assert_eq!(
            controller.set_target(logical(359), at(base, 0)),
            ResizeDecision::Nothing
        );
        assert!(native.writes.is_empty());
        let decision = controller.set_target(logical(358), at(base, 10));
        let ResizeDecision::WaitUntil { deadline, token } = decision else {
            panic!("expected shrink hold for a two-pixel change");
        };
        assert_eq!(deadline, at(base, 110));
        let decision = controller.deadline_reached(token, deadline);
        native.pump(&mut controller, decision, deadline);
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, 358);
    }

    #[test]
    fn dpi_rounding_picks_physical_sizes_and_honors_dead_band() {
        let target = LogicalSize {
            width: 669,
            height: 180,
        };
        for (dpi, width, height) in [
            (96, 669, 180),
            (120, 836, 225),
            (144, 1004, 270),
            (192, 1338, 360),
        ] {
            let base = Instant::now();
            let mut controller = ResizeController::new(HOLD);
            let mut native = FakeNative::new(10, 10);
            assert_eq!(
                controller.scale_dpi_changed(target, dpi, base),
                ResizeDecision::Nothing
            );
            let decision = controller.shown(None, dpi, base);
            assert_eq!(
                decision,
                ResizeDecision::ApplyNow(PhysicalSize { width, height }),
                "wrong physical size at {dpi} dpi"
            );
            native.pump(&mut controller, decision, base);
            assert_eq!(native.writes.len(), 1);
            assert_eq!(native.writes[0].width, width);
            assert_eq!(native.writes[0].height, height);
            assert_eq!(
                controller.set_target(target, at(base, 10)),
                ResizeDecision::Nothing
            );
            assert_eq!(native.writes.len(), 1);
        }

        // At 125%, 181 logical is 226 physical: a one-pixel dead-band change.
        let (mut controller, mut native, base) = setup(180, 120);
        assert_eq!(
            controller.set_target(logical(181), at(base, 0)),
            ResizeDecision::Nothing
        );
        assert!(native.writes.is_empty());
        let decision = controller.set_target(logical(178), at(base, 10));
        let ResizeDecision::WaitUntil { deadline, token } = decision else {
            panic!("expected hold for 223 physical height");
        };
        let ResizeDecision::ApplyNow(target) = controller.deadline_reached(token, deadline) else {
            panic!("expected apply at deadline");
        };
        assert_eq!(
            target,
            PhysicalSize {
                width: 836,
                height: 223
            }
        );
        native.pump(&mut controller, ResizeDecision::ApplyNow(target), deadline);
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, 223);
    }

    #[test]
    fn native_failure_keeps_bounds_and_retries_after_the_hold() {
        let (mut controller, mut native, base) = setup(180, 96);
        native.fail_next = 1;
        let decision = controller.set_target(logical(360), base);
        let ResizeDecision::WaitUntil { deadline, token } =
            native.pump(&mut controller, decision, base)
        else {
            panic!("failed growth should schedule a retry");
        };
        assert_eq!(deadline, at(base, 100));
        assert_eq!(native.attempts, 1);
        assert!(native.writes.is_empty());
        assert_eq!(controller.confirmed_bounds().unwrap().height, 180);
        assert_eq!(
            controller.set_target(logical(360), at(base, 20)),
            ResizeDecision::WaitUntil { deadline, token }
        );
        assert_eq!(native.attempts, 1);
        let decision = controller.deadline_reached(token, deadline);
        assert_eq!(
            decision,
            ResizeDecision::ApplyNow(PhysicalSize {
                width: 669,
                height: 360
            })
        );
        assert_eq!(
            native.pump(&mut controller, decision, deadline),
            ResizeDecision::Nothing
        );
        assert_eq!(native.attempts, 2);
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, 360);
        assert!(!controller.token_is_current(token));
    }

    #[test]
    fn external_resize_reconciles_current_bounds_and_cancels_or_applies() {
        let (mut controller, mut native, base) = setup(360, 96);
        let decision = controller.set_target(logical(180), base);
        let ResizeDecision::WaitUntil { token, .. } = decision else {
            panic!("expected hold");
        };
        let moved = PhysicalBounds {
            x: 140,
            ..bounds(669, 360)
        };
        let decision = controller.external_resize(moved, 96, at(base, 20));
        assert!(matches!(decision, ResizeDecision::WaitUntil { .. }));
        assert!(controller.token_is_current(token));
        let resized = PhysicalBounds {
            x: 140,
            ..bounds(669, 180)
        };
        assert_eq!(
            controller.external_resize(resized, 96, at(base, 40)),
            ResizeDecision::Nothing
        );
        assert!(!controller.token_is_current(token));
        assert_eq!(
            controller.deadline_reached(token, at(base, 120)),
            ResizeDecision::Nothing
        );
        assert!(native.writes.is_empty());

        let smaller = PhysicalBounds {
            x: 140,
            ..bounds(669, 120)
        };
        let decision = controller.external_resize(smaller, 96, at(base, 60));
        assert_eq!(
            decision,
            ResizeDecision::ApplyNow(PhysicalSize {
                width: 669,
                height: 180
            })
        );
        native.pump(&mut controller, decision, at(base, 60));
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, 180);
    }

    #[test]
    fn hide_cancels_pending_shrink_and_reopen_applies_immediately() {
        let (mut controller, mut native, base) = setup(360, 96);
        let decision = controller.set_target(logical(180), base);
        let ResizeDecision::WaitUntil {
            token: old_token, ..
        } = decision
        else {
            panic!("expected hold");
        };
        assert_eq!(controller.hidden(), ResizeDecision::Nothing);
        assert!(!controller.token_is_current(old_token));
        assert_eq!(
            controller.deadline_reached(old_token, at(base, 100)),
            ResizeDecision::Nothing
        );
        assert_eq!(
            controller.set_target(logical(300), at(base, 10)),
            ResizeDecision::Nothing
        );
        let decision = controller.shown(None, 96, at(base, 20));
        assert_eq!(
            decision,
            ResizeDecision::ApplyNow(PhysicalSize {
                width: 669,
                height: 300
            })
        );
        native.pump(&mut controller, decision, at(base, 20));
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, 300);

        let decision = controller.set_target(logical(150), at(base, 30));
        let ResizeDecision::WaitUntil {
            token: new_token, ..
        } = decision
        else {
            panic!("expected new session hold");
        };
        assert_ne!(new_token.session, old_token.session);
        assert_eq!(
            controller.deadline_reached(old_token, at(base, 200)),
            ResizeDecision::Nothing
        );
        assert!(controller.token_is_current(new_token));
        assert_eq!(native.writes.len(), 1);
    }

    #[test]
    fn scale_change_during_hold_applies_immediately_and_invalidates_timer() {
        let (mut controller, mut native, base) = setup(360, 96);
        let decision = controller.set_target(logical(180), base);
        let ResizeDecision::WaitUntil { token, .. } = decision else {
            panic!("expected hold");
        };
        let scaled = LogicalSize {
            width: 335,
            height: 100,
        };
        let decision = controller.scale_dpi_changed(scaled, 96, at(base, 50));
        assert_eq!(
            decision,
            ResizeDecision::ApplyNow(PhysicalSize {
                width: 335,
                height: 100
            })
        );
        assert!(!controller.token_is_current(token));
        native.pump(&mut controller, decision, at(base, 50));
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].width, 335);
        assert_eq!(native.writes[0].height, 100);
        assert!(!controller.is_holding());
        assert_eq!(
            controller.deadline_reached(token, at(base, 100)),
            ResizeDecision::Nothing
        );
    }

    #[test]
    fn clamped_target_is_not_retried_until_target_dpi_or_monitor_changes() {
        let (mut controller, mut native, base) = setup(180, 96);
        native.clamp_height = Some(300);
        let decision = controller.set_target(logical(360), base);
        let ResizeDecision::ApplyNow(target) = decision else {
            panic!("expected apply");
        };
        assert_eq!(target.height, 360);
        assert_eq!(
            native.pump(&mut controller, decision, base),
            ResizeDecision::Nothing
        );
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, 300);
        assert_eq!(controller.confirmed_bounds().unwrap().height, 300);

        let clamped = PhysicalBounds {
            width: 669,
            height: 300,
            ..bounds(669, 300)
        };
        for ms in (8..=80).step_by(8) {
            assert_eq!(
                controller.set_target(logical(360), at(base, ms)),
                ResizeDecision::Nothing
            );
            assert_eq!(
                controller.external_resize(clamped, 96, at(base, ms)),
                ResizeDecision::Nothing
            );
        }
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.attempts, 1);

        let moved_monitor = PhysicalBounds {
            monitor: 7,
            ..clamped
        };
        native.bounds = Some(moved_monitor);
        let decision = controller.external_resize(moved_monitor, 96, at(base, 90));
        assert!(matches!(decision, ResizeDecision::ApplyNow(_)));
        native.pump(&mut controller, decision, at(base, 90));
        assert_eq!(native.writes.len(), 2);
        assert_eq!(native.writes[1].monitor, 7);

        let scaled = LogicalSize {
            width: 669,
            height: 360,
        };
        let decision = controller.scale_dpi_changed(scaled, 120, at(base, 100));
        assert!(matches!(decision, ResizeDecision::ApplyNow(_)));
        native.pump(&mut controller, decision, at(base, 100));
        assert_eq!(native.writes.len(), 3);
    }

    #[test]
    fn persistent_native_failures_stop_after_bounded_attempts_per_target() {
        let (mut controller, mut native, base) = setup(180, 96);
        native.fail_next = 20;
        let decision = controller.set_target(logical(360), base);
        let ResizeDecision::WaitUntil { deadline, token } =
            native.pump(&mut controller, decision, base)
        else {
            panic!("expected retry after first failure");
        };
        assert_eq!(native.attempts, 1);
        let decision = controller.deadline_reached(token, deadline);
        let ResizeDecision::WaitUntil { deadline, token } =
            native.pump(&mut controller, decision, deadline)
        else {
            panic!("expected retry after second failure");
        };
        assert_eq!(native.attempts, 2);
        let decision = controller.deadline_reached(token, deadline);
        assert_eq!(
            native.pump(&mut controller, decision, deadline),
            ResizeDecision::Nothing
        );
        assert_eq!(native.attempts, 3);
        assert!(native.writes.is_empty());
        for ms in [300, 400, 500] {
            assert_eq!(
                controller.set_target(logical(360), at(base, ms)),
                ResizeDecision::Nothing
            );
            assert_eq!(
                controller.external_resize(bounds(669, 180), 96, at(base, ms)),
                ResizeDecision::Nothing
            );
        }
        assert_eq!(native.attempts, 3);
        assert!(!controller.token_is_current(token));

        native.fail_next = 0;
        let decision = controller.set_target(logical(380), at(base, 600));
        assert!(matches!(decision, ResizeDecision::ApplyNow(_)));
        native.pump(&mut controller, decision, at(base, 600));
        assert_eq!(native.attempts, 4);
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, 380);
    }

    #[test]
    fn explicit_layout_change_during_hold_applies_immediately() {
        let (mut controller, mut native, base) = setup(360, 96);
        let decision = controller.set_target(logical(180), base);
        let ResizeDecision::WaitUntil { token, .. } = decision else {
            panic!("expected hold");
        };
        let decision = controller.layout_changed(logical(180), at(base, 30));
        assert_eq!(
            decision,
            ResizeDecision::ApplyNow(PhysicalSize {
                width: 669,
                height: 180
            })
        );
        assert!(!controller.token_is_current(token));
        native.pump(&mut controller, decision, at(base, 30));
        assert_eq!(native.writes.len(), 1);
        assert_eq!(native.writes[0].height, 180);
        assert_eq!(
            controller.deadline_reached(token, at(base, 100)),
            ResizeDecision::Nothing
        );
    }
}
