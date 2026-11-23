//! Caps2Ctrl: make Caps Lock act as Left Ctrl through Windows' `Scancode Map` registry value
//! (`HKLM\SYSTEM\CurrentControlSet\Control\Keyboard Layout`).
//!
//! Value format (REG_BINARY, all little-endian):
//!
//! ```text
//! u32 version (0) | u32 flags (0) | u32 count (= entries + 1) | entries: u32 … | u32 0 terminator
//! ```
//!
//! Each entry's low word is the scancode Windows produces and its high word is the physical key.
//! Our entry is [`CAPS2CTRL_ENTRY`] `0x003A001D` (bytes `1d 00 3a 00`): Caps Lock (`0x3A`)
//! produces Left Ctrl (`0x1D`).
//!
//! Everything here is pure so the platform helper and the settings UI share one tested plan.
//! Edits are non-destructive: entries that are not about Caps Lock are kept byte-for-byte in their
//! original order, and a value we do not fully understand is never rewritten.

use std::fmt;

/// Caps Lock (physical, high word) → Left Ctrl (produced, low word).
pub const CAPS2CTRL_ENTRY: u32 = 0x003A_001D;
/// Scancode of Caps Lock.
pub const CAPS_LOCK_SCANCODE: u16 = 0x003A;

/// Registry location of the value (for logs and backups).
pub const SCANCODE_MAP_KEY: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Keyboard Layout";
/// Registry value name.
pub const SCANCODE_MAP_VALUE: &str = "Scancode Map";

/// Physical key (high word) of a mapping entry.
pub fn entry_physical_key(entry: u32) -> u16 {
    (entry >> 16) as u16
}

/// Produced scancode (low word) of a mapping entry.
pub fn entry_produced(entry: u32) -> u16 {
    (entry & 0xFFFF) as u16
}

fn is_caps_entry(entry: u32) -> bool {
    entry_physical_key(entry) == CAPS_LOCK_SCANCODE
}

/// Left Ctrl scancode.
pub const LEFT_CTRL_SCANCODE: u16 = 0x001D;
/// Right Ctrl scancode (extended).
pub const RIGHT_CTRL_SCANCODE: u16 = 0xE01D;

/// Caps Lock → Left or Right Ctrl, whoever wrote it (Kim's .reg, another tool, or Newborg).
pub fn is_caps_to_ctrl(entry: u32) -> bool {
    is_caps_entry(entry) && matches!(entry_produced(entry), LEFT_CTRL_SCANCODE | RIGHT_CTRL_SCANCODE)
}

/// Why a `Scancode Map` value was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScancodeMapError {
    /// Shorter than the 12-byte minimum (header + terminator).
    TooShort(usize),
    /// Length is not a multiple of 4.
    BadLength(usize),
    /// Version or flags DWORD is not zero.
    NonZeroHeader { version: u32, flags: u32 },
    /// The count field does not match the value's length.
    CountMismatch { count: u32, expected: u32 },
    /// The last DWORD is not the zero terminator.
    MissingTerminator,
    /// A zero entry appears before the terminator (index into the entry list).
    ZeroEntry(usize),
}

impl fmt::Display for ScancodeMapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort(n) => write!(f, "value is {n} bytes, at least 12 expected"),
            Self::BadLength(n) => write!(f, "value length {n} is not a multiple of 4"),
            Self::NonZeroHeader { version, flags } => {
                write!(f, "header version {version:#x} / flags {flags:#x} are not zero")
            }
            Self::CountMismatch { count, expected } => {
                write!(f, "count field is {count} but the value holds {expected} DWORDs")
            }
            Self::MissingTerminator => write!(f, "last DWORD is not the zero terminator"),
            Self::ZeroEntry(i) => write!(f, "entry {i} is zero before the terminator"),
        }
    }
}

impl std::error::Error for ScancodeMapError {}

fn dword(bytes: &[u8], index: usize) -> u32 {
    let at = index * 4;
    match bytes.get(at..at + 4) {
        Some(&[a, b, c, d]) => u32::from_le_bytes([a, b, c, d]),
        _ => 0,
    }
}

/// Parses a `Scancode Map` value strictly and returns its entries (terminator excluded).
pub fn parse_scancode_map(bytes: &[u8]) -> Result<Vec<u32>, ScancodeMapError> {
    let len = bytes.len();
    if len < 12 {
        return Err(ScancodeMapError::TooShort(len));
    }
    if len % 4 != 0 {
        return Err(ScancodeMapError::BadLength(len));
    }
    let (version, flags) = (dword(bytes, 0), dword(bytes, 1));
    if version != 0 || flags != 0 {
        return Err(ScancodeMapError::NonZeroHeader { version, flags });
    }
    let count = dword(bytes, 2);
    let dwords = len / 4;
    // version + flags + count, then `count` DWORDs (entries and the terminator).
    let expected = (dwords - 3) as u64;
    if u64::from(count) != expected {
        return Err(ScancodeMapError::CountMismatch {
            count,
            expected: u32::try_from(expected).unwrap_or(u32::MAX),
        });
    }
    // A 12-byte value has no room for the terminator (its count is 0).
    if dwords < 4 || dword(bytes, dwords - 1) != 0 {
        return Err(ScancodeMapError::MissingTerminator);
    }
    let entries: Vec<u32> = (3..dwords - 1).map(|i| dword(bytes, i)).collect();
    if let Some(i) = entries.iter().position(|&e| e == 0) {
        return Err(ScancodeMapError::ZeroEntry(i));
    }
    Ok(entries)
}

/// Serialises entries into a `Scancode Map` value. `None` when there are no entries: the caller
/// deletes the value instead of writing an empty map. Zero entries (which would terminate the
/// map early) are skipped.
pub fn serialize_scancode_map(entries: &[u32]) -> Option<Vec<u8>> {
    let entries: Vec<u32> = entries.iter().copied().filter(|&e| e != 0).collect();
    if entries.is_empty() {
        return None;
    }
    let count = u32::try_from(entries.len() + 1).ok()?;
    let mut out = Vec::with_capacity(16 + entries.len() * 4);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    for e in entries {
        out.extend_from_slice(&e.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    Some(out)
}

/// What the current mapping means for the Caps2Ctrl toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caps2CtrlState {
    Off,
    On,
    /// Caps Lock is remapped to something other than Ctrl (the full entry).
    CapsMappedElsewhere(u32),
}

/// On when any entry maps Caps Lock to Left Ctrl (0x001D) or Right Ctrl (0xE01D), even if Newborg
/// did not write it (e.g. Kim's own caps2ctrl.reg).
pub fn caps2ctrl_state(entries: &[u32]) -> Caps2CtrlState {
    if entries.iter().any(|&e| is_caps_to_ctrl(e)) {
        return Caps2CtrlState::On;
    }
    match entries.iter().copied().find(|&e| is_caps_entry(e)) {
        Some(other) => Caps2CtrlState::CapsMappedElsewhere(other),
        None => Caps2CtrlState::Off,
    }
}

/// The state for a raw registry value (`None` = value missing).
pub fn caps2ctrl_state_of(current: Option<&[u8]>) -> Result<Caps2CtrlState, ScancodeMapError> {
    Ok(caps2ctrl_state(&current_entries(current)?))
}

/// What to do to the registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The new value; `None` means delete it (no entries left).
    pub new_value: Option<Vec<u8>>,
    /// False when the value is already in the desired state (nothing to write).
    pub changed: bool,
    /// The Caps Lock mapping that enabling replaces, so the caller can restore it later.
    pub replaced_caps_entry: Option<u32>,
}

fn current_entries(current: Option<&[u8]>) -> Result<Vec<u32>, ScancodeMapError> {
    match current {
        None => Ok(Vec::new()),
        Some(bytes) => parse_scancode_map(bytes),
    }
}

fn unchanged(current: Option<&[u8]>) -> Plan {
    Plan { new_value: current.map(<[u8]>::to_vec), changed: false, replaced_caps_entry: None }
}

/// Plan for turning Caps2Ctrl on: every Caps Lock entry (ours and others, duplicates included) is
/// removed, ours is appended, every other entry keeps its bytes and order. A malformed current
/// value is refused.
pub fn enable_caps2ctrl(current: Option<&[u8]>) -> Result<Plan, ScancodeMapError> {
    let entries = current_entries(current)?;
    let caps: Vec<u32> = entries.iter().copied().filter(|&e| is_caps_entry(e)).collect();
    if caps.len() == 1 && is_caps_to_ctrl(caps[0]) {
        // Already Caps → Ctrl (Left or Right), from us or anyone else: leave it exactly as it is.
        return Ok(unchanged(current));
    }
    let replaced_caps_entry = caps.iter().copied().find(|&e| !is_caps_to_ctrl(e));
    let mut next: Vec<u32> = entries.into_iter().filter(|&e| !is_caps_entry(e)).collect();
    next.push(CAPS2CTRL_ENTRY);
    Ok(Plan { new_value: serialize_scancode_map(&next), changed: true, replaced_caps_entry })
}

/// Plan for turning Caps2Ctrl off: every Caps Lock → Ctrl entry (Left or Right, whoever wrote it)
/// is removed; every other entry keeps its bytes and order. If `previous_caps` (the mapping enabling
/// replaced) is a non-Ctrl Caps Lock mapping and no other Caps Lock entry remains, it is put back.
/// No entries left means the value is deleted. With no Caps → Ctrl entry nothing changes. A
/// malformed current value is refused.
pub fn disable_caps2ctrl(
    current: Option<&[u8]>,
    previous_caps: Option<u32>,
) -> Result<Plan, ScancodeMapError> {
    let entries = current_entries(current)?;
    if !entries.iter().any(|&e| is_caps_to_ctrl(e)) {
        return Ok(unchanged(current));
    }
    let mut next: Vec<u32> = entries.into_iter().filter(|&e| !is_caps_to_ctrl(e)).collect();
    if let Some(prev) = previous_caps.filter(|&p| is_caps_entry(p) && !is_caps_to_ctrl(p)) {
        if !next.iter().any(|&e| is_caps_entry(e)) {
            next.push(prev);
        }
    }
    Ok(Plan { new_value: serialize_scancode_map(&next), changed: true, replaced_caps_entry: None })
}

/// Formats an entry the way the helper's `--previous` flag expects (`0x0001003A`).
pub fn format_entry(entry: u32) -> String {
    format!("{entry:#010X}").replacen("0X", "0x", 1)
}

/// Parses `0x0001003A` / `0001003A` (hex, case-insensitive).
pub fn parse_entry(text: &str) -> Option<u32> {
    let t = text.trim();
    let hex = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

/// `--caps2ctrl on|off [--previous 0xXXXXXXXX]`, parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelperRequest {
    pub enable: bool,
    pub previous: Option<u32>,
}

/// The command-line flag that selects the elevated helper.
pub const HELPER_FLAG: &str = "--caps2ctrl";

impl HelperRequest {
    /// Arguments (after the executable name) for launching the helper.
    pub fn to_args(self) -> String {
        let mut s = format!("{HELPER_FLAG} {}", if self.enable { "on" } else { "off" });
        if let Some(p) = self.previous {
            s.push_str(" --previous ");
            s.push_str(&format_entry(p));
        }
        s
    }

    /// Parses the helper's arguments. `Ok(None)` when [`HELPER_FLAG`] is absent.
    pub fn parse(args: &[String]) -> Result<Option<HelperRequest>, String> {
        let Some(pos) = args.iter().position(|a| a == HELPER_FLAG) else {
            return Ok(None);
        };
        let enable = match args.get(pos + 1).map(String::as_str) {
            Some("on") => true,
            Some("off") => false,
            other => return Err(format!("{HELPER_FLAG} needs on|off, got {other:?}")),
        };
        let previous = match args.iter().position(|a| a == "--previous") {
            None => None,
            Some(i) => {
                let raw = args.get(i + 1).ok_or("--previous needs a value")?;
                Some(parse_entry(raw).ok_or_else(|| format!("--previous: not a hex DWORD: {raw:?}"))?)
            }
        };
        Ok(Some(HelperRequest { enable, previous }))
    }
}

/// Exit codes of `newborg-win-utils.exe --caps2ctrl`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperExit {
    /// Written and verified, or already in the desired state.
    Ok,
    /// Bad arguments, registry errors other than access denied.
    Other,
    /// The current value is malformed; nothing was written.
    Malformed,
    /// Access denied (not elevated).
    AccessDenied,
    /// Written, but the re-read value differs from the plan.
    VerifyFailed,
}

impl HelperExit {
    pub fn code(self) -> i32 {
        match self {
            Self::Ok => 0,
            Self::Other => 1,
            Self::Malformed => 2,
            Self::AccessDenied => 3,
            Self::VerifyFailed => 4,
        }
    }

    pub fn from_code(code: u32) -> HelperExit {
        match code {
            0 => Self::Ok,
            2 => Self::Malformed,
            3 => Self::AccessDenied,
            4 => Self::VerifyFailed,
            _ => Self::Other,
        }
    }
}

/// Lower-case hex without separators (`"1d003a00"`).
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Backup file name for a local timestamp: `scancode-map-YYYYMMDD-HHMMSS.json`.
pub fn backup_file_name(ymd_hms: (u16, u16, u16, u16, u16, u16)) -> String {
    let (y, mo, d, h, mi, s) = ymd_hms;
    format!("scancode-map-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}.json")
}

/// Backup document `{ "path", "existed", "hex" }` for the value at `path` (`hex` is empty when the
/// value did not exist).
pub fn backup_json(path: &str, current: Option<&[u8]>) -> String {
    let doc = serde_json::json!({
        "path": path,
        "existed": current.is_some(),
        "hex": current.map(to_hex).unwrap_or_default(),
    });
    serde_json::to_string_pretty(&doc).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kim's .reg: Caps Lock → Left Ctrl only.
    const KIM_CAPS: [u8; 20] = [0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0, 0, 0, 0x1d, 0x00, 0x3a, 0x00, 0, 0, 0, 0];
    /// Left Ctrl → Left Win (`5b e0 1d 00`), Kim's other mapping.
    const LCTRL_TO_LWIN: u32 = 0x001D_E05B;
    /// Caps Lock → Esc.
    const CAPS_TO_ESC: u32 = 0x003A_0001;
    /// Caps Lock → disabled.
    const CAPS_OFF: u32 = 0x003A_0000;

    fn map(entries: &[u32]) -> Vec<u8> {
        serialize_scancode_map(entries).unwrap()
    }

    fn lwin_only() -> Vec<u8> {
        vec![0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0, 0, 0, 0x5b, 0xe0, 0x1d, 0x00, 0, 0, 0, 0]
    }

    #[test]
    fn kim_reg_bytes_parse_and_round_trip() {
        assert_eq!(parse_scancode_map(&KIM_CAPS).unwrap(), vec![CAPS2CTRL_ENTRY]);
        assert_eq!(map(&[CAPS2CTRL_ENTRY]), KIM_CAPS.to_vec());
        assert_eq!(parse_scancode_map(&lwin_only()).unwrap(), vec![LCTRL_TO_LWIN]);
        assert_eq!(caps2ctrl_state(&[CAPS2CTRL_ENTRY]), Caps2CtrlState::On);
        assert_eq!(entry_physical_key(CAPS2CTRL_ENTRY), 0x3A);
        assert_eq!(entry_produced(CAPS2CTRL_ENTRY), 0x1D);
    }

    #[test]
    fn serialize_parse_round_trip() {
        for entries in [
            vec![CAPS2CTRL_ENTRY],
            vec![LCTRL_TO_LWIN, CAPS2CTRL_ENTRY],
            vec![0x0001_0002, 0xE05B_0038, LCTRL_TO_LWIN, 0xFFFF_FFFF],
        ] {
            let bytes = map(&entries);
            assert_eq!(bytes.len(), 16 + entries.len() * 4);
            assert_eq!(parse_scancode_map(&bytes).unwrap(), entries);
        }
        assert_eq!(serialize_scancode_map(&[]), None);
        assert_eq!(serialize_scancode_map(&[0, 0]), None);
        assert_eq!(map(&[0, CAPS2CTRL_ENTRY]), KIM_CAPS.to_vec());
    }

    #[test]
    fn header_only_map_is_valid_and_empty() {
        let bytes = [0u8, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(parse_scancode_map(&bytes).unwrap(), Vec::<u32>::new());
        assert_eq!(caps2ctrl_state_of(Some(&bytes)).unwrap(), Caps2CtrlState::Off);
        // Disable has nothing to remove: untouched.
        let p = disable_caps2ctrl(Some(&bytes), None).unwrap();
        assert!(!p.changed);
        assert_eq!(p.new_value.as_deref(), Some(&bytes[..]));
        // Enable writes our single entry.
        let p = enable_caps2ctrl(Some(&bytes)).unwrap();
        assert!(p.changed);
        assert_eq!(p.new_value, Some(KIM_CAPS.to_vec()));
    }

    #[test]
    fn malformed_values_are_rejected() {
        use ScancodeMapError as E;
        assert_eq!(parse_scancode_map(&[]), Err(E::TooShort(0)));
        assert_eq!(parse_scancode_map(&[0; 8]), Err(E::TooShort(8)));
        assert_eq!(parse_scancode_map(&[0; 11]), Err(E::TooShort(11)));
        // Odd length / not a multiple of 4.
        let mut odd = KIM_CAPS.to_vec();
        odd.push(0);
        assert_eq!(parse_scancode_map(&odd), Err(E::BadLength(21)));
        assert_eq!(parse_scancode_map(&KIM_CAPS[..19]), Err(E::BadLength(19)));
        // Non-zero version / flags.
        let mut v = KIM_CAPS;
        v[0] = 1;
        assert_eq!(parse_scancode_map(&v), Err(E::NonZeroHeader { version: 1, flags: 0 }));
        let mut f = KIM_CAPS;
        f[7] = 0x80;
        assert_eq!(parse_scancode_map(&f), Err(E::NonZeroHeader { version: 0, flags: 0x8000_0000 }));
        // Count off by one either way.
        let mut lo = KIM_CAPS;
        lo[8] = 1;
        assert_eq!(parse_scancode_map(&lo), Err(E::CountMismatch { count: 1, expected: 2 }));
        let mut hi = KIM_CAPS;
        hi[8] = 3;
        assert_eq!(parse_scancode_map(&hi), Err(E::CountMismatch { count: 3, expected: 2 }));
        let mut huge = KIM_CAPS;
        huge[11] = 0xFF;
        assert!(matches!(parse_scancode_map(&huge), Err(E::CountMismatch { .. })));
        // Missing terminator (count still consistent).
        let mut t = KIM_CAPS;
        t[19] = 1;
        assert_eq!(parse_scancode_map(&t), Err(E::MissingTerminator));
        // Zero entry before the terminator.
        let z = [0u8, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0x1d, 0, 0x3a, 0, 0, 0, 0, 0];
        assert_eq!(parse_scancode_map(&z), Err(E::ZeroEntry(0)));
        // 12 bytes: header only, no terminator.
        let c0 = [0u8; 12];
        assert_eq!(parse_scancode_map(&c0), Err(E::MissingTerminator));
        let c1 = [0u8, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
        assert_eq!(parse_scancode_map(&c1), Err(E::CountMismatch { count: 1, expected: 0 }));
    }

    #[test]
    fn malformed_current_value_is_never_clobbered() {
        let mut bad = KIM_CAPS.to_vec();
        bad[8] = 9;
        assert!(enable_caps2ctrl(Some(&bad)).is_err());
        assert!(disable_caps2ctrl(Some(&bad), Some(CAPS_TO_ESC)).is_err());
        assert!(caps2ctrl_state_of(Some(&bad)).is_err());
        assert!(enable_caps2ctrl(Some(&[])).is_err());
        assert!(disable_caps2ctrl(Some(&[1, 2, 3]), None).is_err());
    }

    #[test]
    fn missing_value() {
        assert_eq!(caps2ctrl_state_of(None).unwrap(), Caps2CtrlState::Off);
        let p = enable_caps2ctrl(None).unwrap();
        assert_eq!(p, Plan { new_value: Some(KIM_CAPS.to_vec()), changed: true, replaced_caps_entry: None });
        let p = disable_caps2ctrl(None, None).unwrap();
        assert_eq!(p, Plan { new_value: None, changed: false, replaced_caps_entry: None });
        // A remembered previous mapping is not invented when ours was never there.
        let p = disable_caps2ctrl(None, Some(CAPS_TO_ESC)).unwrap();
        assert!(!p.changed);
        assert_eq!(p.new_value, None);
    }

    #[test]
    fn only_ours() {
        let p = enable_caps2ctrl(Some(&KIM_CAPS)).unwrap();
        assert!(!p.changed);
        assert_eq!(p.new_value, Some(KIM_CAPS.to_vec()));
        let p = disable_caps2ctrl(Some(&KIM_CAPS), None).unwrap();
        assert_eq!(p, Plan { new_value: None, changed: true, replaced_caps_entry: None });
    }

    #[test]
    fn missing_round_trip_deletes_value_again() {
        let on = enable_caps2ctrl(None).unwrap().new_value;
        let off = disable_caps2ctrl(on.as_deref(), None).unwrap();
        assert!(off.changed);
        assert_eq!(off.new_value, None);
    }

    #[test]
    fn others_and_ours() {
        let cur = map(&[LCTRL_TO_LWIN, CAPS2CTRL_ENTRY, 0x0038_E038]);
        assert_eq!(caps2ctrl_state_of(Some(&cur)).unwrap(), Caps2CtrlState::On);
        let p = enable_caps2ctrl(Some(&cur)).unwrap();
        assert!(!p.changed, "already on: no rewrite even though ours is not last");
        assert_eq!(p.new_value.as_deref(), Some(&cur[..]));
        let p = disable_caps2ctrl(Some(&cur), None).unwrap();
        assert!(p.changed);
        assert_eq!(p.new_value, Some(map(&[LCTRL_TO_LWIN, 0x0038_E038])));
    }

    #[test]
    fn others_without_ours() {
        let cur = map(&[0x0038_E038, LCTRL_TO_LWIN]);
        assert_eq!(caps2ctrl_state_of(Some(&cur)).unwrap(), Caps2CtrlState::Off);
        let p = enable_caps2ctrl(Some(&cur)).unwrap();
        assert!(p.changed);
        assert_eq!(p.replaced_caps_entry, None);
        assert_eq!(p.new_value, Some(map(&[0x0038_E038, LCTRL_TO_LWIN, CAPS2CTRL_ENTRY])));
        let p = disable_caps2ctrl(Some(&cur), None).unwrap();
        assert!(!p.changed);
        assert_eq!(p.new_value.as_deref(), Some(&cur[..]));
    }

    #[test]
    fn kim_lwin_file_round_trips_byte_for_byte() {
        let original = lwin_only();
        let on = enable_caps2ctrl(Some(&original)).unwrap();
        assert!(on.changed);
        let on_bytes = on.new_value.unwrap();
        // Entry bytes: 5b e0 1d 00 then 1d 00 3a 00.
        assert_eq!(&on_bytes[12..20], &[0x5b, 0xe0, 0x1d, 0x00, 0x1d, 0x00, 0x3a, 0x00]);
        assert_eq!(on_bytes[8], 3);
        let off = disable_caps2ctrl(Some(&on_bytes), None).unwrap();
        assert!(off.changed);
        assert_eq!(off.new_value, Some(original.clone()));
        // Variant file that already holds both entries: off then on restores the original bytes.
        let both = map(&[LCTRL_TO_LWIN, CAPS2CTRL_ENTRY]);
        let off = disable_caps2ctrl(Some(&both), None).unwrap().new_value.unwrap();
        assert_eq!(off, original);
        let on = enable_caps2ctrl(Some(&off)).unwrap().new_value.unwrap();
        assert_eq!(on, both);
    }

    #[test]
    fn duplicate_caps_entries_collapse_to_ours() {
        let cur = map(&[CAPS_TO_ESC, LCTRL_TO_LWIN, CAPS2CTRL_ENTRY, CAPS_OFF, CAPS2CTRL_ENTRY]);
        // On because ours is present.
        assert_eq!(caps2ctrl_state_of(Some(&cur)).unwrap(), Caps2CtrlState::On);
        let p = enable_caps2ctrl(Some(&cur)).unwrap();
        assert!(p.changed);
        assert_eq!(p.replaced_caps_entry, Some(CAPS_TO_ESC));
        assert_eq!(p.new_value, Some(map(&[LCTRL_TO_LWIN, CAPS2CTRL_ENTRY])));
        // Two copies of ours only: collapse to one.
        let dup = map(&[CAPS2CTRL_ENTRY, CAPS2CTRL_ENTRY]);
        let p = enable_caps2ctrl(Some(&dup)).unwrap();
        assert!(p.changed);
        assert_eq!(p.replaced_caps_entry, None);
        assert_eq!(p.new_value, Some(KIM_CAPS.to_vec()));
        // Disable removes every copy of ours.
        let p = disable_caps2ctrl(Some(&dup), None).unwrap();
        assert_eq!(p.new_value, None);
        // ...but keeps another caps entry and then does not restore `previous` on top of it.
        let p = disable_caps2ctrl(Some(&cur), Some(0x003A_0039)).unwrap();
        assert_eq!(p.new_value, Some(map(&[CAPS_TO_ESC, LCTRL_TO_LWIN, CAPS_OFF])));
    }

    #[test]
    fn caps_mapped_to_esc_is_replaced_then_restored() {
        let original = map(&[LCTRL_TO_LWIN, CAPS_TO_ESC]);
        assert_eq!(
            caps2ctrl_state_of(Some(&original)).unwrap(),
            Caps2CtrlState::CapsMappedElsewhere(CAPS_TO_ESC)
        );
        let on = enable_caps2ctrl(Some(&original)).unwrap();
        assert!(on.changed);
        assert_eq!(on.replaced_caps_entry, Some(CAPS_TO_ESC));
        let on_bytes = on.new_value.unwrap();
        assert_eq!(on_bytes, map(&[LCTRL_TO_LWIN, CAPS2CTRL_ENTRY]));
        let off = disable_caps2ctrl(Some(&on_bytes), on.replaced_caps_entry).unwrap();
        assert!(off.changed);
        assert_eq!(off.new_value, Some(original));
        // Without the remembered entry Caps Lock just goes back to Caps Lock.
        let off = disable_caps2ctrl(Some(&on_bytes), None).unwrap();
        assert_eq!(off.new_value, Some(lwin_only()));
        // Caps → Esc alone: on/off round trip.
        let esc = map(&[CAPS_TO_ESC]);
        let on = enable_caps2ctrl(Some(&esc)).unwrap();
        assert_eq!(on.new_value, Some(KIM_CAPS.to_vec()));
        let off = disable_caps2ctrl(on.new_value.as_deref(), on.replaced_caps_entry).unwrap();
        assert_eq!(off.new_value, Some(esc));
    }

    #[test]
    fn bogus_previous_is_ignored() {
        for prev in [CAPS2CTRL_ENTRY, LCTRL_TO_LWIN, 0, 0x0001_003A] {
            let p = disable_caps2ctrl(Some(&KIM_CAPS), Some(prev)).unwrap();
            assert_eq!(p.new_value, None, "previous {prev:#x} must not be restored");
        }
        // A "caps disabled" previous (0x003A0000) is a legitimate caps mapping.
        let p = disable_caps2ctrl(Some(&KIM_CAPS), Some(CAPS_OFF)).unwrap();
        assert_eq!(p.new_value, Some(map(&[CAPS_OFF])));
    }

    #[test]
    fn idempotence() {
        for start in
            [None, Some(lwin_only()), Some(map(&[CAPS_TO_ESC, 0x0038_E038])), Some(KIM_CAPS.to_vec())]
        {
            let on1 = enable_caps2ctrl(start.as_deref()).unwrap();
            let on2 = enable_caps2ctrl(on1.new_value.as_deref()).unwrap();
            assert!(!on2.changed);
            assert_eq!(on2.new_value, on1.new_value);
            assert_eq!(caps2ctrl_state_of(on1.new_value.as_deref()).unwrap(), Caps2CtrlState::On);

            let off1 = disable_caps2ctrl(on1.new_value.as_deref(), on1.replaced_caps_entry).unwrap();
            let off2 = disable_caps2ctrl(off1.new_value.as_deref(), on1.replaced_caps_entry).unwrap();
            assert!(!off2.changed);
            assert_eq!(off2.new_value, off1.new_value);
            assert_ne!(caps2ctrl_state_of(off1.new_value.as_deref()).unwrap(), Caps2CtrlState::On);
        }
    }

    #[test]
    fn state_variants() {
        assert_eq!(caps2ctrl_state(&[]), Caps2CtrlState::Off);
        assert_eq!(caps2ctrl_state(&[LCTRL_TO_LWIN]), Caps2CtrlState::Off);
        assert_eq!(caps2ctrl_state(&[CAPS_OFF]), Caps2CtrlState::CapsMappedElsewhere(CAPS_OFF));
        // Left Ctrl → Caps Lock is not a Caps Lock key mapping (physical key is Left Ctrl).
        assert_eq!(caps2ctrl_state(&[0x001D_003A]), Caps2CtrlState::Off);
        assert_eq!(caps2ctrl_state(&[CAPS_TO_ESC, CAPS2CTRL_ENTRY]), Caps2CtrlState::On);
    }

    #[test]
    fn entry_text_round_trip() {
        assert_eq!(format_entry(CAPS_TO_ESC), "0x003A0001");
        assert_eq!(format_entry(LCTRL_TO_LWIN), "0x001DE05B");
        for e in [0u32, 1, CAPS_TO_ESC, CAPS2CTRL_ENTRY, u32::MAX] {
            assert_eq!(parse_entry(&format_entry(e)), Some(e));
        }
        assert_eq!(parse_entry("003a0001"), Some(CAPS_TO_ESC));
        assert_eq!(parse_entry("0X003A0001"), Some(CAPS_TO_ESC));
        for bad in ["", "0x", "0x123456789", "zz", "-1", "0x 1", "+1"] {
            assert_eq!(parse_entry(bad), None, "{bad:?}");
        }
    }

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn helper_args() {
        assert_eq!(HelperRequest::parse(&args("--selftest x")), Ok(None));
        assert_eq!(
            HelperRequest::parse(&args("--caps2ctrl on")),
            Ok(Some(HelperRequest { enable: true, previous: None }))
        );
        assert_eq!(
            HelperRequest::parse(&args("--caps2ctrl off --previous 0x003A0001")),
            Ok(Some(HelperRequest { enable: false, previous: Some(CAPS_TO_ESC) }))
        );
        assert!(HelperRequest::parse(&args("--caps2ctrl")).is_err());
        assert!(HelperRequest::parse(&args("--caps2ctrl maybe")).is_err());
        assert!(HelperRequest::parse(&args("--caps2ctrl off --previous")).is_err());
        assert!(HelperRequest::parse(&args("--caps2ctrl off --previous nope")).is_err());
        for req in [
            HelperRequest { enable: true, previous: None },
            HelperRequest { enable: false, previous: Some(CAPS_OFF) },
        ] {
            assert_eq!(HelperRequest::parse(&args(&req.to_args())), Ok(Some(req)));
        }
        assert_eq!(
            HelperRequest { enable: false, previous: Some(CAPS_TO_ESC) }.to_args(),
            "--caps2ctrl off --previous 0x003A0001"
        );
    }

    #[test]
    fn exit_codes() {
        for e in [
            HelperExit::Ok,
            HelperExit::Other,
            HelperExit::Malformed,
            HelperExit::AccessDenied,
            HelperExit::VerifyFailed,
        ] {
            assert_eq!(HelperExit::from_code(e.code() as u32), e);
        }
        assert_eq!(
            [
                HelperExit::Ok,
                HelperExit::Other,
                HelperExit::Malformed,
                HelperExit::AccessDenied,
                HelperExit::VerifyFailed
            ]
            .map(HelperExit::code),
            [0, 1, 2, 3, 4]
        );
        assert_eq!(HelperExit::from_code(259), HelperExit::Other);
    }

    #[test]
    fn backup_document() {
        assert_eq!(backup_file_name((2026, 11, 23, 9, 5, 7)), "scancode-map-20261123-090507.json");
        let v: serde_json::Value =
            serde_json::from_str(&backup_json(SCANCODE_MAP_KEY, Some(&KIM_CAPS))).unwrap();
        assert_eq!(v["path"], SCANCODE_MAP_KEY);
        assert_eq!(v["existed"], true);
        assert_eq!(v["hex"], "0000000000000000020000001d003a0000000000");
        let v: serde_json::Value = serde_json::from_str(&backup_json("x", None)).unwrap();
        assert_eq!(v["existed"], false);
        assert_eq!(v["hex"], "");
    }

    /// Kim's caps2ctrl_ctrl2win.reg exactly: count 3, Caps → LCtrl then LCtrl → LWin.
    const KIM_CTRL2WIN: [u8; 24] = [
        0, 0, 0, 0, 0, 0, 0, 0, 0x03, 0, 0, 0, 0x1d, 0x00, 0x3a, 0x00, 0x5b, 0xe0, 0x1d, 0x00, 0, 0, 0, 0,
    ];
    /// Caps Lock → Right Ctrl (`1d e0 3a 00`).
    const CAPS_TO_RCTRL: u32 = 0x003A_E01D;

    #[test]
    fn state_none_mapped_is_off() {
        assert_eq!(caps2ctrl_state_of(None).unwrap(), Caps2CtrlState::Off);
        assert_eq!(caps2ctrl_state_of(Some(&lwin_only())).unwrap(), Caps2CtrlState::Off);
        assert_eq!(caps2ctrl_state(&[]), Caps2CtrlState::Off);
    }

    #[test]
    fn kim_exact_reg_bytes_read_as_on_and_off_deletes_the_value() {
        assert_eq!(caps2ctrl_state_of(Some(&KIM_CAPS)).unwrap(), Caps2CtrlState::On);
        // Turning on again writes nothing.
        let on = enable_caps2ctrl(Some(&KIM_CAPS)).unwrap();
        assert!(!on.changed);
        assert_eq!(on.new_value.as_deref(), Some(&KIM_CAPS[..]));
        // Off: only the Caps entry existed, so the value is deleted.
        let off = disable_caps2ctrl(Some(&KIM_CAPS), None).unwrap();
        assert!(off.changed);
        assert_eq!(off.new_value, None);
    }

    #[test]
    fn kim_ctrl2win_variant_reads_on_and_off_keeps_lctrl_to_lwin_byte_for_byte() {
        assert_eq!(caps2ctrl_state_of(Some(&KIM_CTRL2WIN)).unwrap(), Caps2CtrlState::On);
        assert!(!enable_caps2ctrl(Some(&KIM_CTRL2WIN)).unwrap().changed);
        let off = disable_caps2ctrl(Some(&KIM_CTRL2WIN), None).unwrap();
        assert!(off.changed);
        let bytes = off.new_value.unwrap();
        assert_eq!(bytes, lwin_only());
        assert_eq!(&bytes[12..16], &KIM_CTRL2WIN[16..20], "LCtrl → LWin entry bytes unchanged");
        assert_eq!(caps2ctrl_state_of(Some(&bytes)).unwrap(), Caps2CtrlState::Off);
    }

    #[test]
    fn right_ctrl_counts_as_on_and_is_left_alone_by_enable() {
        let cur = map(&[LCTRL_TO_LWIN, CAPS_TO_RCTRL]);
        assert_eq!(caps2ctrl_state_of(Some(&cur)).unwrap(), Caps2CtrlState::On);
        let on = enable_caps2ctrl(Some(&cur)).unwrap();
        assert!(!on.changed);
        assert_eq!(on.new_value, Some(cur.clone()));
        let off = disable_caps2ctrl(Some(&cur), None).unwrap();
        assert_eq!(off.new_value, Some(map(&[LCTRL_TO_LWIN])));
    }

    #[test]
    fn off_removes_every_caps_to_ctrl_entry_left_and_right() {
        let cur = map(&[CAPS_TO_RCTRL, LCTRL_TO_LWIN, CAPS2CTRL_ENTRY]);
        assert_eq!(caps2ctrl_state_of(Some(&cur)).unwrap(), Caps2CtrlState::On);
        let off = disable_caps2ctrl(Some(&cur), None).unwrap();
        assert_eq!(off.new_value, Some(map(&[LCTRL_TO_LWIN])));
        // Enabling over two caps entries collapses them to ours.
        let on = enable_caps2ctrl(Some(&cur)).unwrap();
        assert_eq!(on.new_value, Some(map(&[LCTRL_TO_LWIN, CAPS2CTRL_ENTRY])));
        assert_eq!(on.replaced_caps_entry, None, "a Ctrl mapping is not remembered as a previous mapping");
    }

    #[test]
    fn caps_to_other_key_is_not_on_and_right_ctrl_is_never_restored_as_previous() {
        assert_eq!(
            caps2ctrl_state(&[CAPS_TO_ESC]),
            Caps2CtrlState::CapsMappedElsewhere(CAPS_TO_ESC)
        );
        let off = disable_caps2ctrl(Some(&KIM_CAPS), Some(CAPS_TO_RCTRL)).unwrap();
        assert_eq!(off.new_value, None);
        let off = disable_caps2ctrl(Some(&KIM_CAPS), Some(CAPS_TO_ESC)).unwrap();
        assert_eq!(off.new_value, Some(map(&[CAPS_TO_ESC])));
    }
}
