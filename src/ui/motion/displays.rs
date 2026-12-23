//! Which display's refresh the animation frames follow (ADR-040): the fastest one on which
//! something moves. A Dock alone on a 75 Hz monitor runs at 75 beside a 165 Hz laptop panel, and
//! what moves on a slower display while a faster one sets the pace is drawn at its own rate
//! (`due`).

use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct Display {
    pub mon: isize,
    pub rect: RECT,
    pub hz: u32,
    pub primary: bool,
    /// While a faster display sets the pace: when something here is drawn next (`due`).
    next: Option<Instant>,
    /// The answer `due` gave for the frame of that time.
    told: Option<(Instant, bool)>,
}

impl Display {
    fn new(mon: isize, rect: RECT, hz: u32, primary: bool) -> Display {
        Display { mon, rect, hz, primary, next: None, told: None }
    }
}

thread_local! {
    /// The connected displays and the index of the one followed. (UI thread.)
    static LIST: RefCell<(Vec<Display>, usize)> = const { RefCell::new((Vec::new(), 0)) };
}

/// Rates this close are the same (59.94 and 60, 74 and 75).
const SAME: u32 = 2;

/// Every display with its refresh rate.
fn read() -> Vec<Display> {
    unsafe extern "system" fn add(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<Display>);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(h, &mut mi as *mut _ as *mut MONITORINFO).as_bool() {
            let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
            let known = EnumDisplaySettingsW(PCWSTR(mi.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() && dm.dmDisplayFrequency > 1;
            // (MONITORINFOF_PRIMARY)
            v.push(Display::new(h.0 as isize, mi.monitorInfo.rcMonitor, if known { dm.dmDisplayFrequency } else { 60 }, mi.monitorInfo.dwFlags & 1 != 0));
        }
        TRUE
    }
    let mut v: Vec<Display> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

fn shared(a: &RECT, b: &RECT) -> i64 {
    let w = (a.right.min(b.right) - a.left.max(b.left)).max(0) as i64;
    w * (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0) as i64
}

/// The display most of `r` is on.
fn holds(list: &[Display], r: &RECT) -> Option<usize> {
    (0..list.len()).filter(|&i| shared(&list[i].rect, r) > 0).max_by_key(|&i| shared(&list[i].rect, r))
}

/// The one to follow while something moves in each of `areas`: the fastest of their displays, `now`
/// again unless another one is really faster. None moves: `now`.
fn choose(list: &[Display], now: usize, areas: &[RECT]) -> usize {
    let on: Vec<usize> = areas.iter().filter_map(|r| holds(list, r)).collect();
    let Some(&best) = on.iter().max_by_key(|&&i| list[i].hz) else { return now };
    if on.contains(&now) && list[best].hz <= list[now].hz + SAME {
        now
    } else {
        best
    }
}

fn main_of(list: &[Display]) -> usize {
    list.iter().position(|d| d.primary).unwrap_or(0)
}

/// The displays changed (or their rates): read again, the primary followed until something moves.
/// Returns the one followed and the fastest rate.
pub(super) fn reload() -> Option<(Display, u32)> {
    let v = read();
    LIST.with(|l| {
        let k = main_of(&v);
        *l.borrow_mut() = (v, k);
    });
    current()
}

/// The display followed and the fastest rate of all.
pub(super) fn current() -> Option<(Display, u32)> {
    LIST.with(|l| {
        let l = l.borrow();
        let top = l.0.iter().map(|d| d.hz).max()?;
        l.0.get(l.1).map(|d| (*d, top))
    })
}

/// Something moves in each of `areas` (screen px). true = another display is followed now.
pub(super) fn pick(areas: &[RECT]) -> bool {
    LIST.with(|l| {
        let l = &mut *l.borrow_mut();
        let k = choose(&l.0, l.1, areas);
        std::mem::replace(&mut l.1, k) != k
    })
}

/// The displays `r` reaches (what crosses from one to another moves on both).
pub fn displays_under(r: &RECT) -> Vec<RECT> {
    LIST.with(|l| l.borrow().0.iter().map(|d| d.rect).filter(|d| shared(d, r) > 0).collect())
}

/// Is it time to draw what moves on the display `r` is on? Always, unless a faster display sets the
/// pace: then as often as its own refresh. The same answer for everything asked in one frame.
pub fn due(r: &RECT) -> bool {
    LIST.with(|l| {
        let l = &mut *l.borrow_mut();
        let Some(pace) = l.0.get(l.1).map(|d| d.hz) else { return true };
        let Some(i) = holds(&l.0, r) else { return true };
        turn(&mut l.0[i], pace, super::now())
    })
}

fn turn(d: &mut Display, pace: u32, now: Instant) -> bool {
    if d.hz + SAME >= pace {
        return true;
    }
    if let Some((_, yes)) = d.told.filter(|t| t.0 == now) {
        return yes;
    }
    let every = Duration::from_secs_f64(1.0 / d.hz as f64);
    // The frame nearest to its refresh.
    let yes = d.next.is_none_or(|n| now + Duration::from_secs_f64(0.5 / pace as f64) >= n);
    if yes {
        // (After a pause it starts anew.)
        d.next = Some(d.next.filter(|n| now <= *n + every).unwrap_or(now) + every);
    }
    d.told = Some((now, yes));
    yes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    /// A 75 Hz monitor (primary), a 165 Hz laptop panel to its right, a 60 Hz one below.
    fn desk() -> Vec<Display> {
        vec![
            Display::new(1, r(0, 0, 1920, 1080), 75, true),
            Display::new(2, r(1920, 0, 4480, 1600), 165, false),
            Display::new(3, r(0, 1080, 1920, 2160), 60, false),
        ]
    }

    #[test]
    fn the_fastest_display_with_motion_sets_the_pace() {
        let d = desk();
        let (aoc, laptop, third) = (d[0].rect, d[1].rect, d[2].rect);
        assert_eq!(choose(&d, 0, &[aoc]), 0);
        assert_eq!(choose(&d, 0, &[laptop]), 1, "the Dock alone there");
        assert_eq!(choose(&d, 0, &[aoc, laptop]), 1);
        assert_eq!(choose(&d, 1, &[third]), 2, "a slower display than the one before");
        assert_eq!(choose(&d, 1, &[third, aoc]), 0);
        assert_eq!(choose(&d, 1, &[]), 1, "nothing named: as it was");
        // A menu whose shadow reaches over the edge belongs to the display it is on.
        assert_eq!(choose(&d, 0, &[r(1600, 40, 1940, 500)]), 0);
        assert_eq!(choose(&d, 0, &[r(-900, -900, -100, -100)]), 0, "off every display");
        // The primary is found wherever it is in the list.
        assert_eq!(main_of(&d), 0);
        assert_eq!(main_of(&[d[1], d[0]]), 1);
    }

    #[test]
    fn displays_alike_do_not_change_places() {
        let d = vec![Display::new(1, r(0, 0, 100, 100), 60, true), Display::new(2, r(100, 0, 200, 100), 59, false), Display::new(3, r(200, 0, 300, 100), 60, false)];
        for now in 0..3 {
            assert_eq!(choose(&d, now, &d.iter().map(|x| x.rect).collect::<Vec<_>>()), now);
        }
    }

    #[test]
    fn slower_displays_draw_at_their_own_rate() {
        for (hz, pace) in [(75u32, 165u32), (60, 165), (60, 144), (75, 240), (60, 75)] {
            let mut d = Display::new(1, r(0, 0, 10, 10), hz, false);
            let t0 = Instant::now();
            let drawn = (0..pace * 4).filter(|k| turn(&mut d, pace, t0 + Duration::from_secs_f64(*k as f64 / pace as f64))).count() as i32;
            assert!((drawn - hz as i32 * 4).abs() <= 2, "{hz} beside {pace}: {drawn} in 4 s");
        }
        // The same or faster: every frame.
        let mut d = Display::new(1, r(0, 0, 10, 10), 75, false);
        let t = Instant::now();
        assert!((0..20).all(|_| turn(&mut d, 75, t) && turn(&mut d, 60, t)));
        // At once after a pause.
        let ms = Duration::from_millis;
        assert!(turn(&mut d, 165, t) && !turn(&mut d, 165, t + ms(6)));
        assert!(turn(&mut d, 165, t + ms(5000)) && !turn(&mut d, 165, t + ms(5006)));
        // The Dock and the bar of one display ask in the same frame.
        assert!(!turn(&mut d, 165, t + ms(5006)) && turn(&mut d, 165, t + ms(5012)) && turn(&mut d, 165, t + ms(5012)));
    }
}
