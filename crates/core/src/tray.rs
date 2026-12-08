//! Pure tray-icon recovery policy (`Shell_NotifyIconW` sequencing), unit-tested with a fake
//! shell. The platform crate implements [`TrayShell`] with the real `NIM_*` calls.

/// The `Shell_NotifyIconW` operations needed to keep our notification-area icon alive.
pub trait TrayShell {
    /// `NIM_MODIFY` with the full icon data; true when the shell still knows our icon.
    fn modify(&mut self) -> bool;
    /// `NIM_ADD` with the full icon data.
    fn add(&mut self) -> bool;
    /// `NIM_SETVERSION` (NOTIFYICON_VERSION_4); must follow every successful `NIM_ADD`.
    fn set_version(&mut self) -> bool;
}

/// Outcome of [`ensure_icon`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnsureOutcome {
    /// The shell still had our icon (`NIM_MODIFY` succeeded); it was refreshed in place.
    StillPresent,
    /// The icon was gone (Explorer restarted) and was added again.
    Readded,
    /// Neither modify nor add succeeded (taskbar not ready yet); try again on the next
    /// `TaskbarCreated`.
    Failed,
}

impl EnsureOutcome {
    /// Whether the icon is now known to the shell.
    pub fn is_present(self) -> bool {
        !matches!(self, EnsureOutcome::Failed)
    }
}

/// Makes sure our icon is in the notification area without ever creating a duplicate or
/// "losing" an icon that still exists: probes with `NIM_MODIFY` first (a `NIM_ADD` for an icon
/// that already exists fails and would wrongly mark it as gone), and only adds it when the probe
/// fails.
pub fn ensure_icon(shell: &mut impl TrayShell) -> EnsureOutcome {
    if shell.modify() {
        return EnsureOutcome::StillPresent;
    }
    if shell.add() {
        let _ = shell.set_version();
        return EnsureOutcome::Readded;
    }
    EnsureOutcome::Failed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeShell {
        present: bool,
        taskbar_up: bool,
        log: Vec<&'static str>,
    }

    impl TrayShell for FakeShell {
        fn modify(&mut self) -> bool {
            self.log.push("modify");
            self.present
        }
        fn add(&mut self) -> bool {
            self.log.push("add");
            if self.present || !self.taskbar_up {
                return false; // NIM_ADD of an existing id fails
            }
            self.present = true;
            true
        }
        fn set_version(&mut self) -> bool {
            self.log.push("set_version");
            self.present
        }
    }

    #[test]
    fn existing_icon_is_only_modified_never_readded() {
        let mut s = FakeShell { present: true, taskbar_up: true, ..Default::default() };
        assert_eq!(ensure_icon(&mut s), EnsureOutcome::StillPresent);
        assert_eq!(s.log, ["modify"]);
        assert!(s.present);
    }

    #[test]
    fn missing_icon_after_explorer_restart_is_added_with_version() {
        let mut s = FakeShell { present: false, taskbar_up: true, ..Default::default() };
        let out = ensure_icon(&mut s);
        assert_eq!(out, EnsureOutcome::Readded);
        assert!(out.is_present());
        assert_eq!(s.log, ["modify", "add", "set_version"]);
        // A second (e.g. deferred duplicate) recovery is a harmless modify.
        s.log.clear();
        assert_eq!(ensure_icon(&mut s), EnsureOutcome::StillPresent);
        assert_eq!(s.log, ["modify"]);
    }

    #[test]
    fn taskbar_not_ready_reports_failure() {
        let mut s = FakeShell { present: false, taskbar_up: false, ..Default::default() };
        let out = ensure_icon(&mut s);
        assert_eq!(out, EnsureOutcome::Failed);
        assert!(!out.is_present());
        assert_eq!(s.log, ["modify", "add"]);
    }
}
