//! A tiny CPU rasteriser for the layered overlay windows (snap overlay, region capture, layout
//! editor, toast) and the tray icon: anti-aliased rounded rectangles and a bitmap digit font into
//! a premultiplied 32-bit BGRA buffer, exactly the layout `UpdateLayeredWindow` expects
//! (`0xAARRGGBB` per `u32`, little-endian = B, G, R, A bytes). Buffers are reused across frames.

use crate::geometry::PixelRect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);
    pub const WHITE: Color = Color::rgba(255, 255, 255, 255);
    pub const BLACK: Color = Color::rgba(0, 0, 0, 255);
    /// Windows default accent (used when the system accent cannot be read).
    pub const ACCENT_FALLBACK: Color = Color::rgba(0, 120, 212, 255);

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color { r, g, b, a }
    }

    pub fn with_alpha(self, a: u8) -> Color {
        Color { a, ..self }
    }

    /// Premultiplied `0xAARRGGBB` with extra coverage in 0..=1.
    pub fn premultiplied(self, coverage: f32) -> u32 {
        let a = (f32::from(self.a) * coverage.clamp(0.0, 1.0)).round();
        let m = |c: u8| ((f32::from(c) * a / 255.0).round() as u32).min(255);
        ((a as u32) << 24) | (m(self.r) << 16) | (m(self.g) << 8) | m(self.b)
    }

    /// Relative luminance-ish check for picking readable text colours.
    pub fn is_dark(self) -> bool {
        (u32::from(self.r) * 299 + u32::from(self.g) * 587 + u32::from(self.b) * 114) / 1000 < 140
    }
}

#[inline]
fn blend(dst: u32, src: u32) -> u32 {
    let sa = src >> 24;
    if sa == 255 {
        return src;
    }
    if sa == 0 {
        return dst;
    }
    let inv = 255 - sa;
    let ch = |shift: u32| {
        let s = (src >> shift) & 0xff;
        let d = (dst >> shift) & 0xff;
        (s + (d * inv + 127) / 255).min(255) << shift
    };
    ch(24) | ch(16) | ch(8) | ch(0)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Canvas {
    width: i32,
    height: i32,
    pixels: Vec<u32>,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Canvas {
        let mut c = Canvas::default();
        c.resize(width, height);
        c
    }

    /// Resizes (reusing the allocation when it is big enough) and clears to transparent.
    pub fn resize(&mut self, width: i32, height: i32) {
        self.width = width.max(0);
        self.height = height.max(0);
        let n = (self.width as usize) * (self.height as usize);
        self.pixels.clear();
        self.pixels.resize(n, 0);
    }

    pub fn width(&self) -> i32 {
        self.width
    }
    pub fn height(&self) -> i32 {
        self.height
    }
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        &mut self.pixels
    }

    pub fn pixel(&self, x: i32, y: i32) -> Option<u32> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        self.pixels.get((y * self.width + x) as usize).copied()
    }

    pub fn clear(&mut self, c: Color) {
        let v = c.premultiplied(1.0);
        self.pixels.iter_mut().for_each(|p| *p = v);
    }

    fn row_span(&self, r: &PixelRect) -> Option<(i32, i32, i32, i32)> {
        let x0 = r.min_x().max(0);
        let y0 = r.min_y().max(0);
        let x1 = r.max_x().min(self.width);
        let y1 = r.max_y().min(self.height);
        (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
    }

    #[inline]
    fn put(&mut self, x: i32, y: i32, src: u32) {
        if let Some(p) = self.pixels.get_mut((y * self.width + x) as usize) {
            *p = blend(*p, src);
        }
    }

    /// Replaces pixels (no blending) — used to punch holes (e.g. the region selection).
    pub fn fill_rect_replace(&mut self, r: &PixelRect, c: Color) {
        let Some((x0, y0, x1, y1)) = self.row_span(r) else { return };
        let v = c.premultiplied(1.0);
        for y in y0..y1 {
            let row = (y * self.width) as usize;
            if let Some(s) = self.pixels.get_mut(row + x0 as usize..row + x1 as usize) {
                s.iter_mut().for_each(|p| *p = v);
            }
        }
    }

    pub fn fill_rect(&mut self, r: &PixelRect, c: Color) {
        let Some((x0, y0, x1, y1)) = self.row_span(r) else { return };
        let v = c.premultiplied(1.0);
        for y in y0..y1 {
            let row = (y * self.width) as usize;
            if let Some(s) = self.pixels.get_mut(row + x0 as usize..row + x1 as usize) {
                s.iter_mut().for_each(|p| *p = blend(*p, v));
            }
        }
    }

    /// Anti-aliased filled rounded rectangle.
    pub fn fill_rounded_rect(&mut self, r: &PixelRect, radius: f32, c: Color) {
        self.paint_rounded(r, radius, None, c);
    }

    /// Anti-aliased rounded-rectangle outline of `width` px drawn inside `r`.
    pub fn stroke_rounded_rect(&mut self, r: &PixelRect, radius: f32, width: f32, c: Color) {
        self.paint_rounded(r, radius, Some(width.max(0.5)), c);
    }

    fn paint_rounded(&mut self, r: &PixelRect, radius: f32, stroke: Option<f32>, c: Color) {
        let Some((x0, y0, x1, y1)) = self.row_span(r) else { return };
        let rad = radius.clamp(0.0, (r.width.min(r.height) as f32) / 2.0);
        let full = c.premultiplied(1.0);
        let band = rad.ceil() as i32 + stroke.map(|w| w.ceil() as i32).unwrap_or(0) + 1;
        for y in y0..y1 {
            let near_tb = y < r.min_y() + band || y >= r.max_y() - band;
            if !near_tb && stroke.is_none() {
                // Straight middle rows: only the outermost columns need anti-aliasing (none,
                // since edges are pixel-aligned), so fill the whole span.
                let row = (y * self.width) as usize;
                if let Some(s) = self.pixels.get_mut(row + x0 as usize..row + x1 as usize) {
                    s.iter_mut().for_each(|p| *p = blend(*p, full));
                }
                continue;
            }
            let eval = |x: i32, canvas: &mut Canvas| {
                let cov = coverage(r, rad, x, y, stroke);
                if cov >= 0.999 {
                    canvas.put(x, y, full);
                } else if cov > 0.001 {
                    canvas.put(x, y, c.premultiplied(cov));
                }
            };
            if near_tb {
                for x in x0..x1 {
                    eval(x, self);
                }
            } else {
                // Stroke middle rows: only the left and right bands.
                let w = stroke.map(|w| w.ceil() as i32 + 1).unwrap_or(0);
                for x in x0..(r.min_x() + w).min(x1) {
                    eval(x, self);
                }
                for x in (r.max_x() - w).max(x0)..x1 {
                    eval(x, self);
                }
            }
        }
    }

    /// Draws digits/simple labels with the built-in 5×7 font scaled by `scale`, top-left at
    /// (x, y). Returns the drawn width.
    pub fn draw_label(&mut self, text: &str, x: i32, y: i32, scale: i32, c: Color) -> i32 {
        let scale = scale.max(1);
        let mut cx = x;
        for ch in text.chars() {
            let Some(rows) = glyph(ch) else {
                cx += 3 * scale;
                continue;
            };
            for (gy, bits) in rows.iter().enumerate() {
                for gx in 0..5 {
                    if bits & (0x10 >> gx) != 0 {
                        let px = PixelRect::new(cx + gx * scale, y + gy as i32 * scale, scale, scale);
                        self.fill_rect(&px, c);
                    }
                }
            }
            cx += 6 * scale;
        }
        cx - x - scale
    }

    /// Size of a label drawn with `draw_label`.
    pub fn label_size(text: &str, scale: i32) -> (i32, i32) {
        let scale = scale.max(1);
        let w: i32 =
            text.chars().map(|ch| if glyph(ch).is_some() { 6 } else { 3 }).sum::<i32>() * scale - scale;
        (w.max(0), 7 * scale)
    }

    /// A label on a rounded "pill" background, centred at (cx, cy).
    pub fn draw_pill_label(&mut self, text: &str, cx: i32, cy: i32, scale: i32, fg: Color, bg: Color) {
        let (w, h) = Self::label_size(text, scale);
        let pad = 3 * scale;
        let r = PixelRect::new(cx - w / 2 - pad, cy - h / 2 - pad, w + 2 * pad, h + 2 * pad);
        self.fill_rounded_rect(&r, (h / 2 + pad) as f32, bg);
        self.draw_label(text, cx - w / 2, cy - h / 2, scale, fg);
    }
}

/// Coverage (0..1) of pixel (x, y) by a rounded rectangle (or its outline of `stroke` width).
fn coverage(r: &PixelRect, rad: f32, x: i32, y: i32, stroke: Option<f32>) -> f32 {
    let outer =
        rounded_coverage(r.min_x() as f32, r.min_y() as f32, r.max_x() as f32, r.max_y() as f32, rad, x, y);
    match stroke {
        None => outer,
        Some(w) => {
            let inner = rounded_coverage(
                r.min_x() as f32 + w,
                r.min_y() as f32 + w,
                r.max_x() as f32 - w,
                r.max_y() as f32 - w,
                (rad - w).max(0.0),
                x,
                y,
            );
            (outer - inner).clamp(0.0, 1.0)
        }
    }
}

fn rounded_coverage(x0: f32, y0: f32, x1: f32, y1: f32, rad: f32, x: i32, y: i32) -> f32 {
    if x1 <= x0 || y1 <= y0 {
        return 0.0;
    }
    let px = x as f32 + 0.5;
    let py = y as f32 + 0.5;
    // Signed distance to a rounded box.
    let cx = (x0 + x1) / 2.0;
    let cy = (y0 + y1) / 2.0;
    let hx = (x1 - x0) / 2.0 - rad;
    let hy = (y1 - y0) / 2.0 - rad;
    let qx = (px - cx).abs() - hx;
    let qy = (py - cy).abs() - hy;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    let d = outside + inside - rad;
    (0.5 - d).clamp(0.0, 1.0)
}

fn glyph(ch: char) -> Option<[u8; 7]> {
    Some(match ch {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'x' | '×' => [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        'p' => [0x00, 0x00, 0x1E, 0x11, 0x1E, 0x10, 0x10],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        _ => return None,
    })
}

/// The app glyph: four rounded zones in a 2×2 grid (left column tall, right column split),
/// drawn into a square canvas of `size` px. Used for the tray icon (light/dark variants).
pub fn draw_app_glyph(canvas: &mut Canvas, size: i32, primary: Color, secondary: Color) {
    canvas.resize(size, size);
    let s = size as f32;
    let pad = (s * 0.08).round() as i32;
    let gap = ((s * 0.08).round() as i32).max(1);
    let inner = size - 2 * pad;
    let half = (inner - gap) / 2;
    let radius = (s * 0.12).max(1.0);
    let cells = [
        (PixelRect::new(pad, pad, half, half), primary),
        (PixelRect::new(pad + half + gap, pad, inner - half - gap, half), secondary),
        (PixelRect::new(pad, pad + half + gap, half, inner - half - gap), secondary),
        (PixelRect::new(pad + half + gap, pad + half + gap, inner - half - gap, inner - half - gap), primary),
    ];
    for (r, c) in cells {
        canvas.fill_rounded_rect(&r, radius, c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiply() {
        assert_eq!(Color::WHITE.premultiplied(1.0), 0xFFFF_FFFF);
        assert_eq!(Color::rgba(255, 0, 0, 128).premultiplied(1.0), 0x8080_0000);
        assert_eq!(Color::rgba(255, 0, 0, 255).premultiplied(0.0), 0);
    }

    #[test]
    fn blend_over() {
        assert_eq!(blend(0xFF00_00FF, 0x8080_0000), 0xFF80_007F);
        assert_eq!(blend(0x1234_5678, 0), 0x1234_5678);
    }

    #[test]
    fn rounded_fill_corners_are_soft() {
        let mut c = Canvas::new(40, 40);
        c.fill_rounded_rect(&PixelRect::new(0, 0, 40, 40), 10.0, Color::WHITE);
        assert_eq!(c.pixel(20, 20), Some(0xFFFF_FFFF));
        assert_eq!(c.pixel(0, 0), Some(0)); // outside the corner arc
        let edge = c.pixel(2, 3).unwrap() >> 24;
        assert!(edge > 0 && edge < 255, "corner pixel should be partially covered: {edge}");
        assert_eq!(c.pixel(0, 20), Some(0xFFFF_FFFF)); // straight edge fully covered
    }

    #[test]
    fn stroke_leaves_centre_empty() {
        let mut c = Canvas::new(50, 50);
        c.stroke_rounded_rect(&PixelRect::new(0, 0, 50, 50), 8.0, 2.0, Color::WHITE);
        assert_eq!(c.pixel(25, 25), Some(0));
        assert_eq!(c.pixel(0, 25), Some(0xFFFF_FFFF));
        assert_eq!(c.pixel(1, 25), Some(0xFFFF_FFFF));
        assert_eq!(c.pixel(3, 25), Some(0));
    }

    #[test]
    fn clipping_never_panics() {
        let mut c = Canvas::new(10, 10);
        c.fill_rounded_rect(&PixelRect::new(-50, -50, 200, 200), 30.0, Color::WHITE);
        c.stroke_rounded_rect(&PixelRect::new(5, 5, 100, 3), 30.0, 4.0, Color::WHITE);
        c.fill_rect(&PixelRect::new(20, 20, 5, 5), Color::WHITE);
        c.draw_label("1920 × 1080", -5, 8, 3, Color::WHITE);
        c.resize(0, 0);
        c.fill_rect(&PixelRect::new(0, 0, 5, 5), Color::WHITE);
    }

    #[test]
    fn labels() {
        assert_eq!(Canvas::label_size("12", 2), (22, 14));
        let mut c = Canvas::new(30, 10);
        let w = c.draw_label("1", 0, 0, 1, Color::WHITE);
        assert_eq!(w, 5);
        assert_eq!(c.pixel(2, 0), Some(0xFFFF_FFFF)); // top of the "1" stem
    }

    #[test]
    fn glyph_resizes_and_reuses() {
        let mut c = Canvas::new(64, 64);
        let cap = c.pixels.capacity();
        draw_app_glyph(&mut c, 32, Color::ACCENT_FALLBACK, Color::WHITE);
        assert_eq!(c.width(), 32);
        assert!(c.pixels.capacity() >= cap);
        assert!(c.pixel(8, 8).unwrap() >> 24 == 255);
    }
}
