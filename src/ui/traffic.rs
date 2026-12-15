//! Traffic lights (ADR-024): close / minimize / zoom as macOS lights **in place of each
//! eligible window's own caption buttons** (top right), drawn by Aroot on a patch of its own
//! (`traffic_plate.rs`: one owned window per window, each on its own thread). The patch is
//! shaped like the window's corner and coloured like its title bar (sampled from the screen), so
//! it reads as part of the window. Nothing is injected into the other app, no handle to its
//! process is opened and none of its attributes are changed; a click posts `WM_SYSCOMMAND` to
//! that window, the same message its own caption buttons send.
//!
//! This file holds the pure parts (geometry, the window filter, the button scan, the colour
//! pick, the pixels; unit-tested) and the reads every plate uses. Which windows get a plate is
//! decided by `app/traffic_glue.rs` on events that already arrive.

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

// ---------------------------------------------------------------- HIG values (points)

/// Button diameter (HIG: 12 pt circles).
pub const DIAMETER: f32 = 12.0;
/// Centre to centre (12 pt circles, 8 pt apart).
pub const STEP: f32 = 20.0;
/// From the window's visible right edge to the zoom button's right edge (macOS's 12 pt inset,
/// mirrored: the lights sit where Windows' buttons were).
pub const RIGHT: f32 = 12.0;
/// Room around the group (the hover area reaches a little past the circles).
pub const PAD: f32 = 2.0;

/// macOS window-control colours (fill, rim, glyph), RGB.
const CLOSE: (u32, u32, u32) = (0xFF5F57, 0xE0443E, 0x4D0000);
const MINIMIZE: (u32, u32, u32) = (0xFEBC2E, 0xDEA123, 0x995700);
const ZOOM: (u32, u32, u32) = (0x28C840, 0x1AAB29, 0x006500);
/// An inactive window's buttons: grey, light / dark.
const GREY_LIGHT: (u32, u32) = (0xDDDDDD, 0xC8C8C8);
const GREY_DARK: (u32, u32) = (0x4D4D4D, 0x5C5C5C);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Close,
    Minimize,
    Zoom,
}

impl Button {
    pub const ALL: [Button; 3] = [Button::Close, Button::Minimize, Button::Zoom];

    fn colours(self) -> (u32, u32, u32) {
        match self {
            Button::Close => CLOSE,
            Button::Minimize => MINIMIZE,
            Button::Zoom => ZOOM,
        }
    }
}

// ---------------------------------------------------------------- geometry (pure)

/// The overlay in pixels at one scale (1.0 = 96 dpi).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub scale: f32,
    pub w: i32,
    pub h: i32,
    pub pad: i32,
    /// Diameter (px).
    pub d: f32,
    /// Button centres inside the overlay (px), in `Button::ALL` order. The lights sit on the
    /// right where Windows' buttons were, so they read like them from the edge: close outermost
    /// (green, yellow, red from left to right; Arfa's choice 2026-12-13).
    pub cx: [f32; 3],
    pub cy: f32,
}

pub fn layout(scale: f32) -> Layout {
    let s = scale.max(0.5);
    let pad = (PAD * s).round() as i32;
    let d = (DIAMETER * s).round();
    let step = (STEP * s).round();
    let w = 2 * pad + (d + 2.0 * step) as i32;
    let h = 2 * pad + d as i32;
    let r = d / 2.0;
    let c0 = pad as f32 + r;
    Layout { scale: s, w, h, pad, d, cx: [c0 + 2.0 * step, c0 + step, c0], cy: pad as f32 + r }
}

/// The title bar a window has, in screen pixels: its visible frame and the caption's vertical
/// span. `buttons` = `DWMWA_CAPTION_BUTTON_BOUNDS` (relative to the window rect).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Caption {
    pub frame: RECT,
    pub top: i32,
    pub bottom: i32,
    /// The native caption buttons' left edge (screen x), if known.
    pub buttons_left: Option<i32>,
}

/// From the window rect, the DWM frame, the native caption buttons and the fallback caption
/// height (system metrics, used only without the buttons' bounds).
pub fn caption(window: RECT, frame: RECT, buttons: Option<RECT>, fallback_h: i32) -> Option<Caption> {
    if frame.right <= frame.left || frame.bottom <= frame.top {
        return None;
    }
    match buttons.filter(|b| b.bottom > b.top && b.right > b.left) {
        Some(b) => Some(Caption { frame, top: window.top + b.top, bottom: window.top + b.bottom, buttons_left: Some(window.left + b.left) }),
        None if fallback_h > 0 => Some(Caption { frame, top: frame.top, bottom: frame.top + fallback_h, buttons_left: None }),
        None => None,
    }
}

/// The button under (x, y) (overlay px): inside its circle, with half a point of slack.
pub fn hit(l: &Layout, x: f32, y: f32) -> Option<Button> {
    let r = l.d / 2.0 + 0.5 * l.scale;
    Button::ALL.into_iter().enumerate().find(|(i, _)| {
        let (dx, dy) = (x - l.cx[*i], y - l.cy);
        dx * dx + dy * dy <= r * r
    }).map(|(_, b)| b)
}

/// Source-over of premultiplied `s` onto premultiplied `d` (BGRA).
fn over(s: u32, d: u32) -> u32 {
    let a = s >> 24;
    let ch = |sh: u32| {
        let sc = (s >> sh) & 0xFF;
        let dc = (d >> sh) & 0xFF;
        (sc + (dc * (255 - a) + 127) / 255).min(255) << sh
    };
    ch(24) | ch(16) | ch(8) | ch(0)
}

/// Paint `src` (`sw` x `sh`, premultiplied) onto premultiplied `dst` (`dw` wide) at (x, y), clipped.
pub fn blit(dst: &mut [u32], dw: i32, x: i32, y: i32, src: &[u32], sw: i32, sh: i32) {
    let dh = dst.len() as i32 / dw.max(1);
    for j in 0..sh {
        let ty = y + j;
        if ty < 0 || ty >= dh {
            continue;
        }
        for i in 0..sw {
            let tx = x + i;
            if tx < 0 || tx >= dw {
                continue;
            }
            let s = src[(j * sw + i) as usize];
            // The lights' near-clear hover filler (alpha 1) leaves an opaque patch as it is.
            if s >> 24 <= 1 {
                continue;
            }
            let d = &mut dst[(ty * dw + tx) as usize];
            *d = over(s, *d);
        }
    }
}

// ---------------------------------------------------------------- which windows (pure)

/// What decides whether a window gets the lights.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Facts {
    pub visible: bool,
    pub iconic: bool,
    pub cloaked: bool,
    /// One of Aroot's windows.
    pub own: bool,
    /// The shell (desktop, taskbar, Start, flyouts).
    pub shell: bool,
    /// `WS_EX_TOOLWINDOW` (palettes, popups).
    pub tool: bool,
    /// `WS_CHILD` (not top level).
    pub child: bool,
    /// `WS_CAPTION` (both bits).
    pub caption: bool,
    /// `DWMWA_CAPTION_BUTTON_BOUNDS` is non-empty (a custom title bar with caption buttons).
    pub caption_buttons: bool,
    /// Fills its monitor (full screen, borderless or exclusive).
    pub fills_monitor: bool,
    /// A process on the game list (or the list is unknown).
    pub game: bool,
    /// The app draws its own title bar: its client area reaches up into the caption (Windows
    /// Terminal, browsers, WinUI apps). Their title bar holds tabs and icons: no title bar plate,
    /// only the lights over their own caption buttons (`Kind::SelfDrawn`).
    pub custom_title: bool,
    /// A frame of its own (`WS_THICKFRAME` or `WS_CAPTION`): an app window, not a popup.
    pub frame: bool,
}

/// Which plate a window gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A native caption: the macOS title bar plate (lights + centred title) over it.
    Native,
    /// A self-drawn title bar: only the lights, on a small plate over its own caption buttons.
    SelfDrawn,
}

/// Does the client area start inside the caption (a self-drawn title bar)? Screen px.
pub fn draws_own_title(client_top: i32, caption: &Caption) -> bool {
    client_top < caption.bottom - 2
}

/// The plate a window gets (None: none). `selfdrawn` = `traffic_lights_selfdrawn`.
pub fn kind(f: &Facts, selfdrawn: bool) -> Option<Kind> {
    if !f.visible || f.iconic || f.cloaked || f.own || f.shell || f.tool || f.child || f.fills_monitor || f.game {
        return None;
    }
    if f.custom_title {
        return (selfdrawn && f.frame).then_some(Kind::SelfDrawn);
    }
    (f.caption || f.caption_buttons).then_some(Kind::Native)
}


// ---------------------------------------------------------------- pixels (pure)

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    /// The window is the front window (else grey).
    pub active: bool,
    /// The pointer is over the group: colours and glyphs.
    pub hover: bool,
    pub pressed: Option<Button>,
    pub dark: bool,
    /// Buttons the window doesn't offer (no `WS_MINIMIZEBOX` / `WS_MAXIMIZEBOX`): grey, no glyph.
    pub disabled: [bool; 3],
}

fn rgb(c: u32) -> [f32; 3] {
    [((c >> 16) & 0xFF) as f32 / 255.0, ((c >> 8) & 0xFF) as f32 / 255.0, (c & 0xFF) as f32 / 255.0]
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Distance from p to segment a-b.
fn seg_dist(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let len2 = vx * vx + vy * vy;
    let t = if len2 > 0.0 { (((p.0 - a.0) * vx + (p.1 - a.1) * vy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let (dx, dy) = (p.0 - a.0 - t * vx, p.1 - a.1 - t * vy);
    (dx * dx + dy * dy).sqrt()
}

/// Coverage of a filled triangle (any winding) at p, anti-aliased over one pixel.
fn tri_cover(p: (f32, f32), t: [(f32, f32); 3]) -> f32 {
    let area = (t[1].0 - t[0].0) * (t[2].1 - t[0].1) - (t[1].1 - t[0].1) * (t[2].0 - t[0].0);
    let sign = if area < 0.0 { -1.0 } else { 1.0 };
    let mut m = f32::MAX;
    for i in 0..3 {
        let (a, b) = (t[i], t[(i + 1) % 3]);
        let (ex, ey) = (b.0 - a.0, b.1 - a.1);
        let len = (ex * ex + ey * ey).sqrt().max(1e-6);
        let d = sign * (ex * (p.1 - a.1) - ey * (p.0 - a.0)) / len;
        m = m.min(d);
    }
    (m + 0.5).clamp(0.0, 1.0)
}

/// Glyph coverage at (dx, dy) from a button's centre (diameter d).
fn glyph(b: Button, dx: f32, dy: f32, d: f32) -> f32 {
    let stroke = (d * 0.11).max(1.0);
    let line = |a: (f32, f32), z: (f32, f32)| (stroke / 2.0 - seg_dist((dx, dy), a, z) + 0.5).clamp(0.0, 1.0);
    match b {
        Button::Close => {
            let k = d * 0.22;
            line((-k, -k), (k, k)).max(line((-k, k), (k, -k)))
        }
        Button::Minimize => {
            let k = d * 0.28;
            line((-k, 0.0), (k, 0.0))
        }
        Button::Zoom => {
            // Two triangles pointing at opposite corners (macOS's enter-full-screen glyph).
            let (a, s) = (d * 0.25, d * 0.30);
            tri_cover((dx, dy), [(-a, -a), (-a + s, -a), (-a, -a + s)]).max(tri_cover((dx, dy), [(a, a), (a - s, a), (a, a - s)]))
        }
    }
}

/// The overlay's pixels: premultiplied BGRA, `l.w` x `l.h`. The rest of the group's rectangle
/// keeps alpha 1 so the pointer moving between circles stays over the overlay.
pub fn render(l: &Layout, look: Look) -> Vec<u32> {
    let mut px = vec![0x0100_0000u32; (l.w * l.h) as usize];
    let r = l.d / 2.0;
    let rim = (0.5 * l.scale).max(0.75);
    for (i, b) in Button::ALL.into_iter().enumerate() {
        let coloured = (look.active || look.hover) && !look.disabled[i];
        let (fill, edge, ink) = if coloured {
            let (f, e, g) = b.colours();
            (rgb(f), rgb(e), rgb(g))
        } else {
            let (f, e) = if look.dark { GREY_DARK } else { GREY_LIGHT };
            (rgb(f), rgb(e), [0.0; 3])
        };
        let fill = if look.pressed == Some(b) { mix(fill, [0.0; 3], 0.18) } else { fill };
        let x0 = (l.cx[i] - r - 1.0).floor().max(0.0) as i32;
        let x1 = ((l.cx[i] + r + 1.0).ceil() as i32).min(l.w);
        let y0 = (l.cy - r - 1.0).floor().max(0.0) as i32;
        let y1 = ((l.cy + r + 1.0).ceil() as i32).min(l.h);
        for y in y0..y1 {
            for x in x0..x1 {
                let (dx, dy) = (x as f32 + 0.5 - l.cx[i], y as f32 + 0.5 - l.cy);
                let dist = (dx * dx + dy * dy).sqrt();
                let a = (r - dist + 0.5).clamp(0.0, 1.0);
                if a <= 0.0 {
                    continue;
                }
                let mut c = mix(fill, edge, (dist - (r - rim) + 0.5).clamp(0.0, 1.0));
                if look.hover && coloured {
                    c = mix(c, ink, glyph(b, dx, dy, l.d));
                }
                let a8 = (a * 255.0).round() as u32;
                let ch = |v: f32| ((v * a).clamp(0.0, 1.0) * 255.0).round() as u32;
                let old = px[(y * l.w + x) as usize];
                px[(y * l.w + x) as usize] = if a8 <= (old >> 24) { old } else { (a8 << 24) | (ch(c[0]) << 16) | (ch(c[1]) << 8) | ch(c[2]) };
            }
        }
    }
    px
}

// ---------------------------------------------------------------- reads

/// The window's caption in screen px (None: no frame or no title bar to speak of).
pub fn read_caption(h: HWND) -> Option<Caption> {
    unsafe {
        let mut window = RECT::default();
        GetWindowRect(h, &mut window).ok()?;
        let mut frame = window;
        let _ = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut frame as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32);
        let mut b = RECT::default();
        let buttons = DwmGetWindowAttribute(h, DWMWA_CAPTION_BUTTON_BOUNDS, &mut b as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).ok().map(|_| b);
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        let fallback = if style & WS_CAPTION.0 == WS_CAPTION.0 {
            let dpi = GetDpiForWindow(h).max(96);
            GetSystemMetricsForDpi(SM_CYCAPTION, dpi) + GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
        } else {
            0
        };
        caption(window, frame, buttons, fallback)
    }
}

/// The native caption buttons (`DWMWA_CAPTION_BUTTON_BOUNDS`, exact) in screen px.
pub fn button_bounds(h: HWND) -> Option<RECT> {
    unsafe {
        let mut window = RECT::default();
        GetWindowRect(h, &mut window).ok()?;
        let mut b = RECT::default();
        DwmGetWindowAttribute(h, DWMWA_CAPTION_BUTTON_BOUNDS, &mut b as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).ok()?;
        (b.right > b.left && b.bottom > b.top).then(|| RECT { left: window.left + b.left, top: window.top + b.top, right: window.left + b.right, bottom: window.top + b.bottom })
    }
}

/// Ask the window what is at each point (`WM_NCHITTEST`, 50 ms at most, never to a hung
/// window). A failed or timed-out answer counts as not empty.
pub fn probe(h: HWND, pts: &[POINT]) -> Vec<isize> {
    let mut out = Vec::with_capacity(pts.len());
    for p in pts {
        let mut q = *p;
        unsafe {
            // A dpi-unaware window answers in its own (logical) coordinates.
            let _ = PhysicalToLogicalPointForPerMonitorDPI(Some(h), &mut q);
            let lp = ((q.y as i16 as u16 as u32) << 16) | (q.x as i16 as u16 as u32);
            let mut res = 0usize;
            let ok = SendMessageTimeoutW(h, WM_NCHITTEST, WPARAM(0), LPARAM(lp as i32 as isize), SMTO_ABORTIFHUNG | SMTO_BLOCK, 50, Some(&mut res));
            if ok.0 == 0 {
                out.push(-1);
                break;
            }
            out.push(res as isize);
        }
    }
    out
}

/// The deepest visible child of `h` under a screen point (or `h`). Self-drawn title bars often
/// answer `WM_NCHITTEST` from a child (Windows Terminal's drag bar answers HTMINBUTTON / HTMAXBUTTON
/// / HTCLOSE while its top-level window says HTCAPTION everywhere). Window lookups only.
pub fn hit_child(h: HWND, p: POINT) -> HWND {
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    let mut cur = h;
    for _ in 0..4 {
        let mut q = p;
        unsafe {
            if !ScreenToClient(cur, &mut q).as_bool() {
                break;
            }
            let c = ChildWindowFromPointEx(cur, q, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT | CWP_SKIPDISABLED);
            if c.is_invalid() || c == cur {
                break;
            }
            cur = c;
        }
    }
    cur
}

/// At most this many windows get a plate (the top of the z-order first).
pub const MAX_PLATES: usize = 32;

/// What a click on `b` sends to the window (`WM_SYSCOMMAND` wParam).
pub fn command(b: Button, zoomed: bool) -> u32 {
    match b {
        Button::Close => SC_CLOSE,
        Button::Minimize => SC_MINIMIZE,
        Button::Zoom if zoomed => SC_RESTORE,
        Button::Zoom => SC_MAXIMIZE,
    }
}

// ---------------------------------------------------------------- lights only: self-drawn title bars (pure)

/// `WM_NCHITTEST` codes of the caption buttons. Apps that draw their own title bar still answer
/// them over their own buttons (that is how Windows offers Snap Layouts on their maximize button).
pub const HT_MINBUTTON: isize = 8;
pub const HT_MAXBUTTON: isize = 9;
pub const HT_CLOSE: isize = 20;

pub fn is_button_code(c: isize) -> bool {
    c == HT_MINBUTTON || c == HT_MAXBUTTON || c == HT_CLOSE
}

/// Where to ask along the title bar's top-right strip (screen x, right to left): every 4 pt from
/// just inside the visible frame's right edge, up to 200 pt (three 46 pt buttons and room), never
/// past the frame's middle.
pub fn strip_xs(frame: &RECT, scale: f32) -> Vec<i32> {
    let step = ((4.0 * scale).round() as i32).max(2);
    let end = (frame.right - (200.0 * scale).round() as i32).max(frame.left + (frame.right - frame.left) / 2);
    (0..).map(|i| frame.right - 2 - i * step).take_while(|&x| x > end).collect()
}

/// The buttons' horizontal span from a right-to-left scan of (x, code): the first run of caption
/// button codes (one odd sample inside it is forgiven), which must hold close. (leftmost x,
/// rightmost x) of the samples that answered a button; None = no buttons.
pub fn button_span(scan: &[(i32, isize)]) -> Option<(i32, i32)> {
    let first = scan.iter().position(|s| is_button_code(s.1))?;
    let (mut last, mut close, mut miss) = (first, false, 0);
    for (i, s) in scan.iter().enumerate().skip(first) {
        if is_button_code(s.1) {
            last = i;
            miss = 0;
            close |= s.1 == HT_CLOSE;
        } else {
            miss += 1;
            if miss > 1 {
                break;
            }
        }
    }
    close.then(|| (scan[last].0, scan[first].0))
}

/// The last coordinate still inside, between `inside` (known in) and `outside` (known out), by
/// halving. `is_in` = None (no answer) stops where it is.
pub fn bisect(mut inside: i32, mut outside: i32, mut is_in: impl FnMut(i32) -> Option<bool>) -> i32 {
    while (outside - inside).abs() > 1 {
        let mid = inside + (outside - inside) / 2;
        match is_in(mid) {
            Some(true) => inside = mid,
            Some(false) => outside = mid,
            None => break,
        }
    }
    inside
}


/// Is a found button group plausible (px at `scale`): 60..240 pt wide, 16..64 pt high.
pub fn plausible_group(r: &RECT, scale: f32) -> bool {
    let (w, h) = ((r.right - r.left) as f32 / scale, (r.bottom - r.top) as f32 / scale);
    (60.0..=240.0).contains(&w) && (16.0..=64.0).contains(&h)
}

// ---------------------------------------------------------------- the patch (pure)

/// Past the native button group to the left and below (pt): no glyph or hover highlight of
/// Windows' own buttons peeks out.
pub const MARGIN: f32 = 1.5;
/// The patch's left edge fades in over this much (pt): no hard seam on the title bar.
pub const FEATHER: f32 = 3.0;
/// Windows 11's window corner radius (pt): `DWMWCP_ROUND` / `DWMWCP_ROUNDSMALL`.
pub const CORNER: f32 = 8.0;
pub const CORNER_SMALL: f32 = 4.0;

/// `DWMWA_WINDOW_CORNER_PREFERENCE` values.
pub const CORNER_PREF_DONOTROUND: u32 = 1;
pub const CORNER_PREF_ROUNDSMALL: u32 = 3;

/// The window's outline at its top-right corner: corner radius (px, of the visible frame) and
/// how far the patch stays inside the frame's top and right edges (the window border stays).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub radius: f32,
    pub inset: i32,
}

/// Maximised: square, edge to edge. Snapped (half / quarter, `IsWindowArranged`) or "do not
/// round": square inside the border. Else Windows 11's 8 pt corner, 4 pt for "round small".
pub fn shape(scale: f32, pref: Option<u32>, zoomed: bool, arranged: bool) -> Shape {
    if zoomed {
        return Shape { radius: 0.0, inset: 0 };
    }
    let radius = match pref {
        _ if arranged => 0.0,
        Some(CORNER_PREF_DONOTROUND) => 0.0,
        Some(CORNER_PREF_ROUNDSMALL) => (CORNER_SMALL * scale).round(),
        _ => (CORNER * scale).round(),
    };
    Shape { radius, inset: 1 }
}

/// Where the patch goes over a window (screen px) and what it holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Patch {
    pub rect: RECT,
    /// Columns of fade-in at the left.
    pub feather: i32,
    /// The patch's own top-right radius (px): the window's, less the inset (concentric).
    pub radius: f32,
    /// The lights' top-left inside the patch.
    pub lights: (i32, i32),
    /// Rows from here down lie under the button group (the bottom margin).
    pub below: i32,
}

/// The patch over the caption buttons `group` of a window with visible frame `frame` (screen
/// px): from just left of the group to the frame's right edge and from the frame's top to just
/// below the group, inside the border; the lights' zoom button 12 pt from the frame's right
/// edge, centred on the group's centre line. None when the group doesn't sit at the frame's
/// top-right or the lights don't fit.
pub fn patch(frame: &RECT, group: &RECT, l: &Layout, sh: Shape) -> Option<Patch> {
    let s = l.scale;
    let pt = |v: f32| (v * s).round() as i32;
    let margin = pt(MARGIN).max(1);
    let feather = pt(FEATHER).max(2);
    let (gw, gh) = (group.right - group.left, group.bottom - group.top);
    if gw <= 0 || gh <= 0 || group.right < frame.right - pt(16.0) || group.top > frame.top + pt(16.0) || group.bottom > frame.bottom {
        return None;
    }
    let (top, right) = (frame.top + sh.inset, frame.right - sh.inset);
    let lights_x = frame.right - pt(RIGHT) - (l.w - l.pad);
    let lights_y = ((group.top + group.bottom) as f32 / 2.0 - l.cy).round() as i32;
    if lights_y < top || (gh as f32) < l.d + 2.0 {
        return None;
    }
    let left = (group.left - margin).min(lights_x - pt(4.0)) - feather;
    // No margin below: the title bar ends where the buttons do (Terminal: a margin strip showed
    // over its see-through content; seen live). The margin stays at the left.
    let bottom = group.bottom.max(lights_y + l.h).min(frame.bottom);
    if left <= frame.left + (frame.right - frame.left) / 3 || bottom - top < l.h {
        return None;
    }
    Some(Patch { rect: RECT { left, top, right, bottom }, feather, radius: (sh.radius - sh.inset as f32).max(0.0), lights: (lights_x - left, lights_y - top), below: (group.bottom - top).min(bottom - top) })
}

/// The rows (patch-relative y) the title bar colour is read at, left of the patch: near the top,
/// on the lights' centre line and near the group's bottom. (Each row of the bottom margin under
/// the group is read as well: a caption may end a pixel above or below the buttons.)
pub fn sample_rows(p: &Patch, l: &Layout) -> [i32; 3] {
    let mid = p.lights.1 + l.cy as i32;
    let top = 1.min(mid);
    let bottom = (p.below - 2).max(mid);
    [top, mid, bottom]
}

/// One colour per patch row (0xRRGGBB): a vertical gradient through the samples at `rows` (flat
/// when they agree); the margin rows from `below` down take their own reading (`margin`, one per
/// row), else the last group row's. Rows without a sample take their neighbours'; none at all:
/// `fallback`.
pub fn row_colours(h: i32, below: i32, rows: [i32; 3], c: [Option<u32>; 3], margin: &[Option<u32>], fallback: u32) -> Vec<u32> {
    let pts: Vec<(i32, u32)> = rows.iter().zip(&c).filter_map(|(&y, c)| c.map(|c| (y, c))).collect();
    let at = |y: i32| -> u32 {
        let Some(&(y0, c0)) = pts.first() else { return fallback };
        if y <= y0 {
            return c0;
        }
        for w in pts.windows(2) {
            let ((ya, ca), (yb, cb)) = (w[0], w[1]);
            if y <= yb {
                let t = if yb > ya { (y - ya) as f32 / (yb - ya) as f32 } else { 1.0 };
                return pack(mix(rgb(ca), rgb(cb), t));
            }
        }
        pts.last().map_or(fallback, |p| p.1)
    };
    (0..h.max(0)).map(|y| if y >= below { margin.get((y - below) as usize).copied().flatten().unwrap_or_else(|| at(below - 1)) } else { at(y) }).collect()
}

fn pack(c: [f32; 3]) -> u32 {
    ((c[0] * 255.0).round() as u32) << 16 | ((c[1] * 255.0).round() as u32) << 8 | (c[2] * 255.0).round() as u32
}

/// The patch's pixels without the lights (premultiplied BGRA, `w` x `h`): each row's colour,
/// faded in over `feather` columns at the left, the top-right corner rounded with `radius`
/// (anti-aliased, analytic coverage at device pixels).
#[cfg(any(aroot_dev, test))]
pub fn render_patch(w: i32, h: i32, rows: &[u32], feather: i32, radius: f32) -> Vec<u32> {
    render_body(w, h, &row_body(w, h, rows), feather, radius)
}

/// One colour per row, as pixels (`w` x `h`, 0xRRGGBB).
pub fn row_body(w: i32, h: i32, rows: &[u32]) -> Vec<u32> {
    (0..h.max(0)).flat_map(|y| std::iter::repeat_n(rows.get(y as usize).copied().unwrap_or(0), w.max(0) as usize)).collect()
}

/// The patch column `x` (0 = its left edge) as a column of a strip `sw` wide that ends just left
/// of the patch: mirrored tiling (`sw-1 .. 0, 0 .. sw-1, sw-1 ..`), no seam at the strip's edge
/// nor between tiles.
pub fn mirror_col(x: i32, sw: i32) -> i32 {
    if sw <= 0 {
        return 0;
    }
    let m = x.rem_euclid(2 * sw);
    if m < sw {
        sw - 1 - m
    } else {
        m - sw
    }
}

/// The patch body (`w` x `h`, 0xRRGGBB) from the title bar's own pixels in a strip just left of
/// it (`sw` x `sh`, rows top to bottom, the patch's rows): each row mirrored across the patch, so
/// a translucent title bar's grain and gradients carry on. A pixel far from its row's colour
/// (text, an icon's edge) takes that colour instead.
pub fn tile_strip(strip: &[u32], sw: i32, sh: i32, w: i32, h: i32) -> Vec<u32> {
    let mut out = Vec::with_capacity((w.max(0) * h.max(0)) as usize);
    if sw <= 0 || sh <= 0 || strip.len() < (sw * sh) as usize {
        return vec![0; (w.max(0) * h.max(0)) as usize];
    }
    let far = |a: u32, b: u32| (0..3).any(|i| (((a >> (8 * i)) & 0xFF) as i32 - ((b >> (8 * i)) & 0xFF) as i32).abs() > 24);
    for y in 0..h.max(0) {
        let sy = y.min(sh - 1);
        let row = &strip[(sy * sw) as usize..((sy + 1) * sw) as usize];
        let base = pick_colour_within(row, 12);
        for x in 0..w.max(0) {
            let c = row[mirror_col(x, sw) as usize] & 0xFF_FFFF;
            out.push(match base {
                Some(b) if far(c, b) => b,
                _ => c,
            });
        }
    }
    out
}

/// Did the strip change between two reads (same place)? Grain and dithering aside: more than an
/// eighth of its pixels moved by more than 3 in some channel.
pub fn strip_changed(a: &[u32], b: &[u32]) -> bool {
    if a.len() != b.len() || a.is_empty() {
        return false;
    }
    let n = a.iter().zip(b).filter(|(x, y)| (0..3).any(|i| (((**x >> (8 * i)) & 0xFF) as i32 - ((**y >> (8 * i)) & 0xFF) as i32).abs() > 3)).count();
    n * 8 > a.len()
}

/// Window classes whose title bar is see-through without a DWM backdrop (drawn by the app):
/// Windows Terminal's acrylic.
pub fn translucent_class(class: &str) -> bool {
    class == "CASCADIA_HOSTING_WINDOW_CLASS"
}

/// The patch's pixels from its body (`w` x `h`, 0xRRGGBB; see `render_patch`).
pub fn render_body(w: i32, h: i32, body: &[u32], feather: i32, radius: f32) -> Vec<u32> {
    let mut px = vec![0u32; (w.max(0) * h.max(0)) as usize];
    for y in 0..h {
        for x in 0..w {
            let c = body.get((y * w + x) as usize).copied().unwrap_or(0);
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let mut a = if feather > 0 { (fx / feather as f32).min(1.0) } else { 1.0 };
            // smoothstep: the fade has no visible start or end.
            a = a * a * (3.0 - 2.0 * a);
            if radius > 0.0 {
                let (cx, cy) = (w as f32 - radius, radius);
                if fx > cx && fy < cy {
                    let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                    a *= (radius - d + 0.5).clamp(0.0, 1.0);
                }
            }
            let a8 = (a * 255.0).round() as u32;
            let ch = |sh: u32| ((((c >> sh) & 0xFF) * a8 + 127) / 255) << sh;
            px[(y * w + x) as usize] = (a8 << 24) | ch(16) | ch(8) | ch(0);
        }
    }
    px
}

/// The title bar's colour from a short run of screen pixels (0xRRGGBB each): the largest group
/// of near-equal colours (within 4 per channel, so Mica's grain and dithering count as one), as
/// their average. Text, icons or another window's edge are outliers: no colour unless that
/// group holds at least half the run.
pub fn pick_colour(px: &[u32]) -> Option<u32> {
    pick_colour_within(px, 4)
}

/// `pick_colour` with colours within `tol` per channel counted as one.
pub fn pick_colour_within(px: &[u32], tol: i32) -> Option<u32> {
    let near = |a: u32, b: u32| (0..3).all(|i| (((a >> (8 * i)) & 0xFF) as i32 - ((b >> (8 * i)) & 0xFF) as i32).abs() <= tol);
    let mut best: Option<(u32, usize)> = None;
    for &p in px {
        let n = px.iter().filter(|&&q| near(p, q)).count();
        if best.is_none_or(|(_, m)| n > m) {
            best = Some((p, n));
        }
    }
    let (c, n) = best?;
    if n * 2 < px.len() {
        return None;
    }
    let mut sum = [0u32; 3];
    for &q in px.iter().filter(|&&q| near(c, q)) {
        for (i, s) in sum.iter_mut().enumerate() {
            *s += (q >> (8 * (2 - i))) & 0xFF;
        }
    }
    let avg = |i: usize| (sum[i] + n as u32 / 2) / n as u32;
    Some(avg(0) << 16 | avg(1) << 8 | avg(2))
}

/// A dark background (relative luminance under one half): the grey lights' dark variant.
pub fn is_dark(c: u32) -> bool {
    let [r, g, b] = rgb(c);
    0.2126 * r + 0.7152 * g + 0.0722 * b < 0.5
}

/// Before any sample: Windows 11's own caption colours, light / dark.
pub fn fallback_colour(dark: bool) -> u32 {
    if dark {
        0x202020
    } else {
        0xF3F3F3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts { visible: true, caption: true, frame: true, ..Facts::default() }
    }

    #[test]
    fn layout_follows_hig() {
        for s in [1.0f32, 1.25, 1.5, 2.0] {
            let l = layout(s);
            assert_eq!(l.d, (12.0 * s).round(), "12 pt circles at {s}");
            assert_eq!(l.cx[0] - l.cx[1], (20.0 * s).round(), "centres 20 pt apart at {s}");
            assert_eq!(l.cx[1] - l.cx[2], l.cx[0] - l.cx[1]);
            assert!(l.cx[0] + l.d / 2.0 <= (l.w - l.pad) as f32 + 0.01, "the group fits at {s}");
            assert!((l.cy - l.h as f32 / 2.0).abs() < 0.01, "vertically centred at {s}");
        }
    }

    #[test]
    fn hit_finds_each_button_only_inside() {
        let l = layout(1.0);
        assert_eq!(hit(&l, l.cx[0], l.cy), Some(Button::Close));
        assert_eq!(hit(&l, l.cx[1], l.cy), Some(Button::Minimize));
        assert_eq!(hit(&l, l.cx[2], l.cy), Some(Button::Zoom));
        assert_eq!(hit(&l, (l.cx[0] + l.cx[1]) / 2.0, l.cy), None, "the gap is no button");
        assert_eq!(hit(&l, l.cx[0], 0.0), None);
    }

    #[test]
    fn filter_and_kinds() {
        assert_eq!(kind(&facts(), true), Some(Kind::Native));
        assert_eq!(kind(&Facts { caption: false, caption_buttons: true, ..facts() }, true), Some(Kind::Native));
        assert_eq!(kind(&Facts { caption: false, ..facts() }, true), None, "no title bar");
        let c = Caption { frame: RECT { left: 0, top: 0, right: 800, bottom: 600 }, top: 0, bottom: 31, buttons_left: None };
        assert!(draws_own_title(0, &c) && !draws_own_title(31, &c) && !draws_own_title(30, &c));
        let own_bar = Facts { custom_title: true, ..facts() };
        assert_eq!(kind(&own_bar, true), Some(Kind::SelfDrawn), "browsers, Explorer, Terminal");
        assert_eq!(kind(&own_bar, false), None, "traffic_lights_selfdrawn off");
        assert_eq!(kind(&Facts { frame: false, ..own_bar }, true), None, "a popup without a frame");
        for base in [facts(), own_bar] {
            for f in [
                Facts { visible: false, ..base },
                Facts { iconic: true, ..base },
                Facts { cloaked: true, ..base },
                Facts { own: true, ..base },
                Facts { shell: true, ..base },
                Facts { tool: true, ..base },
                Facts { child: true, ..base },
                Facts { fills_monitor: true, ..base },
                Facts { game: true, ..base },
            ] {
                assert_eq!(kind(&f, true), None, "{f:?}");
            }
        }
    }

    #[test]
    fn commands_match_the_caption_buttons() {
        assert_eq!(command(Button::Close, false), SC_CLOSE);
        assert_eq!(command(Button::Minimize, true), SC_MINIMIZE);
        assert_eq!(command(Button::Zoom, false), SC_MAXIMIZE);
        assert_eq!(command(Button::Zoom, true), SC_RESTORE);
    }

    fn at(l: &Layout, px: &[u32], x: f32, y: f32) -> u32 {
        px[(y as i32 * l.w + x as i32) as usize]
    }

    #[test]
    fn pixels_have_the_mac_colours() {
        let l = layout(2.0);
        let active = render(&l, Look { active: true, ..Look::default() });
        let off = l.d * 0.35;
        assert_eq!(at(&l, &active, l.cx[0] + off, l.cy), 0xFFFF5F57);
        assert_eq!(at(&l, &active, l.cx[1] + off, l.cy), 0xFFFEBC2E);
        assert_eq!(at(&l, &active, l.cx[2] + off, l.cy - 1.0), 0xFF28C840);
        let grey = render(&l, Look::default());
        assert_eq!(at(&l, &grey, l.cx[0] + off, l.cy), 0xFFDDDDDD);
        let dark = render(&l, Look { dark: true, ..Look::default() });
        assert_eq!(at(&l, &dark, l.cx[2] + off, l.cy - 1.0), 0xFF4D4D4D);
        assert_eq!(at(&l, &active, (l.cx[0] + l.cx[1]) / 2.0, l.cy) >> 24, 1);
        let hover = render(&l, Look { active: true, hover: true, ..Look::default() });
        for i in 0..3 {
            let k = if i == 2 { -0.2 * l.d } else { 0.0 };
            let c = at(&l, &hover, l.cx[i] + k, l.cy + k);
            let f = at(&l, &active, l.cx[i] + k, l.cy + k);
            assert!(c & 0xFF < f & 0xFF || (c >> 16) & 0xFF < (f >> 16) & 0xFF, "glyph on button {i}");
        }
        let inactive_hover = render(&l, Look { hover: true, ..Look::default() });
        assert_eq!(at(&l, &inactive_hover, l.cx[1] + off, l.cy), 0xFFFEBC2E);
        // A button the window doesn't offer: grey even in the front window, no glyph.
        let no_zoom = render(&l, Look { active: true, hover: true, disabled: [false, false, true], ..Look::default() });
        assert_eq!(at(&l, &no_zoom, l.cx[2] + off, l.cy - 1.0), 0xFFDDDDDD);
        assert_eq!(at(&l, &no_zoom, l.cx[2] - 0.2 * l.d, l.cy - 0.2 * l.d), 0xFFDDDDDD);
    }

    #[test]
    fn button_rect_from_probe_codes() {
        let mut scan = Vec::new();
        let mut x = 1000;
        for code in [20, 20, 20, 20, 20, 20, 20, 20, 9, 9, 9, 9, 9, 9, 9, 9, 8, 8, 8, 8, 8, 8, 8, 8, 2, 2, 2] {
            scan.push((x, code));
            x -= 6;
        }
        assert_eq!(button_span(&scan), Some((1000 - 23 * 6, 1000)));
        let mut s2 = vec![(1004, 11)];
        s2.extend(scan.iter().copied());
        s2[10].1 = 1;
        assert_eq!(button_span(&s2), Some((1000 - 23 * 6, 1000)));
        assert_eq!(button_span(&[(100, 9), (94, 9), (88, 2), (82, 2)]), None);
        assert_eq!(button_span(&[(100, 2), (94, 1)]), None);
        assert_eq!(button_span(&[]), None);
        assert_eq!(bisect(862, 856, |x| Some(x >= 858)), 858);
        assert_eq!(bisect(10, 0, |y| Some(y >= 3)), 3);
        assert_eq!(bisect(10, 40, |y| Some(y < 31)), 30);
        let f = RECT { left: 0, top: 0, right: 1000, bottom: 600 };
        let xs = strip_xs(&f, 1.5);
        assert_eq!(xs[0], 998);
        assert_eq!(xs[0] - xs[1], 6);
        assert!(*xs.last().unwrap() > 1000 - 300);
        let narrow = strip_xs(&RECT { right: 200, ..f }, 1.0);
        assert!(narrow.iter().all(|&x| x > 100));
        assert!(plausible_group(&RECT { left: 862, top: 100, right: 1000, bottom: 132 }, 1.0));
        assert!(!plausible_group(&RECT { left: 990, top: 100, right: 1000, bottom: 132 }, 1.0), "one button is no group");
    }

    #[test]
    fn corner_shape_follows_the_window() {
        assert_eq!(shape(1.0, None, false, false), Shape { radius: 8.0, inset: 1 });
        assert_eq!(shape(1.5, Some(0), false, false), Shape { radius: 12.0, inset: 1 });
        assert_eq!(shape(1.25, Some(CORNER_PREF_ROUNDSMALL), false, false), Shape { radius: 5.0, inset: 1 });
        assert_eq!(shape(2.0, Some(CORNER_PREF_DONOTROUND), false, false).radius, 0.0);
        assert_eq!(shape(1.0, None, false, true), Shape { radius: 0.0, inset: 1 }, "snapped: square, border kept");
        assert_eq!(shape(1.5, None, true, false), Shape { radius: 0.0, inset: 0 }, "maximised: edge to edge");
    }

    /// A Windows 11 caption at `s`: frame 1000 px wide from x 100, three 46 pt buttons.
    fn native(s: f32) -> (RECT, RECT, Layout) {
        let l = layout(s);
        let frame = RECT { left: 100, top: 50, right: 1100, bottom: 750 };
        let bw = (46.0 * s).round() as i32;
        let group = RECT { left: frame.right - 3 * bw, top: frame.top, right: frame.right, bottom: frame.top + (30.0 * s).round() as i32 };
        (frame, group, l)
    }

    #[test]
    fn patch_covers_the_buttons_and_places_the_lights_at_12pt() {
        for s in [1.0f32, 1.25, 1.5, 2.0] {
            let (frame, group, l) = native(s);
            let p = patch(&frame, &group, &l, shape(s, None, false, false)).expect("a patch");
            let r = p.rect;
            // Whole group covered (opaque past the feather), with a margin at the left and bottom.
            assert!(r.left + p.feather < group.left, "left margin at {s}");
            assert!(r.bottom >= group.bottom, "down to the group's bottom at {s}");
            // Inside the border at top and right.
            assert_eq!((r.top, r.right), (frame.top + 1, frame.right - 1));
            // The outer (close) light's right edge 12 pt from the frame's right edge.
            let zoom_right = r.left + p.lights.0 + l.w - l.pad;
            assert_eq!(frame.right - zoom_right, (12.0 * s).round() as i32, "12 pt at {s}");
            // The inner (zoom) light's left edge 52 pt left of that: 12 pt circles, 8 pt gaps.
            let close_left = r.left as f32 + p.lights.0 as f32 + l.cx[2] - l.d / 2.0;
            assert!((zoom_right as f32 - close_left - 52.0 * s).abs() <= 1.0);
            // Centred on the buttons' centre line.
            let cy = r.top as f32 + p.lights.1 as f32 + l.cy;
            assert!((cy - (group.top + group.bottom) as f32 / 2.0).abs() <= 0.5 + 0.01, "centred at {s}: {cy}");
            assert_eq!(p.radius, (8.0 * s).round() - 1.0, "concentric with the window's corner");
            assert_eq!(p.below, group.bottom - r.top);
        }
        // Maximised: from the frame's top and right edges, square.
        let (frame, group, l) = native(1.5);
        let z = patch(&frame, &group, &l, shape(1.5, None, true, false)).unwrap();
        assert_eq!((z.rect.top, z.rect.right, z.radius), (frame.top, frame.right, 0.0));
    }

    #[test]
    fn no_patch_for_odd_groups() {
        let (frame, group, l) = native(1.0);
        let sh = shape(1.0, None, false, false);
        assert!(patch(&frame, &RECT { right: group.right - 60, left: group.left - 60, ..group }, &l, sh).is_none(), "not at the right edge");
        assert!(patch(&frame, &RECT { top: group.top + 40, bottom: group.bottom + 40, ..group }, &l, sh).is_none(), "not at the top");
        assert!(patch(&frame, &RECT { bottom: group.top + 8, ..group }, &l, sh).is_none(), "lower than the lights");
        let narrow = RECT { left: 1100 - 160, ..frame };
        assert!(patch(&narrow, &group, &l, sh).is_none(), "a window too narrow for it");
        // A short group (one 46 pt button wider than the lights only just): widened to hold them.
        let short = RECT { left: group.right - 50, ..group };
        let p = patch(&frame, &short, &l, sh).unwrap();
        assert!(p.lights.0 >= p.feather);
    }

    #[test]
    fn patch_pixels_fade_round_and_fill() {
        let (w, h) = (60, 32);
        let rows = vec![0x336699u32; h as usize];
        let px = render_patch(w, h, &rows, 3, 8.0);
        let a = |x: i32, y: i32| px[(y * w + x) as usize] >> 24;
        // Opaque in the body, the row's colour.
        assert_eq!(px[(16 * w + 30) as usize], 0xFF336699);
        // The left edge fades in.
        assert!(a(0, 16) < 40 && a(1, 16) > a(0, 16) && a(2, 16) > a(1, 16) && a(3, 16) == 255);
        // The top-right corner is cut round: clear outside, soft on the arc, opaque inside.
        assert_eq!(a(w - 1, 0), 0);
        assert_eq!(a(w - 9, 0), 255);
        assert_eq!(a(w - 1, 9), 255);
        let arc = a(w - 3, 2);
        assert!(arc > 0 && arc <= 255);
        // Premultiplied.
        let p = px[(16 * w + 1) as usize];
        assert!((p >> 16) & 0xFF <= p >> 24);
        // Square: every top-right pixel opaque.
        let sq = render_patch(w, h, &rows, 3, 0.0);
        assert_eq!(sq[(w - 1) as usize] >> 24, 255);
    }

    #[test]
    fn rows_follow_the_samples() {
        // Flat.
        let flat = row_colours(10, 7, [1, 5, 6], [Some(0x101010); 3], &[Some(0x101010), Some(0xFFFFFF), None], 0);
        assert!(flat[..8].iter().all(|&c| c == 0x101010), "the caption one row past the buttons");
        assert_eq!(&flat[8..], &[0xFFFFFF, 0x101010], "the margin: what each row shows (unread: the caption's)");
        // A vertical gradient: through the samples, clamped at the ends.
        let g = row_colours(12, 12, [2, 6, 10], [Some(0x000000), Some(0x404040), Some(0x808080)], &[], 0);
        assert_eq!(g[0], 0x000000);
        assert_eq!(g[4], 0x202020);
        assert_eq!(g[6], 0x404040);
        assert_eq!(g[8], 0x606060);
        assert_eq!(g[11], 0x808080);
        // Missing samples: neighbours; none: the fallback.
        let part = row_colours(4, 4, [0, 2, 3], [None, Some(0x123456), None], &[], 0);
        assert!(part.iter().all(|&c| c == 0x123456));
        assert!(row_colours(3, 3, [0, 1, 2], [None; 3], &[], 0xABCDEF).iter().all(|&c| c == 0xABCDEF));
        // Sample rows: in the patch, in order, above the group's bottom (no margin below it now).
        let (frame, group, l) = native(1.5);
        let p = patch(&frame, &group, &l, shape(1.5, None, false, false)).unwrap();
        let r = sample_rows(&p, &l);
        let h = p.rect.bottom - p.rect.top;
        assert!(r[0] < r[1] && r[1] < r[2] && r[2] < p.below && p.below <= h, "{r:?} below {} h {h}", p.below);
    }

    #[test]
    fn colour_pick_takes_the_title_bar_not_the_text() {
        assert_eq!(pick_colour(&[0xF3F3F3, 0x202020, 0xF3F3F3, 0xF3F3F3]), Some(0xF3F3F3));
        assert_eq!(pick_colour(&[0x202020]), Some(0x202020));
        assert_eq!(pick_colour(&[]), None);
        // Mica grain: near-equal pixels count as one colour, averaged.
        assert_eq!(pick_colour(&[0xEFEFEF, 0xF1F1F1, 0xF0F0F0, 0xF0F0F0, 0x000000]), Some(0xF0F0F0));
        // Mostly text (no colour holds half the run): no sample.
        assert_eq!(pick_colour(&[0xFFFFFF, 0x000000, 0x808080, 0x404040, 0xC0C0C0, 0xFFFFFF]), None);
        assert!(is_dark(0x202020) && !is_dark(0xF3F3F3) && is_dark(0x2D2D2D));
        assert!(is_dark(fallback_colour(true)) && !is_dark(fallback_colour(false)));
    }

    #[test]
    fn mirror_tiling_has_no_seams() {
        let sw = 4;
        let cols: Vec<i32> = (0..12).map(|x| mirror_col(x, sw)).collect();
        // Starts at the strip's right edge (next to the patch), runs back, then forth.
        assert_eq!(cols, vec![3, 2, 1, 0, 0, 1, 2, 3, 3, 2, 1, 0]);
        for x in 0..200 {
            let (a, b) = (mirror_col(x, 7), mirror_col(x + 1, 7));
            assert!((0..7).contains(&a));
            assert!((a - b).abs() <= 1, "neighbours stay neighbours at {x}");
        }
        assert_eq!(mirror_col(5, 0), 0);
    }

    #[test]
    fn tiled_strip_carries_grain_and_drops_text() {
        // 4 x 2 strip: a noisy row and a row with one text pixel.
        let strip = [0x405060, 0x425262, 0x3E4E5E, 0x415161, 0x808080, 0x808080, 0xFFFFFF, 0x818181];
        let body = tile_strip(&strip, 4, 2, 10, 3);
        assert_eq!(body.len(), 30);
        // Row 0: the strip mirrored from its right edge.
        assert_eq!(&body[0..8], &[0x415161, 0x3E4E5E, 0x425262, 0x405060, 0x405060, 0x425262, 0x3E4E5E, 0x415161]);
        // Row 1: the white text pixel takes the row's colour.
        assert!(body[10..20].iter().all(|&c| c != 0xFFFFFF));
        // Rows past the strip repeat its last row.
        assert_eq!(&body[20..30], &body[10..20]);
        // A flat strip gives a flat body (as the old row colours did).
        let flat = tile_strip(&[0x202020; 8], 4, 2, 6, 2);
        assert_eq!(flat, row_body(6, 2, &[0x202020, 0x202020]));
        assert!(tile_strip(&[], 0, 0, 3, 2).iter().all(|&c| c == 0));
    }

    #[test]
    fn strip_change_ignores_grain() {
        let a = vec![0x404040u32; 64];
        let mut b = a.clone();
        b[3] = 0x434343;
        b[9] = 0x484848;
        assert!(!strip_changed(&a, &b), "one pixel of grain moved");
        let c: Vec<u32> = a.iter().map(|_| 0x4A4A4A).collect();
        assert!(strip_changed(&a, &c), "the backdrop changed");
        assert!(!strip_changed(&a, &a[..10]), "different places never compare");
        assert!(translucent_class("CASCADIA_HOSTING_WINDOW_CLASS") && !translucent_class("Notepad"));
    }
}
