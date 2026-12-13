//! Aroot's own wallpaper (inspired by macOS 27's abstract ones, nothing taken from Apple):
//! layered silky waves of colour over a soft sky, a light and a dark variant, drawn at any
//! size. Pure arithmetic per pixel (each wave's curve is computed once per column), dithered so
//! the long gradients show no bands.

/// One wave band: its top edge `y(u) = base + a1 sin(2pi(f1 u + p1)) + a2 sin(2pi(f2 u + p2))`
/// (u, y in 0..1 of the picture), its colour from left to right, and how soft its edge is.
struct Wave {
    base: f32,
    a1: f32,
    f1: f32,
    p1: f32,
    a2: f32,
    f2: f32,
    p2: f32,
    left: [f32; 3],
    right: [f32; 3],
    /// Width of the soft top edge (fraction of the height).
    soft: f32,
}

fn hex(c: u32) -> [f32; 3] {
    [(c >> 16 & 0xFF) as f32 / 255.0, (c >> 8 & 0xFF) as f32 / 255.0, (c & 0xFF) as f32 / 255.0]
}

struct Scheme {
    top: [f32; 3],
    bottom: [f32; 3],
    /// A wide glow behind the waves (centre u, v, radius, colour, strength).
    glow: (f32, f32, f32, [f32; 3], f32),
    waves: Vec<Wave>,
    /// Light on each crest (white amount) and the shade under it (black amount).
    crest: f32,
    shade: f32,
}

#[allow(clippy::too_many_arguments)]
fn wave(base: f32, a1: f32, f1: f32, p1: f32, a2: f32, f2: f32, p2: f32, left: u32, right: u32, soft: f32) -> Wave {
    Wave { base, a1, f1, p1, a2, f2, p2, left: hex(left), right: hex(right), soft }
}

fn scheme(dark: bool) -> Scheme {
    if dark {
        Scheme {
            top: hex(0x060A1C),
            bottom: hex(0x14082A),
            glow: (0.68, 0.42, 0.75, hex(0x3A1F7A), 0.55),
            waves: vec![
                wave(0.20, 0.070, 0.50, 0.10, 0.022, 1.25, 0.40, 0x1A2766, 0x352276, 0.060),
                wave(0.33, 0.075, 0.50, 0.17, 0.024, 1.10, 0.15, 0x261C72, 0x5E2A88, 0.040),
                wave(0.46, 0.078, 0.50, 0.24, 0.024, 1.40, 0.70, 0x4E2287, 0x9C3A7E, 0.030),
                wave(0.59, 0.080, 0.50, 0.31, 0.022, 1.20, 0.05, 0x8A2E68, 0xC9624E, 0.022),
                wave(0.72, 0.078, 0.50, 0.38, 0.020, 1.55, 0.55, 0x1D338A, 0x3A1F86, 0.018),
                wave(0.85, 0.072, 0.50, 0.45, 0.018, 1.30, 0.30, 0x0B1648, 0x1A0E40, 0.016),
            ],
            crest: 0.10,
            shade: 0.30,
        }
    } else {
        Scheme {
            top: hex(0xDCE9FF),
            bottom: hex(0xF4E4FA),
            glow: (0.70, 0.40, 0.70, hex(0xFFF2E0), 0.65),
            waves: vec![
                wave(0.20, 0.070, 0.50, 0.10, 0.022, 1.25, 0.40, 0xA8CBFF, 0xC2B6FF, 0.060),
                wave(0.33, 0.075, 0.50, 0.17, 0.024, 1.10, 0.15, 0x8EA6FF, 0xD3A0F4, 0.040),
                wave(0.46, 0.078, 0.50, 0.24, 0.024, 1.40, 0.70, 0xB08AF6, 0xFF9AC4, 0.030),
                wave(0.59, 0.080, 0.50, 0.31, 0.022, 1.20, 0.05, 0xFF8DB2, 0xFFB47C, 0.022),
                wave(0.72, 0.078, 0.50, 0.38, 0.020, 1.55, 0.55, 0x3F6BFF, 0x7C5CFF, 0.018),
                wave(0.85, 0.072, 0.50, 0.45, 0.018, 1.30, 0.30, 0x2346D8, 0x4A33C8, 0.016),
            ],
            crest: 0.32,
            shade: 0.16,
        }
    }
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// A small hash for dithering (white noise in -0.5..0.5).
fn noise(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    (h & 0xFFFF) as f32 / 65535.0 - 0.5
}

/// The wallpaper at `w` x `h` as opaque BGRA pixels (0xAARRGGBB), top row first.
pub fn render(w: usize, h: usize, dark: bool) -> Vec<u32> {
    let sc = scheme(dark);
    let aspect = w as f32 / h.max(1) as f32;
    // Each wave's top edge per column (in rows), so the inner loop has no trigonometry.
    let tau = std::f32::consts::TAU;
    let curves: Vec<Vec<f32>> = sc
        .waves
        .iter()
        .map(|wv| {
            (0..w)
                .map(|x| {
                    // Wider screens get more of the same wave, not a stretched one.
                    let u = x as f32 / w as f32 * aspect / 1.6;
                    wv.base + wv.a1 * (tau * (wv.f1 * u + wv.p1)).sin() + wv.a2 * (tau * (wv.f2 * u + wv.p2)).sin()
                })
                .collect()
        })
        .collect();
    let mut out = vec![0u32; w * h];
    let (gx, gy, gr, gc, gs) = sc.glow;
    for y in 0..h {
        let v = y as f32 / h as f32;
        let sky = mix(sc.top, sc.bottom, smooth(0.0, 1.0, v));
        for x in 0..w {
            let u = x as f32 / w as f32;
            let d = (((u - gx) * aspect).powi(2) + (v - gy).powi(2)).sqrt() / gr;
            let mut c = mix(sky, gc, gs * (1.0 - smooth(0.0, 1.0, d)));
            for (wv, curve) in sc.waves.iter().zip(&curves) {
                let top = curve[x];
                if v < top - wv.soft {
                    continue;
                }
                // How far into the band (0 at its top edge).
                let depth = v - top;
                let cover = smooth(-wv.soft, wv.soft * 0.35, depth);
                let mut band = mix(wv.left, wv.right, smooth(0.0, 1.0, u * 0.85 + (v - wv.base) * 0.6));
                // Light catches the crest; the band darkens a little further down (depth).
                let crest = (1.0 - smooth(0.0, 0.035, depth.abs())) * sc.crest;
                band = mix(band, [1.0; 3], crest);
                band = mix(band, [0.0; 3], smooth(0.0, 0.22, depth) * sc.shade);
                c = mix(c, band, cover);
            }
            let n = noise(x as u32, y as u32) * 1.5 / 255.0;
            let b = |k: usize| ((c[k] + n).clamp(0.0, 1.0) * 255.0).round() as u32;
            out[y * w + x] = 0xFF00_0000 | b(0) << 16 | b(1) << 8 | b(2);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_is_light_and_dark_is_dark() {
        let lum = |px: &[u32]| px.iter().map(|p| ((p >> 16 & 0xFF) + (p >> 8 & 0xFF) + (p & 0xFF)) as f32 / 765.0).sum::<f32>() / px.len() as f32;
        let l = render(160, 100, false);
        let d = render(160, 100, true);
        assert!(l.iter().all(|p| p >> 24 == 0xFF));
        assert!(lum(&l) > 0.55, "{}", lum(&l));
        assert!(lum(&d) < 0.25, "{}", lum(&d));
    }
}
