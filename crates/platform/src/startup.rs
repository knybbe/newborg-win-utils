//! Start-at-login integration via WinRT `Windows.ApplicationModel.StartupTask` when packaged.

use crate::process::is_packaged;
use newborg_core::ipc::StartupView;
use windows::core::HSTRING;
use windows::ApplicationModel::{StartupTask, StartupTaskState};

/// Must match `TaskId` in `packaging/Package.appxmanifest`.
pub const STARTUP_TASK_ID: &str = "NewborgWinUtilsStartup";

fn map_state(state: StartupTaskState) -> StartupView {
    match state {
        StartupTaskState::Enabled => StartupView { supported: true, enabled: true, locked: false },
        StartupTaskState::EnabledByPolicy => StartupView { supported: true, enabled: true, locked: true },
        StartupTaskState::Disabled => StartupView { supported: true, enabled: false, locked: false },
        StartupTaskState::DisabledByUser | StartupTaskState::DisabledByPolicy => {
            StartupView { supported: true, enabled: false, locked: true }
        }
        _ => StartupView { supported: true, enabled: false, locked: false },
    }
}

/// Queries the current StartupTask state. Returns `supported: false` when unpackaged.
pub fn query() -> StartupView {
    if !is_packaged() {
        return StartupView { supported: false, enabled: false, locked: false };
    }
    let op = match StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK_ID)) {
        Ok(op) => op,
        Err(e) => {
            log::warn!("StartupTask::GetAsync failed: {e}");
            return StartupView { supported: false, enabled: false, locked: false };
        }
    };
    match op.join() {
        Ok(task) => match task.State() {
            Ok(state) => map_state(state),
            Err(e) => {
                log::warn!("StartupTask::State failed: {e}");
                StartupView { supported: true, enabled: false, locked: false }
            }
        },
        Err(e) => {
            log::warn!("StartupTask::GetAsync join failed: {e}");
            StartupView { supported: false, enabled: false, locked: false }
        }
    }
}

/// Enables or disables the packaged StartupTask and returns the resulting state.
pub fn set_enabled(enable: bool) -> Result<StartupView, String> {
    if !is_packaged() {
        return Err("Start at login requires the packaged MSIX app.".into());
    }
    let task = StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK_ID))
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|e| e.to_string())?;
    if enable {
        let state = task
            .RequestEnableAsync()
            .map_err(|e| e.to_string())?
            .join()
            .map_err(|e| e.to_string())?;
        Ok(map_state(state))
    } else {
        task.Disable().map_err(|e| e.to_string())?;
        let state = task.State().map_err(|e| e.to_string())?;
        Ok(map_state(state))
    }
}
