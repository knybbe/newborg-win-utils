//! Zenbook Duo display presets (port of Mac `DuoModel.swift`, `ArrangementPlanner.swift`,
//! `DisplayBackend.swift` (arranger logic) and `TopologySettler.swift`).
//!
//! Windows differences, documented in spec/README.md:
//! * the reference screen is the **primary** monitor (always at desktop origin (0,0)) instead of
//!   the MacBook's built-in panel; `is_reference` marks it;
//! * coordinates are desktop physical pixels (`DISPLAYCONFIG_SOURCE_MODE.position`);
//! * Top Strip stacks the pair above the primary (lower screen directly above the primary,
//!   upper above the lower, both centred + offset) because Windows can keep both screens
//!   active; the Mac version showed only the upper screen;
//! * Tent mirrors the lower screen to the upper one (clone through a shared source in
//!   SetDisplayConfig) when the driver supports it.

use crate::geometry::{PixelPoint, PixelRect};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Arrangement {
    Left,
    Right,
    Tent,
    TopStrip,
}

impl Arrangement {
    pub const ALL: [Arrangement; 4] =
        [Arrangement::Left, Arrangement::Right, Arrangement::Tent, Arrangement::TopStrip];

    pub fn title(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Tent => "Tent",
            Self::TopStrip => "Top Strip",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Left => "Both Duo screens stacked left of the main display",
            Self::Right => "Both Duo screens stacked right of the main display",
            Self::Tent => "Both Duo screens show the same picture",
            Self::TopStrip => "Both Duo screens stacked above the main display",
        }
    }
}

/// Stable identity of one display endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointIdentity {
    /// Monitor device interface path (`DISPLAYCONFIG_TARGET_DEVICE_NAME.monitorDevicePath`),
    /// stable per connector; may be empty.
    pub uuid: String,
    pub vendor_id: u32,
    pub product_id: u32,
    /// Instance discriminator (connector instance) when available, else 0.
    pub serial: u32,
}

impl EndpointIdentity {
    pub fn matches(&self, o: &EndpointIdentity) -> bool {
        if !self.uuid.is_empty() && self.uuid == o.uuid {
            return true;
        }
        self.serial != 0
            && self.vendor_id == o.vendor_id
            && self.product_id == o.product_id
            && self.serial == o.serial
    }

    pub fn canonical(&self) -> String {
        if self.serial != 0 {
            format!("{}-{}-{}", self.vendor_id, self.product_id, self.serial)
        } else {
            self.uuid.clone()
        }
    }
}

/// One active display as seen right now. `id` is valid for this session only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    pub id: u32,
    pub identity: EndpointIdentity,
    pub name: String,
    /// The reference display (Windows: primary; Mac: built-in).
    pub is_reference: bool,
    /// Desktop bounds in physical pixels.
    pub bounds: PixelRect,
    #[serde(default)]
    pub mirror_of: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuoEnrollment {
    pub upper: EndpointIdentity,
    pub lower: EndpointIdentity,
}

/// What can currently be seen of the enrolled Duo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DuoConnection {
    NotEnrolled,
    Absent,
    UpperOnly(Endpoint),
    LowerOnly(Endpoint),
    Both(Endpoint, Endpoint),
    /// Identities collide or repeat — never guess which screen is which.
    Ambiguous,
}

impl DuoConnection {
    pub fn resolve(endpoints: &[Endpoint], enrollment: Option<&DuoEnrollment>) -> DuoConnection {
        let Some(e) = enrollment else { return DuoConnection::NotEnrolled };
        if e.upper.matches(&e.lower) {
            return DuoConnection::Ambiguous;
        }
        let externals: Vec<&Endpoint> = endpoints.iter().filter(|p| !p.is_reference).collect();
        let uppers: Vec<&&Endpoint> = externals.iter().filter(|p| p.identity.matches(&e.upper)).collect();
        let lowers: Vec<&&Endpoint> = externals.iter().filter(|p| p.identity.matches(&e.lower)).collect();
        if uppers.len() > 1 || lowers.len() > 1 {
            return DuoConnection::Ambiguous;
        }
        match (uppers.first(), lowers.first()) {
            (Some(u), Some(l)) if u.id == l.id => DuoConnection::Ambiguous,
            (Some(u), Some(l)) => DuoConnection::Both((**u).clone(), (**l).clone()),
            (Some(u), None) => DuoConnection::UpperOnly((**u).clone()),
            (None, Some(l)) => DuoConnection::LowerOnly((**l).clone()),
            (None, None) => DuoConnection::Absent,
        }
    }

    /// A proposal when nothing is enrolled: exactly two non-reference displays, the one whose
    /// top edge is higher becomes "upper" (ties: smaller x). `None` otherwise.
    pub fn propose_enrollment(endpoints: &[Endpoint]) -> Option<DuoEnrollment> {
        let mut ext: Vec<&Endpoint> = endpoints.iter().filter(|p| !p.is_reference).collect();
        if ext.len() != 2 {
            return None;
        }
        ext.sort_by_key(|p| (p.bounds.y, p.bounds.x, p.id));
        let e = DuoEnrollment { upper: ext[0].identity.clone(), lower: ext[1].identity.clone() };
        (!e.upper.matches(&e.lower)).then_some(e)
    }
}

/// Canonical, order-independent description of which endpoints are connected.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CombinationKey(pub String);

impl CombinationKey {
    pub fn new(endpoints: &[Endpoint]) -> Self {
        let head = if endpoints.iter().any(|e| e.is_reference) { "builtin" } else { "clamshell" };
        let mut ids: Vec<String> =
            endpoints.iter().filter(|e| !e.is_reference).map(|e| e.identity.canonical()).collect();
        ids.sort();
        let mut parts = vec![head.to_string()];
        parts.extend(ids);
        CombinationKey(parts.join("+"))
    }
}

impl fmt::Display for CombinationKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `display-profiles.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DisplayProfiles {
    pub schema_version: i64,
    pub enrollment: Option<DuoEnrollment>,
    /// Last arrangement confirmed (Keep) for each connected combination.
    pub last_confirmed: BTreeMap<String, Arrangement>,
    /// Horizontal offset of the top strip from centred, in pixels.
    pub top_strip_offset: i32,
    pub auto_restore: bool,
}

impl Default for DisplayProfiles {
    fn default() -> Self {
        DisplayProfiles {
            schema_version: 1,
            enrollment: None,
            last_confirmed: BTreeMap::new(),
            top_strip_offset: 0,
            auto_restore: false,
        }
    }
}

/// A complete, validated set of changes for one display transaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayPlan {
    pub arrangement: Arrangement,
    pub origins: BTreeMap<u32, PixelPoint>,
    /// display -> Some(master) to mirror, None to stop mirroring.
    pub mirrors: BTreeMap<u32, Option<u32>>,
    /// Endpoints that must be switched off by hand (kept for Mac parity; unused on Windows).
    pub awaiting_disconnect: Vec<u32>,
}

impl DisplayPlan {
    pub fn new(arrangement: Arrangement) -> Self {
        DisplayPlan {
            arrangement,
            origins: BTreeMap::new(),
            mirrors: BTreeMap::new(),
            awaiting_disconnect: Vec::new(),
        }
    }

    fn mirrored(&self, d: u32) -> bool {
        matches!(self.mirrors.get(&d), Some(Some(_)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanError {
    NoReference,
    NeedsBothScreens,
    Ambiguous,
}

impl PlanError {
    pub fn message(self) -> &'static str {
        match self {
            Self::NoReference => "No main display found — this arrangement is placed relative to it.",
            Self::NeedsBothScreens => "This preset needs both Duo screens connected.",
            Self::Ambiguous => "Newborg can’t tell the Duo screens apart. Identify them again in Settings.",
        }
    }
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for PlanError {}

fn centred_x(b: &PixelRect, width: i32, offset: i32) -> i32 {
    // floor(b.minX + (b.width - width) / 2) + offset, exact in integers.
    (2 * b.x + (b.width - width)).div_euclid(2) + offset
}

/// Pure planner: desktop origins for each arrangement. The reference display keeps its origin
/// and is never mirrored.
pub fn plan(
    arrangement: Arrangement,
    reference: Option<&Endpoint>,
    connection: &DuoConnection,
    top_strip_offset: i32,
) -> Result<DisplayPlan, PlanError> {
    let b = reference.map(|r| r.bounds).ok_or(PlanError::NoReference)?;
    let (upper, lower) = match connection {
        DuoConnection::Both(u, l) => (Some(u), Some(l)),
        DuoConnection::UpperOnly(u) => (Some(u), None),
        DuoConnection::LowerOnly(l) => (None, Some(l)),
        DuoConnection::Ambiguous => return Err(PlanError::Ambiguous),
        DuoConnection::NotEnrolled | DuoConnection::Absent => return Err(PlanError::NeedsBothScreens),
    };
    let mut p = DisplayPlan::new(arrangement);
    if arrangement != Arrangement::Tent {
        for e in [upper, lower].into_iter().flatten() {
            p.mirrors.insert(e.id, None);
        }
    }
    match arrangement {
        Arrangement::Left | Arrangement::Right => {
            // Lower screen bottom-aligned with the reference; upper directly above it.
            let mut stack_bottom = b.max_y();
            for e in [lower, upper].into_iter().flatten() {
                let s = e.bounds;
                let x = if arrangement == Arrangement::Left { b.min_x() - s.width } else { b.max_x() };
                let y = stack_bottom - s.height;
                p.origins.insert(e.id, PixelPoint::new(x, y));
                stack_bottom = y;
            }
        }
        Arrangement::Tent => {
            let (Some(u), Some(l)) = (upper, lower) else { return Err(PlanError::NeedsBothScreens) };
            p.origins.insert(u.id, PixelPoint::new(b.max_x(), b.min_y()));
            p.mirrors.insert(l.id, Some(u.id));
            p.mirrors.insert(u.id, None);
        }
        Arrangement::TopStrip => {
            let (Some(u), Some(l)) = (upper, lower) else { return Err(PlanError::NeedsBothScreens) };
            let ly = b.min_y() - l.bounds.height;
            p.origins.insert(l.id, PixelPoint::new(centred_x(&b, l.bounds.width, top_strip_offset), ly));
            p.origins.insert(
                u.id,
                PixelPoint::new(centred_x(&b, u.bounds.width, top_strip_offset), ly - u.bounds.height),
            );
        }
    }
    Ok(p)
}

/// Current origins and mirroring of active displays, for revert and read-back.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplaySnapshot {
    pub origins: BTreeMap<u32, PixelPoint>,
    pub mirrors: BTreeMap<u32, u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayBackendError {
    pub step: String,
    pub code: i32,
}

impl fmt::Display for DisplayBackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Windows refused to {} (error {}). Nothing was changed.", self.step, self.code)
    }
}

impl std::error::Error for DisplayBackendError {}

/// One display-configuration transaction (SetDisplayConfig on Windows), abstracted for tests.
pub trait DisplayConfigBackend {
    fn begin(&mut self) -> Result<(), DisplayBackendError>;
    fn set_mirror(&mut self, display: u32, master: Option<u32>) -> Result<(), DisplayBackendError>;
    fn set_origin(&mut self, display: u32, origin: PixelPoint) -> Result<(), DisplayBackendError>;
    fn complete(&mut self) -> Result<(), DisplayBackendError>;
    fn cancel(&mut self);
    fn snapshot(&self) -> DisplaySnapshot;
}

/// Stages the whole plan in one transaction; any staging error cancels it so nothing applies.
pub fn apply(plan: &DisplayPlan, backend: &mut dyn DisplayConfigBackend) -> Result<(), DisplayBackendError> {
    backend.begin()?;
    let staged = (|| {
        for (&d, &m) in &plan.mirrors {
            backend.set_mirror(d, m)?;
        }
        for (&d, &o) in &plan.origins {
            if !plan.mirrored(d) {
                backend.set_origin(d, o)?;
            }
        }
        backend.complete()
    })();
    if let Err(e) = staged {
        backend.cancel();
        return Err(e);
    }
    Ok(())
}

/// Displays whose effective origin or mirroring differs from the plan after applying.
pub fn mismatches(plan: &DisplayPlan, actual: &DisplaySnapshot) -> Vec<u32> {
    let mut bad: Vec<u32> = Vec::new();
    for (&d, &m) in &plan.mirrors {
        if actual.mirrors.get(&d).copied() != m {
            bad.push(d);
        }
    }
    for (&d, &o) in &plan.origins {
        if !plan.mirrored(d) && actual.origins.get(&d).is_some_and(|&a| a != o) {
            bad.push(d);
        }
    }
    bad.sort_unstable();
    bad.dedup();
    bad
}

/// A plan that restores a previous snapshot (Undo and the 15-second auto-revert).
pub fn revert_plan(s: &DisplaySnapshot, arrangement: Arrangement) -> DisplayPlan {
    let mut p = DisplayPlan::new(arrangement);
    for &d in s.origins.keys() {
        p.mirrors.insert(d, s.mirrors.get(&d).copied());
    }
    p.origins = s.origins.clone();
    p
}

/// Debounces display reconfiguration bursts: fires `quiet` ms after the last event but never
/// later than `cap` ms after the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopologySettler {
    pub quiet: u64,
    pub cap: u64,
    first: Option<u64>,
    last: Option<u64>,
}

impl Default for TopologySettler {
    fn default() -> Self {
        TopologySettler { quiet: 750, cap: 3_000, first: None, last: None }
    }
}

impl TopologySettler {
    pub fn note(&mut self, t: u64) {
        self.first.get_or_insert(t);
        self.last = Some(t);
    }

    pub fn fire_time(&self) -> Option<u64> {
        Some((self.last? + self.quiet).min(self.first? + self.cap))
    }

    pub fn reset(&mut self) {
        self.first = None;
        self.last = None;
    }
}

/// The 15-second Keep/Revert confirmation after applying a preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeepCountdown {
    pub deadline: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountdownState {
    /// Seconds left (rounded up) to show in the dialog.
    Remaining(u64),
    /// Time is up: revert now.
    Revert,
}

impl KeepCountdown {
    pub const SECONDS: u64 = 15;

    pub fn start(now_ms: u64) -> Self {
        KeepCountdown { deadline: now_ms + Self::SECONDS * 1000 }
    }

    pub fn tick(&self, now_ms: u64) -> CountdownState {
        if now_ms >= self.deadline {
            CountdownState::Revert
        } else {
            CountdownState::Remaining((self.deadline - now_ms).div_ceil(1000))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(id: u32, uuid: &str, serial: u32, reference: bool, b: PixelRect) -> Endpoint {
        Endpoint {
            id,
            identity: EndpointIdentity { uuid: uuid.into(), vendor_id: 0x6B3, product_id: 0x1234, serial },
            name: format!("D{id}"),
            is_reference: reference,
            bounds: b,
            mirror_of: None,
        }
    }

    fn fixture() -> (Endpoint, Endpoint, Endpoint, DuoEnrollment) {
        let b = ep(1, "B", 0, true, PixelRect::new(0, 0, 1512, 982));
        let u = ep(7, "U", 11, false, PixelRect::new(1512, 0, 1920, 1200));
        let l = ep(8, "L", 22, false, PixelRect::new(3432, 0, 1920, 1200));
        let e = DuoEnrollment { upper: u.identity.clone(), lower: l.identity.clone() };
        (b, u, l, e)
    }

    #[test]
    fn resolve() {
        let (b, u, l, e) = fixture();
        assert_eq!(
            DuoConnection::resolve(&[b.clone(), l.clone(), u.clone()], Some(&e)),
            DuoConnection::Both(u.clone(), l)
        );
        assert_eq!(DuoConnection::resolve(&[b.clone(), u.clone()], None), DuoConnection::NotEnrolled);
        let mut u2 = u.clone();
        u2.id = 99;
        assert_eq!(DuoConnection::resolve(&[b, u2.clone()], Some(&e)), DuoConnection::UpperOnly(u2));
    }

    #[test]
    fn left_right_tent_top() {
        let (b, u, l, _) = fixture();
        let c = DuoConnection::Both(u, l);
        let p = plan(Arrangement::Left, Some(&b), &c, 0).unwrap();
        assert_eq!(p.origins[&8], PixelPoint::new(-1920, 982 - 1200));
        assert_eq!(p.origins[&7], PixelPoint::new(-1920, 982 - 2400));
        let p = plan(Arrangement::Tent, Some(&b), &c, 0).unwrap();
        assert_eq!(p.mirrors[&8], Some(7));
        assert_eq!(p.origins[&7], PixelPoint::new(1512, 0));
        let p = plan(Arrangement::TopStrip, Some(&b), &c, 10).unwrap();
        assert_eq!(p.origins[&8], PixelPoint::new(-204 + 10, -1200));
        assert_eq!(p.origins[&7], PixelPoint::new(-204 + 10, -2400));
    }

    #[test]
    fn propose() {
        let (b, u, l, _) = fixture();
        let e = DuoConnection::propose_enrollment(&[b.clone(), l.clone(), u.clone()]).unwrap();
        // Same top edge: smaller x (u at 1512) is upper.
        assert_eq!(e.upper, u.identity);
        assert!(DuoConnection::propose_enrollment(&[b, u]).is_none());
    }

    #[test]
    fn countdown() {
        let c = KeepCountdown::start(1_000);
        assert_eq!(c.tick(1_000), CountdownState::Remaining(15));
        assert_eq!(c.tick(1_001), CountdownState::Remaining(15));
        assert_eq!(c.tick(15_000), CountdownState::Remaining(1));
        assert_eq!(c.tick(16_000), CountdownState::Revert);
    }

    #[test]
    fn settler() {
        let mut s = TopologySettler::default();
        assert_eq!(s.fire_time(), None);
        s.note(10_000);
        assert_eq!(s.fire_time(), Some(10_750));
        s.note(10_500);
        assert_eq!(s.fire_time(), Some(11_250));
        for t in (11_000..=14_000).step_by(500) {
            s.note(t);
        }
        assert_eq!(s.fire_time(), Some(13_000));
    }
}
