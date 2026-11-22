//! Input simulation (`SendInput`) used exclusively by `--selftest` to exercise the real snap
//! drag pipeline end-to-end.

use crate::util::now_ms;
use newborg_core::geometry::PixelPoint;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, VK_LSHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetSystemMetrics, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

fn to_abs_virtual(p: PixelPoint) -> (i32, i32) {
    // SAFETY: GetSystemMetrics has no preconditions.
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    };
    let nx = ((i64::from(p.x - vx) * 65_535 + i64::from(vw) / 2) / i64::from(vw)).clamp(0, 65_535) as i32;
    let ny = ((i64::from(p.y - vy) * 65_535 + i64::from(vh) / 2) / i64::from(vh)).clamp(0, 65_535) as i32;
    (nx, ny)
}

fn send_one(input: INPUT) -> bool {
    let arr = [input];
    // SAFETY: valid slice of 1 INPUT with matching cbSize.
    unsafe { SendInput(&arr, std::mem::size_of::<INPUT>() as i32) == 1 }
}

pub fn mouse_move(p: PixelPoint) -> bool {
    let (dx, dy) = to_abs_virtual(p);
    send_one(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    })
}

pub fn mouse_left(down: bool) -> bool {
    send_one(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: if down { MOUSEEVENTF_LEFTDOWN } else { MOUSEEVENTF_LEFTUP },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    })
}

pub fn shift_key(down: bool) -> bool {
    send_one(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_LSHIFT,
                wScan: 0,
                dwFlags: if down { Default::default() } else { KEYEVENTF_KEYUP },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    })
}

/// Pumps the current thread's Win32 message queue for `duration_ms` without blocking timers or
/// hooks.
pub fn pump_for_ms(duration_ms: u64) {
    let end = now_ms().saturating_add(duration_ms);
    let mut msg = MSG::default();
    while now_ms() < end {
        // SAFETY: standard PeekMessage/Translate/Dispatch loop.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
}
