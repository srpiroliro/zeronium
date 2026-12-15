use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum WallpaperEffect {
    None,
    Dither,
    Ascii,
    Halftone,
    Scanlines,
}

fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((2126 * r as u32 + 7152 * g as u32 + 722 * b as u32) / 10000) as u8
}

struct Source<'a> {
    w: u32,
    h: u32,
    rgba: &'a [u8],
}

impl Source<'_> {
    fn color(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.w + x) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
    }

    fn luma(&self, x: u32, y: u32) -> u8 {
        let [r, g, b, _] = self.color(x, y);
        luma(r, g, b)
    }
}

#[uniffi::export]
pub fn wallpaper_render(rgba: Vec<u8>, width: u32, height: u32, effect: WallpaperEffect, light: bool) -> Vec<u8> {
    if width == 0 || height == 0 || rgba.len() < (width * height * 4) as usize {
        return rgba;
    }
    let src = Source { w: width, h: height, rgba: &rgba };
    match effect {
        WallpaperEffect::None => rgba.clone(),
        WallpaperEffect::Scanlines => scanlines(&src, light),
        WallpaperEffect::Ascii => ascii(&src, light),
        WallpaperEffect::Halftone => halftone(&src, light),
        WallpaperEffect::Dither => dither(&src),
    }
}

fn scanlines(s: &Source, light: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.rgba.len());
    for y in 0..s.h {
        let gain = if y % 3 == 0 { 0.52 } else { 1.0 };
        for x in 0..s.w {
            let [r, g, b, a] = s.color(x, y);
            let ch = |v: u8| {
                if light {
                    (v as f32 + (255.0 - v as f32) * (1.0 - gain)) as u8
                } else {
                    (v as f32 * gain) as u8
                }
            };
            out.extend_from_slice(&[ch(r), ch(g), ch(b), a]);
        }
    }
    out
}

fn ascii(s: &Source, light: bool) -> Vec<u8> {
    const GLYPHS: [[u8; 7]; 10] = [
        [0, 0, 0, 0, 0, 0, 0],
        [0, 0, 0, 0, 0, 4, 0],
        [0, 4, 0, 0, 4, 0, 0],
        [0, 0, 0, 14, 0, 0, 0],
        [0, 0, 14, 0, 14, 0, 0],
        [0, 4, 4, 31, 4, 4, 0],
        [0, 21, 14, 31, 14, 21, 0],
        [10, 10, 31, 10, 31, 10, 10],
        [17, 2, 4, 4, 8, 16, 17],
        [14, 17, 23, 21, 23, 16, 14],
    ];
    let mut out = vec![0u8; s.rgba.len()];
    let paper40 = if light { 255.0f32 * 0.40 } else { 0.0f32 };
    for cy in (0..s.h).step_by(8) {
        let sy = (cy + 4).min(s.h - 1);
        let h_end = (cy + 8).min(s.h);
        for cx in (0..s.w).step_by(6) {
            let sx = (cx + 3).min(s.w - 1);
            let w_end = (cx + 6).min(s.w);
            let [cr, cg, cb, _] = s.color(sx, sy);
            let l = luma(cr, cg, cb);
            let density = if light { 255 - l } else { l };
            let index = (((density as f32 / 255.0).sqrt() * 9.0) as usize).min(9);
            let glyph = &GLYPHS[index];
            let gr = cr as f32 * 0.40;
            let gg = cg as f32 * 0.40;
            let gb = cb as f32 * 0.40;
            for y in cy..h_end {
                let dy = (y - cy) as usize;
                let row_bits = if dy < 7 { glyph[dy] } else { 0 };
                let row_base = (y * s.w) as usize;
                for x in cx..w_end {
                    let dx = x - cx;
                    let ink = dx < 5 && (row_bits & (1 << (4 - dx))) != 0;
                    let i = (row_base + x as usize) * 4;
                    let r = s.rgba[i] as f32 * 0.60;
                    let g = s.rgba[i + 1] as f32 * 0.60;
                    let b = s.rgba[i + 2] as f32 * 0.60;
                    let a = s.rgba[i + 3];
                    if ink {
                        out[i] = (r + gr) as u8;
                        out[i + 1] = (g + gg) as u8;
                        out[i + 2] = (b + gb) as u8;
                    } else {
                        out[i] = (r + paper40) as u8;
                        out[i + 1] = (g + paper40) as u8;
                        out[i + 2] = (b + paper40) as u8;
                    }
                    out[i + 3] = a;
                }
            }
        }
    }
    out
}

fn halftone(s: &Source, light: bool) -> Vec<u8> {
    const D0: f32 = 2.121_320_3; // sqrt(1.5^2 + 1.5^2)
    const D1: f32 = 1.581_138_8; // sqrt(0.5^2 + 1.5^2)
    const D2: f32 = 0.707_106_77; // sqrt(0.5^2 + 0.5^2)
    const DIST: [[f32; 4]; 4] = [
        [D0, D1, D1, D0],
        [D1, D2, D2, D1],
        [D1, D2, D2, D1],
        [D0, D1, D1, D0],
    ];
    let paper = if light { 255.0f32 } else { 0.0f32 };
    let mut out = vec![0u8; s.rgba.len()];
    for y in (0..s.h).step_by(4) {
        let h_lim = 4.min(s.h - y);
        for x in (0..s.w).step_by(4) {
            let w_lim = 4.min(s.w - x);
            let l = s.luma(x, y);
            let l = if light { 255 - l } else { l };
            let radius_plus = 2.0 * (0.3 + 0.7 * (l as f32 / 255.0).sqrt()) + 0.5;
            let [r, g, b, a] = s.color((x + 2).min(s.w - 1), (y + 2).min(s.h - 1));
            let a_scale = a as f32 / 255.0;
            let rf = r as f32;
            let gf = g as f32;
            let bf = b as f32;
            for dy in 0..h_lim {
                let dist_row = &DIST[dy as usize];
                let row_base = ((y + dy) * s.w + x) as usize;
                for dx in 0..w_lim {
                    let coverage = (radius_plus - dist_row[dx as usize]).clamp(0.0, 1.0) * a_scale;
                    let inv = 1.0 - coverage;
                    let dr = (rf * coverage + paper * inv) * 0.40;
                    let dg = (gf * coverage + paper * inv) * 0.40;
                    let db = (bf * coverage + paper * inv) * 0.40;
                    let i = (row_base + dx as usize) * 4;
                    out[i] = (s.rgba[i] as f32 * 0.60 + dr) as u8;
                    out[i + 1] = (s.rgba[i + 1] as f32 * 0.60 + dg) as u8;
                    out[i + 2] = (s.rgba[i + 2] as f32 * 0.60 + db) as u8;
                    out[i + 3] = s.rgba[i + 3];
                }
            }
        }
    }
    out
}

fn dither(s: &Source) -> Vec<u8> {
    const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let mut out = vec![0u8; s.rgba.len()];
    for y in (0..s.h).step_by(2) {
        for x in (0..s.w).step_by(2) {
            let [r, g, b, a] = s.color((x + 1).min(s.w - 1), (y + 1).min(s.h - 1));
            let threshold = BAYER[y as usize / 2 % 4][x as usize / 2 % 4];
            let peak = r.max(g).max(b) as f32;
            let bright = peak / 255.0 > (threshold as f32 + 0.5) / 16.0;
            let gain = if bright { 255.0 / peak.max(1.0) } else { 0.08 };
            let c = [(r as f32 * gain).round() as u8, (g as f32 * gain).round() as u8, (b as f32 * gain).round() as u8, a];
            for dy in 0..2.min(s.h - y) {
                for dx in 0..2.min(s.w - x) {
                    let i = (((y + dy) * s.w + x + dx) * 4) as usize;
                    out[i..i + 4].copy_from_slice(&c);
                }
            }
        }
    }
    out
}

fn srgb_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let c = i as f32 / 255.0;
            if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        })
    })
}

fn rel_luminance(rgb: u32) -> f32 {
    let lut = srgb_lut();
    let r = lut[((rgb >> 16) & 0xFF) as usize];
    let g = lut[((rgb >> 8) & 0xFF) as usize];
    let b = lut[(rgb & 0xFF) as usize];
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrast(a: f32, b: f32) -> f32 {
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    (hi + 0.05) / (lo + 0.05)
}

#[uniffi::export]
pub fn wallpaper_safe_opacity(
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    text_rgb: u32,
    background_rgb: u32,
    region: f32,
    min_contrast: f32,
    max_opacity: f32,
) -> f32 {
    if width == 0 || height == 0 || rgba.len() < (width * height * 4) as usize {
        return 0.0;
    }
    let rows = ((height as f32 * region.clamp(0.05, 1.0)).ceil() as u32).min(height);
    let lut = srgb_lut();
    let mut counts = [0u32; 256];
    let mut r_sum = [0u64; 256];
    let mut g_sum = [0u64; 256];
    let mut b_sum = [0u64; 256];
    let mut total = 0u32;
    for y in (0..rows).step_by(2) {
        let row_base = (y * width) as usize;
        for x in (0..width).step_by(2) {
            let i = (row_base + x as usize) * 4;
            let (r, g, b) = (rgba[i], rgba[i + 1], rgba[i + 2]);
            let lum = 0.2126 * lut[r as usize] + 0.7152 * lut[g as usize] + 0.0722 * lut[b as usize];
            // Square-root luminance binning is strictly monotonic with relative luminance
            // and allocates ~57 bins to dark values [0, 0.05] for high dark-end quantile accuracy.
            let bin = ((lum.max(0.0).sqrt() * 255.0).round() as usize).min(255);
            counts[bin] += 1;
            r_sum[bin] += r as u64;
            g_sum[bin] += g as u64;
            b_sum[bin] += b as u64;
            total += 1;
        }
    }
    if total == 0 {
        return 0.0;
    }
    let text = rel_luminance(text_rgb);
    let light_text = text > rel_luminance(background_rgb);
    let p = if light_text { 0.95 } else { 0.05 };
    let target = ((total - 1) as f32 * p).round() as u32;
    let mut acc = 0u32;
    let mut quantile_bin = 0usize;
    for (bin, &c) in counts.iter().enumerate() {
        acc += c;
        if acc > target {
            quantile_bin = bin;
            break;
        }
    }
    let c = counts[quantile_bin].max(1) as u64;
    let worst = (((r_sum[quantile_bin] + c / 2) / c) as u32) << 16
        | (((g_sum[quantile_bin] + c / 2) / c) as u32) << 8
        | ((b_sum[quantile_bin] + c / 2) / c) as u32;
    let over = |alpha: f32| {
        let ch = |shift: u32| {
            let a = (worst >> shift & 0xFF) as f32;
            let b = (background_rgb >> shift & 0xFF) as f32;
            (alpha * a + (1.0 - alpha) * b).round().clamp(0.0, 255.0) as u32
        };
        ch(16) << 16 | ch(8) << 8 | ch(0)
    };
    let ok = |alpha: f32| contrast(text, rel_luminance(over(alpha))) >= min_contrast;
    if ok(max_opacity) {
        return max_opacity;
    }
    let (mut lo, mut hi) = (0.0f32, max_opacity);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if ok(mid) { lo = mid } else { hi = mid }
    }
    lo
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        (0..w * h).flat_map(|_| [rgb[0], rgb[1], rgb[2], 255]).collect()
    }

    #[test]
    fn effects_keep_size_and_differ_from_source() {
        let src: Vec<u8> = (0..32 * 24).flat_map(|i| [(i % 255) as u8, (i * 3 % 255) as u8, 200, 255]).collect();
        for effect in [WallpaperEffect::Dither, WallpaperEffect::Ascii, WallpaperEffect::Halftone, WallpaperEffect::Scanlines] {
            for light in [false, true] {
                let out = wallpaper_render(src.clone(), 32, 24, effect, light);
                assert_eq!(out.len(), src.len());
                assert_ne!(out, src, "{effect:?} light={light}");
            }
        }
        assert_eq!(wallpaper_render(src.clone(), 32, 24, WallpaperEffect::None, false), src);
    }

    #[test]
    fn scanlines_match_desktop_gain() {
        let out = wallpaper_render(solid(3, 3, [200, 100, 50]), 3, 3, WallpaperEffect::Scanlines, false);
        assert_eq!(&out[0..3], &[104, 52, 26]);
        assert_eq!(&out[12..15], &[200, 100, 50]);
    }

    #[test]
    fn safe_opacity_keeps_text_readable() {
        let text = 0xE8E8EA;
        let bg = 0x060606;
        let white = wallpaper_safe_opacity(solid(8, 8, [255, 255, 255]), 8, 8, text, bg, 1.0, 4.5, 1.0);
        assert!(white < 0.5, "{white}");
        let g = |v: f32| (v * 255.0 + (1.0 - v) * 6.0).round() as u32;
        let over = g(white) << 16 | g(white) << 8 | g(white);
        assert!(contrast(rel_luminance(text), rel_luminance(over)) >= 4.5 - 0.05);
        let black = wallpaper_safe_opacity(solid(8, 8, [0, 0, 0]), 8, 8, text, bg, 1.0, 4.5, 1.0);
        assert!((black - 1.0).abs() < 1e-6);
        let dark = wallpaper_safe_opacity(solid(8, 8, [20, 20, 40]), 8, 8, 0x303035, 0xF3F3F5, 1.0, 4.5, 1.0);
        assert!(dark < 0.75, "{dark}");
        assert!(dark > 0.2, "{dark}");
    }

    fn reference_safe_opacity(
        rgba: &[u8],
        width: u32,
        height: u32,
        text_rgb: u32,
        background_rgb: u32,
        region: f32,
        min_contrast: f32,
        max_opacity: f32,
    ) -> f32 {
        let lin = |c: u8| {
            let c = c as f32 / 255.0;
            if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        let lum = |rgb: u32| {
            0.2126 * lin((rgb >> 16) as u8)
                + 0.7152 * lin((rgb >> 8) as u8)
                + 0.0722 * lin(rgb as u8)
        };
        let rows = ((height as f32 * region.clamp(0.05, 1.0)).ceil() as u32).min(height);
        let mut samples = Vec::new();
        for y in (0..rows).step_by(2) {
            for x in (0..width).step_by(2) {
                let i = ((y * width + x) * 4) as usize;
                let rgb = (rgba[i] as u32) << 16 | (rgba[i + 1] as u32) << 8 | rgba[i + 2] as u32;
                samples.push((lum(rgb), rgb));
            }
        }
        samples.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let text = lum(text_rgb);
        let light_text = text > lum(background_rgb);
        let p = if light_text { 0.95 } else { 0.05 };
        let worst = samples[((samples.len() - 1) as f32 * p).round() as usize].1;
        let over = |alpha: f32| {
            let ch = |shift: u32| {
                let a = (worst >> shift & 0xFF) as f32;
                let b = (background_rgb >> shift & 0xFF) as f32;
                (alpha * a + (1.0 - alpha) * b).round().clamp(0.0, 255.0) as u32
            };
            ch(16) << 16 | ch(8) << 8 | ch(0)
        };
        let ok = |alpha: f32| contrast(text, lum(over(alpha))) >= min_contrast;
        if ok(max_opacity) {
            return max_opacity;
        }
        let (mut lo, mut hi) = (0.0f32, max_opacity);
        for _ in 0..24 {
            let mid = (lo + hi) / 2.0;
            if ok(mid) { lo = mid } else { hi = mid }
        }
        lo
    }

    #[test]
    fn safe_opacity_lut_histogram_matches_reference_formula() {
        // Gradient image covering full luminance range.
        let (w, h) = (64, 64);
        let gradient: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let x = (i % w) as u8 * 4;
                let y = (i / w) as u8 * 4;
                [x, y, x.wrapping_add(y) / 2, 255]
            })
            .collect();
        // High-contrast checkerboard.
        let checker: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let dark = ((i % w) / 4 + (i / w) / 4) % 2 == 0;
                if dark { [18, 22, 30, 255] } else { [230, 225, 240, 255] }
            })
            .collect();
        for img in [gradient, checker, solid(w, h, [140, 90, 210])] {
            for (text, bg) in [(0xE8E8EA, 0x060606), (0x27272C, 0xF3F3F5)] {
                let expected = reference_safe_opacity(&img, w, h, text, bg, 0.6, 4.5, 1.0);
                let actual = wallpaper_safe_opacity(img.clone(), w, h, text, bg, 0.6, 4.5, 1.0);
                assert!(
                    (actual - expected).abs() < 0.015,
                    "text={text:#x} bg={bg:#x}: actual={actual} vs expected={expected}"
                );
            }
        }
    }
}
