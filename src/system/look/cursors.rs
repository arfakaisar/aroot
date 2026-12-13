//! Aroot's own macOS-style pointers, drawn here (nothing taken from Apple): a black arrow with
//! a white outline and a soft shadow, the I-beam, a white pointing hand, an animated working
//! ring, resize and move arrows, not-allowed, crosshair and help. Every shape is designed on a
//! 32-unit grid and drawn at each size from the same distance functions, so 32, 48, 64, 96 and
//! 128 px are all sharp. Written as Windows `.cur` / `.ani` files (formats built here).

use super::raster::*;

/// The sizes in every file: Windows picks the one for the display's DPI and the pointer size.
pub const SIZES: [usize; 5] = [32, 48, 64, 96, 128];
/// Sizes in each frame of an animated pointer: Windows refuses `.ani` frames holding the 96 and
/// 128 px images (tested with `LoadCursorFromFileW`); its own `aero_busy.ani` has 32/48/64 too.
pub const ANI_SIZES: [usize; 3] = [32, 48, 64];
/// Frames of the animated working ring and their time (1/60 s each: 4 = 15 frames per second).
pub const FRAMES: usize = 12;
const JIFFIES: u32 = 4;

/// The pointer roles Aroot draws: (registry value under `Control Panel\Cursors`, file name).
pub const ROLES: [(&str, &str); 14] = [
    ("Arrow", "arrow.cur"),
    ("Help", "help.cur"),
    ("AppStarting", "working.ani"),
    ("Wait", "busy.ani"),
    ("Crosshair", "cross.cur"),
    ("IBeam", "ibeam.cur"),
    ("No", "no.cur"),
    ("SizeNS", "size-ns.cur"),
    ("SizeWE", "size-we.cur"),
    ("SizeNWSE", "size-nwse.cur"),
    ("SizeNESW", "size-nesw.cur"),
    ("SizeAll", "move.cur"),
    ("UpArrow", "up.cur"),
    ("Hand", "hand.cur"),
];

const BLACK: Rgba = [0.0, 0.0, 0.0, 1.0];
const WHITE: Rgba = [1.0, 1.0, 1.0, 1.0];
/// The white outline around black shapes, in grid units.
const OUTLINE: f32 = 1.35;

/// One drawn pointer image and its hot spot in pixels.
pub struct Shot {
    pub img: Img,
    pub hot: (u16, u16),
}

/// A shape on the 32-unit grid: distance in grid units at a grid point.
type Shape<'a> = dyn Fn(P) -> f32 + 'a;

/// Draw a shape at `size` px: the grid scaled by size/32, distances turned into pixels.
fn at<'a>(size: usize, shape: &'a Shape<'a>) -> impl Fn(P) -> f32 + 'a {
    let k = size as f32 / 32.0;
    move |p: P| shape(P(p.0 / k, p.1 / k)) * k
}

/// The classic arrow, tip at (6, 4).
fn arrow_body(p: P) -> f32 {
    const V: [P; 7] = [P(6.0, 4.0), P(6.0, 22.6), P(10.4, 18.6), P(13.4, 25.5), P(16.4, 24.2), P(13.5, 17.5), P(19.2, 17.5)];
    polygon(p, &V) - 0.25
}

/// A black shape with the white outline and the soft shadow under both.
fn black_outlined(img: &mut Img, size: usize, body: &Shape<'_>) {
    let k = size as f32 / 32.0;
    let outer = move |p: P| body(p) - OUTLINE;
    img.shadow(at(size, &outer), 1.1 * k, 0.9 * k, 0.42);
    img.fill(at(size, &outer), WHITE);
    img.fill(at(size, body), BLACK);
}

fn arrow(size: usize) -> Img {
    let mut img = Img::new(size, size);
    black_outlined(&mut img, size, &arrow_body);
    img
}

/// A round badge at the arrow's lower right (help, not-allowed, working): white rim, `fill`
/// inside, then `mark` (in white) on top.
fn badge(img: &mut Img, size: usize, fill: Rgba, mark: &Shape<'_>) {
    let c = P(22.6, 23.4);
    let disc = move |p: P| circle(p, c, 5.4);
    let rim = move |p: P| circle(p, c, 5.4 + 1.1);
    let k = size as f32 / 32.0;
    img.shadow(at(size, &rim), 1.0 * k, 0.8 * k, 0.35);
    img.fill(at(size, &rim), WHITE);
    img.fill(at(size, &disc), fill);
    img.fill(at(size, mark), WHITE);
}

fn help(size: usize) -> Img {
    let mut img = arrow(size);
    let pi = std::f32::consts::PI;
    let mark = move |p: P| {
        let hook = arc(p, P(22.6, 21.9), 2.0, pi * 1.02, pi * 2.35, 1.35);
        let stem = capsule(p, P(22.6, 24.0), P(22.6, 24.5), 0.68);
        let dot = circle(p, P(22.6, 26.7), 0.85);
        hook.min(stem).min(dot)
    };
    badge(&mut img, size, [0.0, 0.48, 1.0, 1.0], &mark);
    img
}

fn not_allowed(size: usize) -> Img {
    let mut img = arrow(size);
    let mark = move |p: P| {
        let ring = (circle(p, P(22.6, 23.4), 3.1)).abs() - 0.6;
        let slash = capsule(p, P(20.5, 21.3), P(24.7, 25.5), 0.6);
        ring.min(slash)
    };
    badge(&mut img, size, [0.94, 0.23, 0.2, 1.0], &mark);
    img
}

/// The working ring: a hollow ring whose colours run round it (blue, violet, pink, orange,
/// teal), turned by `phase` (0..1) for the animation frames.
fn ring_colour(p: P, c: P, phase: f32) -> Rgba {
    const STOPS: [[f32; 3]; 6] = [[0.16, 0.48, 1.0], [0.52, 0.33, 0.98], [0.96, 0.33, 0.62], [1.0, 0.6, 0.2], [0.18, 0.78, 0.74], [0.16, 0.48, 1.0]];
    let a = (p.1 - c.1).atan2(p.0 - c.0) / std::f32::consts::TAU + 0.5 + phase;
    let t = a.rem_euclid(1.0) * 5.0;
    let i = (t.floor() as usize).min(4);
    let f = t - i as f32;
    let f = f * f * (3.0 - 2.0 * f);
    let m = |k: usize| STOPS[i][k] + (STOPS[i + 1][k] - STOPS[i][k]) * f;
    [m(0), m(1), m(2), 1.0]
}

fn ring(img: &mut Img, size: usize, c: P, r: f32, width: f32, phase: f32) {
    let k = size as f32 / 32.0;
    let band = move |p: P| (circle(p, c, r)).abs() - width / 2.0;
    let rim = move |p: P| (circle(p, c, r)).abs() - width / 2.0 - 1.1;
    img.shadow(at(size, &rim), 1.1 * k, 0.9 * k, 0.4);
    img.fill(at(size, &rim), WHITE);
    let cp = P(c.0 * k, c.1 * k);
    img.fill_with(at(size, &band), |p| ring_colour(p, cp, phase));
    // A soft highlight along the top of the ring.
    let shine = move |p: P| band(p).max(p.1 - (c.1 - r * 0.15));
    img.fill(at(size, &shine), [1.0, 1.0, 1.0, 0.18]);
}

fn busy(size: usize, phase: f32) -> Img {
    let mut img = Img::new(size, size);
    ring(&mut img, size, P(16.0, 16.0), 7.6, 4.4, phase);
    img
}

fn working(size: usize, phase: f32) -> Img {
    let mut img = arrow(size);
    ring(&mut img, size, P(22.8, 23.6), 4.0, 2.6, phase);
    img
}

fn ibeam(size: usize) -> Img {
    let mut img = Img::new(size, size);
    let body = |p: P| {
        let stem = capsule(p, P(16.0, 8.4), P(16.0, 23.6), 0.62);
        let bar = capsule(p, P(14.4, 16.0), P(17.6, 16.0), 0.5);
        // Curled serifs: each end splits into two short arms that bend outwards.
        let mut d = stem.min(bar);
        for (y, dir) in [(8.4f32, -1.0f32), (23.6, 1.0)] {
            for side in [-1.0f32, 1.0] {
                let a = capsule(p, P(16.0, y), P(16.0 + side * 1.4, y + dir * 1.05), 0.55);
                let b = capsule(p, P(16.0 + side * 1.4, y + dir * 1.05), P(16.0 + side * 3.1, y + dir * 1.35), 0.55);
                d = d.min(a).min(b);
            }
        }
        d
    };
    black_outlined(&mut img, size, &body);
    img
}

fn crosshair(size: usize) -> Img {
    let mut img = Img::new(size, size);
    let body = |p: P| {
        let r = 0.5;
        let a = capsule(p, P(16.0, 4.5), P(16.0, 12.8), r);
        let b = capsule(p, P(16.0, 19.2), P(16.0, 27.5), r);
        let c = capsule(p, P(4.5, 16.0), P(12.8, 16.0), r);
        let d = capsule(p, P(19.2, 16.0), P(27.5, 16.0), r);
        a.min(b).min(c).min(d).min(circle(p, P(16.0, 16.0), 0.8))
    };
    black_outlined(&mut img, size, &body);
    img
}

/// A two-headed arrow along the vertical through the centre, turned by `deg`.
fn double_arrow(size: usize, deg: f32) -> Img {
    let mut img = Img::new(size, size);
    let body = move |p: P| {
        let q = rotate(p, P(16.0, 16.0), -deg);
        let shaft = capsule(q, P(16.0, 9.0), P(16.0, 23.0), 0.95);
        let up = polygon(q, &[P(16.0, 4.6), P(21.0, 10.6), P(11.0, 10.6)]) - 0.35;
        let down = polygon(q, &[P(16.0, 27.4), P(11.0, 21.4), P(21.0, 21.4)]) - 0.35;
        shaft.min(up).min(down)
    };
    black_outlined(&mut img, size, &body);
    img
}

fn move_all(size: usize) -> Img {
    let mut img = Img::new(size, size);
    let body = |p: P| {
        let mut d = capsule(p, P(16.0, 8.0), P(16.0, 24.0), 0.95).min(capsule(p, P(8.0, 16.0), P(24.0, 16.0), 0.95));
        for deg in [0.0f32, 90.0, 180.0, 270.0] {
            let q = rotate(p, P(16.0, 16.0), -deg);
            d = d.min(polygon(q, &[P(16.0, 3.6), P(20.4, 8.8), P(11.6, 8.8)]) - 0.35);
        }
        d
    };
    black_outlined(&mut img, size, &body);
    img
}

fn up_arrow(size: usize) -> Img {
    let mut img = Img::new(size, size);
    let body = |p: P| {
        let shaft = capsule(p, P(16.0, 9.0), P(16.0, 27.0), 0.95);
        let head = polygon(p, &[P(16.0, 4.0), P(21.4, 10.6), P(10.6, 10.6)]) - 0.35;
        shaft.min(head)
    };
    black_outlined(&mut img, size, &body);
    img
}

/// The pointing hand: white with a black outline (as on macOS), index finger up, tip at (13, 4.6).
fn hand(size: usize) -> Img {
    let mut img = Img::new(size, size);
    let k = size as f32 / 32.0;
    let body = |p: P| {
        let index = capsule(p, P(13.0, 6.6), P(13.0, 17.0), 1.95);
        let middle = capsule(p, P(16.85, 13.4), P(16.85, 18.0), 1.85);
        let ring = capsule(p, P(20.5, 14.6), P(20.5, 18.6), 1.75);
        let little = capsule(p, P(23.75, 16.6), P(23.75, 20.4), 1.55);
        let palm = round_box(p, P(17.6, 21.2), P(6.6, 4.7), 3.6);
        let thumb = capsule(p, P(8.4, 17.2), P(12.4, 22.6), 1.95);
        let heel = round_box(p, P(17.4, 26.0), P(4.8, 2.4), 1.6);
        index.min(middle).min(ring).min(little).min(palm).min(thumb).min(heel)
    };
    let outer = move |p: P| body(p) - 1.15;
    img.shadow(at(size, &outer), 1.1 * k, 0.9 * k, 0.42);
    img.fill(at(size, &outer), BLACK);
    img.fill(at(size, &body), WHITE);
    // Lines between the folded fingers.
    let creases = |p: P| {
        let a = capsule(p, P(15.0, 15.8), P(15.0, 19.4), 0.32);
        let b = capsule(p, P(18.7, 16.6), P(18.7, 19.8), 0.32);
        let c = capsule(p, P(22.2, 18.2), P(22.2, 20.8), 0.32);
        a.min(b).min(c)
    };
    img.fill(at(size, &creases), BLACK);
    img
}

/// Pixels of a grid point (hot spots).
fn hot(size: usize, x: f32, y: f32) -> (u16, u16) {
    let k = size as f32 / 32.0;
    (((x * k).round() as usize).min(size - 1) as u16, ((y * k).round() as usize).min(size - 1) as u16)
}

/// One pointer role at one size (`frame` for the animated ones).
pub fn draw(role: &str, size: usize, frame: usize) -> Shot {
    let phase = frame as f32 / FRAMES as f32;
    let tip = hot(size, 6.0, 4.0);
    let mid = hot(size, 16.0, 16.0);
    let (img, hot) = match role {
        "Arrow" => (arrow(size), tip),
        "Help" => (help(size), tip),
        "AppStarting" => (working(size, phase), tip),
        "Wait" => (busy(size, phase), mid),
        "Crosshair" => (crosshair(size), mid),
        "IBeam" => (ibeam(size), mid),
        "No" => (not_allowed(size), tip),
        "SizeNS" => (double_arrow(size, 0.0), mid),
        "SizeWE" => (double_arrow(size, 90.0), mid),
        "SizeNWSE" => (double_arrow(size, -45.0), mid),
        "SizeNESW" => (double_arrow(size, 45.0), mid),
        "SizeAll" => (move_all(size), mid),
        "UpArrow" => (up_arrow(size), hot(size, 16.0, 4.0)),
        _ => (hand(size), hot(size, 13.0, 4.6)),
    };
    Shot { img, hot }
}

pub fn animated(role: &str) -> bool {
    matches!(role, "AppStarting" | "Wait")
}

// ---------------------------------------------------------------- file formats

fn u16le(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn u32le(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// One image as an icon resource: BITMAPINFOHEADER (height doubled for the mask), 32-bit
/// straight-alpha BGRA rows bottom-up, then the 1-bit AND mask (1 = transparent).
fn dib(s: &Shot) -> Vec<u8> {
    let (w, h) = (s.img.w, s.img.h);
    let px = s.img.bgra();
    let mask_row = w.div_ceil(32) * 4;
    let mut v = Vec::with_capacity(40 + w * h * 4 + mask_row * h);
    u32le(&mut v, 40);
    u32le(&mut v, w as u32);
    u32le(&mut v, (h * 2) as u32);
    u16le(&mut v, 1);
    u16le(&mut v, 32);
    u32le(&mut v, 0);
    u32le(&mut v, (w * h * 4 + mask_row * h) as u32);
    for _ in 0..4 {
        u32le(&mut v, 0);
    }
    for y in (0..h).rev() {
        v.extend_from_slice(&px[y * w * 4..(y + 1) * w * 4]);
    }
    for y in (0..h).rev() {
        let mut row = vec![0u8; mask_row];
        for x in 0..w {
            if px[(y * w + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        v.extend_from_slice(&row);
    }
    v
}

/// A `.cur` file holding every image (ICONDIR type 2; the entry's planes / bit count fields
/// hold the hot spot).
pub fn cur_file(shots: &[Shot]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = shots.iter().map(dib).collect();
    let mut v = Vec::new();
    u16le(&mut v, 0);
    u16le(&mut v, 2);
    u16le(&mut v, shots.len() as u16);
    let mut offset = 6 + 16 * shots.len();
    for (s, img) in shots.iter().zip(&images) {
        v.push(if s.img.w >= 256 { 0 } else { s.img.w as u8 });
        v.push(if s.img.h >= 256 { 0 } else { s.img.h as u8 });
        v.push(0);
        v.push(0);
        u16le(&mut v, s.hot.0);
        u16le(&mut v, s.hot.1);
        u32le(&mut v, img.len() as u32);
        u32le(&mut v, offset as u32);
        offset += img.len();
    }
    for img in images {
        v.extend_from_slice(&img);
    }
    v
}

fn chunk(v: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
    v.extend_from_slice(id);
    u32le(v, data.len() as u32);
    v.extend_from_slice(data);
    if data.len() % 2 == 1 {
        v.push(0);
    }
}

/// An animated `.ani` file: RIFF "ACON" with an `anih` header and one `.cur` per frame.
pub fn ani_file(frames: &[Vec<u8>]) -> Vec<u8> {
    let mut anih = Vec::new();
    u32le(&mut anih, 36);
    u32le(&mut anih, frames.len() as u32); // frames
    u32le(&mut anih, frames.len() as u32); // steps
    u32le(&mut anih, 0); // width and height: taken from the frames
    u32le(&mut anih, 0);
    u32le(&mut anih, 32); // bit count and planes, as Windows' own files
    u32le(&mut anih, 1);
    u32le(&mut anih, JIFFIES);
    u32le(&mut anih, 1); // AF_ICON: frames are icon resources
    let mut list = b"fram".to_vec();
    for f in frames {
        chunk(&mut list, b"icon", f);
    }
    let mut body = b"ACON".to_vec();
    chunk(&mut body, b"anih", &anih);
    chunk(&mut body, b"LIST", &list);
    let mut v = Vec::new();
    chunk(&mut v, b"RIFF", &body);
    v
}

/// The file for one role at every size (`.ani` with `FRAMES` frames for the animated ones).
pub fn file_for(role: &str) -> Vec<u8> {
    if animated(role) {
        let frames: Vec<Vec<u8>> = (0..FRAMES).map(|f| cur_file(&ANI_SIZES.iter().map(|&s| draw(role, s, f)).collect::<Vec<_>>())).collect();
        ani_file(&frames)
    } else {
        cur_file(&SIZES.iter().map(|&s| draw(role, s, 0)).collect::<Vec<_>>())
    }
}

/// Write every pointer into `dir`. Returns (registry value, full path) per role.
pub fn write_all(dir: &std::path::Path) -> std::io::Result<Vec<(&'static str, std::path::PathBuf)>> {
    std::fs::create_dir_all(dir)?;
    let mut out = Vec::new();
    for (role, file) in ROLES {
        let path = dir.join(file);
        std::fs::write(&path, file_for(role))?;
        out.push((role, path));
    }
    Ok(out)
}

/// A preview sheet for `--look-render`: every role at `size` px in a row, on a light and a
/// dark strip with a checker, the hot spot marked in red (premultiplied BGRA u32, w, h).
#[cfg(aroot_dev)]
pub fn sheet(size: usize) -> (Vec<u32>, usize, usize) {
    let pad = size / 2;
    let cell = size + pad;
    let n = ROLES.len();
    let (w, h) = (pad + n * cell, pad + 2 * cell);
    let mut px = vec![0u32; w * h];
    for y in 0..h {
        for x in 0..w {
            let dark_row = y >= pad / 2 + cell;
            let check = ((x / 8) + (y / 8)) % 2 == 0;
            let v: u32 = match (dark_row, check) {
                (false, true) => 0xF2,
                (false, false) => 0xE4,
                (true, true) => 0x2C,
                (true, false) => 0x22,
            };
            px[y * w + x] = 0xFF00_0000 | v << 16 | v << 8 | v;
        }
    }
    for (i, (role, _)) in ROLES.iter().enumerate() {
        let s = draw(role, size, 2);
        for row in 0..2 {
            let (ox, oy) = (pad + i * cell, pad + row * cell);
            for y in 0..size {
                for x in 0..size {
                    let p = s.img.px[y * size + x];
                    let d = &mut px[(oy + y) * w + ox + x];
                    let ch = |sh: u32| ((*d >> sh) & 0xFF) as f32 / 255.0;
                    let mix = |c: f32, under: f32| ((c + under * (1.0 - p[3])) * 255.0).round().clamp(0.0, 255.0) as u32;
                    *d = 0xFF00_0000 | mix(p[0], ch(16)) << 16 | mix(p[1], ch(8)) << 8 | mix(p[2], ch(0));
                }
            }
            px[(oy + s.hot.1 as usize) * w + ox + s.hot.0 as usize] = 0xFFFF_0000;
        }
    }
    (px, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cur_file_has_every_size_and_its_hot_spot() {
        let f = file_for("Arrow");
        assert_eq!(&f[0..6], &[0, 0, 2, 0, SIZES.len() as u8, 0]);
        // First entry: 32 x 32, hot spot at the tip (6, 4).
        assert_eq!((f[6], f[7]), (32, 32));
        assert_eq!(u16::from_le_bytes([f[10], f[11]]), 6);
        assert_eq!(u16::from_le_bytes([f[12], f[13]]), 4);
        let size = u32::from_le_bytes([f[14], f[15], f[16], f[17]]) as usize;
        let off = u32::from_le_bytes([f[18], f[19], f[20], f[21]]) as usize;
        assert_eq!(size, 40 + 32 * 32 * 4 + 4 * 32);
        assert_eq!(u32::from_le_bytes([f[off + 8], f[off + 9], f[off + 10], f[off + 11]]), 64);
    }

    #[test]
    fn ani_file_is_riff_acon_with_all_frames() {
        let f = file_for("Wait");
        assert_eq!(&f[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes([f[4], f[5], f[6], f[7]]) as usize, f.len() - 8);
        assert_eq!(&f[8..12], b"ACON");
        assert_eq!(&f[12..16], b"anih");
        assert_eq!(u32::from_le_bytes([f[24], f[25], f[26], f[27]]) as usize, FRAMES);
        assert_eq!(f.windows(4).filter(|w| w == b"icon").count(), FRAMES);
    }

    #[test]
    fn the_arrow_tip_is_black_inside_a_white_outline() {
        let s = draw("Arrow", 64, 0);
        let px = |x: usize, y: usize| s.img.px[y * 64 + x];
        // Just inside the tip: black, opaque. Left of the left edge: white outline.
        let inside = px(14, 16);
        assert!(inside[3] > 0.99 && inside[0] < 0.05, "{inside:?}");
        let rim = px(10, 20);
        assert!(rim[3] > 0.9 && rim[0] > 0.9, "{rim:?}");
        // Far corner: empty.
        assert_eq!(px(63, 0)[3], 0.0);
    }
}
