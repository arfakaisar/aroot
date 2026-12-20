//! Reading back what a glass samples without waiting for the GPU. One coarse mip level of the
//! region copy (at most `PRINT_TEXELS` texels, a few KB) goes into a staging texture; it is mapped
//! with "do not wait" when the next frame or a one-shot timer comes by. Two per glass, so a reading
//! can be under way while the next one is asked for.
//!
//! A reading gives a fingerprint (did what the glass shows change at all, for frames where
//! Windows reports the whole monitor as changed: `Track`) and the mean luma behind the glass
//! (`tone`).

use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;

use super::{fnv_bytes, some, FORMAT};

/// Look for a finished reading after this long (it is also looked for on every frame).
pub(super) const READ_WAIT: Duration = Duration::from_millis(10);
/// A reading that takes longer than this never comes (the device hangs): given up.
const GIVE_UP: Duration = Duration::from_secs(1);

/// The texels read: mip `level` of the copy, `area` of it (texels), and the part of that area
/// under the glass itself (for the luma).
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Spot {
    pub level: u32,
    pub area: RECT,
    pub glass: RECT,
}

/// `need` and `glass` (px in a `cw` x `ch` copy) as texels of mip `level`: every texel they
/// touch, at least one.
pub(super) fn spot(level: u32, cw: u32, ch: u32, need: RECT, glass: RECT) -> Spot {
    let (tw, th) = ((cw >> level).max(1) as i32, (ch >> level).max(1) as i32);
    let t = |r: RECT| {
        let (l, t) = ((r.left >> level).clamp(0, tw - 1), (r.top >> level).clamp(0, th - 1));
        let up = |v: i32| (v + (1 << level) - 1) >> level;
        RECT { left: l, top: t, right: up(r.right).clamp(l + 1, tw), bottom: up(r.bottom).clamp(t + 1, th) }
    };
    let (area, g) = (t(need), t(glass));
    let l = g.left.clamp(area.left, area.right - 1);
    let top = g.top.clamp(area.top, area.bottom - 1);
    Spot { level, area, glass: RECT { left: l, top, right: g.right.clamp(l + 1, area.right), bottom: g.bottom.clamp(top + 1, area.bottom) } }
}

/// Where a reading was taken: equal fingerprints count only for the same place.
pub(super) type Place = (i32, i32, u32, u32, i32, i32, i32, i32);

/// What is known about a reading when it is asked for.
#[derive(Clone, Copy)]
pub(super) struct Ask {
    /// The captured frame it reads.
    pub seq: u64,
    /// `Track::epoch` then.
    pub epoch: u32,
    /// The glass was not rendered from that frame: it waits for this answer.
    pub waits: bool,
    /// The copy's origin and size (monitor px).
    pub copy: (i32, i32, u32, u32),
}

pub(super) struct Reading {
    pub ask: Ask,
    pub place: Place,
    pub hash: u64,
    /// Mean encoded luma (Rec.709) behind the glass, 0..1.
    pub luma: f32,
}

struct Slot {
    tex: ID3D11Texture2D,
    w: u32,
    h: u32,
    job: Option<(Ask, Spot, Instant)>,
}

/// One glass's readbacks.
#[derive(Default)]
pub(super) struct Probe {
    slots: Vec<Slot>,
    /// Both were under way when a reading was wanted: ask again when one is back.
    pub again: bool,
}

impl Probe {
    pub fn free(&self) -> bool {
        self.slots.len() < 2 || self.slots.iter().any(|s| s.job.is_none())
    }

    pub fn busy(&self) -> bool {
        self.slots.iter().any(|s| s.job.is_some())
    }

    /// Copy `spot` of `src` out (queued on the GPU, nothing waits). false = both are under way.
    pub unsafe fn ask(&mut self, dev: &ID3D11Device, ctx: &ID3D11DeviceContext, src: &ID3D11Texture2D, spot: Spot, ask: Ask) -> Result<bool> {
        let (w, h) = ((spot.area.right - spot.area.left) as u32, (spot.area.bottom - spot.area.top) as u32);
        let free = self.slots.iter().position(|s| s.job.is_none());
        let k = match free {
            Some(k) if self.slots[k].w >= w && self.slots[k].h >= h => k,
            None if self.slots.len() >= 2 => return Ok(false),
            _ => {
                let (w, h) = free.map_or((w, h), |k| (self.slots[k].w.max(w), self.slots[k].h.max(h)));
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: FORMAT,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut t = None;
                dev.CreateTexture2D(&desc, None, Some(&mut t))?;
                let slot = Slot { tex: some(t)?, w, h, job: None };
                match free {
                    Some(k) => {
                        self.slots[k] = slot;
                        k
                    }
                    None => {
                        self.slots.push(slot);
                        self.slots.len() - 1
                    }
                }
            }
        };
        let a = spot.area;
        let bx = D3D11_BOX { left: a.left as u32, top: a.top as u32, front: 0, right: a.right as u32, bottom: a.bottom as u32, back: 1 };
        ctx.CopySubresourceRegion(&self.slots[k].tex, 0, 0, 0, 0, src, spot.level, Some(&bx));
        self.slots[k].job = Some((ask, spot, Instant::now()));
        Ok(true)
    }

    /// The readings that are done, oldest first. An error is the device's (lost).
    pub unsafe fn collect(&mut self, ctx: &ID3D11DeviceContext) -> Result<Vec<Reading>> {
        let mut out = Vec::new();
        let mut order: Vec<usize> = (0..self.slots.len()).filter(|k| self.slots[*k].job.is_some()).collect();
        order.sort_by_key(|k| self.slots[*k].job.as_ref().map(|j| j.2));
        for k in order {
            let s = &mut self.slots[k];
            let Some((ask, spot, at)) = s.job else { continue };
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            match ctx.Map(&s.tex, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut m)) {
                Ok(()) => {
                    let a = spot.area;
                    let (w, h) = ((a.right - a.left) as usize, (a.bottom - a.top) as usize);
                    let rows = |y: usize| std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), w * 4);
                    let g = RECT { left: spot.glass.left - a.left, top: spot.glass.top - a.top, right: spot.glass.right - a.left, bottom: spot.glass.bottom - a.top };
                    let (hash, luma) = digest((0..h).map(rows), g);
                    ctx.Unmap(&s.tex, 0);
                    s.job = None;
                    let (ox, oy, cw, ch) = ask.copy;
                    out.push(Reading { ask, place: (ox, oy, cw, ch, a.left, a.top, a.right, a.bottom), hash, luma });
                }
                // The older one isn't done, so the newer one isn't either.
                Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => {
                    if at.elapsed() < GIVE_UP {
                        // Make sure the copy is on its way.
                        ctx.Flush();
                        break;
                    }
                    s.job = None;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }
}

/// Fingerprint of all rows (BGRA), and the mean luma of the `glass` part of them.
fn digest<'a>(rows: impl Iterator<Item = &'a [u8]>, glass: RECT) -> (u64, f32) {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    let (mut sum, mut n) = (0.0f64, 0u32);
    for (y, row) in rows.enumerate() {
        hash = fnv_bytes(hash, row);
        if (glass.top..glass.bottom).contains(&(y as i32)) {
            for p in row[glass.left as usize * 4..glass.right as usize * 4].as_chunks::<4>().0 {
                sum += 0.0722 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.2126 * p[2] as f64;
                n += 1;
            }
        }
    }
    (hash, (sum / n.max(1) as f64 / 255.0) as f32)
}

/// Unchanged readings in a row before a glass stops rendering on full-monitor dirty frames.
const QUIET: u32 = 3;

/// What lies under one glass, for frames where Windows reports (nearly) the whole monitor as
/// changed every time (an app that repaints everything): those say nothing about this glass.
/// While its content really changes it renders every such frame at once, with a reading on the
/// side; once `QUIET` readings are equal it renders no more and only reads, and the first reading
/// that differs renders it again (one frame late, instead of a stall on every frame).
#[derive(Default)]
pub(super) struct Track {
    /// Place and fingerprint of what the glass shows.
    last: Option<(Place, u64)>,
    same: u32,
    /// Bumped when the glass shows something no reading belongs to: older ones don't count.
    pub epoch: u32,
}

impl Track {
    /// Rendered (or moved) without a reading: nothing is known about what it shows.
    pub fn reset(&mut self) {
        self.last = None;
        self.same = 0;
        self.epoch = self.epoch.wrapping_add(1);
    }

    pub fn quiet(&self) -> bool {
        self.same >= QUIET
    }

    /// A reading is back: true = what it read is not what the last one read.
    pub fn read(&mut self, r: &Reading) -> bool {
        if r.ask.epoch != self.epoch {
            return false;
        }
        let new = Some((r.place, r.hash));
        if new == self.last {
            self.same = self.same.saturating_add(1);
            return false;
        }
        self.last = new;
        self.same = 0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn spot_covers_what_the_glass_samples() {
        let s = spot(4, 1792, 256, r(10, 5, 1700, 200), r(50, 40, 1660, 160));
        assert_eq!(s.area, r(0, 0, 107, 13), "partial squares count");
        assert_eq!(s.glass, r(3, 2, 104, 10));
        // Never empty, never outside the level (an odd size rounds down).
        let s = spot(4, 100, 30, r(90, 20, 100, 30), r(98, 28, 100, 30));
        assert!(s.area.right <= 6 && s.area.bottom <= 1 && s.area.right > s.area.left && s.area.bottom > s.area.top);
        assert!(s.glass.right > s.glass.left && s.glass.left >= s.area.left && s.glass.bottom <= s.area.bottom);
    }

    #[test]
    fn digest_reads_the_glass_part() {
        let white = [255u8; 16];
        let black = [0u8; 16];
        let rows: [&[u8]; 3] = [&black, &white, &black];
        let (h, l) = digest(rows.into_iter(), r(0, 1, 4, 2));
        assert!((l - 1.0).abs() < 1e-5);
        let (h2, l2) = digest(rows.into_iter(), r(0, 0, 4, 2));
        assert!((l2 - 0.5).abs() < 1e-5 && h == h2, "the fingerprint covers every row");
        assert_ne!(digest([&black[..], &black, &black].into_iter(), r(0, 0, 4, 1)).0, h);
    }

    fn reading(w: &Track, hash: u64) -> Reading {
        Reading { ask: Ask { seq: 1, epoch: w.epoch, waits: false, copy: (0, 0, 64, 64) }, place: (0, 0, 64, 64, 0, 0, 4, 4), hash, luma: 0.5 }
    }

    #[test]
    fn watch_goes_quiet_and_wakes() {
        let mut w = Track::default();
        assert!(w.read(&reading(&w, 7)), "the first one is news");
        for _ in 0..QUIET {
            assert!(!w.quiet());
            assert!(!w.read(&reading(&w, 7)));
        }
        assert!(w.quiet());
        assert!(w.read(&reading(&w, 8)), "changed");
        assert!(!w.quiet(), "live again at once");
        // Same content somewhere else is not the same picture.
        let mut moved = reading(&w, 8);
        moved.place.0 = 5;
        assert!(w.read(&moved));
        // A reading from before the glass was drawn without one says nothing about it.
        let old = reading(&w, 8);
        w.reset();
        assert!(!w.read(&old) && !w.quiet());
        assert!(w.read(&reading(&w, 8)));
    }

    /// The whole way on the software renderer: a texture, its mips, the reading and its luma.
    #[test]
    fn reads_back_without_waiting() {
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            if D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)).is_err() {
                return;
            }
            let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
            let t = super::super::texture(&dev, 64, 64, 4).unwrap();
            let px: Vec<u8> = (0..64 * 64).flat_map(|i| if i % 64 < 32 { [0u8, 0, 0, 255] } else { [255; 4] }).collect();
            ctx.UpdateSubresource(&t.tex, 0, None, px.as_ptr() as *const _, 64 * 4, 0);
            ctx.GenerateMips(&t.srv);
            let mut p = Probe::default();
            let ask = Ask { seq: 1, epoch: 0, waits: true, copy: (0, 0, 64, 64) };
            let s = spot(3, 64, 64, r(0, 0, 64, 64), r(32, 0, 64, 64));
            assert!(p.ask(&dev, &ctx, &t.tex, s, ask).unwrap() && p.free());
            assert!(p.ask(&dev, &ctx, &t.tex, s, ask).unwrap());
            assert!(!p.free() && !p.ask(&dev, &ctx, &t.tex, s, ask).unwrap(), "two at most");
            ctx.Flush();
            let mut got = Vec::new();
            let t0 = Instant::now();
            while p.busy() && t0.elapsed() < GIVE_UP {
                got.extend(p.collect(&ctx).unwrap());
                std::thread::yield_now();
            }
            assert_eq!(got.len(), 2);
            assert!(got[0].hash == got[1].hash && (got[0].luma - 1.0).abs() < 0.01, "{}", got[0].luma);
        }
    }
}
