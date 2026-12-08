//! QueryDisplayConfig / DisplayConfigGetDeviceInfo / SetDisplayConfig: EDID identities and
//! friendly names of the active displays, and display-position transactions for the Duo presets.
//!
//! Transactions are applied **without** `SDC_SAVE_TO_DATABASE`; only "Keep" in the 15-second
//! confirmation persists them (`DisplayConfig::persist_current`). "Revert" (or the timeout)
//! re-applies the exact paths/modes captured before the change.

use crate::util::from_wide;
use newborg_core::duo::{
    DiagModeInfo, DiagPathInfo, DisplayBackendError, DisplayConfigBackend, DisplaySnapshot, Endpoint,
    EndpointIdentity,
};
use newborg_core::geometry::{PixelPoint, PixelRect};
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig, SetDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
    DISPLAYCONFIG_MODE_INFO_TYPE_TARGET, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HD15, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_OTHER, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EXTERNAL, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_DEVICE_NAME, DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY, QDC_ONLY_ACTIVE_PATHS,
    SDC_ALLOW_CHANGES, SDC_APPLY, SDC_SAVE_TO_DATABASE, SDC_USE_SUPPLIED_DISPLAY_CONFIG, SDC_VALIDATE,
    SET_DISPLAY_CONFIG_FLAGS,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID};
use windows::Win32::Graphics::Gdi::{DISPLAYCONFIG_PATH_ACTIVE, DISPLAYCONFIG_PATH_MODE_IDX_INVALID};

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

fn output_technology_name(tech: DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY) -> String {
    match tech {
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL => "Internal".into(),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED => "DisplayPortEmbedded".into(),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL => "DisplayPortExternal".into(),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI => "HDMI".into(),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI => "DVI".into(),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HD15 => "VGA".into(),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS => "LVDS".into(),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED => "UDIEmbedded".into(),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EXTERNAL => "UDIExternal".into(),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST => "Miracast".into(),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED => "IndirectWired".into(),
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_OTHER => "Other".into(),
        other => format!("Tech({})", other.0),
    }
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

    /// Removes the specified path indices (deactivating those displays in `SetDisplayConfig`) and
    /// compacts `self.modes` so every surviving path keeps valid `modeInfoIdx` references.
    pub fn remove_paths_and_compact(&mut self, remove_indices: &[usize]) {
        if remove_indices.is_empty() {
            return;
        }
        let mut kept_paths: Vec<DISPLAYCONFIG_PATH_INFO> = self
            .paths
            .iter()
            .enumerate()
            .filter(|(i, _)| !remove_indices.contains(i))
            .map(|(_, p)| *p)
            .collect();
        let mut new_modes: Vec<DISPLAYCONFIG_MODE_INFO> = Vec::with_capacity(self.modes.len());
        let mut remap: Vec<Option<u32>> = vec![None; self.modes.len()];
        let mut map_idx = |old: u32| -> u32 {
            if old == DISPLAYCONFIG_PATH_MODE_IDX_INVALID {
                return DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
            }
            let oi = old as usize;
            if oi >= self.modes.len() {
                return DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
            }
            if let Some(mapped) = remap[oi] {
                return mapped;
            }
            let ni = new_modes.len() as u32;
            new_modes.push(self.modes[oi]);
            remap[oi] = Some(ni);
            ni
        };
        for p in &mut kept_paths {
            // SAFETY: classic modeInfoIdx layout (QDC_ONLY_ACTIVE_PATHS without virtual-mode flag).
            unsafe {
                p.sourceInfo.Anonymous.modeInfoIdx = map_idx(p.sourceInfo.Anonymous.modeInfoIdx);
                p.targetInfo.Anonymous.modeInfoIdx = map_idx(p.targetInfo.Anonymous.modeInfoIdx);
            }
        }
        self.paths = kept_paths;
        self.modes = new_modes;
    }

    /// Collects sanitized `QueryDisplayConfig` path and mode summaries for diagnostics (#44).
    /// Deliberately omits serial numbers and raw monitor device paths.
    pub fn diagnostics_data(&self) -> (Vec<DiagPathInfo>, Vec<DiagModeInfo>) {
        let targets = self.targets();
        let diag_paths = targets
            .iter()
            .filter_map(|t| {
                // The target's own path, not its position in `targets`.
                let p = *self.paths.get(t.path_index)?;
                let mirror_of = targets
                    .iter()
                    .find(|o| {
                        o.path_index < t.path_index && o.source_id == t.source_id && o.adapter == t.adapter
                    })
                    .map(|o| o.path_index as u32);
                Some(DiagPathInfo {
                    index: t.path_index,
                    active: p.flags & DISPLAYCONFIG_PATH_ACTIVE != 0,
                    gdi_device: t.gdi_device.clone(),
                    friendly_name: t.friendly_name.clone(),
                    edid_valid: t.edid_valid,
                    manufacturer_id: t.vendor_id,
                    product_id: t.product_id,
                    output_technology: output_technology_name(p.targetInfo.outputTechnology),
                    rotation_degrees: t.rotation_degrees,
                    internal: t.internal,
                    source_id: t.source_id,
                    target_id: p.targetInfo.id,
                    adapter_low: t.adapter.0,
                    adapter_high: t.adapter.1,
                    bounds: t.bounds,
                    mirror_of,
                })
            })
            .collect();

        let diag_modes = self
            .modes
            .iter()
            .enumerate()
            .map(|(index, m)| {
                if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                    // SAFETY: infoType == SOURCE checked, so `sourceMode` is the active union member.
                    let sm = unsafe { m.Anonymous.sourceMode };
                    DiagModeInfo::Source {
                        index,
                        id: m.id,
                        width: sm.width,
                        height: sm.height,
                        pos_x: sm.position.x,
                        pos_y: sm.position.y,
                    }
                } else if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET {
                    // SAFETY: infoType == TARGET checked, so `targetMode` is the active union member.
                    let tm = unsafe { m.Anonymous.targetMode };
                    let sig = tm.targetVideoSignalInfo;
                    DiagModeInfo::Target {
                        index,
                        id: m.id,
                        active_w: sig.activeSize.cx,
                        active_h: sig.activeSize.cy,
                        total_w: sig.totalSize.cx,
                        total_h: sig.totalSize.cy,
                        vsync_num: sig.vSyncFreq.Numerator,
                        vsync_den: sig.vSyncFreq.Denominator,
                    }
                } else {
                    DiagModeInfo::Other { index, kind: m.infoType.0, id: m.id }
                }
            })
            .collect();

        (diag_paths, diag_modes)
    }
}

/// [`DisplayConfigBackend`] over SetDisplayConfig, for `newborg_core::duo::apply`.
pub struct Win32DisplayBackend {
    /// Configuration captured at `begin` (for revert).
    pub original: Option<DisplayConfig>,
    pending: Option<DisplayConfig>,
    /// Original path indices marked for deactivation; removed in `complete()` so indices stay
    /// stable during staging.
    deactivated: Vec<usize>,
}

impl Default for Win32DisplayBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Win32DisplayBackend {
    pub fn new() -> Self {
        Win32DisplayBackend { original: None, pending: None, deactivated: Vec::new() }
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
        self.deactivated.clear();
        Ok(())
    }

    fn deactivate(&mut self, display: u32) -> Result<(), DisplayBackendError> {
        let c = self.pending.as_ref().ok_or_else(|| Self::err("start a display change", -1))?;
        let d = display as usize;
        if d >= c.paths.len() {
            return Err(Self::err("find a screen", -2));
        }
        if !self.deactivated.contains(&d) {
            if self.deactivated.len() + 1 >= c.paths.len() {
                return Err(Self::err("switch off the last active screen", -6));
            }
            self.deactivated.push(d);
        }
        Ok(())
    }

    fn set_mirror(&mut self, display: u32, master: Option<u32>) -> Result<(), DisplayBackendError> {
        let c = self.pending.as_mut().ok_or_else(|| Self::err("start a display change", -1))?;
        let d = display as usize;
        if d >= c.paths.len() {
            return Err(Self::err("find a screen", -2));
        }
        let deactivated = &self.deactivated;
        let shares = |c: &DisplayConfig| {
            c.paths.iter().enumerate().any(|(i, p)| {
                i != d
                    && !deactivated.contains(&i)
                    && p.sourceInfo.id == c.paths[d].sourceInfo.id
                    && same_luid(&p.sourceInfo.adapterId, &c.paths[d].sourceInfo.adapterId)
            })
        };
        match master {
            None => {
                // Only a clone that existed before this transaction (and isn't being deactivated)
                // needs splitting.
                if self.original.as_ref().is_some_and(|o| d < o.paths.len() && shares(o)) {
                    // Splitting a clone needs a new source mode; ask the user to use Windows
                    // Display settings (or Go Back, which restores the captured configuration).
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
        let mut c = self.pending.take().ok_or_else(|| Self::err("start a display change", -1))?;
        let to_remove = std::mem::take(&mut self.deactivated);
        if !to_remove.is_empty() {
            c.remove_paths_and_compact(&to_remove);
        }
        c.apply_temporary().map_err(|e| Self::err("apply the arrangement", e))
    }

    fn cancel(&mut self) {
        self.pending = None;
        self.deactivated.clear();
    }

    fn snapshot(&self) -> DisplaySnapshot {
        DisplayConfig::query().map(|c| c.snapshot()).unwrap_or_default()
    }
}
