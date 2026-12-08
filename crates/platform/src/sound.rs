//! Asynchronous system feedback sounds (`PlaySoundW`), matching Mac sounds 1057 (resize)
//! and 1108 (capture). Respects the Windows sound scheme and volume/mute without blocking.

use crate::util::wide;
use newborg_core::feedback::Sound;
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT, SND_SYSTEM};

/// Plays a non-blocking Windows system sound for `sound`. Silently does nothing if Windows
/// sounds are muted or the alias is unassigned.
pub fn play(sound: Sound) {
    let (primary, fallback) = match sound {
        Sound::Resize => ("SystemNotification", "SystemDefault"),
        Sound::Capture => ("SystemAsterisk", "SystemDefault"),
    };
    let flags = SND_ALIAS | SND_ASYNC | SND_NODEFAULT | SND_SYSTEM;
    let p = wide(primary);
    // SAFETY: `p` is a NUL-terminated UTF-16 sound alias name; PlaySoundW copies/resolves it
    // before returning and plays asynchronously.
    if unsafe { PlaySoundW(PCWSTR(p.as_ptr()), None, flags) }.as_bool() {
        return;
    }
    let f = wide(fallback);
    // SAFETY: same as above with fallback alias.
    let _ = unsafe { PlaySoundW(PCWSTR(f.as_ptr()), None, flags) };
}
