//! Snap Import… / Export All… must exchange files with Newborg Mac Utils in both directions
//! (`LayoutDocument` v1, Mac `LayoutStore.exportLayouts` / `importLayouts`).

use newborg_core::display::DisplayLayoutKey;
use newborg_core::geometry::PixelRect;
use newborg_core::layout::{LayoutId, Zone, ZoneLayout};
use newborg_core::layout_rows::{decode_import, export_all, import_conflicts};
use newborg_core::library::{ImportConflict, LayoutLibrary};

const MAC_EXPORT: &[u8] = include_bytes!("../../../docs/fixtures/layouts-export-golden-mac.json");

#[test]
fn mac_export_imports_on_windows() {
    let doc = decode_import(MAC_EXPORT).expect("Mac export decodes");
    assert_eq!(doc.layouts.len(), 2);
    assert_eq!(doc.assignments.len(), 1);
    assert_eq!(doc.layouts[0].name, "Coding / Review");
    assert_eq!(doc.layouts[0].id, LayoutId::parse("5b0c3e3a-1f7e-4c55-9b7a-2d7a1c9e4f10").unwrap());
    assert_eq!(doc.layouts[0].display_key.scale_percent, None);
    assert_eq!(doc.layouts[1].zones.len(), 3);

    // Into an empty library: no conflicts, assignments are not applied (user picks per screen).
    let mut lib = LayoutLibrary::default();
    assert_eq!(import_conflicts(&lib, &doc), 0);
    lib.import_document(&doc, ImportConflict::Duplicate).unwrap();
    assert_eq!(lib.document.layouts.len(), 2);
    assert!(lib.document.assignments.is_empty());

    // Again: both conflict. Keep Both adds copies named "(imported)"; Replace keeps two.
    assert_eq!(import_conflicts(&lib, &doc), 2);
    let mut both = lib.clone();
    both.import_document(&doc, ImportConflict::Duplicate).unwrap();
    assert_eq!(both.document.layouts.len(), 4);
    assert!(both.document.layouts.iter().any(|l| l.name == "Coding / Review (imported)"));
    let mut replaced = lib.clone();
    replaced.import_document(&doc, ImportConflict::Replace).unwrap();
    assert_eq!(replaced.document.layouts.len(), 2);
}

#[test]
fn windows_export_is_mac_shaped() {
    let key = DisplayLayoutKey::for_monitor(0x10AC, 0x40F0, 2560, 1440, 125, 0, "DELL U2720Q");
    let mut lib = LayoutLibrary::default();
    let layout = ZoneLayout::new(
        "Halves",
        key.clone(),
        PixelRect::new(0, 0, 2560, 1392),
        vec![
            Zone::new("zone-1", PixelRect::new(0, 0, 1280, 1392)),
            Zone::new("zone-2", PixelRect::new(1280, 0, 1280, 1392)),
        ],
    );
    lib.save_and_activate(layout.clone()).unwrap();
    let bytes = export_all(&lib).encode().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    // Exactly the Mac document keys at the top level.
    let mut top: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    top.sort_unstable();
    assert_eq!(top, ["assignments", "coordinateSpace", "layouts", "schemaVersion"]);
    let l = &v["layouts"][0];
    for k in ["id", "name", "displayKey", "usableRect", "zones"] {
        assert!(l.get(k).is_some(), "layout key {k}");
    }
    // Every key the Mac `DisplayLayoutKey` decoder requires; Windows-only ones are optional.
    for k in ["vendorId", "productId", "pixelWidth", "pixelHeight", "logicalWidth", "logicalHeight", "rotationDegrees"]
    {
        assert!(l["displayKey"].get(k).is_some_and(|x| x.is_i64() || x.is_u64()), "displayKey.{k}");
    }
    // Swift `UUID` decodes upper-case (and writes it); we write upper-case too.
    let id = l["id"].as_str().unwrap();
    assert_eq!(id, id.to_uppercase());
    assert_eq!(v["assignments"][0]["layoutId"], l["id"]);

    // And the Windows file reads back unchanged.
    assert_eq!(decode_import(&bytes).unwrap(), export_all(&lib));
}

#[test]
fn mac_file_round_trips_through_windows() {
    let doc = decode_import(MAC_EXPORT).unwrap();
    let mut lib = LayoutLibrary::new(doc.clone());
    let again = export_all(&lib);
    assert_eq!(again, doc);
    let re = decode_import(&again.encode().unwrap()).unwrap();
    assert_eq!(re, doc);
    // Nothing machine-specific was added to Mac keys on the way through.
    let v: serde_json::Value = serde_json::from_slice(&again.encode().unwrap()).unwrap();
    assert!(v["layouts"][0]["displayKey"].get("scalePercent").is_none());
    lib.document.layouts.clear();
    lib.document.assignments.clear();
    assert!(export_all(&lib).layouts.is_empty());
}
