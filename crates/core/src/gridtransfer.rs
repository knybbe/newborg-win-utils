//! Snap grid exchange (`newborg-snap-grid`, schema 1): one display's grid as clipboard text,
//! shared with Newborg Mac Utils. The binding contract is `docs/snap-grid-format.md`.
//!
//! * [`GridTransfer`] is the wire shape; [`GridTransfer::encode`] / [`decode`] convert it to/from
//!   pretty JSON with sorted keys.
//! * [`plan_import`] decides how a grid lands on a connected display (pixel-size compatibility,
//!   exact copy or proportional edge scaling) without touching any library.
//! * [`UndoGrid`] applies a plan to a [`LayoutLibrary`] and can revert it once.
//! * [`DisplayCatalog`] remembers display names (`display-catalog.json`) so that grids of
//!   displays that are not connected can be listed by name ([`inactive_displays`]).

use crate::display::DisplayLayoutKey;
use crate::geometry::PixelRect;
use crate::layout::{encode_sorted_pretty, LayoutId, LayoutValidationError, Zone, ZoneLayout};
use crate::library::{LayoutLibrary, LayoutLibraryError};
use crate::store::{FileSystem, JsonFileStore, StoreError};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;

pub const FORMAT: &str = "newborg-snap-grid";
pub const SCHEMA: i64 = 1;
/// Largest accepted clipboard text (bytes, after trimming).
pub const MAX_BYTES: usize = 1024 * 1024;
/// Largest display dimension accepted on read.
pub const MAX_PIXELS: i32 = 32768;
/// Longest display name written.
pub const MAX_NAME_CHARS: usize = 120;
pub const APP_NAME: &str = "Newborg Win Utils";
pub const PLATFORM: &str = "Windows";
pub const UNKNOWN_DISPLAY: &str = "Unknown display";
/// Preview note for an adjusted plan (spec wording).
pub const ADJUSTED_NOTE: &str = "Zones are adjusted slightly to fit the usable area (taskbar / menu bar)";

/// The display a grid was saved on. Only the pixel size decides compatibility.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GridDisplay {
    pub pixel_width: i32,
    pub pixel_height: i32,
    pub logical_width: i32,
    pub logical_height: i32,
    #[serde(default)]
    pub rotation_degrees: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale_percent: Option<u32>,
}

/// A `ZoneLayout` without `id` and `displayKey`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GridLayout {
    pub name: String,
    pub usable_rect: PixelRect,
    pub zones: Vec<Zone>,
}

/// One grid of one display, exactly the spec shape.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GridTransfer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    pub display: GridDisplay,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub format: String,
    pub layout: GridLayout,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    pub schema_version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GridTransferError {
    /// Nothing (or only whitespace) on the clipboard.
    Empty,
    TooLarge,
    /// Not JSON, or JSON without `"format": "newborg-snap-grid"`.
    NotAGrid,
    NewerVersion(i64),
    Malformed(String),
    InvalidZones(LayoutValidationError),
    PixelMismatch {
        grid: (i32, i32),
        target_name: String,
        target: (i32, i32),
    },
    /// Scaling to the target usable area would make a zone smaller than 1 px.
    TooSmall,
    /// The scaled grid does not validate against the target usable area.
    DoesNotFit(LayoutValidationError),
}

impl GridTransferError {
    /// Stable machine-readable name.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::TooLarge => "tooLarge",
            Self::NotAGrid => "notAGrid",
            Self::NewerVersion(_) => "newerVersion",
            Self::Malformed(_) => "malformed",
            Self::InvalidZones(_) => "invalidZones",
            Self::PixelMismatch { .. } => "pixelMismatch",
            Self::TooSmall => "tooSmall",
            Self::DoesNotFit(_) => "doesNotFit",
        }
    }

    /// True when the grid came from a newer schema version and the user needs a newer Newborg build.
    pub fn needs_update(&self) -> bool {
        matches!(self, Self::NewerVersion(_))
    }
}

/// The spec's refusal sentence for a pixel-size mismatch.
pub fn pixel_mismatch_message(grid: (i32, i32), target_name: &str, target: (i32, i32)) -> String {
    format!(
        "This grid is for a {} × {} px screen, but “{}” is {} × {} px. A grid can only be copied to a screen with the same pixel size.",
        grid.0, grid.1, target_name, target.0, target.1
    )
}

impl fmt::Display for GridTransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "The clipboard is empty. Use “Copy Grid” in Newborg first."),
            Self::TooLarge => write!(f, "The clipboard holds too much text to be a Newborg snap grid."),
            Self::NotAGrid => write!(
                f,
                "The clipboard doesn’t contain a Newborg snap grid. Use “Copy Grid” in Newborg first."
            ),
            Self::NewerVersion(v) => write!(
                f,
                "This grid came from a newer version of Newborg (format version {v}). Update Newborg Win Utils to paste it."
            ),
            Self::Malformed(m) => write!(f, "The snap grid on the clipboard is damaged ({m})."),
            Self::InvalidZones(e) => write!(f, "The snap grid on the clipboard has invalid zones: {e}"),
            Self::PixelMismatch { grid, target_name, target } => {
                f.write_str(&pixel_mismatch_message(*grid, target_name, *target))
            }
            Self::TooSmall => write!(
                f,
                "The grid can’t be fitted to this screen’s usable area: some zones would become too small."
            ),
            Self::DoesNotFit(e) => write!(f, "The grid can’t be fitted to this screen’s usable area ({e})"),
        }
    }
}

impl std::error::Error for GridTransferError {}

fn trimmed_name(name: &str) -> Option<String> {
    let t = name.trim();
    (!t.is_empty()).then(|| t.chars().take(MAX_NAME_CHARS).collect::<String>().trim_end().to_string())
}

impl GridTransfer {
    /// The exchange value for one saved layout (written by this app).
    pub fn from_layout(layout: &ZoneLayout, display_name: &str) -> Self {
        let k = &layout.display_key;
        GridTransfer {
            app: Some(APP_NAME.to_string()),
            app_version: Some(crate::VERSION.to_string()),
            display: GridDisplay {
                pixel_width: k.pixel_width,
                pixel_height: k.pixel_height,
                logical_width: k.logical_width,
                logical_height: k.logical_height,
                rotation_degrees: k.rotation_degrees,
                vendor_id: Some(k.vendor_id),
                product_id: Some(k.product_id),
                scale_percent: k.scale_percent,
            },
            display_name: trimmed_name(display_name),
            format: FORMAT.to_string(),
            layout: GridLayout {
                name: layout.name.clone(),
                usable_rect: layout.usable_rect,
                zones: layout.zones.clone(),
            },
            platform: Some(PLATFORM.to_string()),
            schema_version: SCHEMA,
        }
    }

    /// Pretty JSON with sorted keys, trailing newline.
    pub fn encode(&self) -> String {
        let bytes = encode_sorted_pretty(self).unwrap_or_default();
        String::from_utf8(bytes).unwrap_or_default()
    }

    /// Display name for previews ("Unknown display" when the grid carries none).
    pub fn display_name_or_default(&self) -> &str {
        self.display_name.as_deref().filter(|n| !n.trim().is_empty()).unwrap_or(UNKNOWN_DISPLAY)
    }

    pub fn pixel_size(&self) -> (i32, i32) {
        (self.display.pixel_width, self.display.pixel_height)
    }

    /// "3840 × 2160 px".
    pub fn size_label(&self) -> String {
        format!("{} × {} px", self.display.pixel_width, self.display.pixel_height)
    }

    fn validate(&self) -> Result<(), GridTransferError> {
        let d = &self.display;
        let dims = [
            ("pixelWidth", d.pixel_width),
            ("pixelHeight", d.pixel_height),
            ("logicalWidth", d.logical_width),
            ("logicalHeight", d.logical_height),
        ];
        for (name, v) in dims {
            if !(1..=MAX_PIXELS).contains(&v) {
                return Err(GridTransferError::Malformed(format!("display {name} {v} is out of range")));
            }
        }
        if ![0, 90, 180, 270].contains(&d.rotation_degrees) {
            return Err(GridTransferError::Malformed(format!(
                "display rotation {} is not 0, 90, 180 or 270",
                d.rotation_degrees
            )));
        }
        let canvas = PixelRect::new(0, 0, d.pixel_width, d.pixel_height);
        let u = &self.layout.usable_rect;
        if !u.is_positive() || !canvas.contains_rect(u) {
            return Err(GridTransferError::Malformed("the usable area is outside the display".into()));
        }
        self.as_layout(DisplayLayoutKey::for_monitor(0, 0, 1, 1, 100, 0, ""))
            .validate(1)
            .map_err(GridTransferError::InvalidZones)
    }

    /// The grid as a (not yet stored) layout for `key`, with a fresh id and the source geometry.
    fn as_layout(&self, key: DisplayLayoutKey) -> ZoneLayout {
        ZoneLayout::new(self.layout.name.clone(), key, self.layout.usable_rect, self.layout.zones.clone())
    }
}

/// Decodes and validates clipboard text. Surrounding whitespace is ignored; unknown fields too.
pub fn decode(text: &str) -> Result<GridTransfer, GridTransferError> {
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if text.is_empty() {
        return Err(GridTransferError::Empty);
    }
    if text.len() > MAX_BYTES {
        return Err(GridTransferError::TooLarge);
    }
    let probe: serde_json::Value = serde_json::from_str(text).map_err(|_| GridTransferError::NotAGrid)?;
    if probe.get("format").and_then(|f| f.as_str()) != Some(FORMAT) {
        return Err(GridTransferError::NotAGrid);
    }
    let version = probe
        .get("schemaVersion")
        .ok_or_else(|| GridTransferError::Malformed("missing “schemaVersion”".into()))?
        .as_i64()
        .ok_or_else(|| GridTransferError::Malformed("schemaVersion is not an integer".into()))?;
    if version > SCHEMA {
        return Err(GridTransferError::NewerVersion(version));
    }
    if version != SCHEMA {
        return Err(GridTransferError::Malformed(format!("unsupported schemaVersion {version}")));
    }
    let mut t: GridTransfer =
        serde_json::from_value(probe).map_err(|e| GridTransferError::Malformed(e.to_string()))?;
    t.display_name = t.display_name.as_deref().and_then(trimmed_name);
    t.validate()?;
    Ok(t)
}

/// What applying a grid to a connected display would do. Nothing is changed yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportPlan {
    /// The new layout (fresh id, target key, `usableRect` = target usable area).
    pub layout: ZoneLayout,
    /// True when the zones were scaled to fit the target usable area.
    pub adjusted: bool,
    /// True when the target already had an active layout (it stays saved, just not active).
    pub replaces: bool,
}

#[inline]
fn round_half_up_div(a: i64, b: i64) -> i64 {
    // a >= 0, b > 0 (spec): (2a + b) / (2b)
    (2 * a + b) / (2 * b)
}

fn map_edge(v: i32, s0: i32, s_len: i32, t0: i32, t_len: i32) -> i64 {
    let rel = i64::from(v) - i64::from(s0);
    i64::from(t0) + round_half_up_div(rel.max(0) * i64::from(t_len), i64::from(s_len))
}

/// Proportional EDGE scaling from `from` to `to` (spec step 2). Shared edges stay shared.
/// Every resulting zone is at least 1 px in both directions, else `TooSmall`.
pub fn scale_zones(zones: &[Zone], from: &PixelRect, to: &PixelRect) -> Result<Vec<Zone>, GridTransferError> {
    if !from.is_positive() || !to.is_positive() {
        return Err(GridTransferError::TooSmall);
    }
    let mut out = Vec::with_capacity(zones.len());
    for z in zones {
        let r = &z.rect;
        let x0 = map_edge(r.min_x(), from.x, from.width, to.x, to.width);
        let x1 = map_edge(r.max_x(), from.x, from.width, to.x, to.width);
        let y0 = map_edge(r.min_y(), from.y, from.height, to.y, to.height);
        let y1 = map_edge(r.max_y(), from.y, from.height, to.y, to.height);
        if x1 - x0 < 1 || y1 - y0 < 1 {
            return Err(GridTransferError::TooSmall);
        }
        let conv = |v: i64| i32::try_from(v).map_err(|_| GridTransferError::TooSmall);
        out.push(Zone::new(z.id.clone(), PixelRect::from_edges(conv(x0)?, conv(y0)?, conv(x1)?, conv(y1)?)));
    }
    Ok(out)
}

/// True when copying `zones` unchanged from usable `s` into usable `t` would leave a strip with no
/// zone: some zone is flush with a side of `s` and that side of `t` is elsewhere (e.g. a grid that
/// fills the desktop above a 48 px taskbar, pasted on a screen whose usable area reaches the bottom).
pub fn flush_edges_move(zones: &[Zone], s: &PixelRect, t: &PixelRect) -> bool {
    (s.min_x() != t.min_x() && zones.iter().any(|z| z.rect.min_x() == s.min_x()))
        || (s.max_x() != t.max_x() && zones.iter().any(|z| z.rect.max_x() == s.max_x()))
        || (s.min_y() != t.min_y() && zones.iter().any(|z| z.rect.min_y() == s.min_y()))
        || (s.max_y() != t.max_y() && zones.iter().any(|z| z.rect.max_y() == s.max_y()))
}

/// Places zones saved for `source_usable` into `target_usable`: exact copy when every zone fits
/// and no zone is flush with a usable side that moves (`flush_edges_move`), else proportional
/// edge scaling, so the copy tiles the target exactly like the source (no overlap, no new gap). Returns the zones and whether they were adjusted. The result
/// always validates against `target_usable` (`name` is only used for validation).
pub fn fit_zones(
    name: &str,
    zones: &[Zone],
    source_usable: &PixelRect,
    target_usable: &PixelRect,
) -> Result<(Vec<Zone>, bool), GridTransferError> {
    let (zones, adjusted) = if zones.iter().all(|z| target_usable.contains_rect(&z.rect))
        && !flush_edges_move(zones, source_usable, target_usable)
    {
        (zones.to_vec(), false)
    } else {
        (scale_zones(zones, source_usable, target_usable)?, true)
    };
    let probe = ZoneLayout {
        id: LayoutId(uuid::Uuid::nil()),
        name: name.to_string(),
        display_key: DisplayLayoutKey::for_monitor(0, 0, 1, 1, 100, 0, ""),
        usable_rect: *target_usable,
        zones,
    };
    match probe.validate(1) {
        Ok(()) => Ok((probe.zones, adjusted)),
        Err(LayoutValidationError::TooSmall(_) | LayoutValidationError::NonPositive(_)) => {
            Err(GridTransferError::TooSmall)
        }
        Err(e) => Err(GridTransferError::DoesNotFit(e)),
    }
}

/// Builds the import plan for a connected target display (spec "Compatibility and the import
/// plan"). `existing_active` is the target's current active layout, if any.
pub fn plan_import(
    grid: &GridTransfer,
    target_key: &DisplayLayoutKey,
    target_name: &str,
    target_usable: &PixelRect,
    existing_active: Option<&ZoneLayout>,
) -> Result<ImportPlan, GridTransferError> {
    let target = (target_key.pixel_width, target_key.pixel_height);
    if grid.pixel_size() != target {
        return Err(GridTransferError::PixelMismatch {
            grid: grid.pixel_size(),
            target_name: target_name.trim().to_string(),
            target,
        });
    }
    let (zones, adjusted) =
        fit_zones(&grid.layout.name, &grid.layout.zones, &grid.layout.usable_rect, target_usable)?;
    let layout = ZoneLayout::new(grid.layout.name.clone(), target_key.clone(), *target_usable, zones);
    Ok(ImportPlan { layout, adjusted, replaces: existing_active.is_some() })
}

/// One-shot, in-memory undo of an applied grid (spec "Undo").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoGrid {
    pub key: DisplayLayoutKey,
    /// The target's active layout before the apply (`None` = it had none).
    pub previous: Option<LayoutId>,
    /// The layout that the apply added.
    pub added: LayoutId,
}

impl UndoGrid {
    /// Adds `layout` (already planned for its display key) and makes it active. All-or-nothing:
    /// on error the library is unchanged.
    pub fn apply(lib: &mut LayoutLibrary, layout: ZoneLayout) -> Result<UndoGrid, LayoutLibraryError> {
        let key = layout.display_key.clone();
        let previous = lib.active_layout(&key).map(|l| l.id);
        let added = layout.id;
        if lib.layout(added).is_some() {
            return Err(LayoutLibraryError::UnknownLayout);
        }
        lib.save_and_activate(layout)?;
        Ok(UndoGrid { key, previous, added })
    }

    /// Restores the previous active layout (or none) and removes the added layout. Returns false
    /// (and changes nothing) when the added layout no longer exists.
    pub fn undo(&self, lib: &mut LayoutLibrary) -> bool {
        if lib.layout(self.added).is_none() {
            return false;
        }
        lib.remove(self.added);
        lib.document.assignments.retain(|a| a.display_key != self.key);
        if let Some(prev) = self.previous {
            // The previous layout may have been deleted meanwhile; then the display has none.
            let _ = lib.assign(prev, &self.key);
        }
        true
    }
}

/// One remembered display name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    pub key: DisplayLayoutKey,
    pub name: String,
}

/// `display-catalog.json`: names of displays seen before (newest last).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayCatalog {
    pub schema_version: i64,
    pub displays: Vec<CatalogEntry>,
}

impl Default for DisplayCatalog {
    fn default() -> Self {
        DisplayCatalog { schema_version: Self::SCHEMA, displays: Vec::new() }
    }
}

impl DisplayCatalog {
    pub const SCHEMA: i64 = 1;
    pub const MAX_ENTRIES: usize = 200;
    pub const FILE_NAME: &'static str = "display-catalog.json";

    /// The store for `display-catalog.json` in `dir` (the directory of `layouts.json`).
    pub fn store<F: FileSystem>(dir: &Path, fs: F) -> JsonFileStore<DisplayCatalog, F> {
        JsonFileStore::new(dir.join(Self::FILE_NAME), fs)
            // Tolerate a UTF-8 byte-order mark (Windows editors and PowerShell 5 add one).
            .with_decoder(|d| {
                let d = d.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(d);
                serde_json::from_slice(d).map_err(|e| e.to_string())
            })
            .with_validator(|c: &DisplayCatalog| {
                if c.schema_version != Self::SCHEMA {
                    return Err(format!("unsupported schemaVersion {}", c.schema_version));
                }
                Ok(())
            })
    }

    /// Missing or corrupt file = empty catalog (a corrupt file is never fatal).
    pub fn load<F: FileSystem>(store: &JsonFileStore<DisplayCatalog, F>) -> DisplayCatalog {
        match store.load() {
            Ok(Some(mut c)) => {
                c.trim_to_cap();
                c
            }
            // Missing, unreadable or corrupt: ignored (never blocks layouts).
            Ok(None) | Err(_) => DisplayCatalog::default(),
        }
    }

    pub fn lookup(&self, key: &DisplayLayoutKey) -> Option<&str> {
        self.displays.iter().rev().find(|e| &e.key == key).map(|e| e.name.as_str())
    }

    /// Records connected displays. Returns true when anything changed (a name is new or
    /// changed); unchanged entries keep their position. At most 200 entries, oldest evicted.
    pub fn update<'a>(&mut self, seen: impl IntoIterator<Item = (&'a DisplayLayoutKey, &'a str)>) -> bool {
        let mut changed = false;
        for (key, name) in seen {
            let Some(name) = trimmed_name(name) else { continue };
            match self.displays.iter().position(|e| &e.key == key) {
                Some(i) if self.displays[i].name == name => {}
                Some(i) => {
                    self.displays.remove(i);
                    self.displays.push(CatalogEntry { key: key.clone(), name });
                    changed = true;
                }
                None => {
                    self.displays.push(CatalogEntry { key: key.clone(), name });
                    changed = true;
                }
            }
        }
        self.trim_to_cap();
        changed
    }

    fn trim_to_cap(&mut self) {
        if self.displays.len() > Self::MAX_ENTRIES {
            let excess = self.displays.len() - Self::MAX_ENTRIES;
            self.displays.drain(..excess);
        }
    }

    /// Load, update, and save only when something changed. Returns whether it wrote.
    pub fn record_connected<'a, F: FileSystem>(
        store: &JsonFileStore<DisplayCatalog, F>,
        seen: impl IntoIterator<Item = (&'a DisplayLayoutKey, &'a str)>,
    ) -> Result<bool, StoreError> {
        let mut c = Self::load(store);
        if !c.update(seen) {
            return Ok(false);
        }
        store.save(&c)?;
        Ok(true)
    }
}

/// A saved grid whose display is not connected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InactiveDisplay<'a> {
    pub key: &'a DisplayLayoutKey,
    /// Catalog name, else "Saved screen".
    pub name: String,
    /// True when the name came from the catalog.
    pub named: bool,
    /// The assigned layout, else the first saved layout for the key.
    pub layout: &'a ZoneLayout,
}

pub const SAVED_SCREEN: &str = "Saved screen";

/// Distinct display keys in saved layouts or assignments that are not connected (spec
/// "Inactive displays"), in first-appearance order.
pub fn inactive_displays<'a>(
    lib: &'a LayoutLibrary,
    connected: &[DisplayLayoutKey],
    catalog: &DisplayCatalog,
) -> Vec<InactiveDisplay<'a>> {
    let doc = &lib.document;
    let keys =
        doc.layouts.iter().map(|l| &l.display_key).chain(doc.assignments.iter().map(|a| &a.display_key));
    let mut out: Vec<InactiveDisplay<'a>> = Vec::new();
    for key in keys {
        if connected.contains(key) || out.iter().any(|d| d.key == key) {
            continue;
        }
        let Some(layout) = lib.active_layout(key).or_else(|| lib.layouts_for(key).into_iter().next()) else {
            continue;
        };
        let (name, named) = match catalog.lookup(key) {
            Some(n) => (n.to_string(), true),
            None => (SAVED_SCREEN.to_string(), false),
        };
        out.push(InactiveDisplay { key: &layout.display_key, name, named, layout });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editing::LayoutTemplate;
    use crate::store::MemFs;

    const GOLDEN_MAC: &str = include_str!("../../../docs/fixtures/snap-grid-golden-mac.json");
    const GOLDEN_WIN: &str = include_str!("../../../docs/fixtures/snap-grid-golden-windows.json");

    fn dell() -> DisplayLayoutKey {
        DisplayLayoutKey::for_monitor(4268, 41120, 3840, 2160, 150, 0, "DELL U4320Q")
    }

    fn lg_100() -> DisplayLayoutKey {
        DisplayLayoutKey::for_monitor(19501, 29459, 3840, 2160, 100, 0, "LG HDR 4K")
    }

    fn qhd() -> DisplayLayoutKey {
        DisplayLayoutKey::for_monitor(7, 8, 2560, 1440, 100, 0, "LG QHD")
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> PixelRect {
        PixelRect::new(x, y, w, h)
    }

    fn json(s: &str) -> serde_json::Value {
        serde_json::from_str(s).unwrap()
    }

    fn set(v: &mut serde_json::Value, path: &[&str], new: serde_json::Value) {
        let pointer: String = path.iter().map(|p| format!("/{p}")).collect();
        *v.pointer_mut(&pointer).unwrap() = new;
    }

    fn mutated(path: &[&str], new: serde_json::Value) -> String {
        let mut v = json(GOLDEN_WIN);
        set(&mut v, path, new);
        v.to_string()
    }

    /// No overlap, all inside `area`, and together they cover it (no gap).
    fn assert_tiles(zones: &[Zone], area: &PixelRect) {
        assert!(no_overlaps(zones), "overlap in {zones:?}");
        assert!(zones.iter().all(|z| area.contains_rect(&z.rect)), "outside {area}: {zones:?}");
        assert_eq!(zones.iter().map(|z| z.rect.area()).sum::<i64>(), area.area(), "gap in {area}");
    }

    fn no_overlaps(zones: &[Zone]) -> bool {
        zones.iter().enumerate().all(|(i, a)| zones[i + 1..].iter().all(|b| !a.rect.intersects(&b.rect)))
    }

    #[test]
    fn decodes_both_golden_files() {
        let mac = decode(GOLDEN_MAC).unwrap();
        assert_eq!(mac.platform.as_deref(), Some("macOS"));
        assert_eq!(mac.display_name.as_deref(), Some("LG HDR 4K"));
        assert_eq!(mac.pixel_size(), (3840, 2160));
        assert_eq!(mac.display.scale_percent, None);
        assert_eq!(mac.layout.usable_rect, rect(0, 50, 3840, 2110));
        assert_eq!(mac.layout.zones.len(), 2);

        let win = decode(GOLDEN_WIN).unwrap();
        assert_eq!(win.platform.as_deref(), Some("Windows"));
        assert_eq!(win.display.scale_percent, Some(150));
        assert_eq!(win.layout.name, "Home");
        assert_eq!(win.layout.zones[2].rect, rect(2560, 0, 1280, 2112));
    }

    #[test]
    fn golden_re_encode_is_equal() {
        for g in [GOLDEN_MAC, GOLDEN_WIN] {
            let t = decode(g).unwrap();
            assert_eq!(json(&t.encode()), json(g));
        }
    }

    #[test]
    fn encode_from_layout_matches_windows_golden() {
        let win = decode(GOLDEN_WIN).unwrap();
        let l = ZoneLayout::new("Home", dell(), win.layout.usable_rect, win.layout.zones.clone());
        let mut t = GridTransfer::from_layout(&l, "  DELL U4320Q ");
        assert_eq!(t.app_version.as_deref(), Some(crate::VERSION));
        t.app_version = win.app_version.clone();
        assert_eq!(json(&t.encode()), json(GOLDEN_WIN));
        // No machine-specific data.
        let text = t.encode();
        assert!(
            !text.contains(&l.id.to_string()) && !text.contains("nameHint") && !text.contains("displayKey")
        );
        // Sorted keys, pretty-printed.
        assert!(text.find("\"app\"").unwrap() < text.find("\"display\"").unwrap());
        assert!(text.find("\"platform\"").unwrap() < text.find("\"schemaVersion\"").unwrap());
        assert!(text.contains("\n  \"format\": \"newborg-snap-grid\""));
    }

    #[test]
    fn round_trip() {
        let l = LayoutTemplate::ThreeColumns.make_layout("Mine", qhd(), rect(0, 0, 2560, 1392));
        let t = GridTransfer::from_layout(&l, "LG QHD");
        let back = decode(&format!("\n\t{}  \n", t.encode())).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn display_name_trimmed_and_capped() {
        let l = LayoutTemplate::TwoColumns.make_layout("x", qhd(), rect(0, 0, 2560, 1392));
        let long = "N".repeat(500);
        assert_eq!(
            GridTransfer::from_layout(&l, &long).display_name.unwrap().chars().count(),
            MAX_NAME_CHARS
        );
        let blank = GridTransfer::from_layout(&l, "   ");
        assert_eq!(blank.display_name, None);
        assert_eq!(blank.display_name_or_default(), UNKNOWN_DISPLAY);
        assert!(!blank.encode().contains("displayName"));
        // Optional fields may be absent on read.
        let mut v = json(GOLDEN_MAC);
        for k in ["app", "appVersion", "platform", "displayName"] {
            v.as_object_mut().unwrap().remove(k);
        }
        v["display"].as_object_mut().unwrap().remove("rotationDegrees");
        let t = decode(&v.to_string()).unwrap();
        assert_eq!(t.display_name_or_default(), UNKNOWN_DISPLAY);
        assert_eq!(t.display.rotation_degrees, 0);
    }

    #[test]
    fn unknown_fields_ignored() {
        let mut v = json(GOLDEN_WIN);
        v["futureThing"] = serde_json::json!({"a": 1});
        v["layout"]["zones"][0]["color"] = serde_json::json!("red");
        assert!(decode(&v.to_string()).is_ok());
    }

    #[test]
    fn refusals() {
        let kind = |s: &str| decode(s).unwrap_err().kind();
        assert_eq!(kind(""), "empty");
        assert_eq!(kind("  \r\n "), "empty");
        assert_eq!(kind("hello"), "notAGrid");
        assert_eq!(kind("{\"schemaVersion\":1}"), "notAGrid");
        assert_eq!(kind("[1,2]"), "notAGrid");
        assert_eq!(kind(&mutated(&["format"], "newborg-layouts".into())), "notAGrid");
        assert_eq!(kind(&mutated(&["schemaVersion"], 2.into())), "newerVersion");
        assert!(decode(&mutated(&["schemaVersion"], 2.into()))
            .unwrap_err()
            .to_string()
            .contains("newer version"));
        assert_eq!(kind(&mutated(&["schemaVersion"], 0.into())), "malformed");
        assert_eq!(kind(&mutated(&["schemaVersion"], "1".into())), "malformed");
        assert_eq!(kind(&mutated(&["display"], serde_json::json!({"pixelWidth": 1}))), "malformed");
        assert_eq!(kind(&mutated(&["display", "pixelWidth"], 0.into())), "malformed");
        assert_eq!(kind(&mutated(&["display", "pixelHeight"], 40000.into())), "malformed");
        assert_eq!(kind(&mutated(&["display", "rotationDegrees"], 45.into())), "malformed");
        assert_eq!(
            kind(&mutated(
                &["layout", "usableRect"],
                serde_json::json!({"x":0,"y":0,"width":3841,"height":2112})
            )),
            "malformed"
        );
        assert_eq!(kind(&mutated(&["layout", "name"], "  ".into())), "invalidZones");
        assert_eq!(kind(&mutated(&["layout", "zones"], serde_json::json!([]))), "invalidZones");
        // Overlap.
        assert_eq!(
            decode(&mutated(&["layout", "zones", "1", "rect", "x"], 1000.into())).unwrap_err(),
            GridTransferError::InvalidZones(LayoutValidationError::Overlap("zone-1".into(), "zone-2".into()))
        );
        // Outside usable.
        assert_eq!(
            decode(&mutated(&["layout", "zones", "0", "rect", "height"], 2113.into())).unwrap_err().kind(),
            "invalidZones"
        );
        // Duplicate ids.
        assert_eq!(kind(&mutated(&["layout", "zones", "1", "id"], "zone-1".into())), "invalidZones");
        // Too large.
        let big = format!("{}{}", GOLDEN_WIN, " ".repeat(10)) + &"x".repeat(MAX_BYTES);
        assert_eq!(kind(&big), "tooLarge");
    }

    #[test]
    fn friendly_messages() {
        assert!(GridTransferError::Empty.to_string().contains("clipboard is empty"));
        assert!(GridTransferError::Empty.to_string().contains("Copy Grid"));
        assert!(GridTransferError::NotAGrid.to_string().contains("doesn’t contain a Newborg snap grid"));
        assert!(GridTransferError::NotAGrid.to_string().contains("Copy Grid"));
        assert!(GridTransferError::NewerVersion(2).needs_update());
        assert!(!GridTransferError::NotAGrid.needs_update());
        assert!(GridTransferError::NewerVersion(2).to_string().contains("newer version of Newborg"));
    }

    #[test]
    fn pixel_mismatch_refused_with_spec_text() {
        let t = decode(GOLDEN_WIN).unwrap();
        let e = plan_import(&t, &qhd(), "LG HDR 4K", &rect(0, 0, 2560, 1392), None).unwrap_err();
        assert_eq!(
            e.to_string(),
            "This grid is for a 3840 × 2160 px screen, but “LG HDR 4K” is 2560 × 1440 px. A grid can only be copied to a screen with the same pixel size."
        );
        // Rotated canvas is a different pixel size.
        let rotated = DisplayLayoutKey::for_monitor(1, 2, 2160, 3840, 150, 90, "");
        assert_eq!(
            plan_import(&t, &rotated, "x", &rect(0, 0, 2160, 3792), None).unwrap_err().kind(),
            "pixelMismatch"
        );
    }

    #[test]
    fn exact_copy_when_it_fits_even_with_other_scale() {
        let t = decode(GOLDEN_WIN).unwrap();
        let existing = LayoutTemplate::TwoColumns.make_layout("Old", lg_100(), rect(0, 0, 3840, 2112));
        let p = plan_import(&t, &lg_100(), "LG", &rect(0, 0, 3840, 2112), Some(&existing)).unwrap();
        assert!(!p.adjusted && p.replaces);
        assert_eq!(p.layout.zones, t.layout.zones);
        assert_eq!(p.layout.display_key, lg_100());
        assert_eq!(p.layout.name, "Home");
        // 0.1.16: a grid that fills its usable area grows into a larger one (no 48 px strip
        // without a zone at the bottom).
        let full = rect(0, 0, 3840, 2160);
        let p = plan_import(&t, &lg_100(), "LG", &full, None).unwrap();
        assert!(p.adjusted && !p.replaces);
        assert_eq!(p.layout.usable_rect, full);
        assert!(p.layout.zones.iter().all(|z| z.rect.min_y() == 0 && z.rect.max_y() == 2160));
        let xs: Vec<i32> = p.layout.zones.iter().map(|z| z.rect.min_x()).collect();
        assert_eq!(xs, vec![0, 1280, 2560]);
        assert_tiles(&p.layout.zones, &full);
    }

    #[test]
    fn exact_copy_when_no_zone_touches_a_moved_side() {
        let s = rect(0, 50, 3840, 2110);
        let zones =
            vec![Zone::new("a", rect(400, 300, 1500, 1200)), Zone::new("b", rect(1900, 300, 1500, 1200))];
        let (out, adjusted) = fit_zones("x", &zones, &s, &rect(0, 0, 3840, 2112)).unwrap();
        assert!(!adjusted);
        assert_eq!(out, zones);
    }

    #[test]
    fn mac_grid_onto_shorter_menu_bar_grows_without_gap() {
        let t = decode(GOLDEN_MAC).unwrap();
        let target = rect(0, 25, 3840, 2135);
        let p = plan_import(&t, &dell(), "DELL", &target, None).unwrap();
        assert!(p.adjusted);
        // 1055 * 2135 / 2110 = 1067.5 -> 1068 (same numbers as the Mac test).
        assert_eq!(p.layout.zones[0].rect, rect(0, 25, 3840, 1068));
        assert_eq!(p.layout.zones[1].rect, rect(0, 1093, 3840, 1067));
        assert_tiles(&p.layout.zones, &target);
    }

    #[test]
    fn mac_grid_onto_windows_usable_scales_edges() {
        // Mac usable y=50,h=2110 onto Windows usable y=0,h=2112.
        let t = decode(GOLDEN_MAC).unwrap();
        let target_usable = rect(0, 0, 3840, 2112);
        let p = plan_import(&t, &dell(), "DELL U4320Q", &target_usable, None).unwrap();
        assert!(p.adjusted);
        let z = &p.layout.zones;
        // y: 50 -> 0; 1105 -> round((1055*2112)/2110)=1056; 2160 -> 2112.
        assert_eq!(z[0].rect, rect(0, 0, 3840, 1056));
        assert_eq!(z[1].rect, rect(0, 1056, 3840, 1056));
        assert_eq!(z[0].rect.max_y(), z[1].rect.min_y(), "shared edge stays shared");
        assert!(no_overlaps(z));
        assert_eq!(p.layout.usable_rect, target_usable);
        p.layout.validate(1).unwrap();
        assert_eq!(z[0].id, "zone-1");
    }

    #[test]
    fn windows_grid_onto_mac_usable_scales_edges() {
        let t = decode(GOLDEN_WIN).unwrap();
        let target_usable = rect(0, 50, 3840, 2110);
        let p = plan_import(&t, &lg_100(), "LG HDR 4K", &target_usable, None).unwrap();
        assert!(p.adjusted);
        for (z, x) in p.layout.zones.iter().zip([0, 1280, 2560]) {
            assert_eq!(z.rect, rect(x, 50, 1280, 2110));
        }
        assert!(no_overlaps(&p.layout.zones));
        p.layout.validate(1).unwrap();
    }

    #[test]
    fn scaling_irregular_grid_keeps_edges_shared() {
        // 3 columns + split right column, odd sizes, onto a smaller usable area.
        let s = rect(0, 0, 3840, 2112);
        let zones = vec![
            Zone::new("a", rect(0, 0, 1277, 2112)),
            Zone::new("b", rect(1277, 0, 1283, 2112)),
            Zone::new("c", rect(2560, 0, 1280, 1001)),
            Zone::new("d", rect(2560, 1001, 1280, 1111)),
        ];
        let t = rect(13, 7, 3801, 2041);
        let (out, adjusted) = fit_zones("x", &zones, &s, &t).unwrap();
        assert!(adjusted);
        assert_eq!(out[0].rect.max_x(), out[1].rect.min_x());
        assert_eq!(out[1].rect.max_x(), out[2].rect.min_x());
        assert_eq!(out[2].rect.max_y(), out[3].rect.min_y());
        assert_eq!(out[0].rect.min_x(), t.min_x());
        assert_eq!(out[3].rect.max_y(), t.max_y());
        assert_eq!(out[2].rect.max_x(), t.max_x());
        assert!(no_overlaps(&out));
    }

    #[test]
    fn scaling_refuses_too_small() {
        let s = rect(0, 0, 3840, 2160);
        let zones = vec![Zone::new("a", rect(0, 0, 1, 2160)), Zone::new("b", rect(1, 0, 3839, 2160))];
        assert_eq!(
            fit_zones("x", &zones, &s, &rect(0, 0, 1000, 2000)).unwrap_err(),
            GridTransferError::TooSmall
        );
    }

    #[test]
    fn undo_restores_previous() {
        let mut lib = LayoutLibrary::default();
        let old = LayoutTemplate::TwoColumns.make_layout("Old", lg_100(), rect(0, 0, 3840, 2112));
        lib.save_and_activate(old.clone()).unwrap();
        let before = lib.clone();
        let t = decode(GOLDEN_WIN).unwrap();
        let p =
            plan_import(&t, &lg_100(), "LG", &rect(0, 0, 3840, 2112), lib.active_layout(&lg_100())).unwrap();
        let new_id = p.layout.id;
        let u = UndoGrid::apply(&mut lib, p.layout).unwrap();
        assert_eq!(u.previous, Some(old.id));
        assert_eq!(lib.active_layout(&lg_100()).map(|l| l.id), Some(new_id));
        assert_eq!(lib.document.layouts.len(), 2);
        assert!(u.undo(&mut lib));
        assert_eq!(lib.active_layout(&lg_100()).map(|l| l.id), Some(old.id));
        assert_eq!(lib.document.layouts, before.document.layouts);
        // One-shot: the added layout is gone, a second undo does nothing.
        assert!(!u.undo(&mut lib));
    }

    #[test]
    fn undo_when_previously_none() {
        let mut lib = LayoutLibrary::default();
        let t = decode(GOLDEN_MAC).unwrap();
        let p = plan_import(&t, &dell(), "DELL", &rect(0, 0, 3840, 2112), None).unwrap();
        let u = UndoGrid::apply(&mut lib, p.layout).unwrap();
        assert_eq!(u.previous, None);
        assert!(lib.active_layout(&dell()).is_some());
        assert!(u.undo(&mut lib));
        assert!(lib.active_layout(&dell()).is_none());
        assert!(lib.document.layouts.is_empty() && lib.document.assignments.is_empty());
    }

    #[test]
    fn apply_is_all_or_nothing() {
        let mut lib = LayoutLibrary::default();
        for _ in 0..crate::layout::LayoutDocument::MAX_LAYOUTS {
            lib.upsert(LayoutTemplate::TwoColumns.make_layout("x", qhd(), rect(0, 0, 2560, 1392)));
        }
        let before = lib.clone();
        let l = LayoutTemplate::TwoColumns.make_layout("y", dell(), rect(0, 0, 3840, 2112));
        assert!(UndoGrid::apply(&mut lib, l).is_err());
        assert_eq!(lib, before);
    }

    #[test]
    fn catalog_missing_corrupt_and_cap() {
        let dir = Path::new("/state");
        let store = DisplayCatalog::store(dir, MemFs::default());
        assert_eq!(DisplayCatalog::load(&store), DisplayCatalog::default());
        store.fs().put("/state/display-catalog.json", b"{not json");
        assert_eq!(DisplayCatalog::load(&store), DisplayCatalog::default());
        store.fs().put("/state/display-catalog.json", br#"{"schemaVersion": 9, "displays": []}"#);
        assert_eq!(DisplayCatalog::load(&store), DisplayCatalog::default());
        // A UTF-8 BOM in front of valid JSON is tolerated.
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice(
            br#"{"schemaVersion": 1, "displays": [{"key": {"vendorId": 4268, "productId": 41120, "pixelWidth": 3840, "pixelHeight": 2160, "logicalWidth": 2560, "logicalHeight": 1440, "rotationDegrees": 0, "scalePercent": 150}, "name": "Bom Screen"}]}"#,
        );
        store.fs().put("/state/display-catalog.json", &bom);
        assert_eq!(DisplayCatalog::load(&store).lookup(&dell()), Some("Bom Screen"));
        store.fs().put("/state/display-catalog.json", br#"{"schemaVersion": 9, "displays": []}"#);
        // The corrupt file is left alone until a real update replaces it.
        let k = dell();
        assert!(!DisplayCatalog::record_connected(&store, [(&k, "   ")]).unwrap());
        assert!(store
            .fs()
            .get(Path::new("/state/display-catalog.json"))
            .unwrap()
            .starts_with(b"{\"schemaVersion\": 9"));
        assert!(DisplayCatalog::record_connected(&store, [(&k, "DELL U4320Q")]).unwrap());
        assert_eq!(DisplayCatalog::load(&store).lookup(&k), Some("DELL U4320Q"));
        // Unchanged: no write.
        assert!(!DisplayCatalog::record_connected(&store, [(&k, "DELL U4320Q")]).unwrap());
        // Renamed: written.
        assert!(DisplayCatalog::record_connected(&store, [(&k, "Dell 43")]).unwrap());
        assert_eq!(DisplayCatalog::load(&store).lookup(&k), Some("Dell 43"));
        assert_eq!(DisplayCatalog::load(&store).displays.len(), 1);

        let mut c = DisplayCatalog::default();
        let keys: Vec<DisplayLayoutKey> =
            (0..250).map(|i| DisplayLayoutKey::for_monitor(i + 1, 1, 1920, 1080, 100, 0, "")).collect();
        for k in &keys {
            c.update([(k, "Screen")]);
        }
        assert_eq!(c.displays.len(), DisplayCatalog::MAX_ENTRIES);
        assert_eq!(c.lookup(&keys[0]), None, "oldest evicted");
        assert_eq!(c.lookup(&keys[249]), Some("Screen"));
        // A file with too many entries is capped on load.
        let mut big = c.clone();
        big.displays.extend(c.displays.iter().take(30).cloned());
        let store2 = DisplayCatalog::store(dir, MemFs::default());
        store2.save(&big).unwrap();
        assert_eq!(DisplayCatalog::load(&store2).displays.len(), DisplayCatalog::MAX_ENTRIES);
    }

    #[test]
    fn inactive_listing() {
        let mut lib = LayoutLibrary::default();
        let connected = LayoutTemplate::TwoColumns.make_layout("Here", dell(), rect(0, 0, 3840, 2112));
        let first = LayoutTemplate::TwoColumns.make_layout("First", lg_100(), rect(0, 0, 3840, 2112));
        let assigned = LayoutTemplate::ThreeColumns.make_layout("Assigned", lg_100(), rect(0, 0, 3840, 2112));
        let unassigned = LayoutTemplate::TwoColumns.make_layout("Only", qhd(), rect(0, 0, 2560, 1392));
        lib.save_and_activate(connected).unwrap();
        lib.upsert(first);
        lib.save_and_activate(assigned.clone()).unwrap();
        lib.upsert(unassigned.clone());
        let mut catalog = DisplayCatalog::default();
        catalog.update([(&lg_100(), "LG HDR 4K")]);

        let list = inactive_displays(&lib, &[dell()], &catalog);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "LG HDR 4K");
        assert!(list[0].named);
        assert_eq!(list[0].layout.id, assigned.id, "assigned layout wins over first saved");
        assert_eq!(list[1].name, SAVED_SCREEN);
        assert!(!list[1].named);
        assert_eq!(list[1].layout.id, unassigned.id, "first saved layout when none is assigned");
        assert!(inactive_displays(&lib, &[dell(), lg_100(), qhd()], &catalog).is_empty());
    }
}
