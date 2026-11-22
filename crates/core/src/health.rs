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
}
