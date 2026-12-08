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
    Allow,
    /// Per-window reinstall budget is exhausted (guards against flapping displays / storms).
    RateLimited,
    /// Waiting out exponential backoff after consecutive failed reinstalls.
    BackingOff {
        until_ms: Millis,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RecoveryState {
    attempts: Vec<Millis>,
    consecutive_failures: u32,
    backoff_until_ms: Option<Millis>,
    bypass_available: bool,
}

/// Pure reinstall rate limiter and exponential backoff (port of Mac `HookRecoveryPolicy`, #31).
///
/// * Rate limit: at most `max_reinstalls` attempts per target in any `window_ms` window, across
///   every trigger (prevents reinstall storms on flapping displays).
/// * Backoff: after `n` consecutive failures, waits `min(max_backoff_ms, base_backoff_ms * 2^(n-1))`.
/// * A `SystemEvent` trigger may bypass an active backoff once per backoff period.
/// * A healthy observation or successful reinstall clears failures and backoff while keeping the
///   rate-limit window history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryPolicy {
    pub max_reinstalls: usize,
    pub window_ms: Millis,
    pub base_backoff_ms: Millis,
    pub max_backoff_ms: Millis,
    input_thread: RecoveryState,
    mouse_hook: RecoveryState,
}

impl Default for RecoveryPolicy {
    fn default() -> Self {
        Self::new(10, 60_000, 5_000, 300_000)
    }
}

impl RecoveryPolicy {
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

    /// Exponential backoff duration in milliseconds after `consecutive_failures` failures.
    pub fn backoff_ms(&self, consecutive_failures: u32) -> Millis {
        if consecutive_failures == 0 {
            return 0;
        }
        let shift = (consecutive_failures - 1).min(30);
        let mult = 1u64 << shift;
        self.base_backoff_ms.saturating_mul(mult).min(self.max_backoff_ms)
    }

    /// May `target` be reinstalled at `now`? `Allow` consumes the one-shot system-event bypass
    /// when used during an active backoff.
    pub fn decide(
        &mut self,
        target: RecoveryTarget,
        trigger: RecoveryTrigger,
        now: Millis,
    ) -> RecoveryDecision {
        let max_reinstalls = self.max_reinstalls;
        let window_ms = self.window_ms;
        let st = self.state_mut(target);
        // Keep entries if the clock went backwards (conservative).
        st.attempts.retain(|&t| now < t || now.saturating_sub(t) < window_ms);
        if st.attempts.len() >= max_reinstalls {
            return RecoveryDecision::RateLimited;
        }
        if let Some(until) = st.backoff_until_ms {
            if now < until {
                if trigger.is_system_event() && st.bypass_available {
                    st.bypass_available = false;
                } else {
                    return RecoveryDecision::BackingOff { until_ms: until };
                }
            }
        }
        RecoveryDecision::Allow
    }

    /// Records the outcome of a reinstall that [`Self::decide`] allowed.
    pub fn record_attempt(&mut self, target: RecoveryTarget, success: bool, now: Millis) {
        let cap = self.max_reinstalls.saturating_mul(2);
        let failures_next = if success {
            0
        } else {
            self.state_mut(target).consecutive_failures.saturating_add(1).min(1_000)
        };
        let next_backoff = if success { 0 } else { self.backoff_ms(failures_next) };
        let st = self.state_mut(target);
        st.attempts.push(now);
        if st.attempts.len() > cap {
            let excess = st.attempts.len() - cap;
            st.attempts.drain(0..excess);
        }
        if success {
            st.consecutive_failures = 0;
            st.backoff_until_ms = None;
            st.bypass_available = true;
        } else {
            st.consecutive_failures = failures_next;
            st.backoff_until_ms = Some(now.saturating_add(next_backoff));
            st.bypass_available = true;
        }
    }

    /// Hook checked healthy: clears failure count and backoff (rate-limit history stays).
    pub fn record_healthy(&mut self, target: RecoveryTarget) {
        let st = self.state_mut(target);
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
            p.record_attempt(RecoveryTarget::InputThread, true, t);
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
        let mut p = RecoveryPolicy::new(10, 60_000, 5_000, 20_000);
        assert_eq!(p.backoff_ms(0), 0);
        assert_eq!(p.backoff_ms(1), 5_000);
        assert_eq!(p.backoff_ms(2), 10_000);
        assert_eq!(p.backoff_ms(3), 20_000);
        assert_eq!(p.backoff_ms(4), 20_000); // capped

        // Failure 1 -> backoff until 15_000.
        assert_eq!(
            p.decide(RecoveryTarget::InputThread, RecoveryTrigger::Watchdog, 10_000),
            RecoveryDecision::Allow
        );
        p.record_attempt(RecoveryTarget::InputThread, false, 10_000);
        assert_eq!(
            p.decide(RecoveryTarget::InputThread, RecoveryTrigger::Watchdog, 12_000),
            RecoveryDecision::BackingOff { until_ms: 15_000 }
        );

        // One system event may bypass backoff.
        assert_eq!(
            p.decide(RecoveryTarget::InputThread, RecoveryTrigger::SystemEvent, 12_500),
            RecoveryDecision::Allow
        );
        // A second system event in the same backoff period is blocked.
        assert_eq!(
            p.decide(RecoveryTarget::InputThread, RecoveryTrigger::SystemEvent, 13_000),
            RecoveryDecision::BackingOff { until_ms: 15_000 }
        );

        // Failure 2 at 15_000 -> backoff 10 s (until 25_000).
        assert_eq!(
            p.decide(RecoveryTarget::InputThread, RecoveryTrigger::Watchdog, 15_000),
            RecoveryDecision::Allow
        );
        p.record_attempt(RecoveryTarget::InputThread, false, 15_000);
        assert_eq!(
            p.decide(RecoveryTarget::InputThread, RecoveryTrigger::Watchdog, 20_000),
            RecoveryDecision::BackingOff { until_ms: 25_000 }
        );

        // Healthy pong clears backoff and failure counter.
        p.record_healthy(RecoveryTarget::InputThread);
        assert_eq!(
            p.decide(RecoveryTarget::InputThread, RecoveryTrigger::Watchdog, 20_100),
            RecoveryDecision::Allow
        );
    }
}
