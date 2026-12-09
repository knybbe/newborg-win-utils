//! # newborg-core
//!
//! Pure, safe, platform-independent logic of Newborg Win Utils. Everything that can be decided
//! without touching Win32 lives here so it can be unit-tested, fuzzed and checked against the
//! language-neutral golden vectors in `spec/vectors`.
//!
//! All geometry is in **physical pixels** (Windows per-monitor-v2 DPI awareness), top-left
//! origin, y grows downward.

pub mod conflicts;
pub mod diagnostics;
pub mod dialog_layout;
pub mod display;
pub mod drag;
pub mod duo;
pub mod editing;
pub mod editor_session;
pub mod features;
pub mod feedback;
pub mod flyout;
pub mod geometry;
pub mod gridtransfer;
pub mod health;
pub mod hotkeys;
pub mod ipc;
pub mod keymap;
pub mod layout;
pub mod layout_rows;
pub mod library;
pub mod logfile;
pub mod placement;
pub mod raster;
pub mod screenshot;
pub mod selection;
pub mod settings;
pub mod snap_style;
pub mod store;
pub mod target;
pub mod tray;
pub mod update;
pub mod window_menu;

pub use geometry::{PixelPoint, PixelRect};

/// Product version shown in Settings → About.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Short git commit hash embedded at build time (or `"unknown"` outside git).
pub const BUILD_COMMIT: &str = env!("NEWBORG_BUILD_COMMIT");
