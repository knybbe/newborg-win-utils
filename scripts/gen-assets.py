#!/usr/bin/env python3
"""Generate all MSIX PNG logos, scale/targetsize variants, and the app .ico for Newborg Win Utils.

Glyph: four clean rounded snap zones in Windows accent blue (consistent with newborg_core::raster::draw_app_glyph).
Requires Pillow (`pip install --user pillow`).
"""

from pathlib import Path
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "packaging" / "Assets"

ACCENT = (0, 120, 212, 255)      # #0078D4 Windows Fluent blue
ACCENT_LIGHT = (76, 194, 255, 255)  # #4CC2FF Fluent light accent
BG_TILE = (0, 0, 0, 0)           # transparent background (MSIX tile colour comes from manifest / shell)


def draw_glyph(size: int, pad_ratio: float = 0.10) -> Image.Image:
    """Render the four-zone glyph at 4x supersampling for crisp anti-aliasing."""
    ss = 4
    w = size * ss
    img = Image.new("RGBA", (w, w), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)

    pad = max(1, round(w * pad_ratio))
    gap = max(ss, round(w * 0.065))
    inner = w - 2 * pad
    # Asymmetric 2x2 grid: left column 45%, right column 55%; top-left tall, bottom-right accent.
    left_w = (inner - gap) // 2
    right_w = inner - gap - left_w
    top_h = (inner - gap) // 2
    bot_h = inner - gap - top_h
    rad = max(ss, round(w * 0.095))

    rects = [
        ((pad, pad, pad + left_w, pad + top_h), ACCENT),
        ((pad + left_w + gap, pad, pad + inner, pad + top_h), ACCENT_LIGHT),
        ((pad, pad + top_h + gap, pad + left_w, pad + inner), ACCENT_LIGHT),
        ((pad + left_w + gap, pad + top_h + gap, pad + inner, pad + inner), ACCENT),
    ]
    for box, color in rects:
        draw.rounded_rectangle(box, radius=rad, fill=color)

    return img.resize((size, size), Image.Resampling.LANCZOS)


def make_canvas(width: int, height: int, glyph_frac: float = 0.56) -> Image.Image:
    canvas = Image.new("RGBA", (width, height), BG_TILE)
    gsize = max(12, round(min(width, height) * glyph_frac))
    glyph = draw_glyph(gsize, pad_ratio=0.06)
    x = (width - gsize) // 2
    y = (height - gsize) // 2
    canvas.alpha_composite(glyph, (x, y))
    return canvas


def main() -> None:
    ASSETS.mkdir(parents=True, exist_ok=True)

    # Scale variants (100, 125, 150, 200, 400)
    scales = [100, 125, 150, 200, 400]
    families = [
        ("Square44x44Logo", 44, 44, 0.78),
        ("Square150x150Logo", 150, 150, 0.54),
        ("Wide310x150Logo", 310, 150, 0.58),
        ("StoreLogo", 50, 50, 0.76),
        ("SplashScreen", 620, 300, 0.48),
    ]
    for name, bw, bh, frac in families:
        # Base file (matches manifest default path)
        make_canvas(bw, bh, frac).save(ASSETS / f"{name}.png", "PNG")
        for sc in scales:
            w = round(bw * sc / 100)
            h = round(bh * sc / 100)
            make_canvas(w, h, frac).save(ASSETS / f"{name}.scale-{sc}.png", "PNG")

    # Targetsize + unplated variants for taskbar / Start list
    for ts in [16, 24, 32, 48, 256]:
        img = draw_glyph(ts, pad_ratio=0.08)
        img.save(ASSETS / f"Square44x44Logo.targetsize-{ts}.png", "PNG")
        img.save(ASSETS / f"Square44x44Logo.targetsize-{ts}_altform-unplated.png", "PNG")

    # Multi-resolution Windows .ico for executables
    ico_sizes = [16, 24, 32, 48, 64, 256]
    base_ico = draw_glyph(256, pad_ratio=0.08)
    base_ico.save(
        ASSETS / "newborg.ico",
        format="ICO",
        sizes=[(s, s) for s in ico_sizes],
    )
    print(f"Generated MSIX assets and newborg.ico in {ASSETS}")


if __name__ == "__main__":
    main()
