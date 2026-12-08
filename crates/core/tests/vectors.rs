//! Golden vectors from `spec/vectors/*.json` (language-neutral, ported from the Swift tests).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use newborg_core::display::{decode_edid_manufacturer, DisplayLayoutKey};
use newborg_core::drag::{DragInput, DragMachine, DragOutput, Phase};
use newborg_core::duo::{self, Arrangement, DuoConnection, Endpoint};
use newborg_core::editing::{Axis, EdgeSnapper, LayoutEditError, LayoutEditor, LayoutTemplate, ZoneEdge};
use newborg_core::geometry::{PixelPoint, PixelRect};
use newborg_core::layout::{LayoutDocument, Zone, ZoneLayout};
use newborg_core::placement::{move_to_work_area, FrameInsets};
use newborg_core::screenshot::{
    aspect_target_size, calculate_adjusted_frame, region_rect, AspectRatio, DimensionPreservation, RectF,
    WindowSizePreset,
};
use newborg_core::selection::{ZoneSelection, ZoneSelector};
use serde_json::Value;
use std::path::PathBuf;

fn load(name: &str) -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spec/vectors").join(name);
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).unwrap()
}

fn de<T: serde::de::DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{e}: {v}"))
}

fn key() -> DisplayLayoutKey {
    DisplayLayoutKey::for_monitor(1234, 5678, 3840, 2160, 100, 0, "")
}

fn layout_of(v: &Value) -> ZoneLayout {
    ZoneLayout::new("Vector", key(), de(&v["usableRect"]), de(&v["zones"]))
}

fn name(c: &Value) -> String {
    c["name"].as_str().unwrap_or("?").to_string()
}

#[test]
fn zone_selection() {
    let v = load("zone_selection.json");
    for c in v["cases"].as_array().unwrap() {
        let zones: Vec<Zone> = de(&c["zones"]);
        let mut s =
            ZoneSelector::new(c["band"].as_i64().unwrap() as i32, c["hysteresis"].as_i64().unwrap() as i32);
        for step in c["steps"].as_array().unwrap() {
            let p: PixelPoint = de(&step["point"]);
            let want: Option<ZoneSelection> = de(&step["expect"]);
            assert_eq!(s.select(p, &zones), want, "{} at {p:?}", name(c));
        }
    }
}

#[test]
fn layout_editing() {
    let v = load("layout_editing.json");
    for c in v["cases"].as_array().unwrap() {
        let e = LayoutEditor::new(c["minSize"].as_i64().unwrap() as i32);
        let l = layout_of(&c["layout"]);
        let op = &c["op"];
        let ids = || -> Vec<String> { de(&op["zones"]) };
        let zone = || op["zone"].as_str().unwrap().to_string();
        let got: Result<ZoneLayout, LayoutEditError> = match op["op"].as_str().unwrap() {
            "moveEdge" => {
                let edge: ZoneEdge = de(&op["edge"]);
                e.move_edge(edge, &zone(), op["value"].as_i64().unwrap() as i32, &l)
            }
            "equalize" => {
                let axis: Axis = de(&op["axis"]);
                e.equalize(&ids(), axis, &l)
            }
            "split" => e.split(&zone(), op["vertically"].as_bool().unwrap(), &l),
            "merge" => e.merge(&ids(), &l),
            "setRect" => e.set_rect(de(&op["rect"]), &zone(), &l),
            "delete" => Ok(e.delete(&ids(), &l)),
            other => panic!("unknown op {other}"),
        };
        let expect = &c["expect"];
        if let Some(err) = expect.get("error") {
            let want: LayoutEditError = de(err);
            assert_eq!(got.map(|l| l.zones), Err(want), "{}", name(c));
        } else {
            let want: Vec<Zone> = de(&expect["zones"]);
            assert_eq!(got.map(|l| l.zones), Ok(want), "{}", name(c));
        }
    }
    for c in v["edgeSnapping"].as_array().unwrap() {
        let s = EdgeSnapper::new(c["threshold"].as_i64().unwrap() as i32);
        let cands: Vec<i32> = de(&c["candidates"]);
        assert_eq!(s.snap(c["value"].as_i64().unwrap() as i32, &cands), c["expect"].as_i64().unwrap() as i32);
    }
}

#[test]
fn templates() {
    let v = load("templates.json");
    for c in v["cases"].as_array().unwrap() {
        let t: LayoutTemplate = de(&c["template"]);
        let u: PixelRect = de(&c["usable"]);
        let want: Vec<Zone> = de(&c["zones"]);
        assert_eq!(t.zones(&u), want, "{t:?}");
        assert!(t.make_layout("t", key(), u).validate(64).is_ok());
    }
    for c in v["defaults"].as_array().unwrap() {
        let u: PixelRect = de(&c["usable"]);
        let want: LayoutTemplate = de(&c["expect"]);
        assert_eq!(LayoutTemplate::default_for(&u), want, "{u:?}");
    }
}

#[test]
fn layout_document() {
    let v = load("layout_document.json");
    for c in v["cases"].as_array().unwrap() {
        let bytes = match c.get("raw") {
            Some(raw) => raw.as_str().unwrap().as_bytes().to_vec(),
            None => serde_json::to_vec(&c["document"]).unwrap(),
        };
        let got = LayoutDocument::decode(&bytes);
        let want = c["expect"].as_str().unwrap();
        match &got {
            Ok(doc) => {
                assert_eq!(want, "ok", "{}", name(c));
                // Round trip through our encoder is lossless.
                let again = LayoutDocument::decode(&doc.encode().unwrap()).unwrap();
                assert_eq!(&again, doc, "{}", name(c));
            }
            Err(e) => assert_eq!(e.kind(), want, "{}: {e}", name(c)),
        }
    }
    // Oversized payload is rejected before parsing.
    let big = vec![b' '; LayoutDocument::MAX_BYTES + 1];
    assert_eq!(LayoutDocument::decode(&big).unwrap_err().kind(), "tooLarge");
}

#[test]
fn frame_calculator() {
    let v = load("frame_calculator.json");
    for c in v["cases"].as_array().unwrap() {
        let cur = RectF::from_px(&de(&c["current"]));
        let screen = RectF::from_px(&de(&c["screen"]));
        let aspect = c["aspect"].as_str().map(|id| AspectRatio::by_id(id).unwrap());
        let got = calculate_adjusted_frame(
            &cur,
            c["target"]["width"].as_f64().unwrap(),
            c["target"]["height"].as_f64().unwrap(),
            aspect.as_ref(),
            &screen,
        );
        let want: PixelRect = de(&c["expect"]);
        assert_eq!(got.to_px(), want, "{}", name(c));
    }
}

#[test]
fn aspect_ratio() {
    let v = load("aspect_ratio.json");
    let ids: Vec<String> = de(&v["presets"]);
    let have: Vec<String> = AspectRatio::standard_presets().into_iter().map(|a| a.id).collect();
    assert_eq!(have, ids);
    for c in v["targetSizes"].as_array().unwrap() {
        let a = AspectRatio::by_id(c["aspect"].as_str().unwrap()).unwrap();
        let keep: DimensionPreservation = de(&c["keep"]);
        let got = aspect_target_size(c["width"].as_f64().unwrap(), c["height"].as_f64().unwrap(), &a, keep);
        assert_eq!(
            got,
            (c["expect"]["width"].as_f64().unwrap(), c["expect"]["height"].as_f64().unwrap()),
            "{c}"
        );
    }
    for c in v["windowPresets"].as_array().unwrap() {
        let p = WindowSizePreset::by_id(c["id"].as_str().unwrap()).unwrap();
        assert_eq!(i64::from(p.width), c["width"].as_i64().unwrap());
        assert_eq!(i64::from(p.height), c["height"].as_i64().unwrap());
        assert_eq!(p.aspect_ratio_description(), c["aspect"].as_str().unwrap());
    }
}

#[test]
fn duo_arrangement() {
    let v = load("duo_arrangement.json");
    let reference: Endpoint = de(&v["endpoints"]["reference"]);
    let upper: Endpoint = de(&v["endpoints"]["upper"]);
    let lower: Endpoint = de(&v["endpoints"]["lower"]);
    for c in v["cases"].as_array().unwrap() {
        let a: Arrangement = de(&c["arrangement"]);
        let conn = match c["connection"].as_str().unwrap() {
            "both" => DuoConnection::Both(upper.clone(), lower.clone()),
            "upperOnly" => DuoConnection::UpperOnly(upper.clone()),
            "lowerOnly" => DuoConnection::LowerOnly(lower.clone()),
            "ambiguous" => DuoConnection::Ambiguous,
            "absent" => DuoConnection::Absent,
            other => panic!("{other}"),
        };
        let r = if c["noReference"].as_bool() == Some(true) { None } else { Some(&reference) };
        let got = duo::plan(a, r, &conn, c["offset"].as_i64().unwrap() as i32);
        let expect = &c["expect"];
        if let Some(err) = expect.get("error") {
            assert_eq!(got.map(|_| ()), Err(de(err)), "{c}");
        } else {
            let p = got.unwrap();
            assert_eq!(p.origins, de(&expect["origins"]), "{c}");
            assert_eq!(p.mirrors, de(&expect["mirrors"]), "{c}");
            let want_deact: Vec<u32> =
                expect.get("deactivate").map(de).unwrap_or_default();
            assert_eq!(p.deactivate, want_deact, "{c}");
            assert!(p.awaiting_disconnect.is_empty());
        }
    }
}

#[test]
fn display_key() {
    let v = load("display_key.json");
    let mk = |m: &Value| {
        DisplayLayoutKey::for_monitor(
            m["vendorId"].as_u64().unwrap() as u32,
            m["productId"].as_u64().unwrap() as u32,
            m["pixelWidth"].as_i64().unwrap() as i32,
            m["pixelHeight"].as_i64().unwrap() as i32,
            m["scalePercent"].as_u64().unwrap() as u32,
            m["rotationDegrees"].as_i64().unwrap() as i32,
            m["friendlyName"].as_str().unwrap_or(""),
        )
    };
    for c in v["keys"].as_array().unwrap() {
        let want: DisplayLayoutKey = de(&c["expect"]);
        assert_eq!(mk(&c["monitor"]), want);
    }
    for c in v["copyCompatibility"].as_array().unwrap() {
        let (a, b) = (mk(&c["a"]), mk(&c["b"]));
        assert_eq!(a.is_copy_compatible(&b), c["compatible"].as_bool().unwrap(), "{c}");
        if let Some(prefix) = c["reasonStartsWith"].as_str() {
            assert!(a.copy_incompatibility_reason(&b).unwrap().starts_with(prefix), "{c}");
        }
    }
    for c in v["edidManufacturer"].as_array().unwrap() {
        let got = decode_edid_manufacturer(c["raw"].as_u64().unwrap() as u16);
        assert_eq!(got.as_deref(), c["expect"].as_str());
    }
}

#[test]
fn placement() {
    let v = load("placement.json");
    for c in v["cases"].as_array().unwrap() {
        let i = FrameInsets::measure(&de(&c["windowRect"]), &de(&c["visibleFrame"]));
        assert_eq!(i, de::<FrameInsets>(&c["expectInsets"]), "{}", name(c));
        assert_eq!(i.outer_for_visible(&de(&c["target"])), de::<PixelRect>(&c["expectOuter"]), "{}", name(c));
    }
    for c in v["moveToWorkArea"].as_array().unwrap() {
        let got = move_to_work_area(&de(&c["frame"]), &de(&c["from"]), &de(&c["to"]));
        assert_eq!(got, de::<PixelRect>(&c["expect"]), "{c}");
    }
}

#[test]
fn region() {
    let v = load("region.json");
    for c in v["cases"].as_array().unwrap() {
        let aspect = c["aspect"].as_str().map(|id| AspectRatio::by_id(id).unwrap());
        let got = region_rect(de(&c["anchor"]), de(&c["current"]), aspect.as_ref(), &de(&c["bounds"]));
        assert_eq!(got, de::<PixelRect>(&c["expect"]), "{c}");
    }
}

#[test]
fn drag_session() {
    let v = load("drag_session.json");
    for c in v["cases"].as_array().unwrap() {
        let mut m = DragMachine::new();
        for (i, step) in c["steps"].as_array().unwrap().iter().enumerate() {
            let input: DragInput = de(&step["input"]);
            let want: Vec<DragOutput> = de(&step["expect"]);
            let got: Vec<DragOutput> = m.handle(input).iter().collect();
            assert_eq!(got, want, "{} step {i}", name(c));
            let phase: Phase = de(&step["phase"]);
            assert_eq!(m.phase(), phase, "{} step {i}", name(c));
        }
    }
}
