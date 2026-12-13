//! A tiny software rasterizer for Aroot's own pointers: shapes are signed distance functions
//! (negative inside, in pixels), so every edge is antialiased analytically and an outline is
//! just the same shape grown by its width. No Direct2D needed (runs on a worker thread and in
//! tests).

/// A point in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct P(pub f32, pub f32);

impl P {
    fn sub(self, o: P) -> P {
        P(self.0 - o.0, self.1 - o.1)
    }
    fn dot(self, o: P) -> f32 {
        self.0 * o.0 + self.1 * o.1
    }
    fn len(self) -> f32 {
        self.dot(self).sqrt()
    }
}

/// Distance to a circle of radius `r` around `c`.
pub fn circle(p: P, c: P, r: f32) -> f32 {
    p.sub(c).len() - r
}

/// Distance to a capsule: the segment `a`-`b` grown by `r`.
pub fn capsule(p: P, a: P, b: P, r: f32) -> f32 {
    let pa = p.sub(a);
    let ba = b.sub(a);
    let h = (pa.dot(ba) / ba.dot(ba).max(1e-6)).clamp(0.0, 1.0);
    P(pa.0 - ba.0 * h, pa.1 - ba.1 * h).len() - r
}

/// Distance to a rounded box (centre `c`, half size `half`, corner radius `r`).
pub fn round_box(p: P, c: P, half: P, r: f32) -> f32 {
    let q = P((p.0 - c.0).abs() - half.0 + r, (p.1 - c.1).abs() - half.1 + r);
    P(q.0.max(0.0), q.1.max(0.0)).len() + q.0.max(q.1).min(0.0) - r
}

/// Exact distance to a closed polygon (any winding, may be concave).
pub fn polygon(p: P, v: &[P]) -> f32 {
    let n = v.len();
    if n < 3 {
        return f32::MAX;
    }
    let mut d = p.sub(v[0]).dot(p.sub(v[0]));
    let mut s = 1.0f32;
    let mut j = n - 1;
    for i in 0..n {
        let e = v[j].sub(v[i]);
        let w = p.sub(v[i]);
        let t = (w.dot(e) / e.dot(e).max(1e-9)).clamp(0.0, 1.0);
        let b = P(w.0 - e.0 * t, w.1 - e.1 * t);
        d = d.min(b.dot(b));
        let c1 = p.1 >= v[i].1;
        let c2 = p.1 < v[j].1;
        let c3 = e.0 * w.1 > e.1 * w.0;
        if (c1 && c2 && c3) || (!c1 && !c2 && !c3) {
            s = -s;
        }
        j = i;
    }
    s * d.sqrt()
}

/// Distance to an arc of radius `r` around `c` from angle `a0` to `a1` (radians, clockwise on
/// screen from +x), stroked `w` wide with round ends.
pub fn arc(p: P, c: P, r: f32, a0: f32, a1: f32, w: f32) -> f32 {
    let q = p.sub(c);
    let mut a = q.1.atan2(q.0);
    while a < a0 {
        a += std::f32::consts::TAU;
    }
    if a <= a1 {
        return (q.len() - r).abs() - w / 2.0;
    }
    let e0 = P(c.0 + r * a0.cos(), c.1 + r * a0.sin());
    let e1 = P(c.0 + r * a1.cos(), c.1 + r * a1.sin());
    p.sub(e0).len().min(p.sub(e1).len()) - w / 2.0
}

/// `p` turned by `deg` degrees around `c` (to draw a shape rotated, sample it at the point
/// turned the other way).
pub fn rotate(p: P, c: P, deg: f32) -> P {
    let (s, co) = deg.to_radians().sin_cos();
    let q = p.sub(c);
    P(c.0 + q.0 * co - q.1 * s, c.1 + q.0 * s + q.1 * co)
}

/// Straight RGBA colour, 0..1.
pub type Rgba = [f32; 4];

/// Premultiplied RGBA pixels.
pub struct Img {
    pub w: usize,
    pub h: usize,
    pub px: Vec<Rgba>,
}

impl Img {
    pub fn new(w: usize, h: usize) -> Img {
        Img { w, h, px: vec![[0.0; 4]; w * h] }
    }

    /// Composite `c` over everything where `sdf` (pixels, negative inside) covers the pixel
    /// centre; `colour_at` may vary the colour by position (gradients), else use `fill`.
    pub fn fill_with(&mut self, sdf: impl Fn(P) -> f32, colour_at: impl Fn(P) -> Rgba) {
        for y in 0..self.h {
            for x in 0..self.w {
                let p = P(x as f32 + 0.5, y as f32 + 0.5);
                let cov = (0.5 - sdf(p)).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let c = colour_at(p);
                let a = c[3] * cov;
                let d = &mut self.px[y * self.w + x];
                for k in 0..3 {
                    d[k] = c[k] * a + d[k] * (1.0 - a);
                }
                d[3] = a + d[3] * (1.0 - a);
            }
        }
    }

    pub fn fill(&mut self, sdf: impl Fn(P) -> f32, c: Rgba) {
        self.fill_with(sdf, |_| c);
    }

    /// A soft drop shadow of `sdf`: its coverage blurred (Gaussian `sigma` px), moved down by
    /// `dy`, at `alpha`, composited under nothing (draw it first).
    pub fn shadow(&mut self, sdf: impl Fn(P) -> f32, sigma: f32, dy: f32, alpha: f32) {
        let (w, h) = (self.w, self.h);
        let mut m = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                m[y * w + x] = (0.5 - sdf(P(x as f32 + 0.5, y as f32 + 0.5 - dy))).clamp(0.0, 1.0);
            }
        }
        let m = blur(&m, w, h, sigma);
        for (d, a) in self.px.iter_mut().zip(m) {
            let a = a * alpha;
            for v in d.iter_mut().take(3) {
                *v *= 1.0 - a;
            }
            d[3] = a + d[3] * (1.0 - a);
        }
    }

    /// Straight-alpha BGRA bytes, top row first.
    pub fn bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.w * self.h * 4);
        for p in &self.px {
            let a = p[3].clamp(0.0, 1.0);
            let un = |c: f32| if a > 0.0 { (c / a).clamp(0.0, 1.0) } else { 0.0 };
            out.extend_from_slice(&[(un(p[2]) * 255.0).round() as u8, (un(p[1]) * 255.0).round() as u8, (un(p[0]) * 255.0).round() as u8, (a * 255.0).round() as u8]);
        }
        out
    }
}

/// Separable Gaussian blur of a single channel (edges clamp to zero).
pub fn blur(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    if sigma <= 0.05 {
        return src.to_vec();
    }
    let r = (sigma * 3.0).ceil() as isize;
    let k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = k.iter().sum();
    let k: Vec<f32> = k.iter().map(|v| v / sum).collect();
    let mut tmp = vec![0.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0;
            for (i, kv) in k.iter().enumerate() {
                let sx = x as isize + i as isize - r;
                if sx >= 0 && (sx as usize) < w {
                    acc += src[y * w + sx as usize] * kv;
                }
            }
            tmp[y * w + x] = acc;
        }
    }
    let mut out = vec![0.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0;
            for (i, kv) in k.iter().enumerate() {
                let sy = y as isize + i as isize - r;
                if sy >= 0 && (sy as usize) < h {
                    acc += tmp[sy as usize * w + x] * kv;
                }
            }
            out[y * w + x] = acc;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_have_the_right_sign() {
        let tri = [P(0.0, 0.0), P(10.0, 0.0), P(0.0, 10.0)];
        assert!(polygon(P(2.0, 2.0), &tri) < 0.0);
        assert!(polygon(P(9.0, 9.0), &tri) > 0.0);
        assert!((polygon(P(-3.0, 5.0), &tri) - 3.0).abs() < 1e-4);
        assert!(capsule(P(5.0, 1.0), P(0.0, 0.0), P(10.0, 0.0), 1.5) < 0.0);
        assert!(round_box(P(0.0, 0.0), P(0.0, 0.0), P(4.0, 2.0), 1.0) < 0.0);
        assert!((circle(P(3.0, 4.0), P(0.0, 0.0), 2.0) - 3.0).abs() < 1e-5);
        // The arc from the left over the top to the right (a question mark's hook).
        assert!(arc(P(0.0, -5.0), P(0.0, 0.0), 5.0, std::f32::consts::PI, std::f32::consts::TAU, 1.0) < 0.0);
        assert!(arc(P(0.0, 5.0), P(0.0, 0.0), 5.0, std::f32::consts::PI, std::f32::consts::TAU, 1.0) > 0.0);
    }

    #[test]
    fn filled_pixels_are_premultiplied_and_unpremultiply_back() {
        let mut img = Img::new(4, 4);
        img.fill(|p| circle(p, P(2.0, 2.0), 10.0), [1.0, 0.0, 0.0, 0.5]);
        let b = img.bgra();
        assert_eq!(&b[0..4], &[0, 0, 255, 128]);
    }
}
