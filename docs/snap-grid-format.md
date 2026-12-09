# Snap grid exchange format (`newborg-snap-grid`, schema 1)

One text format shared by Newborg Mac Utils and Newborg Win Utils. It carries ONE grid (a
`ZoneLayout`) of ONE display through the clipboard, so a grid can move between Macs and PCs when
the pixel size matches. Plain UTF-8 JSON, pretty-printed with sorted keys. No machine-specific
data: no display ids, serials, paths, user names or layout UUIDs.

```json
{
  "app": "Newborg Win Utils",
  "appVersion": "0.1.4",
  "display": {
    "logicalHeight": 1440,
    "logicalWidth": 2560,
    "pixelHeight": 2160,
    "pixelWidth": 3840,
    "productId": 41120,
    "rotationDegrees": 0,
    "scalePercent": 150,
    "vendorId": 4268
  },
  "displayName": "DELL U4320Q",
  "format": "newborg-snap-grid",
  "layout": {
    "name": "Home",
    "usableRect": { "height": 2112, "width": 3840, "x": 0, "y": 0 },
    "zones": [
      { "id": "zone-1", "rect": { "height": 2112, "width": 1280, "x": 0, "y": 0 } },
      { "id": "zone-2", "rect": { "height": 2112, "width": 1280, "x": 1280, "y": 0 } },
      { "id": "zone-3", "rect": { "height": 2112, "width": 1280, "x": 2560, "y": 0 } }
    ]
  },
  "platform": "Windows",
  "schemaVersion": 1
}
```

Fields
* `format` (required) must be exactly `"newborg-snap-grid"`. Anything else = "not a Newborg snap grid".
* `schemaVersion` (required) must be `1`. A higher number is refused with "made by a newer version of
  Newborg"; a lower/invalid one is malformed.
* `app`, `appVersion`, `platform` (`"macOS"` | `"Windows"`) informational, optional on read.
* `displayName` optional on read (use "Unknown display"); trimmed, max 120 chars on write.
* `display` (required): `pixelWidth`, `pixelHeight` (oriented physical pixels, 1...32768),
  `logicalWidth`, `logicalHeight` (what the screen "looks like": Mac points of the current mode;
  Windows pixels / scale), `rotationDegrees` (0/90/180/270, default 0). Optional: `vendorId`,
  `productId` (informational only, never used for compatibility), `scalePercent` (Windows, e.g. 150).
* `layout` (required): `name` (non-blank), `usableRect` (the usable desktop in the display's pixel
  canvas when saved: menu bar / Dock / taskbar excluded), `zones` (1...256 of `{ "id", "rect" }`).
  Rects are `{x, y, width, height}` integer pixels, origin top-left of the display, y down. This is
  identical to the `ZoneLayout` of `layouts.json` on both platforms (minus `id`, `displayKey`).
* Unknown extra fields are ignored. Max input 1 MiB; surrounding whitespace is ignored.

Decode validation (all must pass, else a friendly error naming the problem)
* format/schema as above; display sizes positive and <= 32768; `usableRect` positive and inside
  `(0,0,pixelWidth,pixelHeight)`;
* layout validates like `ZoneLayout.validate(minZoneSize: 1)` against `usableRect`: non-blank
  name, 1...256 zones, unique non-empty ids, positive rects, inside `usableRect`, no overlaps.

## Compatibility and the import plan (same algorithm on both platforms)

A grid may be put on a *connected* display when the oriented **pixel size is equal**
(`pixelWidth`/`pixelHeight`). Logical size, scale, rotation label, vendor/model may differ.
Pixel size different => refuse, friendly text:
`This grid is for a 3840 × 2160 px screen, but “LG HDR 4K” is 2560 × 1440 px. A grid can only be
copied to a screen with the same pixel size.`

Placement on the target (target usable rect `T`, source usable rect `S`):
1. If every zone rect fits inside `T` AND no zone is flush with a side of `S` that differs from the
   same side of `T` (left: `zone.x == S.x` while `S.x != T.x`; likewise right, top, bottom): copy the
   rectangles EXACTLY (no change), `usableRect = T`.
2. Otherwise (including a grid that fills `S` copied to a larger or shifted `T`, which used to leave
   a strip with no zone) scale proportionally from `S` to `T` on EDGES so shared edges stay shared and nothing
   can start to overlap and the grid tiles `T` exactly like it tiled `S` (no gap): for every zone, x0/x1/y0/y1 each map as
   `x' = T.x + roundHalfUp((x - S.x) * T.width / S.width)` (and likewise for y with heights),
   computed with 64-bit integers (`roundHalfUp(a/b) = (2a + b) / (2b)` for a >= 0, b > 0). Zone width
   = x1' - x0'. If any scaled zone is not at least 1 px in both directions, refuse ("too small").
   The result must pass layout validation against `T`. Flag the plan `adjusted = true`; the preview
   says "Zones are adjusted slightly to fit the usable area (taskbar / menu bar)".
Zone ids and layout name are kept. A fresh layout id is generated. The new layout is assigned as the
target display's active layout.

## Inactive displays and the name catalog

`layouts.json` keys have no model name. Both apps keep a sidecar `display-catalog.json` in the same
state directory as `layouts.json`:
```json
{ "schemaVersion": 1,
  "displays": [ { "key": { /* DisplayLayoutKey exactly as in layouts.json */ }, "name": "DELL U4320Q" } ] }
```
* Updated whenever the app enumerates connected displays (only written when a name is new or
  changed; at most 200 entries, oldest evicted). Missing file = empty. A corrupt file is ignored
  (treated as empty) and never blocks layouts; it is left untouched until a real update replaces it.
* **Inactive display** = a distinct `displayKey` that appears in saved layouts or assignments and is
  not equal to any connected display's key. Its grid is the assigned layout, else the first saved
  layout for that key. Title = catalog name, else `Saved screen`; subtitle = pixel size label.
  Always marked "Inactive" / "Not connected".

## Undo
Applying a pasted grid or a copy remembers the target's previous active layout (or "none") in memory
only. One-shot Undo restores it (re-assign the previous layout, remove the layout that was added) and
clears the memory. A newer apply replaces the undo payload.
