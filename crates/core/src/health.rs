//! Self-healing policy for the input hooks (port of the idea behind Mac `PointerHealthPolicy`):
//! pure decisions the watchdog applies every 5 s and on resume/unlock/display changes.

use crate::drag::Millis;
use crate::geometry::PixelPoint;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HealthAction {
    /// The input thread stopped answering pings: restart it (re-installs the WinEvent hook).
    RestartInputThread,
    /// The low-level mouse hook went silent while the pointer moved (Windows silently removes
    /// LL hooks that time out): reinstall it.
    ReinstallMouseHook,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookHealth {
    /// Last ping sent to the input thread and whether its pong came back.
    ping_sent: Option<Millis>,
    pong_seen: bool,
    /// Pointer tracking state.
    ll_installed_at: Option<Millis>,
    ll_last_event: Option<Millis>,
    last_cursor: Option<PixelPoint>,
}

impl HookHealth {
    /// An unanswered ping older than this means the input thread is dead or wedged.
    pub const PONG_TIMEOUT_MS: Millis = 2_000;
    /// Pointer moved but no LL event for this long → the hook was dropped.
    pub const LL_SILENCE_MS: Millis = 1_000;

    pub fn ping_sent(&mut self, now: Millis) {
        self.ping_sent = Some(now);
        self.pong_seen = false;
    }

    pub fn pong(&mut self) {
        self.pong_seen = true;
    }

    pub fn ll_installed(&mut self, now: Millis) {
        self.ll_installed_at = Some(now);
        self.ll_last_event = None;
        self.last_cursor = None;
    }

    pub fn ll_removed(&mut self) {
        self.ll_installed_at = None;
        self.ll_last_event = None;
        self.last_cursor = None;
    }

    pub fn ll_event(&mut self, now: Millis) {
        self.ll_last_event = Some(now);
    }

    /// Watchdog check before sending the next ping.
    pub fn check_input_thread(&self, now: Millis) -> Option<HealthAction> {
        match self.ping_sent {
            Some(t) if !self.pong_seen && now.saturating_sub(t) > Self::PONG_TIMEOUT_MS => {
                Some(HealthAction::RestartInputThread)
            }
            _ => None,
        }
    }

    /// Session-timer check with the live cursor position.
    pub fn check_mouse_hook(&mut self, now: Millis, cursor: PixelPoint) -> Option<HealthAction> {
        let installed = self.ll_installed_at?;
        let moved = self.last_cursor.is_some_and(|c| c != cursor);
        self.last_cursor = Some(cursor);
        let last = self.ll_last_event.unwrap_or(installed);
        (moved && now.saturating_sub(last) > Self::LL_SILENCE_MS).then_some(HealthAction::ReinstallMouseHook)
    }
}

/// What prompted a hook recovery check (#31, mirrors Mac `HookTrigger`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryTrigger {
    /// Periodic watchdog / session tick.
    Watchdog,
    /// OS power resume, session unlock, display or DPI change. May bypass an active backoff once
    /// per backoff period.
    SystemEvent,
}

impl RecoveryTrigger {
    pub fn is_system_event(self) -> bool {
        matches!(self, Self::SystemEvent)
    }
}

/// Which hook subsystem a recovery attempt targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RecoveryTarget {
    InputThread,
    MouseHook,
}

/// Decision returned by [`RecoveryPolicy::decide`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryDecision {
    /// Start one reinstall now. The attempt is pending until the caller reports the observed
    /// outcome ([`RecoveryPolicy::attempt_succeeded`] / [`RecoveryPolicy::attempt_failed`]).
    Allow,
    /// Per-window reinstall budget is exhausted (guards against flapping displays / storms).
    RateLimited,
    /// Waiting out exponential backoff after consecutive failed reinstalls.
    BackingOff { until_ms: Millis },
    /// The previous attempt (started at `since_ms`) has not been confirmed or refuted yet; never
    /// stack another attempt on top of it.
    Verifying { since_ms: Millis },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingAttempt {
    started_ms: Millis,
    /// The attempt used the one-shot system-event bypass of an active backoff.
    used_bypass: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RecoveryState {
    attempts: Vec<Millis>,
    consecutive_failures: u32,
    backoff_until_ms: Option<Millis>,
    bypass_available: bool,
    pending: Option<PendingAttempt>,
}

/// Pure reinstall rate limiter and exponential backoff (port of Mac `HookRecoveryPolicy`, #31).
///
/// * Rate limit: at most `max_reinstalls` attempts per target in any `window_ms` window, across
///   every trigger (prevents reinstall storms on flapping displays).
/// * Outcome: an allowed attempt stays pending until the caller observes its result — on Windows
///   the reinstall happens on the input thread, so "message posted" or "thread spawned" is not
///   success. Success is the hook's own confirmation (pong for the input thread,
///   `WM_NB_LL_STATUS(1)` or a pointer event for the mouse hook); an explicit failure or no
///   confirmation within `verify_timeout_ms` is a failure. While pending, `decide` returns
///   `Verifying` so attempts never stack.
/// * Backoff: after `n` consecutive failures, waits `min(max_backoff_ms, base_backoff_ms * 2^(n-1))`.
/// * A `SystemEvent` trigger may bypass an active backoff once per backoff period. A failure of
///   an attempt that itself used the bypass starts the next period without a fresh bypass, so a
///   storm of system events can't keep skipping the backoff; a failed regular attempt, a success
///   or a healthy observation re-arms it.
/// * A confirmed success or healthy observation clears failures and backoff while keeping the
///   rate-limit window history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryPolicy {
    pub max_reinstalls: usize,
    pub window_ms: Millis,
    pub base_backoff_ms: Millis,
    pub max_backoff_ms: Millis,
    /// How long an attempt may stay unconfirmed before it counts as failed.
    pub verify_timeout_ms: Millis,
    input_thread: RecoveryState,
    mouse_hook: RecoveryState,
}

impl Default for RecoveryPolicy {
    fn default() -> Self {
        Self::new(10, 60_000, 5_000, 300_000)
    }
}

impl RecoveryPolicy {
    /// Default confirmation window: longer than [`HookHealth::PONG_TIMEOUT_MS`] so a pong for the
    /// verification ping always counts, shorter than the 5 s watchdog period.
    pub const VERIFY_TIMEOUT_MS: Millis = 3_000;

    pub fn new(
        max_reinstalls: usize,
        window_ms: Millis,
        base_backoff_ms: Millis,
        max_backoff_ms: Millis,
    ) -> Self {
        let base = base_backoff_ms;
        let max_b = max_backoff_ms.max(base);
        Self {
            max_reinstalls: max_reinstalls.max(1),
            window_ms: window_ms.max(1),
            base_backoff_ms: base,
            max_backoff_ms: max_b,
            verify_timeout_ms: Self::VERIFY_TIMEOUT_MS,
            input_thread: RecoveryState { bypass_available: true, ..Default::default() },
            mouse_hook: RecoveryState { bypass_available: true, ..Default::default() },
        }
    }

    fn state_mut(&mut self, target: RecoveryTarget) -> &mut RecoveryState {
        match target {
            RecoveryTarget::InputThread => &mut self.input_thread,
            RecoveryTarget::MouseHook => &mut self.mouse_hook,
        }
    }

    fn state(&self, target: RecoveryTarget) -> &RecoveryState {
        match target {
            RecoveryTarget::InputThread => &self.input_thread,
            RecoveryTarget::MouseHook => &self.mouse_hook,
        }
    }

    /// Exponential backoff duration in milliseconds after `consecutive_failures` failures.
    pub fn backoff_ms(&self, consecutive_failures: u32) -> Millis {
        if consecutive_failures == 0 {
            return 0;
        }
        let shift = (consecutive_failures - 1).min(30);
        let mult = 1u64 << shift;
        self.base_backoff_ms.saturating_mul(mult).min(self.max_backoff_ms)
    }

    /// Consecutive failed attempts of `target` (0 after a success or healthy observation).
    pub fn consecutive_failures(&self, target: RecoveryTarget) -> u32 {
        self.state(target).consecutive_failures
    }

    /// An allowed attempt of `target` awaits its outcome.
    pub fn is_verifying(&self, target: RecoveryTarget) -> bool {
        self.state(target).pending.is_some()
    }

    /// May `target` be reinstalled at `now`? `Allow` records the attempt (rate-limit history),
    /// marks it pending and consumes the one-shot system-event bypass when used during an active
    /// backoff. A pending attempt older than `verify_timeout_ms` is counted as failed first.
    pub fn decide(
        &mut self,
        target: RecoveryTarget,
        trigger: RecoveryTrigger,
        now: Millis,
    ) -> RecoveryDecision {
        let verify_timeout_ms = self.verify_timeout_ms;
        if let Some(p) = self.state(target).pending {
            if now.saturating_sub(p.started_ms) < verify_timeout_ms {
                return RecoveryDecision::Verifying { since_ms: p.started_ms };
            }
            self.attempt_failed(target, now);
        }
        let max_reinstalls = self.max_reinstalls;
        let window_ms = self.window_ms;
        let cap = max_reinstalls.saturating_mul(2);
        let st = self.state_mut(target);
        // Keep entries if the clock went backwards (conservative).
        st.attempts.retain(|&t| now < t || now.saturating_sub(t) < window_ms);
        if st.attempts.len() >= max_reinstalls {
            return RecoveryDecision::RateLimited;
        }
        let mut used_bypass = false;
        if let Some(until) = st.backoff_until_ms {
            if now < until {
                if trigger.is_system_event() && st.bypass_available {
                    st.bypass_available = false;
                    used_bypass = true;
                } else {
                    return RecoveryDecision::BackingOff { until_ms: until };
                }
            }
        }
        st.attempts.push(now);
        if st.attempts.len() > cap {
            let excess = st.attempts.len() - cap;
            st.attempts.drain(0..excess);
        }
        st.pending = Some(PendingAttempt { started_ms: now, used_bypass });
        RecoveryDecision::Allow
    }

    /// The pending attempt was confirmed (hook answered). Returns false when none was pending.
    pub fn attempt_succeeded(&mut self, target: RecoveryTarget) -> bool {
        let st = self.state_mut(target);
        if st.pending.take().is_none() {
            return false;
        }
        st.consecutive_failures = 0;
        st.backoff_until_ms = None;
        st.bypass_available = true;
        true
    }

    /// The pending attempt failed (could not be started, reported failure, or timed out): starts
    /// the next backoff period. Returns false when no attempt was pending (an unhealthy
    /// observation alone is not a failed reinstall).
    pub fn attempt_failed(&mut self, target: RecoveryTarget, now: Millis) -> bool {
        let Some(p) = self.state(target).pending else { return false };
        let failures = self.state(target).consecutive_failures.saturating_add(1).min(1_000);
        let backoff = self.backoff_ms(failures);
        let st = self.state_mut(target);
        st.pending = None;
        st.consecutive_failures = failures;
        st.backoff_until_ms = Some(now.saturating_add(backoff));
        // One bypass per backoff period, but not right after a bypassed attempt failed.
        st.bypass_available = !p.used_bypass;
        true
    }

    /// Forgets a pending attempt without an outcome (e.g. the drag that needed the mouse hook
    /// ended before it answered). The attempt stays in the rate-limit history.
    pub fn cancel_pending(&mut self, target: RecoveryTarget) {
        self.state_mut(target).pending = None;
    }

    /// Hook observed healthy: confirms a pending attempt and clears the failure count and backoff
    /// (rate-limit history stays).
    pub fn record_healthy(&mut self, target: RecoveryTarget) {
        let st = self.state_mut(target);
        st.pending = None;
        st.consecutive_failures = 0;
        st.backoff_until_ms = None;
        st.bypass_available = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_input_thread() {
        let mut h = HookHealth::default();
        assert_eq!(h.check_input_thread(0), None);
        h.ping_sent(0);
        assert_eq!(h.check_input_thread(1_000), None);
        assert_eq!(h.check_input_thread(2_001), Some(HealthAction::RestartInputThread));
        h.pong();
        assert_eq!(h.check_input_thread(9_000), None);
    }

    #[test]
    fn silent_mouse_hook() {
        let mut h = HookHealth::default();
        assert_eq!(h.check_mouse_hook(0, PixelPoint::new(0, 0)), None); // not installed
        h.ll_installed(0);
        assert_eq!(h.check_mouse_hook(100, PixelPoint::new(0, 0)), None);
        assert_eq!(h.check_mouse_hook(1_500, PixelPoint::new(0, 0)), None); // pointer still
        assert_eq!(h.check_mouse_hook(1_600, PixelPoint::new(5, 0)), Some(HealthAction::ReinstallMouseHook));
        h.ll_event(1_700);
        assert_eq!(h.check_mouse_hook(1_800, PixelPoint::new(9, 0)), None);
    }

    #[test]
    fn recovery_policy_rate_limit_and_window_expiry() {
        let mut p = RecoveryPolicy::new(3, 60_000, 5_000, 300_000);
        for t in [1_000, 2_000, 3_000] {
            assert_eq!(
                p.decide(RecoveryTarget::InputThread, RecoveryTrigger::SystemEvent, t),
                RecoveryDecision::Allow
            );
            assert!(p.attempt_succeeded(RecoveryTarget::InputThread));
        }
        // 4th attempt in the same 60 s window is rate-limited even for system events.
        assert_eq!(
            p.decide(RecoveryTarget::InputThread, RecoveryTrigger::SystemEvent, 4_000),
            RecoveryDecision::RateLimited
        );
        // Other target has its own independent budget.
        assert_eq!(
            p.decide(RecoveryTarget::MouseHook, RecoveryTrigger::Watchdog, 4_000),
            RecoveryDecision::Allow
        );
        // Once the oldest attempt (1_000) ages out at 61_000, budget opens again.
        assert_eq!(
            p.decide(RecoveryTarget::InputThread, RecoveryTrigger::Watchdog, 61_000),
            RecoveryDecision::Allow
        );
    }

    #[test]
    fn recovery_policy_exponential_backoff_and_system_bypass() {
        use RecoveryDecision::*;
        const IT: RecoveryTarget = RecoveryTarget::InputThread;
        let (wd, sys) = (RecoveryTrigger::Watchdog, RecoveryTrigger::SystemEvent);
        let mut p = RecoveryPolicy::new(10, 60_000, 5_000, 20_000);
        assert_eq!(p.backoff_ms(0), 0);
        assert_eq!(p.backoff_ms(1), 5_000);
        assert_eq!(p.backoff_ms(2), 10_000);
        assert_eq!(p.backoff_ms(3), 20_000);
        assert_eq!(p.backoff_ms(4), 20_000); // capped

        // Failure 1 (regular attempt) -> backoff until 15_000 with a fresh bypass.
        assert_eq!(p.decide(IT, wd, 10_000), Allow);
        assert!(p.attempt_failed(IT, 10_000));
        assert_eq!(p.decide(IT, wd, 12_000), BackingOff { until_ms: 15_000 });

        // One system event may bypass the backoff...
        assert_eq!(p.decide(IT, sys, 12_500), Allow);
        // ...and fails: failure 2 -> backoff 10 s, and the bypass is NOT re-armed.
        assert!(p.attempt_failed(IT, 12_600));
        assert_eq!(p.consecutive_failures(IT), 2);
        assert_eq!(p.decide(IT, sys, 13_000), BackingOff { until_ms: 22_600 });
        assert_eq!(p.decide(IT, sys, 22_000), BackingOff { until_ms: 22_600 });

        // Regular retry after the backoff fails: failure 3 -> 20 s, bypass re-armed once.
        assert_eq!(p.decide(IT, wd, 22_600), Allow);
        assert!(p.attempt_failed(IT, 22_700));
        assert_eq!(p.decide(IT, wd, 30_000), BackingOff { until_ms: 42_700 });
        assert_eq!(p.decide(IT, sys, 30_000), Allow);
        assert!(p.attempt_succeeded(IT));
        assert_eq!(p.consecutive_failures(IT), 0);
        assert_eq!(p.decide(IT, wd, 30_100), Allow);

        // Healthy observation clears backoff and failure counter.
        assert!(p.attempt_failed(IT, 30_200));
        assert_eq!(p.decide(IT, wd, 31_000), BackingOff { until_ms: 35_200 });
        p.record_healthy(IT);
        assert_eq!(p.decide(IT, wd, 31_100), Allow);
    }

    #[test]
    fn recovery_policy_counts_only_confirmed_outcomes() {
        use RecoveryDecision::*;
        const IT: RecoveryTarget = RecoveryTarget::InputThread;
        const LL: RecoveryTarget = RecoveryTarget::MouseHook;
        let wd = RecoveryTrigger::Watchdog;
        let mut p = RecoveryPolicy::new(10, 60_000, 5_000, 300_000);

        // Outcomes without a pending attempt are ignored (observations aren't attempts).
        assert!(!p.attempt_failed(IT, 0));
        assert!(!p.attempt_succeeded(IT));
        assert_eq!(p.consecutive_failures(IT), 0);

        // An allowed attempt stays pending: no second attempt on top of it, whatever the trigger.
        assert_eq!(p.decide(IT, wd, 1_000), Allow);
        assert!(p.is_verifying(IT));
        assert_eq!(p.decide(IT, wd, 1_500), Verifying { since_ms: 1_000 });
        assert_eq!(p.decide(IT, RecoveryTrigger::SystemEvent, 3_999), Verifying { since_ms: 1_000 });
        // Targets are independent.
        assert_eq!(p.decide(LL, wd, 1_500), Allow);

        // No confirmation within the verify timeout: counted as a failure, then backoff applies.
        assert_eq!(p.decide(IT, wd, 4_000), BackingOff { until_ms: 9_000 });
        assert!(!p.is_verifying(IT));
        assert_eq!(p.consecutive_failures(IT), 1);

        // A hung thread can't drive a respawn every watchdog tick: failures back off
        // exponentially (5 s, 10 s, 20 s, ...) and attempts never overlap.
        let mut now = 9_000;
        let mut attempts = 0;
        for _ in 0..40 {
            if p.decide(IT, wd, now) == Allow {
                attempts += 1;
            }
            now += 5_000; // watchdog period; the thread never answers
        }
        // 200 s of ticks: attempts at 9, 24, 49, 94 and 179 s (not one every other tick).
        assert_eq!(attempts, 5);
        assert_eq!(p.consecutive_failures(IT), 6);

        // Mouse hook: WM_NB_LL_STATUS(0) is a failure, a later status 1 a success.
        assert!(p.attempt_failed(LL, 1_600));
        assert_eq!(p.decide(LL, wd, 2_000), BackingOff { until_ms: 6_600 });
        assert_eq!(p.decide(LL, wd, 6_600), Allow);
        assert!(p.attempt_succeeded(LL));
        assert_eq!(p.consecutive_failures(LL), 0);

        // A drag that ends before the hook answered drops the pending attempt without an outcome.
        assert_eq!(p.decide(LL, wd, 7_000), Allow);
        p.cancel_pending(LL);
        assert!(!p.is_verifying(LL));
        assert_eq!(p.consecutive_failures(LL), 0);
        assert_eq!(p.decide(LL, wd, 7_100), Allow);
    }
}
