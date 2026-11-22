//! COM / WinRT apartment initialization guard.

use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_SINGLETHREADED};

/// Initializes WinRT (and STA COM) for the calling thread and balances it on drop.
pub struct ComGuard {
    uninit_ro: bool,
    uninit_co: bool,
}

impl ComGuard {
    /// Initializes a single-threaded WinRT + COM apartment suitable for UI, WIC, Shell, and WGC.
    pub fn init_sta() -> Result<Self, String> {
        // SAFETY: thread-local initialization; paired with RoUninitialize on drop when S_OK/S_FALSE.
        let hr = unsafe { RoInitialize(RO_INIT_SINGLETHREADED) };
        match hr {
            Ok(()) => Ok(ComGuard { uninit_ro: true, uninit_co: false }),
            Err(e) if e.code() == S_FALSE => Ok(ComGuard { uninit_ro: true, uninit_co: false }),
            Err(e) if e.code() == RPC_E_CHANGED_MODE => {
                // Already initialized in MTA on this thread; do not uninitialize.
                Ok(ComGuard { uninit_ro: false, uninit_co: false })
            }
            Err(_) => {
                // Fall back to classic STA COM if WinRT init is unavailable.
                // SAFETY: thread-local COM init; paired with CoUninitialize on drop if S_OK/S_FALSE.
                let co = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
                if co == S_OK || co == S_FALSE {
                    Ok(ComGuard { uninit_ro: false, uninit_co: true })
                } else if co == RPC_E_CHANGED_MODE {
                    Ok(ComGuard { uninit_ro: false, uninit_co: false })
                } else {
                    Err(format!("COM initialization failed: 0x{:08X}", co.0 as u32))
                }
            }
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninit_ro {
            // SAFETY: matches a successful RoInitialize on this thread.
            unsafe { RoUninitialize() };
        } else if self.uninit_co {
            // SAFETY: matches a successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
}
