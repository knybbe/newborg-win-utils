//! Zenbook Duo display presets (port of Mac `DuoModel.swift`, `ArrangementPlanner.swift`,
//! `DisplayBackend.swift` (arranger logic) and `TopologySettler.swift`).
//!
//! Windows differences, documented in spec/README.md:
//! * the reference screen is the **primary** monitor (always at desktop origin (0,0)) instead of
//!   the MacBook's built-in panel; `is_reference` marks it;
//! * coordinates are desktop physical pixels (`DISPLAYCONFIG_SOURCE_MODE.position`);
//! * Top Strip places only the upper screen centred above the main display (+ horizontal offset),
//!   matching the Mac app. Unlike macOS, Windows can deactivate the lower screen's path inside
//!   the same `SetDisplayConfig` Keep/Revert transaction (`DisplayPlan::deactivate`).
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
            Self::TopStrip => "Only the upper screen, above the main display",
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
    /// Endpoints to deactivate via `SetDisplayConfig` in the same transaction (e.g. lower screen
    /// during Top Strip when both Duo screens are active).
    #[serde(default)]
    pub deactivate: Vec<u32>,
}

impl DisplayPlan {
    pub fn new(arrangement: Arrangement) -> Self {
        DisplayPlan {
            arrangement,
            origins: BTreeMap::new(),
            mirrors: BTreeMap::new(),
            awaiting_disconnect: Vec::new(),
            deactivate: Vec::new(),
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
    NeedsUpperScreen,
    Ambiguous,
}

impl PlanError {
    pub fn message(self) -> &'static str {
        match self {
            Self::NoReference => "No main display found — this arrangement is placed relative to it.",
            Self::NeedsBothScreens => "Tent needs both Duo screens connected.",
            Self::NeedsUpperScreen => "Top Strip uses the upper Duo screen.",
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
            if !(arrangement == Arrangement::TopStrip && lower.is_some_and(|l| l.id == e.id)) {
                p.mirrors.insert(e.id, None);
            }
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
            let Some(u) = upper else { return Err(PlanError::NeedsUpperScreen) };
            let x = centred_x(&b, u.bounds.width, top_strip_offset);
            p.origins.insert(u.id, PixelPoint::new(x, b.min_y() - u.bounds.height));
            if let Some(l) = lower {
                // Windows can deactivate the lower screen's path inside the same transaction.
                p.deactivate.push(l.id);
            }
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
    /// Marks a path to be deactivated in the same transaction (e.g. lower Duo screen in Top Strip).
    fn deactivate(&mut self, display: u32) -> Result<(), DisplayBackendError> {
        let _ = display;
        Ok(())
    }
    fn complete(&mut self) -> Result<(), DisplayBackendError>;
    fn cancel(&mut self);
    fn snapshot(&self) -> DisplaySnapshot;
}

/// Stages the whole plan in one transaction; any staging error cancels it so nothing applies.
pub fn apply(plan: &DisplayPlan, backend: &mut dyn DisplayConfigBackend) -> Result<(), DisplayBackendError> {
    backend.begin()?;
    let staged = (|| {
        for &d in &plan.deactivate {
            backend.deactivate(d)?;
        }
        for (&d, &m) in &plan.mirrors {
            if !plan.deactivate.contains(&d) {
                backend.set_mirror(d, m)?;
            }
        }
        for (&d, &o) in &plan.origins {
            if !plan.mirrored(d) && !plan.deactivate.contains(&d) {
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

/// Displays whose effective origin, mirroring, or active state differs from the plan after applying.
pub fn mismatches(plan: &DisplayPlan, actual: &DisplaySnapshot) -> Vec<u32> {
    let mut bad: Vec<u32> = Vec::new();
    for &d in &plan.deactivate {
        if actual.origins.contains_key(&d) {
            bad.push(d);
        }
    }
    for (&d, &m) in &plan.mirrors {
        if !plan.deactivate.contains(&d) && actual.mirrors.get(&d).copied() != m {
            bad.push(d);
        }
    }
    for (&d, &o) in &plan.origins {
        if !plan.mirrored(d)
            && !plan.deactivate.contains(&d)
            && actual.origins.get(&d).is_some_and(|&a| a != o)
        {
            bad.push(d);
        }
    }
    bad.sort_unstable();
    bad.dedup();
    bad
}

/// Returns `true` when `actual` already matches `plan` exactly (same origins, mirrors, and no
/// displays that `plan` wants deactivated are still active). Used by auto-restore to detect
/// whether Windows already restored the remembered layout.
pub fn plan_matches_snapshot(plan: &DisplayPlan, actual: &DisplaySnapshot) -> bool {
    if !mismatches(plan, actual).is_empty() {
        return false;
    }
    for (&d, &o) in &plan.origins {
        if !plan.mirrored(d) && !plan.deactivate.contains(&d) && actual.origins.get(&d) != Some(&o) {
            return false;
        }
    }
    true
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

    /// Milliseconds from `now_ms` until [`Self::tick`] next changes: the shown whole second
    /// drops, or the deadline is reached (`0` = due now). The dialog waits exactly this long, so
    /// it wakes once per second and never misses the deadline, however busy the queue is.
    pub fn next_change_in_ms(&self, now_ms: u64) -> u64 {
        if now_ms >= self.deadline {
            return 0;
        }
        match (self.deadline - now_ms) % 1000 {
            0 => 1000,
            r => r,
        }
    }
}

/// Top Strip horizontal offset slider bounds (px; mirrors Mac -600...600 pt in steps of 10).
pub const TOP_STRIP_OFFSET_MIN: i32 = -600;
pub const TOP_STRIP_OFFSET_MAX: i32 = 600;
pub const TOP_STRIP_OFFSET_STEP: i32 = 10;

pub fn clamp_top_strip_offset(v: i32) -> i32 {
    v.clamp(TOP_STRIP_OFFSET_MIN, TOP_STRIP_OFFSET_MAX)
}

/// Auto-hide duration for the Identify Screens overlays (8 s, matching Mac).
pub const IDENTIFY_DURATION_MS: u32 = 8_000;

/// Assigns stable 1-based screen numbers ("1", "2", …) to every connected screen sorted by
/// `(bounds.x, bounds.y, id)` so the Identify overlays and the Upper/Lower pickers agree.
pub fn identify_labels(endpoints: &[Endpoint]) -> Vec<(u32, String)> {
    let mut sorted: Vec<&Endpoint> = endpoints.iter().collect();
    sorted.sort_by_key(|e| (e.bounds.x, e.bounds.y, e.id));
    sorted.into_iter().enumerate().map(|(i, e)| (e.id, (i + 1).to_string())).collect()
}

pub fn identify_label_for(id: u32, endpoints: &[Endpoint]) -> String {
    identify_labels(endpoints)
        .into_iter()
        .find(|(eid, _)| *eid == id)
        .map(|(_, lbl)| lbl)
        .unwrap_or_else(|| "?".into())
}

/// Mac-aligned Keep / Go Back dialog wording (#41).
pub const KEEP_DIALOG_GO_BACK: &str = "Go Back";
pub const KEEP_DIALOG_KEEP: &str = "Keep Arrangement";
pub const REVERT_FAILED_MSG: &str =
    "Couldn’t go back automatically, so automatic restore was turned off. Use Windows Display settings.";

pub fn keep_dialog_title(arrangement_title: &str) -> String {
    format!("Keep {arrangement_title}?")
}

pub fn keep_dialog_countdown(secs: u64) -> String {
    format!("Going back in {secs} s")
}

pub fn restored_message(arrangement: Arrangement) -> String {
    format!("Restored {}.", arrangement.title())
}

pub fn saved_for_combo_message(arrangement: Arrangement) -> String {
    format!("{} saved for this set of screens.", arrangement.title())
}

/// Mac-aligned settings wording for Duo setup, auto-restore, Top Strip, and troubleshooting.
pub const DUO_SETUP_INTRO: &str =
    "Connect both Duo screens, press Identify Screens, then tell Newborg which number is on the upper screen. You only do this once.";
pub const AUTO_RESTORE_TOGGLE_LABEL: &str = "Restore my last arrangement when the Duo connects";
pub const AUTO_RESTORE_NOTE: &str =
    "Newborg can’t see which side of the Duo a cable is in or how the screens stand on the desk. It remembers the arrangement you last kept for each set of screens, and asks when it isn’t sure.";
pub const TOP_STRIP_NOTE: &str =
    "Top Strip places only the upper screen above your main display and switches off the lower screen while active.";
pub const DIAGNOSTICS_PRIVACY_NOTE: &str = "Diagnostics stay on this PC and leave out serial numbers.";

pub fn external_screens_warning(external_count: usize) -> Option<String> {
    if external_count < 2 {
        let plural = if external_count == 1 { "" } else { "s" };
        Some(format!(
            "Newborg sees {external_count} external screen{plural}. Connect both Duo screens to set them up."
        ))
    } else {
        None
    }
}

/// Self-change suppression window after our own `SetDisplayConfig` transaction (4 s, matching Mac).
pub const SELF_CHANGE_WINDOW_MS: u64 = 4_000;

/// Outcome of evaluating a settled display topology change for automatic restore (#42).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoRestoreDecision {
    /// Caused by our own `SetDisplayConfig`: inside the 4-second self-change window, or a
    /// combination one of our own changes produced (seen again after the window).
    IgnoreSelfChange,
    /// The set of connected screens did not change (e.g. manual adjustment in Windows Settings).
    Unchanged,
    /// Auto-restore is off or a confirmation/dialog is already active.
    DisabledOrBusy,
    /// Already auto-applied once for this screen combination; refuse to loop.
    AlreadyAppliedForCombo,
    /// Combination changed outside our self-change window: caller should look up and apply.
    Evaluate(CombinationKey),
}

/// Most combinations remembered as produced by our own changes for one physical screen set.
const MAX_SELF_PRODUCED: usize = 8;

/// The physical screen set our own display changes started from, and every combination those
/// changes produced from it. Combinations are keyed on *active* screens, so Top Strip (which
/// switches the lower screen off) or a revert changes the key without any screen being plugged
/// in or out; this is how the guard tells those apart from a real plug/unplug.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SelfChangeEpisode {
    physical: CombinationKey,
    produced: Vec<CombinationKey>,
    /// Auto-restore already applied (or evaluated) for `physical`.
    auto_applied: bool,
}

impl SelfChangeEpisode {
    fn new(physical: CombinationKey, auto_applied: bool) -> Self {
        SelfChangeEpisode { physical, produced: Vec::new(), auto_applied }
    }

    fn covers(&self, combo: &CombinationKey) -> bool {
        self.physical == *combo || self.produced.contains(combo)
    }

    fn note_produced(&mut self, combo: CombinationKey) {
        if !self.covers(&combo) {
            if self.produced.len() >= MAX_SELF_PRODUCED {
                self.produced.remove(0);
            }
            self.produced.push(combo);
        }
    }
}

/// Pure guard for automatic Duo arrangement restore (#42).
///
/// Guarantees:
/// * never fights manual changes when the connected screen combination did not change;
/// * ignores topology events caused by our own `SetDisplayConfig` calls: inside the 4 s window,
///   and afterwards for every combination our changes produced (late settles, e.g. a monitor
///   waking up after Top Strip or a revert);
/// * applies at most once per physical screen set: after an auto-restore was reverted (Go Back,
///   timeout, Undo) it does not apply again until a different set of screens appears, even if
///   the reverted or self-produced combinations settle again after the 4 s window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutoRestoreGuard {
    last_combination: Option<CombinationKey>,
    episode: Option<SelfChangeEpisode>,
    self_change_until_ms: u64,
}

impl AutoRestoreGuard {
    pub fn new(initial: Option<CombinationKey>) -> Self {
        AutoRestoreGuard { last_combination: initial, episode: None, self_change_until_ms: 0 }
    }

    pub fn note_self_change(&mut self, now_ms: u64) {
        self.self_change_until_ms = now_ms.saturating_add(SELF_CHANGE_WINDOW_MS);
    }

    /// Call right before our own `SetDisplayConfig` (preset, revert, Undo), with the combination
    /// queried just before it. Opens the 4 s window and ties the change to its physical screen
    /// set (kept when `before` is that set or one of the combinations produced from it).
    pub fn begin_self_change(&mut self, now_ms: u64, before: &CombinationKey) {
        self.note_self_change(now_ms);
        if !self.episode.as_ref().is_some_and(|e| e.covers(before)) {
            self.episode = Some(SelfChangeEpisode::new(before.clone(), false));
        }
    }

    /// Call after our own change completed, with the combination queried afterwards: it becomes
    /// the tracked combination and is remembered as self-produced, so a late settle to it is
    /// never mistaken for a plug/unplug.
    pub fn note_self_result(&mut self, now_ms: u64, after: CombinationKey) {
        self.note_self_change(now_ms);
        if let Some(e) = self.episode.as_mut() {
            e.note_produced(after.clone());
        }
        self.last_combination = Some(after);
    }

    pub fn in_self_change_window(&self, now_ms: u64) -> bool {
        now_ms < self.self_change_until_ms
    }

    /// Supplies the startup baseline combination once it has been queried (deferred until after
    /// the tray icon is visible so `QueryDisplayConfig` stays off the startup path). Ignored when
    /// a combination is already tracked: a settled display event or a manual action that ran in
    /// the meantime knows the newer state.
    pub fn seed_initial(&mut self, combo: CombinationKey) {
        if self.last_combination.is_none() {
            self.last_combination = Some(combo);
        }
    }

    /// True until a baseline combination is known (startup before [`Self::seed_initial`]).
    pub fn has_baseline(&self) -> bool {
        self.last_combination.is_some()
    }

    /// Updates the tracked combination without arming auto-restore.
    pub fn sync_combination(&mut self, combo: CombinationKey) {
        self.last_combination = Some(combo);
    }

    pub fn on_settled(
        &mut self,
        now_ms: u64,
        combo: CombinationKey,
        auto_restore_enabled: bool,
        busy: bool,
    ) -> AutoRestoreDecision {
        // Never mutate `last_combination` or clear an active episode while a confirmation dialog
        // is open; once the dialog finishes, its own result/revert will update the guard.
        if busy {
            return AutoRestoreDecision::DisabledOrBusy;
        }
        if now_ms < self.self_change_until_ms {
            if let Some(e) = self.episode.as_mut() {
                e.note_produced(combo.clone());
            }
            self.last_combination = Some(combo);
            return AutoRestoreDecision::IgnoreSelfChange;
        }
        if self.last_combination.as_ref() == Some(&combo) {
            return AutoRestoreDecision::Unchanged;
        }
        self.last_combination = Some(combo.clone());
        if let Some(e) = self.episode.as_ref() {
            if e.physical == combo && e.auto_applied {
                return AutoRestoreDecision::AlreadyAppliedForCombo;
            }
            if e.covers(&combo) {
                return AutoRestoreDecision::IgnoreSelfChange;
            }
        }
        // A genuinely different set of screens: forget the previous episode.
        self.episode = None;
        if !auto_restore_enabled {
            return AutoRestoreDecision::DisabledOrBusy;
        }
        self.episode = Some(SelfChangeEpisode::new(combo.clone(), true));
        AutoRestoreDecision::Evaluate(combo)
    }
}

/// Sanitized per-path facts for the display diagnostics report (#44). Deliberately omits serial
/// numbers and raw device instance paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagPathInfo {
    pub index: usize,
    pub active: bool,
    pub gdi_device: String,
    pub friendly_name: String,
    pub edid_valid: bool,
    pub manufacturer_id: u16,
    pub product_id: u16,
    pub output_technology: String,
    pub rotation_degrees: i32,
    pub internal: bool,
    pub source_id: u32,
    pub target_id: u32,
    pub adapter_low: u32,
    pub adapter_high: i32,
    pub bounds: PixelRect,
    pub mirror_of: Option<u32>,
}

/// Sanitized `DISPLAYCONFIG_MODE_INFO` summary for the display diagnostics report (#44).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagModeInfo {
    Source {
        index: usize,
        id: u32,
        width: u32,
        height: u32,
        pos_x: i32,
        pos_y: i32,
    },
    Target {
        index: usize,
        id: u32,
        active_w: u32,
        active_h: u32,
        total_w: u32,
        total_h: u32,
        vsync_num: u32,
        vsync_den: u32,
    },
    Other {
        index: usize,
        kind: i32,
        id: u32,
    },
}

/// Formats the plain-text display diagnostics report for the clipboard (#44).
/// Never includes serial numbers.
#[allow(clippy::too_many_arguments)]
pub fn format_display_diagnostics(
    timestamp: &str,
    paths: &[DiagPathInfo],
    modes: &[DiagModeInfo],
    enrolled: bool,
    connection: &DuoConnection,
    remembered: Option<Arrangement>,
    auto_restore: bool,
    top_strip_offset: i32,
) -> String {
    let mut lines = vec![
        "Newborg Win Utils display diagnostics".to_string(),
        format!("Generated {timestamp}"),
        "Serial numbers are omitted.".to_string(),
        String::new(),
        format!("QueryDisplayConfig paths ({}):", paths.len()),
    ];
    for p in paths {
        let name = if p.friendly_name.is_empty() { "(unnamed)" } else { p.friendly_name.as_str() };
        let gdi = if p.gdi_device.is_empty() { "—" } else { p.gdi_device.as_str() };
        let edid = if p.edid_valid {
            let pnp =
                crate::display::decode_edid_manufacturer(p.manufacturer_id).unwrap_or_else(|| "???".into());
            format!("EDID mfg 0x{:04X} ({pnp}), product 0x{:04X}", p.manufacturer_id, p.product_id)
        } else {
            "EDID unavailable".into()
        };
        let mirror = p.mirror_of.map(|m| format!(", mirrors path {m}")).unwrap_or_default();
        lines.push(format!(
            "• [{idx}] {name} ({gdi}) — {active}, {edid}, tech {tech}, rot {rot}°, internal {int}, adapter {al:08X}:{ah:08X}, src {src}, tgt {tgt}, bounds {x},{y} {w}×{h}{mirror}",
            idx = p.index,
            active = if p.active { "active" } else { "inactive" },
            tech = p.output_technology,
            rot = p.rotation_degrees,
            int = p.internal,
            al = p.adapter_low,
            ah = p.adapter_high,
            src = p.source_id,
            tgt = p.target_id,
            x = p.bounds.x,
            y = p.bounds.y,
            w = p.bounds.width,
            h = p.bounds.height,
        ));
    }
    lines.push(String::new());
    lines.push(format!("QueryDisplayConfig modes ({}):", modes.len()));
    for m in modes {
        match m {
            DiagModeInfo::Source { index, id, width, height, pos_x, pos_y } => {
                lines.push(format!("• [{index}] Source id {id} — {width}×{height} at ({pos_x}, {pos_y})"));
            }
            DiagModeInfo::Target {
                index,
                id,
                active_w,
                active_h,
                total_w,
                total_h,
                vsync_num,
                vsync_den,
            } => {
                let hz = if *vsync_den > 0 {
                    format!("{:.2} Hz", f64::from(*vsync_num) / f64::from(*vsync_den))
                } else {
                    "? Hz".into()
                };
                lines.push(format!(
                    "• [{index}] Target id {id} — active {active_w}×{active_h}, total {total_w}×{total_h}, {hz}"
                ));
            }
            DiagModeInfo::Other { index, kind, id } => {
                lines.push(format!("• [{index}] Kind {kind} id {id}"));
            }
        }
    }
    lines.push(String::new());
    lines.push("Duo resolution:".to_string());
    lines.push(format!("• Enrolled: {}", if enrolled { "yes" } else { "no" }));
    let conn_desc = match connection {
        DuoConnection::NotEnrolled => "Not enrolled".to_string(),
        DuoConnection::Absent => "Not connected".to_string(),
        DuoConnection::UpperOnly(u) => format!("Upper only ({})", u.name),
        DuoConnection::LowerOnly(l) => format!("Lower only ({})", l.name),
        DuoConnection::Both(u, l) => format!("Both (upper: {}, lower: {})", u.name, l.name),
        DuoConnection::Ambiguous => "Ambiguous (colliding identities)".to_string(),
    };
    lines.push(format!("• Connection: {conn_desc}"));
    lines.push(format!("• Last confirmed: {}", remembered.map(|a| a.title()).unwrap_or("none")));
    lines.push(format!("• Auto-restore: {}", if auto_restore { "on" } else { "off" }));
    lines.push(format!("• Top Strip offset: {top_strip_offset} px"));
    lines.join("\n")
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
        assert_eq!(p.origins.get(&7), Some(&PixelPoint::new(-204 + 10, -1200)));
        assert!(!p.origins.contains_key(&8));
        assert_eq!(p.deactivate, vec![8]);
        assert!(p.awaiting_disconnect.is_empty());

        // Single-screen Top Strip: upper-only succeeds with empty deactivate; lower-only errors.
        let (b, u, l, _) = fixture();
        let solo_u = plan(Arrangement::TopStrip, Some(&b), &DuoConnection::UpperOnly(u), -40).unwrap();
        assert_eq!(solo_u.origins.get(&7), Some(&PixelPoint::new(-204 - 40, -1200)));
        assert!(solo_u.deactivate.is_empty());
        assert_eq!(
            plan(Arrangement::TopStrip, Some(&b), &DuoConnection::LowerOnly(l), 0),
            Err(PlanError::NeedsUpperScreen)
        );
    }

    #[test]
    fn identify_labels_sort_by_position() {
        let (b, u, l, _) = fixture();
        let labels = identify_labels(&[l.clone(), b.clone(), u.clone()]);
        assert_eq!(labels, vec![(1, "1".into()), (7, "2".into()), (8, "3".into())]);
        assert_eq!(identify_label_for(7, &[l, b, u]), "2");
    }

    #[test]
    fn apply_deactivates_and_mismatches_detect_active_lower() {
        #[derive(Default)]
        struct FakeBackend {
            log: Vec<String>,
            state: DisplaySnapshot,
            pending: DisplaySnapshot,
        }
        impl DisplayConfigBackend for FakeBackend {
            fn begin(&mut self) -> Result<(), DisplayBackendError> {
                self.log.push("begin".into());
                self.pending = self.state.clone();
                Ok(())
            }
            fn set_mirror(&mut self, d: u32, m: Option<u32>) -> Result<(), DisplayBackendError> {
                self.log.push(format!("mirror:{d}:{m:?}"));
                match m {
                    Some(master) => {
                        self.pending.mirrors.insert(d, master);
                    }
                    None => {
                        self.pending.mirrors.remove(&d);
                    }
                }
                Ok(())
            }
            fn set_origin(&mut self, d: u32, o: PixelPoint) -> Result<(), DisplayBackendError> {
                self.log.push(format!("origin:{d}"));
                self.pending.origins.insert(d, o);
                Ok(())
            }
            fn deactivate(&mut self, d: u32) -> Result<(), DisplayBackendError> {
                self.log.push(format!("deactivate:{d}"));
                self.pending.origins.remove(&d);
                self.pending.mirrors.remove(&d);
                Ok(())
            }
            fn complete(&mut self) -> Result<(), DisplayBackendError> {
                self.log.push("complete".into());
                self.state = self.pending.clone();
                Ok(())
            }
            fn cancel(&mut self) {
                self.log.push("cancel".into());
            }
            fn snapshot(&self) -> DisplaySnapshot {
                self.state.clone()
            }
        }

        let (b, u, l, _) = fixture();
        let p = plan(Arrangement::TopStrip, Some(&b), &DuoConnection::Both(u, l), 0).unwrap();
        let mut backend = FakeBackend::default();
        backend.state.origins.insert(1, PixelPoint::new(0, 0));
        backend.state.origins.insert(7, PixelPoint::new(1512, 0));
        backend.state.origins.insert(8, PixelPoint::new(3432, 0));
        assert!(!plan_matches_snapshot(&p, &backend.snapshot()));

        apply(&p, &mut backend).unwrap();
        assert!(backend.log.contains(&"deactivate:8".to_string()));
        assert!(!backend.state.origins.contains_key(&8));
        assert_eq!(backend.state.origins.get(&7), Some(&PixelPoint::new(-204, -1200)));
        assert!(mismatches(&p, &backend.snapshot()).is_empty());
        assert!(plan_matches_snapshot(&p, &backend.snapshot()));
    }

    #[test]
    fn auto_restore_guard_never_loops() {
        let single = CombinationKey("builtin".into());
        let duo = CombinationKey("builtin+L+U".into());
        let upper_only = CombinationKey("builtin+U".into());
        let mut g = AutoRestoreGuard::new(Some(single.clone()));

        // Same combo -> ignored (manual changes in Windows Display Settings).
        assert_eq!(g.on_settled(1_000, single.clone(), true, false), AutoRestoreDecision::Unchanged);

        // Duo plugged in -> evaluates once.
        assert_eq!(g.on_settled(2_000, duo.clone(), true, false), AutoRestoreDecision::Evaluate(duo.clone()));

        // Our own SetDisplayConfig fires WM_DISPLAYCHANGE within 4 s (e.g. Top Strip disables L).
        g.note_self_change(2_050);
        assert_eq!(
            g.on_settled(3_000, upper_only.clone(), true, false),
            AutoRestoreDecision::IgnoreSelfChange
        );

        // User reverts -> combo goes back to `duo`, even if slow monitor settles > 4 s later!
        assert_eq!(
            g.on_settled(9_000, duo.clone(), true, false),
            AutoRestoreDecision::AlreadyAppliedForCombo
        );

        // Subsequent settled event for same combo -> unchanged.
        assert_eq!(g.on_settled(10_000, duo.clone(), true, false), AutoRestoreDecision::Unchanged);

        // Unplug Duo (genuinely different settled combo) -> clears guard.
        assert_eq!(g.on_settled(15_000, single.clone(), true, false), AutoRestoreDecision::Evaluate(single));

        // Plug Duo in again -> evaluates once again.
        assert_eq!(g.on_settled(20_000, duo.clone(), true, false), AutoRestoreDecision::Evaluate(duo));
    }

    #[test]
    fn auto_restore_guard_remembers_self_caused_combos() {
        let single = CombinationKey("builtin".into());
        let duo = CombinationKey("builtin+L+U".into());
        let upper_only = CombinationKey("builtin+U".into());
        let other = CombinationKey("builtin+X".into());

        // Duo plugged in -> auto-restore Top Strip (switches L off -> combo "upper only").
        let mut g = AutoRestoreGuard::new(Some(single.clone()));
        assert_eq!(g.on_settled(1_000, duo.clone(), true, false), AutoRestoreDecision::Evaluate(duo.clone()));
        g.begin_self_change(1_100, &duo);
        g.note_self_result(1_200, upper_only.clone());
        // The settle of our own change arrives late (monitor slow to wake): not a new screen set.
        assert_eq!(g.on_settled(9_000, upper_only.clone(), true, false), AutoRestoreDecision::Unchanged);
        // Go Back / timeout / Undo restores `duo`; its settle and later flapping never re-apply.
        g.begin_self_change(10_000, &upper_only);
        g.note_self_result(10_100, duo.clone());
        assert_eq!(
            g.on_settled(20_000, upper_only.clone(), true, false),
            AutoRestoreDecision::IgnoreSelfChange
        );
        assert_eq!(
            g.on_settled(21_000, duo.clone(), true, false),
            AutoRestoreDecision::AlreadyAppliedForCombo
        );
        assert_eq!(
            g.on_settled(22_000, upper_only.clone(), true, false),
            AutoRestoreDecision::IgnoreSelfChange
        );
        assert_eq!(
            g.on_settled(23_000, duo.clone(), true, false),
            AutoRestoreDecision::AlreadyAppliedForCombo
        );

        // Only a different physical set (unplug) re-arms it; plugging the Duo in again evaluates.
        assert_eq!(
            g.on_settled(30_000, single.clone(), true, false),
            AutoRestoreDecision::Evaluate(single.clone())
        );
        assert_eq!(
            g.on_settled(31_000, duo.clone(), true, false),
            AutoRestoreDecision::Evaluate(duo.clone())
        );

        // The self-produced combination without the window (settled > 4 s later, no explicit
        // result recorded) is still recognised when the change ran inside the window.
        let mut g = AutoRestoreGuard::new(Some(single.clone()));
        assert_eq!(g.on_settled(1_000, duo.clone(), true, false), AutoRestoreDecision::Evaluate(duo.clone()));
        g.begin_self_change(1_100, &duo);
        assert_eq!(
            g.on_settled(2_000, upper_only.clone(), true, false),
            AutoRestoreDecision::IgnoreSelfChange
        );
        assert_eq!(
            g.on_settled(9_000, duo.clone(), true, false),
            AutoRestoreDecision::AlreadyAppliedForCombo
        );
        assert_eq!(
            g.on_settled(12_000, upper_only.clone(), true, false),
            AutoRestoreDecision::IgnoreSelfChange
        );
        assert_eq!(g.on_settled(13_000, other.clone(), true, false), AutoRestoreDecision::Evaluate(other));

        // Manual preset (no auto-restore yet): its produced combos are ignored too, and returning
        // to the physical set after a manual revert does not trigger an auto-apply.
        let mut g = AutoRestoreGuard::new(Some(duo.clone()));
        g.begin_self_change(1_000, &duo);
        g.note_self_result(1_100, upper_only.clone());
        assert_eq!(g.on_settled(9_000, duo.clone(), true, false), AutoRestoreDecision::IgnoreSelfChange);
        assert_eq!(
            g.on_settled(10_000, upper_only.clone(), true, false),
            AutoRestoreDecision::IgnoreSelfChange
        );
        assert_eq!(g.on_settled(11_000, single.clone(), true, false), AutoRestoreDecision::Evaluate(single));

        // Produced combinations are bounded.
        let mut g = AutoRestoreGuard::new(Some(duo.clone()));
        g.begin_self_change(0, &duo);
        for i in 0..20 {
            g.note_self_result(i, CombinationKey(format!("c{i}")));
        }
        assert_eq!(g.episode.as_ref().unwrap().produced.len(), MAX_SELF_PRODUCED);
    }

    #[test]
    fn auto_restore_guard_preserves_episode_while_busy() {
        let single = CombinationKey("builtin".into());
        let duo = CombinationKey("builtin+L+U".into());
        let upper_only = CombinationKey("builtin+U".into());
        let other = CombinationKey("builtin+X".into());

        // Busy (Keep/Go Back dialog open): a settle with a different combo must not clear the
        // episode or clobber `last_combination`.
        let mut g = AutoRestoreGuard::new(Some(single));
        assert_eq!(g.on_settled(1_000, duo.clone(), true, false), AutoRestoreDecision::Evaluate(duo.clone()));
        g.begin_self_change(1_100, &duo);
        g.note_self_result(1_200, upper_only.clone());
        assert_eq!(g.on_settled(9_000, other, true, true), AutoRestoreDecision::DisabledOrBusy);
        // Episode and last_combination survived the busy settle: `upper_only` is still unchanged
        // and returning to `duo` still reports AlreadyAppliedForCombo instead of re-evaluating.
        assert_eq!(g.on_settled(10_000, upper_only, true, false), AutoRestoreDecision::Unchanged);
        assert_eq!(g.on_settled(11_000, duo, true, false), AutoRestoreDecision::AlreadyAppliedForCombo);
    }

    #[test]
    fn auto_restore_guard_deferred_seed_behaves_like_startup_baseline() {
        let single = CombinationKey("builtin".into());
        let duo = CombinationKey("builtin+L+U".into());

        // Created without a baseline (startup), seeded after the tray icon is up.
        let mut g = AutoRestoreGuard::new(None);
        assert!(!g.has_baseline());
        g.seed_initial(single.clone());
        assert!(g.has_baseline());
        assert_eq!(g, AutoRestoreGuard::new(Some(single.clone())));
        // Same combination at the first settle -> no auto-restore (never fights startup state).
        assert_eq!(g.on_settled(1_000, single.clone(), true, false), AutoRestoreDecision::Unchanged);

        // A newer state recorded before the deferred seed wins; the seed is ignored.
        let mut g = AutoRestoreGuard::new(None);
        g.sync_combination(duo.clone());
        g.seed_initial(single.clone());
        assert_eq!(g.on_settled(1_000, duo.clone(), true, false), AutoRestoreDecision::Unchanged);

        let mut g = AutoRestoreGuard::new(None);
        assert_eq!(g.on_settled(1_000, duo.clone(), true, false), AutoRestoreDecision::Evaluate(duo.clone()));
        g.seed_initial(single);
        assert_eq!(g.on_settled(2_000, duo, true, false), AutoRestoreDecision::Unchanged);
    }

    #[test]
    fn diagnostics_report_omits_serials_and_formats_all_sections() {
        let (_, u, l, _) = fixture();
        let paths = vec![DiagPathInfo {
            index: 0,
            active: true,
            gdi_device: r"\\.\DISPLAY1".into(),
            friendly_name: "ASUS ZenScreen".into(),
            edid_valid: true,
            manufacturer_id: 0x0610,
            product_id: 0x1234,
            output_technology: "DisplayPortExternal".into(),
            rotation_degrees: 0,
            internal: false,
            source_id: 0,
            target_id: 1,
            adapter_low: 0x1234,
            adapter_high: 0,
            bounds: PixelRect::new(0, 0, 1920, 1200),
            mirror_of: None,
        }];
        let modes = vec![
            DiagModeInfo::Source { index: 0, id: 0, width: 1920, height: 1200, pos_x: 0, pos_y: 0 },
            DiagModeInfo::Target {
                index: 1,
                id: 1,
                active_w: 1920,
                active_h: 1200,
                total_w: 2080,
                total_h: 1235,
                vsync_num: 60_000,
                vsync_den: 1_000,
            },
        ];
        let report = format_display_diagnostics(
            "2026-12-08T18:00:00Z",
            &paths,
            &modes,
            true,
            &DuoConnection::Both(u, l),
            Some(Arrangement::TopStrip),
            true,
            -40,
        );
        assert!(report.contains("ASUS ZenScreen"));
        assert!(report.contains("0x0610"));
        assert!(report.contains("0x1234"));
        assert!(report.contains("60.00 Hz"));
        assert!(report.contains("Top Strip"));
        assert!(report.contains("-40 px"));
        assert!(report.contains("Serial numbers are omitted."));
        assert!(!report.contains("serial:"));
    }

    #[test]
    fn keep_dialog_and_wording_helpers() {
        assert_eq!(keep_dialog_title("Top Strip"), "Keep Top Strip?");
        assert_eq!(keep_dialog_countdown(12), "Going back in 12 s");
        assert_eq!(restored_message(Arrangement::Left), "Restored Left.");
        assert_eq!(saved_for_combo_message(Arrangement::Right), "Right saved for this set of screens.");
        assert_eq!(
            external_screens_warning(0).as_deref(),
            Some("Newborg sees 0 external screens. Connect both Duo screens to set them up.")
        );
        assert_eq!(
            external_screens_warning(1).as_deref(),
            Some("Newborg sees 1 external screen. Connect both Duo screens to set them up.")
        );
        assert_eq!(external_screens_warning(2), None);
        assert_eq!(clamp_top_strip_offset(-999), -600);
        assert_eq!(clamp_top_strip_offset(999), 600);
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
    fn keep_countdown_wakes_on_second_boundaries_and_deadline() {
        let c = KeepCountdown::start(1_000); // deadline 16_000
        assert_eq!(c.next_change_in_ms(1_000), 1_000);
        assert_eq!(c.next_change_in_ms(1_001), 999);
        // Waking after the wait always shows the next lower second.
        let mut now = 1_000;
        let mut shown = Vec::new();
        while c.tick(now) != CountdownState::Revert {
            if let CountdownState::Remaining(s) = c.tick(now) {
                shown.push(s);
            }
            let wait = c.next_change_in_ms(now);
            assert!((1..=1_000).contains(&wait));
            now += wait;
        }
        assert_eq!(shown, (1..=15).rev().collect::<Vec<u64>>());
        assert_eq!(now, 16_000, "reverts exactly at the deadline");
        // Late wake-ups (busy queue, nested modal loop) are due at once and revert.
        assert_eq!(c.next_change_in_ms(16_000), 0);
        assert_eq!(c.next_change_in_ms(40_000), 0);
        assert_eq!(c.tick(40_000), CountdownState::Revert);
        // An odd phase still lands on the boundary.
        assert_eq!(c.next_change_in_ms(10_250), 750);
        assert_eq!(c.tick(10_250 + 750), CountdownState::Remaining(5));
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
