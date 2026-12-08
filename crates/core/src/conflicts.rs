//! Conflicts with other window-snapping tools that react to the same drag.
//!
//! PowerToys FancyZones snaps windows on drag too. With "Hold Shift to activate zones while
//! dragging" on (its default) it reacts to Shift-drags; with it off it snaps every drag unless
//! Shift is held. Either way, if our modifier makes both apps react to the same drag, both move
//! the window and whichever places it last wins. Detection lives in `newborg-platform`
//! (`conflicts::fancyzones`); the pure parts are here so they can be tested on any host.

use crate::settings::SnapModifier;

/// What we know about a running FancyZones instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FancyZonesInfo {
    /// FancyZones' "Hold Shift to activate zones while dragging" setting.
    pub shift_drag: bool,
}

/// How FancyZones and our snap modifier would fight over the same drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FancyZonesConflict {
    /// Both apps snap on Shift-drag.
    BothUseShift,
    /// FancyZones snaps every drag without Shift, so our Ctrl/Alt drags trigger it too.
    SnapsEveryDrag,
}

/// Reads `properties.fancyzones_shiftDrag.value` from FancyZones' `settings.json`. Anything
/// missing or unreadable means FancyZones' default (`true`).
pub fn fancyzones_shift_drag(settings_json: &str) -> bool {
    let text = settings_json.trim_start_matches('\u{feff}');
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("properties")?.get("fancyzones_shiftDrag")?.get("value")?.as_bool())
        .unwrap_or(true)
}

/// The conflict between a detected FancyZones (if running) and our current modifier. With Snap
/// disabled we never react to drags, so there is nothing to fight over.
pub fn fancyzones_conflict(
    fancyzones: Option<FancyZonesInfo>,
    snap_enabled: bool,
    modifier: SnapModifier,
) -> Option<FancyZonesConflict> {
    if !snap_enabled {
        return None;
    }
    let fz = fancyzones?;
    match (fz.shift_drag, modifier) {
        (true, SnapModifier::Shift) => Some(FancyZonesConflict::BothUseShift),
        (false, SnapModifier::Ctrl | SnapModifier::Alt) => Some(FancyZonesConflict::SnapsEveryDrag),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_ON: &str = r##"{
        "version": "1.0",
        "name": "FancyZones",
        "properties": {
            "fancyzones_shiftDrag": { "value": true },
            "fancyzones_mouseSwitch": { "value": false },
            "fancyzones_zoneHighlightColor": { "value": "#0078D7" }
        }
    }"##;

    #[test]
    fn reads_shift_drag_value() {
        assert!(fancyzones_shift_drag(SAMPLE_ON));
        let off = SAMPLE_ON.replace(
            r#""fancyzones_shiftDrag": { "value": true }"#,
            r#""fancyzones_shiftDrag": { "value": false }"#,
        );
        assert!(!fancyzones_shift_drag(&off));
        // UTF-8 BOM as written by some editors.
        assert!(!fancyzones_shift_drag(&format!("\u{feff}{off}")));
    }

    #[test]
    fn missing_or_broken_means_default_on() {
        assert!(fancyzones_shift_drag(""));
        assert!(fancyzones_shift_drag("not json"));
        assert!(fancyzones_shift_drag(r#"{"properties":{}}"#));
        assert!(fancyzones_shift_drag(r#"{"properties":{"fancyzones_shiftDrag":{}}}"#));
        assert!(fancyzones_shift_drag(r#"{"properties":{"fancyzones_shiftDrag":{"value":"no"}}}"#));
        assert!(fancyzones_shift_drag(r#"{"properties":{"fancyzones_shiftDrag":true}}"#));
    }

    #[test]
    fn conflict_matrix() {
        let on = Some(FancyZonesInfo { shift_drag: true });
        let off = Some(FancyZonesInfo { shift_drag: false });
        assert_eq!(
            fancyzones_conflict(on, true, SnapModifier::Shift),
            Some(FancyZonesConflict::BothUseShift)
        );
        assert_eq!(fancyzones_conflict(on, true, SnapModifier::Ctrl), None);
        assert_eq!(fancyzones_conflict(on, true, SnapModifier::Alt), None);
        assert_eq!(fancyzones_conflict(off, true, SnapModifier::Shift), None);
        assert_eq!(
            fancyzones_conflict(off, true, SnapModifier::Ctrl),
            Some(FancyZonesConflict::SnapsEveryDrag)
        );
        assert_eq!(
            fancyzones_conflict(off, true, SnapModifier::Alt),
            Some(FancyZonesConflict::SnapsEveryDrag)
        );
        for m in SnapModifier::ALL {
            assert_eq!(fancyzones_conflict(None, true, m), None);
        }
    }

    #[test]
    fn no_conflict_when_snap_disabled() {
        for shift_drag in [true, false] {
            let fz = Some(FancyZonesInfo { shift_drag });
            for m in SnapModifier::ALL {
                assert_eq!(fancyzones_conflict(fz, false, m), None);
            }
        }
        for m in SnapModifier::ALL {
            assert_eq!(fancyzones_conflict(None, false, m), None);
        }
    }
}
