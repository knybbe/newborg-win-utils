# spec/ — language-neutral specification artefacts

This directory is shared by Newborg Win Utils (Rust) and Newborg Mac Utils (Swift). Nothing in
here is Rust-specific: the schema documents the on-disk layout format and the vectors are plain
JSON inputs and expected outputs, consumed by `crates/core/tests/vectors.rs`
(`cargo test -p newborg-core`).

Conventions used everywhere:

* **Rect** = `{"x", "y", "width", "height"}` — integers, physical pixels, top-left origin, y down,
  right/bottom edges exclusive (`maxX = x + width`).
* **Point** = `{"x", "y"}`.
* Rounding is "half away from zero" (Swift `rounded()`, Rust `f64::round`).
* Error expectations use stable camelCase kind names (`"tooSmall"`, `"notAGrid"`, …).

## layout.schema.json

JSON Schema (2020-12) for `layouts.json` and exported layout files, **schema version 1**,
coordinate space `display-mode-pixels-top-left`. It is the Mac format unchanged; Windows adds two
optional `displayKey` fields:

| field | meaning |
|---|---|
| `scalePercent` | effective DPI scale of the monitor (100, 125, 150, …) |
| `nameHint` | monitor friendly name, only when the EDID ids are unavailable (vendorId = productId = 0) |

Windows mapping of the coordinate space: layout rectangles are relative to the monitor's
top-left corner (`MONITORINFO.rcMonitor` of a per-monitor-v2 process, so physical pixels);
`usableRect` is the work area (`rcWork`) in the same space. A zone is placed by translating it by
the monitor origin; the window's *visible* frame (DWM extended frame bounds) is made equal to it.

UUIDs are written upper-case (as Swift does) and read in any case. Output keys are sorted and
pretty-printed like the Mac app (`.prettyPrinted, .sortedKeys`).

## vectors/

| file | function under test | source of the cases |
|---|---|---|
| `zone_selection.json` | combined-zone hover selection (boundary band, junctions, hysteresis, gaps) | Mac `ZoneSelectionTests` + DPI-scaled band cases |
| `layout_editing.json` | linked edge moves, split, merge, equalize (incl. linked neighbours), setRect, delete; magnetic edge snapping | Mac `LayoutEditingTests` |
| `templates.json` | starter layouts in exact pixels; default layout chosen for a monitor without one | Mac `LayoutTemplate` + Windows default rule |
| `layout_document.json` | `layouts.json` decoding/validation (Mac spec example must load unchanged) | Mac `ZoneLayoutTests` |
| `frame_calculator.json` | resize-to-size frame calculation (shift left/up, proportional clamp) | MacScreenshot `WindowFrameCalculatorTests` |
| `aspect_ratio.json` | aspect presets, keep-width/keep-height sizes, window size presets | MacScreenshot `AspectRatioTests` |
| `duo_arrangement.json` | Duo preset planner (origins + mirrors) | Mac `DisplaysEngineTests` |
| `display_key.json` | display identity, copy compatibility, EDID manufacturer decoding | Mac `DisplayIdentityTests` + Windows EDID rules |
| `placement.json` | DWM invisible-border compensation; move-to-display scaling | Windows-specific |
| `region.json` | region-capture rectangle with optional aspect lock | Windows-specific |
| `drag_session.json` | drag session state machine: input sequence → outputs and phase | Windows port of the Mac 0.1.6–0.1.11 robustness rules |

### Shapes

* **zone_selection**: `{band, hysteresis, zones[], steps[{point, expect: {zoneIds[], rect} | null}]}` — steps
  of one case share the selector (hysteresis needs history).
* **layout_editing**: `{minSize, layout: {usableRect, zones[]}, op, expect: {zones[]} | {error}}` where
  `op` is one of `moveEdge {zone, edge: left|right|top|bottom, value}`, `equalize {zones[], axis:
  horizontal|vertical}`, `split {zone, vertically}`, `merge {zones[]}`, `setRect {zone, rect}`,
  `delete {zones[]}`. `edgeSnapping[]`: `{threshold, value, candidates[], expect}` (closest within
  threshold; ties pick the smaller value).
* **templates**: `cases[{template, usable, zones[]}]`, `defaults[{usable, expect}]` (portrait → `twoRows`,
  ≥ 21:9 → `threeColumns`, else `twoColumns`).
* **layout_document**: `{name, document | raw, expect: "ok" | errorKind}`.
* **frame_calculator**: `{current, target: {width, height}, aspect: id | null, screen, expect}`.
* **duo_arrangement**: shared `endpoints {reference, upper, lower}`; cases `{arrangement, connection:
  both|upperOnly|lowerOnly|ambiguous|absent, offset, noReference?, expect: {origins{id: point},
  mirrors{id: masterId|null}} | {error}}`.
* **drag_session**: `steps[{input, expect[], phase}]`; inputs/outputs are tagged objects
  (`{"type": "moveSizeStart", "window", "now", "snappable"}`, `{"type": "place", "window", "target": {"rect"}}`, …).

### Windows deviations from the Mac semantics (intentional)

* **Duo reference display** is the primary monitor (Windows keeps it at desktop origin 0,0).
* **Top Strip** stacks *both* Duo screens above the primary (lower directly above, upper above the
  lower, both centred + offset). The Mac version showed only the upper screen because macOS has no
  public API to switch a display off; Windows keeps both active per SPEC.md. Presets require both
  Duo screens.
* **Drag session**: macOS confirmed a move by polling AX frames; Windows gets
  `EVENT_SYSTEM_MOVESIZESTART/END` from the OS, so the machine is simpler but keeps the same
  guarantees (no flag outlives a drag; stuck rules: button up > 400 ms, no MOVESIZEEND within 30 s,
  placement unfinished after 3 s).
* **Default layout**: the Mac app shows no zones until a layout is created; Windows creates the
  default starter layout on first use (two columns; three on ultrawide; two rows on portrait).

### How the vectors were produced

The expected values come from the assertions of the Swift test suites listed above (copied
verbatim where a Swift test exists) plus a small number of additional cases computed by hand from
the same formulas (documented per case by its `name`). They are checked in as static files — do
not regenerate them from the Rust implementation.
