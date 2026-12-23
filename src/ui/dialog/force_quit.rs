//! Force Quit Applications: the list (never a game, aroot, Explorer or a system process), the confirmation sheet, and every action that ends a process or the session (`TerminateProcess` after a fresh check, `ExitWindowsEx` after the alert).

use super::*;

pub fn force_quit_open() -> bool {
    find(|d| matches!(d.body, Body::Force { .. })).is_some()
}

/// The row of `was` in a newer list: the one with a window of it, else (its windows are other ones
/// now) the one of its name with a process of it. A name alone may be another app's.
pub(super) fn find_row(rows: &[FqRow], was: &FqRow) -> Option<usize> {
    rows.iter()
        .position(|r| r.windows.iter().any(|h| was.windows.contains(h)))
        .or_else(|| rows.iter().position(|r| r.name == was.name && r.pids.iter().any(|p| was.pids.contains(p))))
}

/// The dock's app list changed while Force Quit is open.
pub fn update_force_quit(mut apps: Vec<RunningApp>) {
    WINS.with(|c| {
        if let Ok(mut v) = c.try_borrow_mut() {
            for d in v.iter_mut() {
                if let Body::Force { rows, sel, scroll, guard, procs, confirm, .. } = &mut d.body {
                    let now = build_rows(std::mem::take(&mut apps), guard, procs);
                    let found = sel.and_then(|i| rows.get(i)).and_then(|r| find_row(&now, r));
                    *rows = now;
                    // The app the open sheet names is gone: the sheet goes too (never let it
                    // fall to another row, whose app Return would then end).
                    if found.is_none() {
                        *confirm = false;
                    }
                    *sel = found.or(if rows.is_empty() { None } else { Some(0) });
                    *scroll = clamp_scroll(*scroll, rows.len(), *sel);
                    d.request_icons();
                    if d.shown {
                        d.redraw();
                    }
                    return;
                }
            }
        }
    });
}

/// Processes that are part of Windows itself (never listed).
pub(super) const SYSTEM_EXES: [&str; 22] = [
    "explorer.exe",
    "applicationframehost.exe",
    "dwm.exe",
    "csrss.exe",
    "winlogon.exe",
    "wininit.exe",
    "lsass.exe",
    "services.exe",
    "smss.exe",
    "svchost.exe",
    "sihost.exe",
    "ctfmon.exe",
    "fontdrvhost.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "searchapp.exe",
    "textinputhost.exe",
    "lockapp.exe",
    "runtimebroker.exe",
    "logonui.exe",
    "aroot.exe",
];

/// A Store app's frame (ApplicationFrameHost) hosts the app's CoreWindow: its pid is the app.
pub(super) fn core_window_pid(frame: HWND, frame_pid: u32) -> Option<u32> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let st = &mut *(lp.0 as *mut (u32, u32));
        if sysinfo::class_name(h) == "Windows.UI.Core.CoreWindow" {
            let pid = sysinfo::window_pid(h);
            if pid != st.0 {
                st.1 = pid;
                return FALSE;
            }
        }
        TRUE
    }
    let mut st = (frame_pid, 0u32);
    unsafe {
        let _ = EnumChildWindows(Some(frame), Some(cb), LPARAM(&mut st as *mut _ as isize));
    }
    (st.1 != 0).then_some(st.1)
}

/// The rows Force Quit may show: process names from a Toolhelp snapshot (no handle opened).
pub(super) fn build_rows(apps: Vec<RunningApp>, guard: &Guard, procs: &mut ProcCache) -> Vec<FqRow> {
    let me = unsafe { GetCurrentProcessId() };
    procs.begin_pass();
    let mut rows = Vec::new();
    for a in apps {
        let mut pids: Vec<(u32, String)> = Vec::new();
        let mut wins = Vec::new();
        for h in a.windows {
            if unsafe { !IsWindow(Some(h)).as_bool() } {
                continue;
            }
            let mut pid = sysinfo::window_pid(h);
            let Some(mut name) = procs.name(pid) else { continue };
            if name.eq_ignore_ascii_case("applicationframehost.exe") {
                let Some(p) = core_window_pid(h, pid) else { continue };
                pid = p;
                let Some(n) = procs.name(pid) else { continue };
                name = n;
            }
            let lname = name.to_lowercase();
            // Windows on our desktop are in our session: no per-process query (no handle) needed.
            // Never a game, listed or detected by its window (ADR-026).
            if pid <= 4 || pid == me || SYSTEM_EXES.contains(&lname.as_str()) || guard.protect(&lname) || sysinfo::is_game_pid(pid) {
                continue;
            }
            wins.push(h);
            if !pids.iter().any(|(p, _)| *p == pid) {
                pids.push((pid, lname));
            }
        }
        if pids.is_empty() {
            continue;
        }
        let hung = wins.iter().any(|&h| unsafe { IsHungAppWindow(h).as_bool() });
        rows.push(FqRow { name: a.name, icon: a.icon, windows: wins, pids, hung });
    }
    rows
}

/// Force quit one app: every process of it, after checking with a fresh snapshot that each pid
/// still runs the exe we listed (PID reuse) and is not a game. Returns how many ended.
pub(super) fn terminate(row: &FqRow, guard: &Guard) -> usize {
    let mut procs = ProcCache::default();
    procs.begin_pass();
    let mut n = 0;
    for (pid, lname) in &row.pids {
        if guard.protect(lname) || SYSTEM_EXES.contains(&lname.as_str()) || crate::system::sysinfo::is_game_pid(*pid) {
            log(&format!("force quit: skipped pid {pid} ({lname}): protected"));
            continue;
        }
        // Still the same process: the same exe, and one of the row's windows still belongs to
        // it (another instance of the exe that got the pid since has none of them).
        let now = procs.name(*pid).map(|s| s.to_lowercase());
        let owns = row.windows.iter().any(|&h| unsafe { IsWindow(Some(h)).as_bool() } && {
            let wp = sysinfo::window_pid(h);
            wp == *pid || core_window_pid(h, wp) == Some(*pid)
        });
        if now.as_deref() != Some(lname.as_str()) || !owns {
            log(&format!("force quit: skipped pid {pid} ({lname}): no longer the same process"));
            continue;
        }
        unsafe {
            match OpenProcess(PROCESS_TERMINATE, false, *pid) {
                Ok(h) => {
                    match TerminateProcess(h, 1) {
                        Ok(()) => n += 1,
                        Err(e) => log(&format!("force quit {lname} ({pid}): {e}")),
                    }
                    let _ = CloseHandle(h);
                }
                Err(e) => log(&format!("force quit {lname} ({pid}): cannot open: {e}")),
            }
        }
    }
    log(&format!("force quit '{}': {n} of {} processes ended", row.name, row.pids.len()));
    n
}

/// The Force Quit list's first row after the list changed: never past the end, and the
/// selected row stays in view.
pub(super) fn clamp_scroll(scroll: usize, n: usize, sel: Option<usize>) -> usize {
    let mut s = scroll.min(n.saturating_sub(FQ_ROWS));
    if let Some(i) = sel {
        if i < s {
            s = i;
        } else if i >= s + FQ_ROWS {
            s = i + 1 - FQ_ROWS;
        }
    }
    s
}

pub(super) fn run_out(hwnd: HWND, out: Out) {
    match out {
        Out::None => {}
        Out::Close => close(hwnd),
        Out::Exit(Exit::ToExplorer) => {
            close(hwnd);
            log("Restart with Explorer confirmed");
            let h = crate::app::ctrl_hwnd();
            unsafe {
                let _ = PostMessageW(Some(h), crate::shell::WM_APP_SHELL, WPARAM(crate::shell::OP_TO_EXPLORER), LPARAM(0));
            }
        }
        Out::Exit(e) => {
            close(hwnd);
            log(&format!("{} confirmed", e.verb()));
            shell::exit_windows(e.flags());
        }
        Out::MoreInfo => {
            shell::shell_open("ms-settings:about", None);
        }
        Out::CheckUpdates => start_check(hwnd),
        Out::ReleasePage => shell::open_async(crate::system::update::RELEASE_PAGE, None),
    }
}

impl Dlg {
    // ------------------------------------------------------------ Force Quit

    pub(super) fn force_list_rect(&self) -> D2D_RECT_F {
        let s = self.s;
        let w = FQ_W * s;
        let top = TITLE_H * s + 8.0 * s + self.force_desc().map(|t| t.h).unwrap_or(17.0 * s) + 14.0 * s;
        rf(20.0 * s, top.round(), w - 20.0 * s, (top + FQ_ROWS as f32 * ROW_H * s + 10.0 * s).round())
    }

    pub(super) fn force_desc(&self) -> Option<Text> {
        self.text(&self.f.body, "If an app doesn\u{2019}t respond for a while, select its name and click Force Quit.", FQ_W * self.s - 40.0 * self.s)
    }

    pub(super) fn force_button(&self) -> D2D_RECT_F {
        let s = self.s;
        let l = self.force_list_rect();
        let bw = (self.gfx.measure(&self.f.btn, "Force Quit") + 40.0 * s).max(104.0 * s);
        let y = l.bottom + 16.0 * s;
        rf((l.right - bw).round(), y, l.right, y + BTN_H * s)
    }

    pub(super) fn force_height(&self) -> f32 {
        (self.force_button().bottom + 18.0 * self.s).ceil()
    }

    pub(super) unsafe fn draw_force(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let Body::Force { rows, sel, scroll, confirm, .. } = &self.body else { return };
        let s = self.s;
        let w = self.w;
        let pal = self.pal;
        self.window_body(rt, brush);
        self.traffic_lights(rt, brush, hits);
        // Title.
        if let Some(t) = self.text(&self.f.title, "Force Quit Applications", w - 160.0 * s) {
            brush.SetColor(&if self.active { pal.text } else { pal.text2 });
            rt.DrawTextLayout(pt(80.0 * s, ((TITLE_H * s - t.h) / 2.0).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        if let Some(t) = self.force_desc() {
            brush.SetColor(&pal.text);
            rt.DrawTextLayout(pt(20.0 * s, (TITLE_H * s + 8.0 * s).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        // List box.
        let l = self.force_list_rect();
        let lr = 8.0 * s;
        brush.SetColor(&if pal.hc { pal.opaque.unwrap_or(pal.glass) } else if pal.dark { col(0.11, 0.11, 0.115, 1.0) } else { col(1.0, 1.0, 1.0, 1.0) });
        rt.FillRoundedRectangle(&rr(l.left, l.top, l.right, l.bottom, lr), brush);
        brush.SetColor(&if pal.hc { pal.text } else if pal.dark { col(1.0, 1.0, 1.0, 0.10) } else { col(0.0, 0.0, 0.0, 0.11) });
        rt.DrawRoundedRectangle(&rr(l.left + 0.5, l.top + 0.5, l.right - 0.5, l.bottom - 0.5, lr - 0.5), brush, 1.0, None);
        hits.push((Hit::Inert, l));
        let inner = rf(l.left + 5.0 * s, l.top + 5.0 * s, l.right - 5.0 * s, l.bottom - 5.0 * s);
        rt.PushAxisAlignedClip(&inner, D2D1_ANTIALIAS_MODE_ALIASED);
        if rows.is_empty() {
            if let Some(t) = self.text(&self.f.btn, "No apps to force quit", inner.right - inner.left) {
                brush.SetColor(&pal.text2);
                rt.DrawTextLayout(pt(inner.left, ((inner.top + inner.bottom - t.h) / 2.0).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
        }
        let suffix = " (not responding)";
        let suffix_w = self.gfx.measure(&self.f.row, suffix);
        for (i, row) in rows.iter().enumerate().skip(*scroll).take(FQ_ROWS) {
            let y = inner.top + (i - scroll) as f32 * ROW_H * s;
            let rr_ = rf(inner.left, y, inner.right, y + ROW_H * s);
            let selected = *sel == Some(i);
            if selected {
                brush.SetColor(&if self.active { pal.accent } else if pal.dark { col(1.0, 1.0, 1.0, 0.14) } else { col(0.0, 0.0, 0.0, 0.09) });
                rt.FillRoundedRectangle(&rr(rr_.left, rr_.top, rr_.right, rr_.bottom, 4.0 * s), brush);
            }
            let ic = 20.0 * s;
            let ix = rr_.left + 8.0 * s;
            let iy = ((rr_.top + rr_.bottom - ic) / 2.0).round();
            self.app_icon(rt, brush, &row.icon, rf(ix, iy, ix + ic, iy + ic), 20.0);
            let tx = ix + ic + 8.0 * s;
            let avail = rr_.right - 8.0 * s - tx;
            let on = selected && self.active;
            let name = fit_text(&self.gfx, &self.f.row, &row.name, if row.hung { avail - suffix_w } else { avail });
            if let Some(t) = self.text(&self.f.row, &name, avail) {
                let ty = ((rr_.top + rr_.bottom - t.h) / 2.0).round();
                brush.SetColor(&if on { pal.on_accent } else { pal.text });
                rt.DrawTextLayout(pt(tx, ty), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                if row.hung {
                    let nw = self.gfx.measure(&self.f.row, &name);
                    if let Some(st) = self.text(&self.f.row, suffix, suffix_w + 4.0 * s) {
                        brush.SetColor(&if on { with_a(pal.on_accent, 0.85) } else { pal.red });
                        rt.DrawTextLayout(pt(tx + nw, ty), &st.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
            }
            hits.push((Hit::Row(i), rr_));
        }
        rt.PopAxisAlignedClip();
        if rows.len() > FQ_ROWS {
            // Overlay scroll indicator.
            let track = inner.bottom - inner.top - 4.0 * s;
            let len = (track * FQ_ROWS as f32 / rows.len() as f32).max(24.0 * s);
            let pos = inner.top + 2.0 * s + (track - len) * (*scroll as f32 / (rows.len() - FQ_ROWS) as f32);
            brush.SetColor(&with_a(pal.text, 0.28));
            rt.FillRoundedRectangle(&rr(l.right - 7.0 * s, pos, l.right - 3.5 * s, pos + len, 1.75 * s), brush);
        }
        let b = self.force_button();
        self.button(rt, brush, Hit::Btn(0), b, "Force Quit", if sel.is_some() { Look::Default } else { Look::Disabled }, hits);
        if *confirm {
            if let Some(row) = sel.and_then(|i| rows.get(i)) {
                self.draw_sheet(rt, brush, row, hits);
            }
        }
    }

    pub(super) fn sheet_card(&self, row: &FqRow) -> Card {
        let title = format!("Do you want to force \u{201C}{}\u{201D} to quit?", row.name);
        let info = "You will lose any unsaved changes.";
        self.card(&title, info, info, (SHEET_W * self.s).round())
    }

    /// Confirmation sheet over the Force Quit window: the window dims, an alert card hangs
    /// from under the title bar. Only its buttons take clicks.
    pub(super) unsafe fn draw_sheet(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, row: &FqRow, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let s = self.s;
        hits.clear();
        let body = rf(0.0, 0.0, self.w, self.h);
        if let Some(g) = self.gfx.rounded(body, WIN_R * s) {
            brush.SetColor(&col(0.0, 0.0, 0.0, if self.pal.dark { 0.38 } else { 0.20 }));
            rt.FillGeometry(&g, brush, None);
        }
        hits.push((Hit::Inert, body));
        let c = self.sheet_card(row);
        let ox = ((self.w - c.w) / 2.0).round();
        let oy = (TITLE_H * s + 4.0 * s).round();
        let r = rf(ox, oy, ox + c.w, oy + c.h);
        let radius = ALERT_R * s;
        self.shadow(rt, brush, r, radius);
        let bg = if self.pal.hc {
            self.pal.opaque.unwrap_or(self.pal.glass)
        } else if self.pal.dark {
            col(0.20, 0.20, 0.21, 1.0)
        } else {
            col(0.975, 0.975, 0.98, 1.0)
        };
        brush.SetColor(&bg);
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, radius), brush);
        brush.SetColor(&if self.pal.hc { self.pal.text } else if self.pal.dark { col(1.0, 1.0, 1.0, 0.13) } else { col(0.0, 0.0, 0.0, 0.08) });
        rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, radius - 0.5), brush, 1.0, None);
        self.draw_card(rt, brush, &c, ox, oy, ("Cancel", "Force Quit"), CardIcon::App(row.icon.clone()), hits, (10, 11));
    }

    pub(super) fn force_quit_selected(&mut self) {
        let Body::Force { rows, sel, scroll, confirm, guard, .. } = &mut self.body else { return };
        *confirm = false;
        if let Some(i) = *sel {
            // The row stays when nothing ended (an elevated app, access denied), unless its
            // windows are gone anyway.
            if i < rows.len() && (terminate(&rows[i], guard) > 0 || rows[i].windows.iter().all(|&h| unsafe { !IsWindow(Some(h)).as_bool() })) {
                rows.remove(i);
                *sel = if rows.is_empty() { None } else { Some(i.min(rows.len() - 1)) };
                *scroll = clamp_scroll(*scroll, rows.len(), *sel);
            }
        }
        self.focus = 0;
        self.redraw();
    }

    pub(super) fn move_sel(&mut self, to: impl Fn(Option<usize>, usize) -> Option<usize>) {
        if let Body::Force { rows, sel, scroll, confirm: false, .. } = &mut self.body {
            if rows.is_empty() {
                return;
            }
            *sel = to(*sel, rows.len()).map(|i| i.min(rows.len() - 1));
            if let Some(i) = *sel {
                if i < *scroll {
                    *scroll = i;
                } else if i >= *scroll + FQ_ROWS {
                    *scroll = i + 1 - FQ_ROWS;
                }
            }
            self.redraw();
        }
    }

    /// Every 2 s while Force Quit is open: "(not responding)" and closed windows.
    pub(super) fn check_hung(&mut self) {
        let Body::Force { rows, sel, scroll, confirm, .. } = &mut self.body else { return };
        let mut changed = false;
        for r in rows.iter_mut() {
            r.windows.retain(|&h| unsafe { IsWindow(Some(h)).as_bool() });
            let hung = r.windows.iter().any(|&h| unsafe { IsHungAppWindow(h).as_bool() });
            if hung != r.hung {
                r.hung = hung;
                changed = true;
            }
        }
        let before = rows.len();
        // The selected row's place once the closed ones are gone (None: it is one of them).
        let found = sel.filter(|&i| rows.get(i).is_some_and(|r| !r.windows.is_empty())).map(|i| rows[..i].iter().filter(|r| !r.windows.is_empty()).count());
        rows.retain(|r| !r.windows.is_empty());
        if rows.len() != before {
            changed = true;
            // The app the open sheet names is gone: close the sheet, never retarget it.
            if found.is_none() {
                *confirm = false;
            }
            *sel = found.or(if rows.is_empty() { None } else { Some(0) });
            *scroll = clamp_scroll(*scroll, rows.len(), *sel);
        }
        if changed {
            self.redraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sheet_stays_with_its_app() {
        let row = |name: &str, windows: &[usize], pids: &[u32]| FqRow {
            name: name.into(),
            icon: String::new(),
            windows: windows.iter().map(|&h| HWND(h as *mut _)).collect(),
            pids: pids.iter().map(|&p| (p, "a.exe".into())).collect(),
            hung: false,
        };
        let was = row("Player", &[0x20, 0x21], &[8]);
        // Another app of the same name comes first in the list.
        let rows = [row("Player", &[0x10], &[7]), row("Player", &[0x21], &[8])];
        assert_eq!(find_row(&rows, &was), Some(1));
        assert_eq!(find_row(&rows[..1], &was), None, "it is gone: the other one is not it");
        // New windows of the same process; a web app of the same browser process is another app.
        let rows = [row("Mail", &[0x40], &[8]), row("Player", &[0x30], &[8])];
        assert_eq!(find_row(&rows, &was), Some(1));
    }
}
