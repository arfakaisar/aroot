//! Mouse and keyboard of the welcome window, and its window procedure.

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::*;
use crate::ui::widgets::{self as wg, xy, WM_MOUSELEAVE};

impl Win {
    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().find(|(_, r)| wg::inside(r, x, y)).map(|(h, _)| *h)
    }

    /// Option `i` with the pointer at `x`.
    fn row_act(&self, i: usize, x: f32) -> Option<Act> {
        let rows = self.rows();
        let c = self.places(&rows).get(i)?.1;
        self.act_at(&rows[i], &c, x)
    }

    fn is_slider(&self, i: usize) -> bool {
        self.rows().get(i).is_some_and(|r| matches!(r.kind, draw::Kind::Slider(..)))
    }

    fn on_move(&mut self, x: f32, y: f32) {
        if let Some(i) = self.drag {
            if let Some(a) = self.row_act(i, x) {
                self.choose(a, false);
            }
            return;
        }
        if !self.tracking {
            self.tracking = wg::track_leave(self.fg);
        }
        self.set_hover(self.hit_at(x, y));
    }

    fn set_hover(&mut self, h: Option<Hit>) {
        if h != self.hover {
            // Options have no hover look of their own (as in System Settings).
            let seen = |h: Option<Hit>| h.filter(|h| !matches!(h, Hit::Row(_)));
            let draw = seen(h) != seen(self.hover);
            self.hover = h;
            if draw {
                self.redraw();
            }
        }
    }

    fn on_down(&mut self, x: f32, y: f32) {
        self.focus = None;
        let h = self.hit_at(x, y);
        self.hover = h;
        match h {
            Some(Hit::Row(i)) if self.is_slider(i) => {
                self.drag = Some(i);
                self.on_move(x, y);
            }
            _ => self.press = h,
        }
        self.redraw();
        if self.press.is_some() {
            // A held switch swells.
            self.arm();
        }
    }

    /// The button came up at (x, y) (None: the mouse was taken away). true = close the window.
    pub(super) fn on_up(&mut self, at: Option<(f32, f32)>) -> bool {
        if let Some(i) = self.drag.take() {
            // The last value again, to be saved.
            let last = match at {
                Some((x, _)) => self.row_act(i, x),
                None => self.rows().get(i).and_then(|r| match r.kind {
                    draw::Kind::Slider(v, ..) => self.act_for(r, v),
                    _ => None,
                }),
            };
            if let Some(a) = last {
                self.choose(a, true);
            }
            return false;
        }
        let Some(p) = self.press.take() else { return false };
        self.arm();
        let same = at.filter(|(x, y)| self.hit_at(*x, *y) == Some(p));
        self.redraw();
        match same {
            Some((x, _)) => self.run(p, x),
            None => false,
        }
    }

    /// `h` was clicked or pressed. true = close the window.
    fn run(&mut self, h: Hit, x: f32) -> bool {
        match h {
            Hit::Close => return true,
            Hit::Back => self.go(self.step.saturating_sub(1)),
            Hit::Skip | Hit::Next => {
                if h == Hit::Skip {
                    ask(self.to, Ask::Undo(self.step, Box::new(self.c.clone())));
                }
                if self.step + 1 >= STEPS {
                    return true;
                }
                self.go(self.step + 1);
            }
            Hit::Row(i) => {
                if let Some(a) = self.row_act(i, x) {
                    self.choose(a, true);
                }
            }
        }
        false
    }

    /// Return = Continue, Esc closes, Tab moves the focus ring, ← / → change an option, Space
    /// presses. `repeat`: a held key never goes on by itself. true = close the window.
    pub(super) fn on_key(&mut self, vk: VIRTUAL_KEY, ctrl: bool, shift: bool, repeat: bool) -> bool {
        if self.drag.is_some() {
            // The slider being dragged ends here: another step has other options.
            self.on_up(None);
        }
        match vk {
            VK_ESCAPE => return true,
            _ if ctrl && vk == VIRTUAL_KEY(b'W' as u16) => return true,
            VK_RETURN if !repeat => {
                let h = self.focus.filter(|h| !matches!(h, Hit::Row(_))).unwrap_or(Hit::Next);
                return self.run(h, 0.0);
            }
            VK_SPACE if !repeat => match self.focus {
                Some(Hit::Row(i)) => {
                    let row = self.rows().into_iter().nth(i);
                    if let Some(Act::Autostart | Act::HideTaskbar | Act::BatteryPct | Act::Integration(_)) = row.as_ref().and_then(|r| self.act_at(r, &rf(0.0, 0.0, 1.0, 1.0), 0.0)) {
                        return self.run(Hit::Row(i), 0.0);
                    }
                }
                Some(h) => return self.run(h, 0.0),
                None => {}
            },
            VK_TAB => {
                let n = self.rows().len();
                let order: Vec<Hit> = (0..n).map(Hit::Row).chain(self.buttons().iter().map(|b| b.0)).collect();
                let k = match self.focus.and_then(|f| order.iter().position(|h| *h == f)) {
                    Some(k) => (k + if shift { order.len() - 1 } else { 1 }) % order.len(),
                    None if shift => order.len() - 1,
                    None => 0,
                };
                self.focus = Some(order[k]);
                self.redraw();
            }
            VK_LEFT | VK_RIGHT => {
                if let Some(Hit::Row(i)) = self.focus {
                    let rows = self.rows();
                    if let Some(a) = rows.get(i).and_then(|r| self.stepped(r, if vk == VK_LEFT { -1 } else { 1 })) {
                        self.choose(a, true);
                    }
                }
            }
            _ => {}
        }
        false
    }
}

pub(super) unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if !owns(hwnd) {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    // Pointer position in the body.
    let at = |w: &Win| {
        let (x, y) = xy(lp);
        (x as f32 - w.margin(), y as f32 - w.margin())
    };
    let shut = match msg {
        WM_NCHITTEST => {
            let (sx, sy) = xy(lp);
            let caption = with_win(|w| {
                let (x, y) = ((sx - w.gx) as f32, (sy - w.gy) as f32);
                let (bw, bh) = w.size();
                x >= 0.0 && y >= 0.0 && x < bw && y < bh && w.hit_at(x, y).is_none()
            });
            // Moved by its background, as the dialogs.
            return LRESULT(if caption == Some(true) { HTCAPTION } else { HTCLIENT } as isize);
        }
        WM_SETCURSOR => {
            SetCursor(Some(arrow_cursor()));
            return LRESULT(1);
        }
        WM_ACTIVATE => {
            with_win(|w| {
                w.active = (wp.0 & 0xFFFF) as u32 != WA_INACTIVE;
                w.redraw();
            });
            None
        }
        WM_WINDOWPOSCHANGED => {
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                with_win(|w| {
                    if w.shown {
                        (w.gx, w.gy) = (r.left + w.margin() as i32, r.top + w.margin() as i32);
                    }
                });
            }
            None
        }
        WM_DPICHANGED => {
            // SAFETY: WM_DPICHANGED's lParam points to the suggested window rect.
            let r = *(lp.0 as *const RECT);
            with_win(|w| {
                let mon = textsize::monitor_at(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 });
                w.set_scale(fitted((wp.0 & 0xFFFF) as f32 / 96.0, &mon));
                (w.gx, w.gy) = (r.left + w.margin() as i32, r.top + w.margin() as i32);
                w.redraw();
            });
            None
        }
        WM_MOUSEMOVE => {
            with_win(|w| {
                let (x, y) = at(w);
                w.on_move(x, y);
            });
            None
        }
        WM_MOUSELEAVE => {
            with_win(|w| {
                w.tracking = false;
                w.set_hover(None);
            });
            None
        }
        WM_LBUTTONDOWN => {
            SetCapture(hwnd);
            with_win(|w| {
                let (x, y) = at(w);
                w.on_down(x, y);
            });
            None
        }
        WM_LBUTTONUP => {
            let shut = with_win(|w| {
                let p = at(w);
                w.on_up(Some(p))
            });
            let _ = ReleaseCapture();
            shut
        }
        // The mouse was taken away (Alt+Tab, a system prompt): a slider ends where it was.
        WM_CAPTURECHANGED => with_win(|w| w.on_up(None)),
        WM_KEYDOWN => {
            let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
            // Bit 30: the key was already down (auto-repeat).
            with_win(|w| w.on_key(VIRTUAL_KEY(wp.0 as u16), down(VK_CONTROL), down(VK_SHIFT), lp.0 & (1 << 30) != 0))
        }
        WM_CLOSE | WM_WELCOME_CLOSE => Some(true),
        WM_TIMER if wp.0 == TIMER_ANIM => {
            with_win(|w| w.tick());
            None
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    };
    if shut == Some(true) {
        close(hwnd);
    }
    LRESULT(0)
}
