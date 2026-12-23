//! The hidden EDIT that holds the note, read back into the view, and its keys. Lines wrap in our
//! layout, not in the EDIT's, so the keys that go by lines are answered here.

use super::*;

pub(super) fn key_down(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}

/// Read the EDIT's text and selection into the view.
pub(super) fn sync_from_edit() {
    let Some((_, _, edit)) = wins() else { return };
    let (text, a, b) = tf::edit_text(edit);
    with(|c| {
        c.sync_queued = false;
        let v = &mut c.view;
        // The caret is the end that moved: the other one is the anchor.
        let caret = match (a == b, (a, b) == v.sel) {
            (false, true) => v.caret,
            (false, false) if b != v.anchor() => b,
            _ => a,
        };
        let changed = text != v.text;
        let moved = (a, b) != v.sel || caret != v.caret || !v.caret_on;
        v.sel = (a, b);
        v.caret = caret;
        if changed {
            v.text = text;
            if !v.text.is_empty() {
                c.next_note();
            }
            // (Not while closed: the message waits there for the next time.)
            if c.open && matches!(c.view.open_panel(), Panel::Targets | Panel::Message(_)) {
                c.view.set_panel(Panel::None);
            }
        }
        if changed || moved {
            c.view.sync();
            c.refresh();
        }
        c.restart_caret();
        c.align_edit();
    });
}

/// Select in the EDIT from `anchor` to the caret at `i`.
pub(super) fn select(edit: HWND, anchor: u32, i: u32) {
    tf::set_sel(edit, anchor as usize, i as isize);
    sync_from_edit();
    with(|c| {
        if c.view.caret != i {
            c.view.caret = i;
            c.view.sync();
            c.refresh();
        }
    });
}

/// Ask for a sync after the EDIT handled a message (one at a time).
pub(super) fn queue_sync() {
    if let Some(Some(fg)) = with(|c| (!std::mem::replace(&mut c.sync_queued, true)).then_some(c.fg)) {
        unsafe {
            let _ = PostMessageW(Some(fg), WM_CAP_SYNC, WPARAM(0), LPARAM(0));
        }
    }
}

impl Cap {
    /// Where a key that goes by lines takes the caret.
    fn line_key(&mut self, vk: VIRTUAL_KEY) -> Option<u32> {
        let v = &self.view;
        let lines = v.lines();
        let last = lines.len().checked_sub(1)?;
        let k = View::line_of(&lines, v.caret);
        let page = LINES_MAX as usize - 1;
        let to = match vk {
            VK_HOME => return Some(lines[k].start),
            VK_END => return Some(lines[k].end),
            VK_UP => k.checked_sub(1),
            VK_DOWN => (k < last).then_some(k + 1),
            VK_PRIOR => (k > 0).then(|| k.saturating_sub(page)),
            VK_NEXT => (k < last).then(|| (k + page).min(last)),
            _ => return None,
        };
        let x = self.goal_x.unwrap_or_else(|| v.caret_at().0);
        self.goal_x = Some(x);
        Some(match to {
            Some(t) => v.index_on(&lines, t, x),
            // Up on the first line, Down on the last: to the end of the text.
            None if matches!(vk, VK_UP | VK_PRIOR) => 0,
            None => lines[last].end,
        })
    }
}

pub(super) unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    let newline = || {
        tf::replace_sel(hwnd, "\r\n");
        sync_from_edit();
        LRESULT(0)
    };
    match msg {
        // The mouse belongs to the window (it maps clicks with the layout that drew the text).
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        WM_SYSKEYDOWN if wp.0 == VK_RETURN.0 as usize => return newline(),
        WM_SYSCHAR if wp.0 == 0x0D => return LRESULT(0),
        // The IME begins a word: that is the next note too.
        WM_IME_STARTCOMPOSITION => {
            with(|c| {
                c.composing = true;
                c.next_note();
                c.refresh();
            });
        }
        WM_IME_ENDCOMPOSITION => {
            with(|c| c.composing = false);
        }
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            // (AltGr comes as Ctrl+Alt: it types a character, never a shortcut.)
            let (ctrl, shift) = (key_down(VK_CONTROL) && !key_down(VK_MENU), key_down(VK_SHIFT));
            let list = with(|c| *c.view.open_panel() == Panel::Targets).unwrap_or(false);
            if !matches!(vk, VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT | VK_SHIFT) {
                with(|c| c.goal_x = None);
            }
            match vk {
                VK_RETURN if shift => return newline(),
                // Held down it saves once: its repeats would refuse the empty field.
                VK_RETURN if lp.0 & (1 << 30) != 0 => return LRESULT(0),
                VK_RETURN => {
                    save(hwnd);
                    return LRESULT(0);
                }
                VK_TAB | VK_UP | VK_DOWN if !ctrl && (list || vk == VK_TAB) => {
                    let back = if vk == VK_TAB { shift } else { vk == VK_UP };
                    let n = with(|c| c.step_target(if back { -1 } else { 1 })).unwrap_or(0);
                    if n > 0 {
                        drop_front(hwnd, n);
                        // (A changed text closes the list; this was not typing.)
                        with(|c| c.show_panel(Panel::Targets));
                    }
                    return LRESULT(0);
                }
                VK_ESCAPE => {
                    let panel = with(|c| {
                        let on = matches!(c.view.open_panel(), Panel::Targets | Panel::Message(_));
                        if on {
                            c.show_panel(Panel::None);
                        }
                        on
                    });
                    if panel == Some(true) {
                        // Back at the field.
                    } else if GetWindowTextLengthW(hwnd) > 0 {
                        tf::set_sel(hwnd, 0, -1);
                        tf::replace_sel(hwnd, "");
                        sync_from_edit();
                    } else {
                        close();
                    }
                    return LRESULT(0);
                }
                VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT | VK_HOME | VK_END if !ctrl => {
                    sync_from_edit();
                    let to = with(|c| {
                        let anchor = c.view.anchor();
                        c.line_key(vk).map(|i| (if shift { anchor } else { i }, i))
                    });
                    if let Some(Some((a, i))) = to {
                        select(hwnd, a, i);
                    }
                    return LRESULT(0);
                }
                VK_A if ctrl => {
                    tf::set_sel(hwnd, 0, -1);
                    sync_from_edit();
                    return LRESULT(0);
                }
                VK_BACK if ctrl => {
                    let (text, a, b) = tf::edit_text(hwnd);
                    if a == b {
                        let t: Vec<u16> = text.encode_utf16().collect();
                        tf::set_sel(hwnd, tf::word_start(&t, a as usize), a as isize);
                    }
                    tf::replace_sel(hwnd, "");
                    sync_from_edit();
                    return LRESULT(0);
                }
                _ => {}
            }
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            queue_sync();
            return r;
        }
        // Return / Esc / Tab / Ctrl+A / Ctrl+Backspace, answered above.
        WM_CHAR if matches!(wp.0, 0x0D | 0x0A | 0x1B | 0x09 | 0x01 | 0x7F) => return LRESULT(0),
        WM_SETFOCUS | WM_KILLFOCUS => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            with(|c| {
                c.view.focused = msg == WM_SETFOCUS;
                c.restart_caret();
                c.refresh();
            });
            return r;
        }
        _ => {}
    }
    let r = DefSubclassProc(hwnd, msg, wp, lp);
    if tf::changes(msg) {
        queue_sync();
    }
    r
}
