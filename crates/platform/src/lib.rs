//! # newborg-platform
//!
//! Thin, safe wrappers over the Win32 / WinRT APIs used by Newborg Win Utils. **All** `unsafe`
//! code of the product lives in this crate; every `unsafe` block carries a `// SAFETY:` comment
//! (enforced by `clippy::undocumented_unsafe_blocks`).
//!
//! Crash-resistance rules applied throughout:
//! * every `extern "system"` callback (window procedures, hooks, WinEvent, enum callbacks) runs
//!   its body inside [`guard::ffi_guard`] (`catch_unwind`) and returns a safe default;
//! * hook callbacks do the minimum (copy a few integers into atomics, post one message) and
//!   always call `CallNextHookEx` — input is never swallowed;
//! * no `unwrap`/`expect` (denied by lints); failures are returned as `Result`/`Option` and
//!   logged by the caller.
//!
//! On non-Windows hosts the crate compiles to nothing (the workspace still builds/tests there).
#![cfg_attr(not(windows), allow(unused))]

#[cfg(windows)]
pub mod capture;
#[cfg(windows)]
pub mod clipboard;
#[cfg(windows)]
pub mod com;
#[cfg(windows)]
pub mod conflicts;
#[cfg(windows)]
pub mod diagnostics;
#[cfg(windows)]
pub mod dialogs;
#[cfg(windows)]
pub mod displayconfig;
#[cfg(windows)]
pub mod flyout;
#[cfg(windows)]
pub mod gdi;
#[cfg(windows)]
pub mod guard;
#[cfg(windows)]
pub mod hotkey;
#[cfg(windows)]
pub mod http;
#[cfg(windows)]
pub mod input;
#[cfg(windows)]
pub mod input_sim;
#[cfg(windows)]
pub mod ipc;
#[cfg(windows)]
pub mod keyboard;
#[cfg(windows)]
pub mod layered;
#[cfg(windows)]
pub mod menu;
#[cfg(windows)]
pub mod messages;
#[cfg(windows)]
pub mod monitors;
#[cfg(windows)]
pub mod paths;
#[cfg(windows)]
pub mod png;
#[cfg(windows)]
pub mod process;
#[cfg(windows)]
pub mod sound;
#[cfg(windows)]
pub mod startup;
#[cfg(windows)]
pub mod theme;
#[cfg(windows)]
pub mod tray;
#[cfg(windows)]
pub mod util;
#[cfg(windows)]
pub mod window;
#[cfg(windows)]
pub mod winpos;

#[cfg(windows)]
pub use util::Hwnd;
