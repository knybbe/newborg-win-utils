//! Zone layouts and the v1 layout document (`layouts.json`), wire-compatible with the Mac app.

use crate::display::DisplayLayoutKey;
use crate::geometry::PixelRect;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashSet;
use std::fmt;
use uuid::Uuid;

/// Layout identifier. Serialised as an upper-case hyphenated UUID like Swift's `UUID`;
/// accepted in any case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayoutId(pub Uuid);

impl LayoutId {
    pub fn new_random() -> Self {
        LayoutId(Uuid::new_v4())
    }

    pub fn parse(s: &str) -> Option<Self> {
        Uuid::parse_str(s).ok().map(LayoutId)
    }
}

impl fmt::Display for LayoutId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = Uuid::encode_buffer();
        f.write_str(self.0.hyphenated().encode_upper(&mut buf))
    }
}

impl Serialize for LayoutId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for LayoutId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        LayoutId::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("invalid UUID “{s}”")))
    }
}

/// One snap target: an integer rectangle in the monitor's pixel canvas.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Zone {
    pub id: String,
    pub rect: PixelRect,
}

impl Zone {
    pub fn new(id: impl Into<String>, rect: PixelRect) -> Self {
        Zone { id: id.into(), rect }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutValidationError {
    EmptyName,
    NoZones,
    TooManyZones,
    NonPositive(String),
    OutOfBounds(String),
    Overlap(String, String),
    DuplicateId(String),
    TooSmall(String),
}

impl LayoutValidationError {
    /// Stable machine-readable name (used by the golden vectors).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::EmptyName => "emptyName",
            Self::NoZones => "noZones",
            Self::TooManyZones => "tooManyZones",
            Self::NonPositive(_) => "nonPositive",
            Self::OutOfBounds(_) => "outOfBounds",
            Self::Overlap(..) => "overlap",
            Self::DuplicateId(_) => "duplicateId",
            Self::TooSmall(_) => "tooSmall",
        }
    }
}

impl fmt::Display for LayoutValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => write!(f, "The layout needs a name."),
            Self::NoZones => write!(f, "Add at least one zone."),
            Self::TooManyZones => write!(f, "A layout can have at most {} zones.", ZoneLayout::MAX_ZONES),
            Self::NonPositive(z) => write!(f, "Zone “{z}” has no width or height."),
            Self::OutOfBounds(z) => write!(f, "Zone “{z}” reaches outside the usable desktop."),
            Self::Overlap(a, b) => write!(f, "Zones “{a}” and “{b}” overlap."),
            Self::DuplicateId(z) => write!(f, "Two zones share the id “{z}”."),
            Self::TooSmall(z) => write!(f, "Zone “{z}” is too small."),
        }
    }
}

impl std::error::Error for LayoutValidationError {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneLayout {
    pub id: LayoutId,
    pub name: String,
    pub display_key: DisplayLayoutKey,
    /// Usable desktop (taskbar excluded) relative to the monitor's top-left when saved.
    pub usable_rect: PixelRect,
    pub zones: Vec<Zone>,
}

impl ZoneLayout {
    pub const MAX_ZONES: usize = 256;

    pub fn new(
        name: impl Into<String>,
        display_key: DisplayLayoutKey,
        usable_rect: PixelRect,
        zones: Vec<Zone>,
    ) -> Self {
        ZoneLayout { id: LayoutId::new_random(), name: name.into(), display_key, usable_rect, zones }
    }

    pub fn zone(&self, id: &str) -> Option<&Zone> {
        self.zones.iter().find(|z| z.id == id)
    }

    pub fn zone_index(&self, id: &str) -> Option<usize> {
        self.zones.iter().position(|z| z.id == id)
    }

    /// Validates the stored geometry exactly; never fixes it up.
    pub fn validate(&self, min_zone_size: i32) -> Result<(), LayoutValidationError> {
        if self.name.trim().is_empty() {
            return Err(LayoutValidationError::EmptyName);
        }
        if self.zones.is_empty() {
            return Err(LayoutValidationError::NoZones);
        }
        if self.zones.len() > Self::MAX_ZONES {
            return Err(LayoutValidationError::TooManyZones);
        }
        let mut seen = HashSet::new();
        for z in &self.zones {
            if z.id.is_empty() || !seen.insert(z.id.as_str()) {
                return Err(LayoutValidationError::DuplicateId(z.id.clone()));
            }
            if !z.rect.is_positive() {
                return Err(LayoutValidationError::NonPositive(z.id.clone()));
            }
            if !self.usable_rect.contains_rect(&z.rect) {
                return Err(LayoutValidationError::OutOfBounds(z.id.clone()));
            }
            if z.rect.width < min_zone_size || z.rect.height < min_zone_size {
                return Err(LayoutValidationError::TooSmall(z.id.clone()));
            }
        }
        for (i, a) in self.zones.iter().enumerate() {
            for b in &self.zones[i + 1..] {
                if a.rect.intersects(&b.rect) {
                    return Err(LayoutValidationError::Overlap(a.id.clone(), b.id.clone()));
                }
            }
        }
        Ok(())
    }

    /// True when every zone still fits inside a (possibly changed) usable rectangle.
    pub fn fits(&self, usable: &PixelRect) -> bool {
        self.zones.iter().all(|z| usable.contains_rect(&z.rect))
    }

    /// A fresh zone id not used in this layout.
    pub fn next_zone_id(&self) -> String {
        let mut n = self.zones.len() + 1;
        loop {
            let id = format!("zone-{n}");
            if self.zone(&id).is_none() {
                return id;
            }
            n += 1;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutAssignment {
    pub display_key: DisplayLayoutKey,
    pub layout_id: LayoutId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutDocumentError {
    TooLarge,
    UnsupportedSchema(i64),
    UnsupportedCoordinateSpace(String),
    TooManyLayouts,
    InvalidLayout(String, LayoutValidationError),
    DuplicateLayoutId,
    DanglingAssignment,
    Malformed(String),
}

impl LayoutDocumentError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::TooLarge => "tooLarge",
            Self::UnsupportedSchema(_) => "unsupportedSchema",
            Self::UnsupportedCoordinateSpace(_) => "unsupportedCoordinateSpace",
            Self::TooManyLayouts => "tooManyLayouts",
            Self::InvalidLayout(..) => "invalidLayout",
            Self::DuplicateLayoutId => "duplicateLayoutId",
            Self::DanglingAssignment => "danglingAssignment",
            Self::Malformed(_) => "malformed",
        }
    }
}

impl fmt::Display for LayoutDocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "The file is larger than 5 MB."),
            Self::UnsupportedSchema(v) => write!(
                f,
                "This file uses layout format version {v}, which this version of Newborg Win Utils cannot read."
            ),
            Self::UnsupportedCoordinateSpace(s) => write!(f, "Unknown coordinate space “{s}”."),
            Self::TooManyLayouts => {
                write!(f, "A file can contain at most {} layouts.", LayoutDocument::MAX_LAYOUTS)
            }
            Self::InvalidLayout(name, e) => write!(f, "Layout “{name}”: {e}"),
            Self::DuplicateLayoutId => write!(f, "Two layouts share the same id."),
            Self::DanglingAssignment => write!(f, "A screen is assigned to a layout that is not in the file."),
            Self::Malformed(m) => write!(f, "The file is not a valid layout document ({m})."),
        }
    }
}

impl std::error::Error for LayoutDocumentError {}

/// The v1 on-disk and exchange format (`layouts.json` and exported files).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutDocument {
    pub schema_version: i64,
    pub coordinate_space: String,
    pub layouts: Vec<ZoneLayout>,
    pub assignments: Vec<LayoutAssignment>,
}

impl Default for LayoutDocument {
    fn default() -> Self {
        Self::new(Vec::new(), Vec::new())
    }
}

impl LayoutDocument {
    pub const SCHEMA: i64 = 1;
    pub const COORDINATE_SPACE: &'static str = "display-mode-pixels-top-left";
    pub const MAX_BYTES: usize = 5 * 1024 * 1024;
    pub const MAX_LAYOUTS: usize = 100;

    pub fn new(layouts: Vec<ZoneLayout>, assignments: Vec<LayoutAssignment>) -> Self {
        LayoutDocument {
            schema_version: Self::SCHEMA,
            coordinate_space: Self::COORDINATE_SPACE.to_string(),
            layouts,
            assignments,
        }
    }

    pub fn decode(data: &[u8]) -> Result<Self, LayoutDocumentError> {
        if data.len() > Self::MAX_BYTES {
            return Err(LayoutDocumentError::TooLarge);
        }
        let probe: serde_json::Value =
            serde_json::from_slice(data).map_err(|e| LayoutDocumentError::Malformed(e.to_string()))?;
        let version = probe
            .get("schemaVersion")
            .ok_or_else(|| LayoutDocumentError::Malformed("missing “schemaVersion”".into()))?
            .as_i64()
            .ok_or_else(|| LayoutDocumentError::Malformed("schemaVersion: not an integer".into()))?;
        if version != Self::SCHEMA {
            return Err(LayoutDocumentError::UnsupportedSchema(version));
        }
        let doc: LayoutDocument =
            serde_json::from_value(probe).map_err(|e| LayoutDocumentError::Malformed(e.to_string()))?;
        doc.validate()?;
        Ok(doc)
    }

    pub fn validate(&self) -> Result<(), LayoutDocumentError> {
        if self.coordinate_space != Self::COORDINATE_SPACE {
            return Err(LayoutDocumentError::UnsupportedCoordinateSpace(self.coordinate_space.clone()));
        }
        if self.layouts.len() > Self::MAX_LAYOUTS {
            return Err(LayoutDocumentError::TooManyLayouts);
        }
        let ids: HashSet<LayoutId> = self.layouts.iter().map(|l| l.id).collect();
        if ids.len() != self.layouts.len() {
            return Err(LayoutDocumentError::DuplicateLayoutId);
        }
        for l in &self.layouts {
            l.validate(1).map_err(|e| LayoutDocumentError::InvalidLayout(l.name.clone(), e))?;
        }
        if self.assignments.iter().any(|a| !ids.contains(&a.layout_id)) {
            return Err(LayoutDocumentError::DanglingAssignment);
        }
        Ok(())
    }

    /// Pretty-printed JSON with sorted keys (like the Mac app's `.sortedKeys`).
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        encode_sorted_pretty(self)
    }
}

/// Serialises any value as pretty JSON with object keys sorted (deterministic output).
pub fn encode_sorted_pretty<T: Serialize>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    // serde_json::Value uses a BTreeMap (no `preserve_order`), so keys come out sorted.
    let v = serde_json::to_value(value)?;
    let mut out = serde_json::to_vec_pretty(&v)?;
    out.push(b'\n');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_id_round_trip_upper_case() {
        let id = LayoutId::parse("ceba00d0-6f24-4de6-b1fc-69c7ceae3cab").unwrap();
        assert_eq!(id.to_string(), "CEBA00D0-6F24-4DE6-B1FC-69C7CEAE3CAB");
        let json = serde_json::to_string(&id).unwrap();
        let back: LayoutId = serde_json::from_str(&json).unwrap();
        assert_eq!(back, id);
        assert!(serde_json::from_str::<LayoutId>("\"nope\"").is_err());
    }

    #[test]
    fn next_zone_id_skips_used() {
        let k = DisplayLayoutKey::for_monitor(1, 2, 100, 100, 100, 0, "");
        let l = ZoneLayout::new(
            "x",
            k,
            PixelRect::new(0, 0, 100, 100),
            vec![Zone::new("zone-2", PixelRect::new(0, 0, 10, 10))],
        );
        assert_eq!(l.next_zone_id(), "zone-3");
    }
}
