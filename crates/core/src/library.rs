//! All saved layouts and which one is active for each display key (port of Mac
//! `LayoutLibrary.swift`). Pure value type.

use crate::display::DisplayLayoutKey;
use crate::editing::LayoutTemplate;
use crate::geometry::PixelRect;
use crate::gridtransfer::fit_zones;
use crate::layout::{LayoutAssignment, LayoutDocument, LayoutDocumentError, LayoutId, ZoneLayout};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutLibraryError {
    UnknownLayout,
    IncompatibleDisplay(String),
    Document(LayoutDocumentError),
}

impl fmt::Display for LayoutLibraryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownLayout => write!(f, "That layout no longer exists."),
            Self::IncompatibleDisplay(why) => {
                write!(f, "This screen can’t use that layout. {}", why.trim_end_matches('.'))?;
                f.write_str(".")
            }
            Self::Document(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LayoutLibraryError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportConflict {
    Replace,
    Duplicate,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutLibrary {
    pub document: LayoutDocument,
}

impl LayoutLibrary {
    pub fn new(document: LayoutDocument) -> Self {
        LayoutLibrary { document }
    }

    pub fn layouts_for(&self, key: &DisplayLayoutKey) -> Vec<&ZoneLayout> {
        self.document.layouts.iter().filter(|l| &l.display_key == key).collect()
    }

    pub fn layout(&self, id: LayoutId) -> Option<&ZoneLayout> {
        self.document.layouts.iter().find(|l| l.id == id)
    }

    pub fn active_layout(&self, key: &DisplayLayoutKey) -> Option<&ZoneLayout> {
        let a = self.document.assignments.iter().find(|a| &a.display_key == key)?;
        self.layout(a.layout_id)
    }

    /// The active layout only if it still fits the current work area (the taskbar may have
    /// moved or grown); the drag overlay shows nothing otherwise, like the Mac app.
    pub fn usable_active_layout(&self, key: &DisplayLayoutKey, usable: &PixelRect) -> Option<&ZoneLayout> {
        self.active_layout(key).filter(|l| l.fits(usable))
    }

    pub fn upsert(&mut self, layout: ZoneLayout) {
        match self.document.layouts.iter_mut().find(|l| l.id == layout.id) {
            Some(slot) => *slot = layout,
            None => self.document.layouts.push(layout),
        }
    }

    pub fn assign(&mut self, layout_id: LayoutId, key: &DisplayLayoutKey) -> Result<(), LayoutLibraryError> {
        if !self.document.layouts.iter().any(|l| l.id == layout_id && &l.display_key == key) {
            return Err(LayoutLibraryError::UnknownLayout);
        }
        self.document.assignments.retain(|a| &a.display_key != key);
        self.document.assignments.push(LayoutAssignment { display_key: key.clone(), layout_id });
        Ok(())
    }

    pub fn remove(&mut self, layout_id: LayoutId) {
        self.document.layouts.retain(|l| l.id != layout_id);
        self.document.assignments.retain(|a| a.layout_id != layout_id);
    }

    /// Connected display keys a layout may be copied to (same pixel size; not itself).
    pub fn copy_targets<'a>(
        &self,
        layout: &ZoneLayout,
        among: &'a [DisplayLayoutKey],
    ) -> Vec<&'a DisplayLayoutKey> {
        among
            .iter()
            .filter(|k| **k != layout.display_key && k.is_copy_compatible(&layout.display_key))
            .collect()
    }

    /// Clones a layout to another key with the same pixel size (`docs/snap-grid-format.md`):
    /// exact rectangles when they fit the target usable area, else proportional edge scaling.
    pub fn copy(
        &mut self,
        layout_id: LayoutId,
        key: &DisplayLayoutKey,
        usable: Option<PixelRect>,
    ) -> Result<ZoneLayout, LayoutLibraryError> {
        let src = self.layout(layout_id).ok_or(LayoutLibraryError::UnknownLayout)?.clone();
        if let Some(why) = src.display_key.copy_incompatibility_reason(key) {
            return Err(LayoutLibraryError::IncompatibleDisplay(why));
        }
        let mut copy = src;
        if let Some(u) = usable {
            let (zones, _) = fit_zones(&copy.name, &copy.zones, &copy.usable_rect, &u)
                .map_err(|e| LayoutLibraryError::IncompatibleDisplay(e.to_string()))?;
            copy.zones = zones;
            copy.usable_rect = u;
        }
        copy.id = LayoutId::new_random();
        copy.display_key = key.clone();
        self.upsert(copy.clone());
        if self.active_layout(key).is_none() {
            self.assign(copy.id, key)?;
        }
        Ok(copy)
    }

    /// Copies a layout and makes it the active one on the target.
    pub fn copy_and_activate(
        &mut self,
        layout_id: LayoutId,
        key: &DisplayLayoutKey,
        usable: Option<PixelRect>,
    ) -> Result<ZoneLayout, LayoutLibraryError> {
        let mut next = self.clone();
        let c = next.copy(layout_id, key, usable)?;
        next.assign(c.id, key)?;
        *self = next;
        Ok(c)
    }

    /// Returns the active usable layout, creating and assigning the default starter layout
    /// when the display has none. The bool is true when a layout was created.
    pub fn ensure_layout(&mut self, key: &DisplayLayoutKey, usable: PixelRect) -> (Option<ZoneLayout>, bool) {
        if let Some(l) = self.active_layout(key) {
            return (l.fits(&usable).then(|| l.clone()), false);
        }
        let l = LayoutTemplate::default_for(&usable).make_layout("Default", key.clone(), usable);
        self.upsert(l.clone());
        if self.assign(l.id, key).is_err() || self.document.validate().is_err() {
            self.remove(l.id);
            return (None, false);
        }
        (Some(l), true)
    }

    /// Saves an edited layout and makes it active for its display.
    pub fn save_and_activate(&mut self, layout: ZoneLayout) -> Result<(), LayoutLibraryError> {
        let mut next = self.clone();
        let (id, key) = (layout.id, layout.display_key.clone());
        next.upsert(layout);
        next.assign(id, &key)?;
        next.document.validate().map_err(LayoutLibraryError::Document)?;
        *self = next;
        Ok(())
    }

    /// Export only the selected layouts (and their assignments); no machine-specific data.
    pub fn export_document(&self, ids: &[LayoutId]) -> LayoutDocument {
        let layouts: Vec<ZoneLayout> =
            self.document.layouts.iter().filter(|l| ids.contains(&l.id)).cloned().collect();
        let assignments = self
            .document
            .assignments
            .iter()
            .filter(|a| layouts.iter().any(|l| l.id == a.layout_id))
            .cloned()
            .collect();
        LayoutDocument::new(layouts, assignments)
    }

    /// Merges an imported, already validated document. Conflicting ids are replaced or
    /// duplicated. Imported assignments are not applied.
    pub fn import_document(
        &mut self,
        doc: &LayoutDocument,
        on_conflict: ImportConflict,
    ) -> Result<(), LayoutLibraryError> {
        let mut next = self.clone();
        for l in &doc.layouts {
            let mut l = l.clone();
            if on_conflict == ImportConflict::Duplicate && next.layout(l.id).is_some() {
                l.id = LayoutId::new_random();
                l.name.push_str(" (imported)");
            }
            next.upsert(l);
        }
        next.document.validate().map_err(LayoutLibraryError::Document)?;
        *self = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key4k() -> DisplayLayoutKey {
        DisplayLayoutKey::for_monitor(1234, 5678, 3840, 2160, 100, 0, "")
    }

    fn make() -> (LayoutLibrary, ZoneLayout) {
        let mut lib = LayoutLibrary::default();
        let l = LayoutTemplate::TwoColumns.make_layout("Two", key4k(), PixelRect::new(0, 50, 3840, 2110));
        lib.upsert(l.clone());
        lib.assign(l.id, &key4k()).unwrap();
        (lib, l)
    }

    fn other_vendor() -> DisplayLayoutKey {
        let mut k = key4k();
        k.vendor_id = 99;
        k
    }

    fn scaled() -> DisplayLayoutKey {
        DisplayLayoutKey::for_monitor(1234, 5678, 3840, 2160, 200, 0, "")
    }

    fn qhd() -> DisplayLayoutKey {
        DisplayLayoutKey::for_monitor(1234, 5678, 2560, 1440, 100, 0, "")
    }

    #[test]
    fn active_layout() {
        let (lib, l) = make();
        assert_eq!(lib.active_layout(&key4k()).map(|x| x.id), Some(l.id));
        assert!(lib.active_layout(&other_vendor()).is_none());
    }

    #[test]
    fn copy_clones_exact_rects() {
        let (mut lib, l) = make();
        let c = lib.copy(l.id, &other_vendor(), None).unwrap();
        assert_ne!(c.id, l.id);
        assert_eq!(c.zones, l.zones);
        assert_eq!(lib.active_layout(&other_vendor()).map(|x| x.id), Some(c.id));
    }

    #[test]
    fn incompatible_copy_changes_nothing() {
        let (mut lib, l) = make();
        let before = lib.clone();
        let err = lib.copy(l.id, &qhd(), None).unwrap_err();
        assert!(matches!(err, LayoutLibraryError::IncompatibleDisplay(_)));
        assert!(err.to_string().contains("Different pixel size: 3840 × 2160 vs 2560 × 1440 px"));
        assert_eq!(lib, before);
    }

    #[test]
    fn copy_to_other_scaling_same_pixels_is_allowed() {
        let (mut lib, l) = make();
        let c = lib.copy(l.id, &scaled(), None).unwrap();
        assert_eq!(c.zones, l.zones);
        assert_eq!(c.display_key, scaled());
    }

    #[test]
    fn copy_scales_zones_under_taskbar() {
        let (mut lib, l) = make();
        let u = PixelRect::new(0, 80, 3840, 2080);
        let c = lib.copy(l.id, &other_vendor(), Some(u)).unwrap();
        assert_eq!(c.usable_rect, u);
        assert!(c.fits(&u));
        assert_eq!(c.zones[0].rect.max_x(), c.zones[1].rect.min_x());
        c.validate(1).unwrap();
    }

    #[test]
    fn copy_targets_only_same_pixel_size() {
        let (lib, l) = make();
        let keys = [key4k(), other_vendor(), scaled(), qhd()];
        assert_eq!(lib.copy_targets(&l, &keys), vec![&keys[1], &keys[2]]);
    }

    #[test]
    fn export_import() {
        let (mut lib, l) = make();
        let doc = LayoutDocument::decode(&lib.export_document(&[l.id]).encode().unwrap()).unwrap();
        lib.import_document(&doc, ImportConflict::Duplicate).unwrap();
        assert_eq!(lib.layouts_for(&key4k()).len(), 2);
        lib.import_document(&doc, ImportConflict::Replace).unwrap();
        assert_eq!(lib.layouts_for(&key4k()).len(), 2);
    }

    #[test]
    fn ensure_layout_creates_default_once() {
        let mut lib = LayoutLibrary::default();
        let u = PixelRect::new(0, 0, 1920, 1032);
        let k = DisplayLayoutKey::for_monitor(1, 2, 1920, 1080, 100, 0, "");
        let (l, created) = lib.ensure_layout(&k, u);
        assert!(created);
        assert_eq!(l.unwrap().zones.len(), 2);
        let (_, created) = lib.ensure_layout(&k, u);
        assert!(!created);
        // Taskbar grew: the layout no longer fits and is not offered (but not deleted).
        let (l, created) = lib.ensure_layout(&k, PixelRect::new(0, 0, 1920, 1000));
        assert!(l.is_none() && !created);
        assert_eq!(lib.document.layouts.len(), 1);
    }
}
