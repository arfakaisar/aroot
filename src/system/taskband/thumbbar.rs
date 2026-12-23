//! Thumbnail toolbars (ADR-047): the buttons an app puts under its taskbar thumbnail (previous,
//! play, next; mute in a call), read from the blocks `ITaskbarList3::ThumbBar*` sends.
//!
//! The blocks are Windows' own format and not documented (measured on Windows 11;
//! `taskband`'s tests check it against the shell of the PC they run on):
//! - add / update: a count, then per button mask, id, image index, icon handle (32 bit each), the
//!   tooltip (260 UTF-16 units) and the flags: 540 bytes;
//! - images: a size, then what `ImageList_Write` writes: a 28 byte header and a bitmap with the
//!   images four to a row.
//!
//! Anything that doesn't fit exactly that is refused, and the window then has no buttons here:
//! better none than a wrong one. Pure: bytes in, plain data out; icon handles are read by the
//! caller.

use std::sync::Arc;

use crate::ui::icons::Pixels;

/// Most buttons a toolbar can have.
pub const MAX: usize = 7;
const RECORD: usize = 540;
const TIP: usize = 260;

const BITMAP: u32 = 1;
const ICON: u32 = 2;
const TOOLTIP: u32 = 4;
const FLAGS: u32 = 8;

const DISABLED: u32 = 0x1;
const DISMISS: u32 = 0x2;
const NO_BACKGROUND: u32 = 0x4;
const HIDDEN: u32 = 0x8;
const NON_INTERACTIVE: u32 = 0x10;

/// One button as the app described it.
#[derive(Clone, Default)]
pub struct Button {
    /// Its command id (the low word of the click's `WM_COMMAND`).
    pub id: u16,
    pub tip: String,
    pub image: Option<Arc<Pixels>>,
    flags: u32,
}

impl Button {
    /// (Without a picture of its own there is nothing to show.)
    pub fn shown(&self) -> bool {
        self.flags & HIDDEN == 0 && self.image.is_some()
    }

    pub fn enabled(&self) -> bool {
        self.flags & (DISABLED | NON_INTERACTIVE) == 0
    }

    /// An indicator (a status, no button): drawn at full strength, but it takes no click.
    pub fn indicator(&self) -> bool {
        self.flags & (DISABLED | NON_INTERACTIVE) == NON_INTERACTIVE
    }

    /// A click closes the preview.
    pub fn dismisses(&self) -> bool {
        self.flags & DISMISS != 0
    }

    pub fn same(&self, o: &Button) -> bool {
        let image = match (&self.image, &o.image) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || (a.w, a.h) == (b.w, b.h) && a.data == b.data,
            (a, b) => a.is_none() && b.is_none(),
        };
        image && (self.id, self.flags) == (o.id, o.flags) && self.tip == o.tip
    }

    /// Off-screen renders and tests.
    #[cfg(any(test, aroot_dev))]
    pub fn sample(id: u16, tip: &str, image: Pixels, enabled: bool) -> Button {
        Button { id, tip: tip.into(), image: Some(Arc::new(image)), flags: if enabled { 0 } else { DISABLED } }
    }
}

/// A button in a block; None = the call leaves that part as it is.
#[derive(Clone, PartialEq, Debug)]
pub struct Change {
    id: u16,
    bitmap: Option<u32>,
    icon: Option<u32>,
    tip: Option<String>,
    flags: Option<u32>,
}

impl Change {
    /// The icon it brings (a handle, good only while the app's call lasts).
    pub fn icon(&self) -> Option<u32> {
        self.icon.filter(|h| *h != 0)
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The buttons in an add or update block; None = not the layout we know.
pub fn parse(block: &[u8]) -> Option<Vec<Change>> {
    let n = u32_at(block, 0)? as usize;
    if !(1..=MAX).contains(&n) {
        return None;
    }
    let mut out: Vec<Change> = Vec::with_capacity(n);
    for r in block.get(4..4 + n * RECORD)?.as_chunks::<RECORD>().0 {
        let (mask, id, bitmap, icon) = (u32_at(r, 0)?, u32_at(r, 4)?, u32_at(r, 8)?, u32_at(r, 12)?);
        let flags = u32_at(r, 16 + TIP * 2)?;
        if mask & !(BITMAP | ICON | TOOLTIP | FLAGS) != 0 || (mask & FLAGS != 0 && flags & !(DISABLED | DISMISS | NO_BACKGROUND | HIDDEN | NON_INTERACTIVE) != 0) {
            return None;
        }
        // (The id has to fit the click's command.)
        let id = u16::try_from(id).ok()?;
        if out.iter().any(|c| c.id == id) {
            return None;
        }
        let tip = if mask & TOOLTIP != 0 {
            let t: Vec<u16> = r[16..16 + TIP * 2].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            let end = t.iter().position(|c| *c == 0)?;
            Some(String::from_utf16(&t[..end]).ok()?)
        } else {
            None
        };
        out.push(Change { id, bitmap: (mask & BITMAP != 0).then_some(bitmap), icon: (mask & ICON != 0).then_some(icon), tip, flags: (mask & FLAGS != 0).then_some(flags) });
    }
    Some(out)
}

/// The toolbar of one window.
#[derive(Clone, Default)]
pub struct Toolbar {
    buttons: Vec<Button>,
    images: Vec<Arc<Pixels>>,
}

impl Toolbar {
    /// A new set of buttons (`add`), or new states for some of them. `icon` reads an icon handle.
    pub fn apply(&mut self, add: bool, changes: Vec<Change>, mut icon: impl FnMut(u32) -> Option<Pixels>) {
        if add {
            self.buttons.clear();
        }
        for c in changes {
            let i = match self.buttons.iter().position(|b| b.id == c.id) {
                Some(i) => i,
                None if add => {
                    self.buttons.push(Button { id: c.id, ..Default::default() });
                    self.buttons.len() - 1
                }
                // Added before we listened: nothing to update.
                None => continue,
            };
            let b = &mut self.buttons[i];
            if let Some(k) = c.bitmap {
                b.image = self.images.get(k as usize).cloned();
            }
            // (An icon wins over an image of the list; 0 takes it away.)
            if let Some(h) = c.icon {
                b.image = if h == 0 { None } else { icon(h).map(Arc::new) };
            }
            if let Some(t) = c.tip {
                b.tip = t;
            }
            if let Some(f) = c.flags {
                b.flags = f;
            }
        }
    }

    pub fn set_images(&mut self, images: Vec<Pixels>) {
        self.images = images.into_iter().map(Arc::new).collect();
    }

    pub fn is_empty(&self) -> bool {
        self.buttons.is_empty() && self.images.is_empty()
    }

    pub fn same(&self, o: &Toolbar) -> bool {
        self.buttons.len() == o.buttons.len() && self.buttons.iter().zip(&o.buttons).all(|(a, b)| a.same(b))
    }

    /// The buttons to show, in the app's order.
    pub fn shown(&self) -> Vec<Button> {
        self.buttons.iter().filter(|b| b.shown()).cloned().collect()
    }
}

/// The pictures of an images block: 32-bit image lists only (what an app with an alpha channel
/// makes); None = anything else.
pub fn images(block: &[u8]) -> Option<Vec<Pixels>> {
    let len = u32_at(block, 0)? as usize;
    let b = block.get(4..4usize.checked_add(len)?)?;
    // ILHEAD: "IL", version, used, room, grow, width, height, back colour, flags, overlays.
    if b.get(..4)? != [0x49, 0x4c, 0x01, 0x01] {
        return None;
    }
    let (n, w, h, flags) = (u16_at(b, 4)? as usize, u16_at(b, 10)? as usize, u16_at(b, 12)? as usize, u16_at(b, 18)?);
    const COLOUR: u16 = 0xfe;
    const COLOUR32: u16 = 0x20;
    if !(1..=64).contains(&n) || !(8..=64).contains(&w) || !(8..=64).contains(&h) || flags & COLOUR != COLOUR32 {
        return None;
    }
    // The bitmap file after it.
    let f = b.get(28..)?;
    if f.get(..2)? != b"BM" {
        return None;
    }
    let (start, head, bw, bh) = (u32_at(f, 10)? as usize, u32_at(f, 14)?, u32_at(f, 18)? as usize, u32_at(f, 22)? as usize);
    let (bits, compression) = (u16_at(f, 28)?, u32_at(f, 30)?);
    if head != 40 || bits != 32 || compression != 0 || bw != w * 4 || bh % h != 0 || bh > 64 * 64 || n > bh / h * 4 {
        return None;
    }
    let px = f.get(start..start + bw * bh * 4)?;
    let tile = |k: usize| {
        let (tx, ty) = (k % 4 * w, k / 4 * h);
        let mut data = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            // (The rows are stored bottom-up.)
            let at = ((bh - 1 - (ty + y)) * bw + tx) * 4;
            data.extend_from_slice(&px[at..at + w * 4]);
        }
        // Without alpha there is no shape to draw; colours brighter than their alpha aren't
        // premultiplied.
        let quads = data.as_chunks_mut::<4>().0;
        if quads.iter().all(|p| p[3] == 0) {
            return None;
        }
        if quads.iter().any(|p| p[..3].iter().any(|c| *c > p[3])) {
            for p in quads {
                for c in 0..3 {
                    p[c] = (p[c] as u16 * p[3] as u16 / 255) as u8;
                }
            }
        }
        Some(Pixels { w: w as u32, h: h as u32, data, bbox: (0, 0, w as u32, h as u32), full: false })
    };
    (0..n).map(tile).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(mask: u32, id: u32, bitmap: u32, icon: u32, tip: &str, flags: u32) -> Vec<u8> {
        let mut v: Vec<u8> = [mask, id, bitmap, icon].iter().flat_map(|x| x.to_le_bytes()).collect();
        let mut t: Vec<u16> = tip.encode_utf16().collect();
        t.resize(TIP, 0);
        v.extend(t.iter().flat_map(|c| c.to_le_bytes()));
        v.extend(flags.to_le_bytes());
        v
    }

    /// A block as it comes: the rest of the memory page after it.
    fn block(records: &[Vec<u8>]) -> Vec<u8> {
        let mut v = (records.len() as u32).to_le_bytes().to_vec();
        records.iter().for_each(|r| v.extend(r));
        v.resize(v.len().next_multiple_of(4096), 0);
        v
    }

    fn dot(v: u8) -> Pixels {
        Pixels { w: 1, h: 1, data: vec![v; 4], bbox: (0, 0, 1, 1), full: false }
    }

    #[test]
    fn buttons_are_added_and_updated() {
        let mut t = Toolbar::default();
        t.set_images(vec![dot(1), dot(2)]);
        let add = parse(&block(&[record(BITMAP | TOOLTIP | FLAGS, 1, 1, 0, "Previous", DISMISS), record(ICON | TOOLTIP, 2, 0, 77, "Play", 0), record(TOOLTIP, 3, 0, 0, "No picture", 0)])).unwrap();
        t.apply(true, add, |h| (h == 77).then(|| dot(9)));
        let b = t.shown();
        assert_eq!(b.iter().map(|b| (b.id, b.tip.as_str())).collect::<Vec<_>>(), [(1, "Previous"), (2, "Play")]);
        assert_eq!((b[0].image.as_ref().unwrap().data[0], b[1].image.as_ref().unwrap().data[0]), (2, 9));
        assert!(b[0].dismisses() && b[0].enabled() && !b[1].dismisses());
        let was = t.clone();
        assert!(t.same(&was));
        // Play becomes Pause, Previous is greyed out, an unknown one is ignored.
        let up = parse(&block(&[record(TOOLTIP, 2, 0, 0, "Pause", 0), record(FLAGS, 1, 0, 0, "", DISABLED), record(FLAGS, 9, 0, 0, "", 0)])).unwrap();
        t.apply(false, up, |_| None);
        let b = t.shown();
        assert_eq!((b.len(), b[1].tip.as_str(), b[1].image.is_some(), b[0].enabled()), (2, "Pause", true, false));
        assert!(!t.same(&was));
        // Hidden ones are not shown; a status is no button.
        t.apply(false, parse(&block(&[record(FLAGS, 2, 0, 0, "", HIDDEN), record(FLAGS, 1, 0, 0, "", NON_INTERACTIVE)])).unwrap(), |_| None);
        let b = t.shown();
        assert_eq!(b.len(), 1);
        assert!(b[0].indicator() && !b[0].enabled());
    }

    #[test]
    fn an_unknown_layout_is_refused() {
        let good = record(TOOLTIP | FLAGS, 1, 0, 0, "x", 0);
        assert!(parse(&block(std::slice::from_ref(&good))).is_some());
        // No buttons, too many, cut off, twice the same, unknown bits, an id too big, a tooltip
        // without its end.
        assert!(parse(&[]).is_none() && parse(&[1, 0, 0]).is_none());
        assert!(parse(&block(&[])).is_none());
        assert!(parse(&block(&(1..=8).map(|i| record(FLAGS, i, 0, 0, "", 0)).collect::<Vec<_>>())).is_none());
        assert!(parse(&block(std::slice::from_ref(&good))[..500]).is_none());
        assert!(parse(&block(&[good.clone(), good.clone()])).is_none());
        for bad in [record(0x10, 1, 0, 0, "", 0), record(FLAGS, 1, 0, 0, "", 0x20), record(FLAGS, 0x1_0000, 0, 0, "", 0), record(TOOLTIP, 1, 0, 0, &"x".repeat(TIP), 0)] {
            assert!(parse(&block(&[good.clone(), bad])).is_none());
        }
        // (Flags the call doesn't set may be anything.)
        assert!(parse(&block(&[record(TOOLTIP, 1, 0, 0, "", 0xffff_ffff)])).is_some());
    }

    /// `n` 16 x 16 images, image k filled with the byte k + 1.
    fn list(n: usize) -> Vec<u8> {
        let (w, h) = (16usize, 16usize);
        let (bw, bh) = (w * 4, n.div_ceil(4) * h);
        let mut f: Vec<u8> = b"BM".to_vec();
        f.extend([0u8; 8]);
        f.extend(54u32.to_le_bytes());
        f.extend([40, bw as u32, bh as u32].iter().flat_map(|x| x.to_le_bytes()));
        f.extend([1u8, 0, 32, 0]);
        f.extend([0u8; 24]);
        for y in (0..bh).rev() {
            for x in 0..bw {
                let k = y / h * 4 + x / w;
                f.extend([if k < n { k as u8 + 1 } else { 0 }; 4]);
            }
        }
        let mut b: Vec<u8> = vec![0x49, 0x4c, 1, 1];
        for x in [n as u16, n as u16 + 1, 4, w as u16, h as u16] {
            b.extend(x.to_le_bytes());
        }
        b.extend([0xff; 4]);
        b.extend([0x20, 0]);
        b.extend([0xff; 8]);
        b.extend(f);
        let mut v = (b.len() as u32).to_le_bytes().to_vec();
        v.extend(b);
        v.resize(v.len().next_multiple_of(4096), 0);
        v
    }

    #[test]
    fn images_come_apart() {
        let v = images(&list(6)).unwrap();
        assert_eq!(v.len(), 6);
        for (k, p) in v.iter().enumerate() {
            assert!((p.w, p.h) == (16, 16) && p.data.len() == 1024 && p.data.iter().all(|b| *b == k as u8 + 1), "image {k}");
        }
        // Every byte of the headers matters or is ignored: never a panic, whatever comes.
        let good = list(2);
        for at in 0..90 {
            for v in [0u8, 1, 0x7f, 0xff] {
                let mut b = good.clone();
                b[at] = v;
                let _ = images(&b);
            }
        }
        for cut in [0, 3, 4, 20, 40, 80, 2000] {
            assert!(images(&good[..cut]).is_none(), "{cut}");
        }
        let mut b = good.clone();
        b[4 + 18] = 0x18; // 24-bit
        assert!(images(&b).is_none());
    }
}
