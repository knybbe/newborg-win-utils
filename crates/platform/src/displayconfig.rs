//! QueryDisplayConfig / DisplayConfigGetDeviceInfo / SetDisplayConfig: EDID identities and
//! friendly names of the active displays, and display-position transactions for the Duo presets.
//!
//! Transactions are applied **without** `SDC_SAVE_TO_DATABASE`; only "Keep" in the 15-second
//! confirmation persists them (`DisplayConfig::persist_current`). "Revert" (or the timeout)
//! re-applies the exact paths/modes captured before the change.

use crate::util::from_wide;
use newborg_core::duo::{
    DisplayBackendError, DisplayConfigBackend, DisplaySnapshot, Endpoint, EndpointIdentity,
};
use newborg_core::geometry::{PixelPoint, PixelRect};
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig, SetDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS, SDC_ALLOW_CHANGES, SDC_APPLY,
    SDC_SAVE_TO_DATABASE, SDC_USE_SUPPLIED_DISPLAY_CONFIG, SDC_VALIDATE, SET_DISPLAY_CONFIG_FLAGS,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID};

/// Facts about one active display target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetInfo {
    /// Index of the path in the queried configuration (valid for one transaction).
    pub path_index: usize,
    /// GDI device name of the source, e.g. `\\.\DISPLAY1` (matches MONITORINFOEXW.szDevice).
    pub gdi_device: String,
    pub friendly_name: String,
    pub device_path: String,
    pub edid_valid: bool,
    pub vendor_id: u16,
    pub product_id: u16,
    pub connector_instance: u32,
    pub rotation_degrees: i32,
    pub internal: bool,
    /// Desktop position and size of the source mode (physical px).
    pub bounds: PixelRect,
    pub source_id: u32,
    pub adapter: (u32, i32),
}

/// A snapshot of the active display configuration.
#[derive(Clone)]
pub struct DisplayConfig {
    pub paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    pub modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}

fn same_luid(a: &LUID, b: &LUID) -> bool {
    a.LowPart == b.LowPart && a.HighPart == b.HighPart
}

impl DisplayConfig {
    pub fn query() -> Result<DisplayConfig, i32> {
        for _ in 0..4 {
            let (mut np, mut nm) = (0u32, 0u32);
            // SAFETY: valid out-pointers for the element counts.
            let e = unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) };
            if e != ERROR_SUCCESS {
                return Err(e.0 as i32);
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
            // SAFETY: the buffers hold `np`/`nm` elements as reported; counts are updated in place.
            let e = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut np,
                    paths.as_mut_ptr(),
                    &mut nm,
                    modes.as_mut_ptr(),
                    None,
                )
            };
            if e == ERROR_INSUFFICIENT_BUFFER {
                continue; // topology changed between the two calls
            }
            if e != ERROR_SUCCESS {
                return Err(e.0 as i32);
            }
            paths.truncate(np as usize);
            modes.truncate(nm as usize);
            return Ok(DisplayConfig { paths, modes });
        }
        Err(ERROR_INSUFFICIENT_BUFFER.0 as i32)
    }

    fn source_mode_index(&self, path: usize) -> Option<usize> {
        let p = self.paths.get(path)?;
        // SAFETY: reading the classic `modeInfoIdx` member of the union (we never query with
        // QDC_VIRTUAL_MODE_AWARE, so the classic layout is in use).
        let idx = unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize;
        let m = self.modes.get(idx)?;
        (m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE).then_some(idx)
    }

    fn source_bounds(&self, path: usize) -> Option<PixelRect> {
        let idx = self.source_mode_index(path)?;
        // SAFETY: infoType == SOURCE was checked, so `sourceMode` is the active union member.
        let sm = unsafe { self.modes[idx].Anonymous.sourceMode };
        Some(PixelRect::new(sm.position.x, sm.position.y, sm.width as i32, sm.height as i32))
    }

    /// Per-target facts (names, EDID ids, positions).
    pub fn targets(&self) -> Vec<TargetInfo> {
        let mut out = Vec::new();
        for (i, p) in self.paths.iter().enumerate() {
            let mut tn = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                    adapterId: p.targetInfo.adapterId,
                    id: p.targetInfo.id,
                },
                ..Default::default()
            };
            // SAFETY: the header describes a correctly sized DISPLAYCONFIG_TARGET_DEVICE_NAME.
            let ok_t = unsafe { DisplayConfigGetDeviceInfo(&mut tn.header) } == 0;
            let mut sn = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: p.sourceInfo.adapterId,
                    id: p.sourceInfo.id,
                },
                ..Default::default()
            };
            // SAFETY: as above for DISPLAYCONFIG_SOURCE_DEVICE_NAME.
            let ok_s = unsafe { DisplayConfigGetDeviceInfo(&mut sn.header) } == 0;
            // SAFETY: `value` is the plain u32 view of the flags union.
            let flags = if ok_t { unsafe { tn.flags.Anonymous.value } } else { 0 };
            let tech = p.targetInfo.outputTechnology;
            let rotation = match p.targetInfo.rotation.0 {
                2 => 90,
                3 => 180,
                4 => 270,
                _ => 0,
            };
            out.push(TargetInfo {
                path_index: i,
                gdi_device: if ok_s { from_wide(&sn.viewGdiDeviceName) } else { String::new() },
                friendly_name: if ok_t { from_wide(&tn.monitorFriendlyDeviceName) } else { String::new() },
                device_path: if ok_t { from_wide(&tn.monitorDevicePath) } else { String::new() },
                edid_valid: flags & 0x4 != 0,
                vendor_id: if flags & 0x4 != 0 { tn.edidManufactureId } else { 0 },
                product_id: if flags & 0x4 != 0 { tn.edidProductCodeId } else { 0 },
                connector_instance: tn.connectorInstance,
                rotation_degrees: rotation,
                internal: tech == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                    || tech == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                    || tech == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
                bounds: self.source_bounds(i).unwrap_or_default(),
                source_id: p.sourceInfo.id,
                adapter: (p.sourceInfo.adapterId.LowPart, p.sourceInfo.adapterId.HighPart),
            });
        }
        out
    }

    /// Duo-planner endpoints; the primary (source at 0,0) is the reference.
    pub fn endpoints(&self) -> Vec<Endpoint> {
        let targets = self.targets();
        targets
            .iter()
            .map(|t| {
                let mirror_of = targets
                    .iter()
                    .find(|o| {
                        o.path_index < t.path_index && o.source_id == t.source_id && o.adapter == t.adapter
                    })
                    .map(|o| o.path_index as u32);
                Endpoint {
                    id: t.path_index as u32,
                    identity: EndpointIdentity {
                        uuid: t.device_path.clone(),
                        vendor_id: u32::from(t.vendor_id),
                        product_id: u32::from(t.product_id),
                        serial: if t.edid_valid { t.connector_instance + 1 } else { 0 },
                    },
                    name: if t.friendly_name.is_empty() {
                        t.gdi_device.clone()
                    } else {
                        t.friendly_name.clone()
                    },
                    is_reference: t.bounds.x == 0 && t.bounds.y == 0,
                    bounds: t.bounds,
                    mirror_of,
                }
            })
            .collect()
    }

    fn set_display_config(&self, flags: SET_DISPLAY_CONFIG_FLAGS) -> i32 {
        // SAFETY: the arrays are a configuration returned by QueryDisplayConfig (possibly with
        // positions/source ids edited); SetDisplayConfig validates them.
        unsafe { SetDisplayConfig(Some(&self.paths), Some(&self.modes), flags) }
    }

    /// Validates, then applies for this session only (not saved to the database).
    pub fn apply_temporary(&self) -> Result<(), i32> {
        let base = SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES;
        let v = self.set_display_config(base | SDC_VALIDATE);
        if v != 0 {
            return Err(v);
        }
        match self.set_display_config(base | SDC_APPLY) {
            0 => Ok(()),
            e => Err(e),
        }
    }

    /// "Keep": persists the current configuration to the display database.
    pub fn persist_current() -> Result<(), i32> {
        let c = DisplayConfig::query()?;
        match c.set_display_config(
            SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_APPLY | SDC_SAVE_TO_DATABASE,
        ) {
            0 => Ok(()),
            e => Err(e),
        }
    }

    /// "Revert": re-applies a configuration captured before a change.
    pub fn restore(&self) -> Result<(), i32> {
        match self.set_display_config(SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_APPLY) {
            0 => Ok(()),
            e => Err(e),
        }
    }

    pub fn snapshot(&self) -> DisplaySnapshot {
        let mut s = DisplaySnapshot::default();
        for e in self.endpoints() {
            s.origins.insert(e.id, PixelPoint::new(e.bounds.x, e.bounds.y));
            if let Some(m) = e.mirror_of {
                s.mirrors.insert(e.id, m);
            }
        }
        s
    }
}

/// [`DisplayConfigBackend`] over SetDisplayConfig, for `newborg_core::duo::apply`.
pub struct Win32DisplayBackend {
    /// Configuration captured at `begin` (for revert).
    pub original: Option<DisplayConfig>,
    pending: Option<DisplayConfig>,
}

impl Default for Win32DisplayBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Win32DisplayBackend {
    pub fn new() -> Self {
        Win32DisplayBackend { original: None, pending: None }
    }

    fn err(step: &str, code: i32) -> DisplayBackendError {
        DisplayBackendError { step: step.to_string(), code }
    }
}

impl DisplayConfigBackend for Win32DisplayBackend {
    fn begin(&mut self) -> Result<(), DisplayBackendError> {
        let c = DisplayConfig::query().map_err(|e| Self::err("read the display configuration", e))?;
        self.original = Some(c.clone());
        self.pending = Some(c);
        Ok(())
    }

    fn set_mirror(&mut self, display: u32, master: Option<u32>) -> Result<(), DisplayBackendError> {
        let c = self.pending.as_mut().ok_or_else(|| Self::err("start a display change", -1))?;
        let d = display as usize;
        if d >= c.paths.len() {
            return Err(Self::err("find a screen", -2));
        }
        let shares = |c: &DisplayConfig| {
            c.paths.iter().enumerate().any(|(i, p)| {
                i != d
                    && p.sourceInfo.id == c.paths[d].sourceInfo.id
                    && same_luid(&p.sourceInfo.adapterId, &c.paths[d].sourceInfo.adapterId)
            })
        };
        match master {
            None => {
                // Only a clone that existed before this transaction needs splitting.
                if self.original.as_ref().is_some_and(|o| d < o.paths.len() && shares(o)) {
                    // Splitting a clone needs a new source mode; v0.1 asks the user to use
                    // Windows Settings (or Revert, which restores the captured configuration).
                    return Err(Self::err("stop mirroring (use Settings → System → Display → Extend)", -3));
                }
                Ok(())
            }
            Some(m) => {
                let m = m as usize;
                if m >= c.paths.len() {
                    return Err(Self::err("find a screen", -2));
                }
                if !same_luid(&c.paths[m].sourceInfo.adapterId, &c.paths[d].sourceInfo.adapterId) {
                    return Err(Self::err("mirror screens on different graphics adapters", -4));
                }
                let src = c.paths[m].sourceInfo;
                c.paths[d].sourceInfo.id = src.id;
                c.paths[d].sourceInfo.Anonymous = src.Anonymous;
                Ok(())
            }
        }
    }

    fn set_origin(&mut self, display: u32, origin: PixelPoint) -> Result<(), DisplayBackendError> {
        let c = self.pending.as_mut().ok_or_else(|| Self::err("start a display change", -1))?;
        let idx = c.source_mode_index(display as usize).ok_or_else(|| Self::err("move a screen", -5))?;
        c.modes[idx].Anonymous.sourceMode.position.x = origin.x;
        c.modes[idx].Anonymous.sourceMode.position.y = origin.y;
        Ok(())
    }

    fn complete(&mut self) -> Result<(), DisplayBackendError> {
        let c = self.pending.take().ok_or_else(|| Self::err("start a display change", -1))?;
        c.apply_temporary().map_err(|e| Self::err("apply the arrangement", e))
    }

    fn cancel(&mut self) {
        self.pending = None;
    }

    fn snapshot(&self) -> DisplaySnapshot {
        DisplayConfig::query().map(|c| c.snapshot()).unwrap_or_default()
    }
}
