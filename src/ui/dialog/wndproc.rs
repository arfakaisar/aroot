//! Input: hit-tests, buttons, keys, and the window procedure.

use super::*;
use crate::ui::widgets::xy;

/// What an input event asks for, done outside the state borrow.
pub(super) enum Out {
    None,
    Close,
    Exit(Exit),
    MoreInfo,
    /// About Aroot: ask GitHub for the latest release / its page in the browser.
    CheckUpdates,
    ReleasePage,
}

pub(super) unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mine = WINS.with(|c| c.try_borrow().map(|v| v.iter().any(|d| d.fg == hwnd)).unwrap_or(true));
    if !mine {
        // The alert's glass host (or a window already being destroyed).
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    match msg {
        WM_NCHITTEST => {
            let (sx, sy) = xy(lp);
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            let cap = with_dlg(hwnd, |d| {
                let (x, y) = ((sx - wr.left) as f32 - d.m, (sy - wr.top) as f32 - d.m);
                d.movable() && x >= 0.0 && y >= 0.0 && x < d.w && y < d.h && d.hit_at(x, y).is_none()
            })
            .unwrap_or(false);
            return LRESULT((if cap { HTCAPTION } else { HTCLIENT }) as isize);
        }
        WM_SETCURSOR => {
            SetCursor(Some(arrow_cursor()));
            return LRESULT(1);
        }
        WM_ACTIVATE => {
            let on = (wp.0 & 0xFFFF) as u32 != WA_INACTIVE;
            with_dlg(hwnd, |d| {
                d.active = on;
                if d.shown {
                    d.redraw();
                }
            });
            return LRESULT(0);
        }
        WM_WINDOWPOSCHANGED => {
            // Moved by its background (HTCAPTION): follow.
            let mut wr = RECT::default();
            if GetWindowRect(hwnd, &mut wr).is_ok() {
                with_dlg(hwnd, |d| {
                    if d.shown && d.movable() {
                        d.gx = wr.left + d.m as i32;
                        d.gy = wr.top + d.m as i32;
                    }
                });
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let s = (wp.0 & 0xFFFF) as f32 / 96.0;
            let r = *(lp.0 as *const RECT);
            with_dlg(hwnd, |d| {
                let mon = textsize::monitor_at(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 });
                d.set_scale(text_zoomed(s, &mon));
                d.gx = r.left + d.m as i32;
                d.gy = r.top + d.m as i32;
                d.redraw();
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            with_dlg(hwnd, |d| {
                if !d.tracking {
                    d.tracking = wg::track_leave(hwnd);
                }
                let h = d.hit_at(x as f32 - d.m, y as f32 - d.m);
                d.set_hover(h);
            });
            return LRESULT(0);
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            with_dlg(hwnd, |d| {
                d.tracking = false;
                d.set_hover(None);
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = xy(lp);
            SetCapture(hwnd);
            with_dlg(hwnd, |d| d.on_press(x as f32 - d.m, y as f32 - d.m));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            let _ = ReleaseCapture();
            if let Some(out) = with_dlg(hwnd, |d| d.on_release(x as f32 - d.m, y as f32 - d.m)) {
                run_out(hwnd, out);
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let d = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
            with_dlg(hwnd, |dl| {
                let up = crate::ui::widgets::wheel_rows(&mut dl.wheel, d, 3);
                if let Body::Force { rows, scroll, confirm: false, .. } = &mut dl.body {
                    let max = rows.len().saturating_sub(FQ_ROWS) as i32;
                    let n = (*scroll as i32 - up).clamp(0, max) as usize;
                    if n != *scroll {
                        *scroll = n;
                        dl.redraw();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            // (WM_SYSKEYDOWN goes to DefWindowProc: Alt+F4 sends WM_CLOSE = Cancel.)
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let vk = VIRTUAL_KEY(wp.0 as u16);
            // lParam bit 30: the key was already down (auto-repeat).
            let repeat = lp.0 & (1 << 30) != 0;
            if let Some(out) = with_dlg(hwnd, |d| d.on_key(vk, ctrl, shift, repeat)) {
                run_out(hwnd, out);
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            // Alt+F4: Cancel / close.
            close(hwnd);
            return LRESULT(0);
        }
        WM_TIMER => {
            match wp.0 {
                TIMER_FADE => {
                    with_dlg(hwnd, |d| {
                        let (_, running) = fade_alpha(d.fade);
                        if !running {
                            d.fade = None;
                            let _ = KillTimer(Some(hwnd), TIMER_FADE);
                        }
                        d.present_alpha();
                    });
                }
                TIMER_COUNT => {
                    let _ = KillTimer(Some(hwnd), TIMER_COUNT);
                    let due = with_dlg(hwnd, |d| {
                        let Body::Alert { exit, deadline, .. } = &d.body else { return None };
                        if Instant::now() >= *deadline {
                            return Some(*exit);
                        }
                        d.redraw();
                        d.arm_countdown();
                        None
                    });
                    match due {
                        Some(Some(e)) => run_out(hwnd, Out::Exit(e)),
                        // Busy: try again shortly.
                        None => {
                            SetTimer(Some(hwnd), TIMER_COUNT, 50, None);
                        }
                        Some(None) => {}
                    }
                }
                TIMER_HUNG => {
                    with_dlg(hwnd, |d| d.check_hung());
                }
                TIMER_SPIN => {
                    let _ = KillTimer(Some(hwnd), TIMER_SPIN);
                    with_dlg(hwnd, |d| {
                        if matches!(d.body, Body::Aroot { upd: Upd::Checking(_) }) {
                            d.redraw();
                            d.arm_spin();
                        }
                    });
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_DLG_ICONS => {
            if with_dlg(hwnd, |d| {
                d.take_icons();
                if d.shown {
                    d.redraw();
                }
            })
            .is_none()
            {
                let _ = PostMessageW(Some(hwnd), msg, wp, lp);
            }
            return LRESULT(0);
        }
        WM_DLG_DATA => {
            let me = hwnd.0 as isize;
            let data = ABOUT_DATA.lock().ok().and_then(|mut g| {
                // Drop data left for a window closed before it came (game mode).
                g.retain(|d| d.0 == me || unsafe { IsWindow(Some(HWND(d.0 as *mut _))).as_bool() });
                g.iter().position(|d| d.0 == me).map(|i| g.remove(i))
            });
            if let Some((_, info, wall)) = data {
                let busy = WINS.with(|c| c.try_borrow_mut().is_err());
                if busy {
                    // Re-entered: keep the data and try again from the queue.
                    if let Ok(mut g) = ABOUT_DATA.lock() {
                        g.push((me, info, wall));
                    }
                    let _ = PostMessageW(Some(hwnd), msg, wp, lp);
                    return LRESULT(0);
                }
                let ok = with_dlg(hwnd, |d| {
                    let rt: ID2D1RenderTarget = (*d.surf.rt).clone();
                    d.wall_bmp = wall.as_ref().and_then(|p| icons::to_bitmap(&rt, p));
                    // The bitmap is all that draws (its render target stays): the pixels go.
                    d.body = Body::About { info: Some(info), wall: None };
                    d.start(true);
                });
                if ok.is_some() {
                    show(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_DLG_UPDATE => {
            if WINS.with(|c| c.try_borrow_mut().is_err()) {
                // Re-entered: the answer stays, try again from the queue.
                let _ = PostMessageW(Some(hwnd), msg, wp, lp);
                return LRESULT(0);
            }
            with_dlg(hwnd, |d| {
                let Body::Aroot { upd } = &mut d.body else { return };
                if let Some(o) = crate::system::update::take() {
                    *upd = Upd::Done(o);
                    d.redraw();
                }
            });
            return LRESULT(0);
        }
        WM_DLG_CLOSE => {
            close(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

impl Dlg {
    pub(super) fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        // Last drawn wins (buttons over the list, the sheet over everything).
        self.hits.iter().rev().find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map(|(h, _)| *h)
    }

    pub(super) fn movable(&self) -> bool {
        !self.alert_like()
    }

    // ------------------------------------------------------------ input

    pub(super) fn set_hover(&mut self, h: Option<Hit>) {
        let h = h.filter(|h| *h != Hit::Inert);
        if h != self.hover {
            self.hover = h;
            self.redraw();
        }
    }

    pub(super) fn on_press(&mut self, x: f32, y: f32) {
        let h = self.hit_at(x, y);
        if let (Some(Hit::Row(i)), Body::Force { sel, .. }) = (h, &mut self.body) {
            *sel = Some(i);
        }
        self.press = h.filter(|h| !matches!(h, Hit::Inert | Hit::Row(_)));
        self.hover = self.press;
        self.redraw();
    }

    pub(super) fn on_release(&mut self, x: f32, y: f32) -> Out {
        let p = self.press.take();
        let h = self.hit_at(x, y);
        self.redraw();
        match p {
            Some(p) if Some(p) == h => self.activate_hit(p),
            _ => Out::None,
        }
    }

    pub(super) fn activate_hit(&mut self, h: Hit) -> Out {
        match (&mut self.body, h) {
            (_, Hit::Close) => Out::Close,
            (Body::Alert { exit, .. }, Hit::Btn(b)) => {
                if b == 1 {
                    Out::Exit(*exit)
                } else {
                    Out::Close
                }
            }
            (Body::About { .. }, Hit::Btn(0)) => Out::MoreInfo,
            (Body::Aroot { upd }, Hit::Btn(0)) => upd.click(),
            (Body::Force { sel, confirm, .. }, Hit::Btn(0)) => {
                if sel.is_some() {
                    *confirm = true;
                    self.focus = 11;
                    self.redraw();
                }
                Out::None
            }
            (Body::Force { confirm, .. }, Hit::Btn(10)) => {
                *confirm = false;
                self.focus = 0;
                self.redraw();
                Out::None
            }
            (Body::Force { .. }, Hit::Btn(11)) => {
                self.force_quit_selected();
                Out::None
            }
            _ => Out::None,
        }
    }

    /// `repeat` = an auto-repeat of a held key: it never confirms or presses a button (holding
    /// Return from Spotlight's "restart" must not restart the PC).
    pub(super) fn on_key(&mut self, vk: VIRTUAL_KEY, ctrl: bool, shift: bool, repeat: bool) -> Out {
        if repeat && (vk == VK_RETURN || vk == VK_SPACE) {
            return Out::None;
        }
        let confirm = matches!(self.body, Body::Force { confirm: true, .. });
        // Buttons in Tab order (ids), the default one, and Esc's.
        let (order, default): (Vec<u8>, Option<u8>) = match &self.body {
            Body::Alert { .. } => (vec![0, 1], Some(1)),
            Body::About { .. } => (vec![0], None),
            Body::Aroot { upd } => (vec![0], upd.prominent().then_some(0)),
            Body::Force { sel, .. } => {
                if confirm {
                    (vec![10, 11], Some(11))
                } else {
                    (vec![0], sel.map(|_| 0))
                }
            }
        };
        match vk {
            VK_ESCAPE => {
                if confirm {
                    return self.activate_hit(Hit::Btn(10));
                }
                Out::Close
            }
            _ if ctrl && vk == VIRTUAL_KEY(b'W' as u16) => Out::Close,
            VK_RETURN => match default {
                Some(b) => self.activate_hit(Hit::Btn(b)),
                None if self.kbd => self.activate_hit(Hit::Btn(self.focus)),
                None => Out::None,
            },
            VK_SPACE if self.kbd && order.contains(&self.focus) => self.activate_hit(Hit::Btn(self.focus)),
            VK_TAB | VK_LEFT | VK_RIGHT if order.len() > 1 || vk == VK_TAB => {
                if !self.kbd || !order.contains(&self.focus) {
                    self.kbd = true;
                    self.focus = order[0];
                } else {
                    let i = order.iter().position(|&b| b == self.focus).unwrap_or(0);
                    let back = shift || vk == VK_LEFT;
                    let n = order.len();
                    self.focus = order[if back { (i + n - 1) % n } else { (i + 1) % n }];
                }
                self.redraw();
                Out::None
            }
            VK_UP => {
                self.move_sel(|s, _| Some(s.map(|i| i.saturating_sub(1)).unwrap_or(0)));
                Out::None
            }
            VK_DOWN => {
                self.move_sel(|s, _| Some(s.map(|i| i + 1).unwrap_or(0)));
                Out::None
            }
            VK_HOME | VK_PRIOR if !confirm => {
                self.move_sel(|_, _| Some(0));
                Out::None
            }
            VK_END | VK_NEXT if !confirm => {
                self.move_sel(|_, n| Some(n - 1));
                Out::None
            }
            _ => Out::None,
        }
    }
}
