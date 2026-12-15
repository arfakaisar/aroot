//! The search field: the hidden EDIT (`widgets::text_field`) that holds the text, read back into the view; its keys.

use super::*;

pub(super) use tf::edit_text;

/// Read the EDIT's text + selection into the view; a changed text starts a search.
pub(super) fn sync_from_edit() {
    let Some((_, _, edit)) = wins() else { return };
    let (text, a, b) = edit_text(edit);
    with(|sp| {
        sp.sync_queued = false;
        // The EDIT is about to get other text (entering or leaving the reply field).
        if sp.pending_edit.is_some() {
            return;
        }
        let v = &mut sp.view;
        // The caret is the end that moved: the other one is the anchor (the old selection's
        // end that wasn't the caret). Shift+Home from a selection keeps its anchor.
        let anchor = if v.sel.0 != v.sel.1 && v.caret == v.sel.0 { v.sel.1 } else { v.sel.0 };
        let caret = match (a == b, (a, b) == v.sel) {
            (false, true) => v.caret,
            (false, false) if b != anchor => b,
            _ => a,
        };
        let changed = text != v.text;
        // Redraw only for a visible change (most keys reach here: arrows at an end, Ctrl, …).
        let moved = (a, b) != v.sel || caret != v.caret || !v.caret_on;
        v.sel = (a, b);
        v.caret = caret;
        // The answer card's reply field holds the EDIT: its text, no search.
        if let Some(r) = v.reply.as_mut() {
            let changed = *r != text;
            *r = text;
            sp.restart_caret();
            if changed || moved {
                sp.refresh();
            }
            return;
        }
        if changed {
            v.text = text;
            v.acts = None;
            // Typing again leaves the answer card for the results.
            if v.card.take().is_some() {
                sp.set_hosts_dark();
            }
            sp.query();
        }
        sp.restart_caret();
        if changed || moved {
            sp.refresh();
        }
    });
}

/// Ask for a sync after the EDIT handled a message (coalesced).
pub(super) fn queue_sync() {
    let fg = with(|sp| {
        if sp.sync_queued {
            None
        } else {
            sp.sync_queued = true;
            Some(sp.fg)
        }
    })
    .flatten();
    if let Some(fg) = fg {
        unsafe {
            let _ = PostMessageW(Some(fg), WM_SPOT_SYNC, WPARAM(0), LPARAM(0));
        }
    }
}

pub(super) fn key_down(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}

/// Put `text` into the field with the caret at the end (Tab completion).
pub(super) fn set_field(edit: HWND, text: &str) {
    tf::set_text_end(edit, text);
    sync_from_edit();
}

pub(super) unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        // The mouse belongs to the window (it maps clicks with DirectWrite, which drew the text).
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        // Alt+Return: Properties.
        WM_SYSKEYDOWN if wp.0 == VK_RETURN.0 as usize => {
            with(|sp| {
                if sp.view.reply.is_none() {
                    sp.activate(Some(Action::Properties));
                }
            });
            return LRESULT(0);
        }
        WM_SYSCHAR if wp.0 == 0x0D => return LRESULT(0),
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            let ctrl = key_down(VK_CONTROL);
            let shift = key_down(VK_SHIFT);
            // The answer card's reply field: Return asks, Esc goes back to the field, the
            // arrows and Page keys scroll the answer; Spotlight's own shortcuts rest.
            if with(|sp| sp.view.reply.is_some()).unwrap_or(false) {
                let scroll = |d: f32| {
                    with(|sp| {
                        let max = sp.view.card_max_scroll();
                        let s = sp.view.s;
                        if let Some(c) = &mut sp.view.card {
                            c.scroll = clampf(c.scroll + d * s, 0.0, max);
                        }
                        sp.refresh();
                    });
                };
                match vk {
                    VK_RETURN => {
                        with(|sp| sp.ask_reply());
                        return LRESULT(0);
                    }
                    VK_ESCAPE => {
                        with(|sp| sp.close_card());
                        return LRESULT(0);
                    }
                    VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                        let page = with(|sp| sp.view.card_parts().map(|p| (p.body.bottom - p.body.top) / sp.view.s)).flatten().unwrap_or(200.0) - 24.0;
                        scroll(match vk {
                            VK_UP => -40.0,
                            VK_DOWN => 40.0,
                            VK_PRIOR => -page,
                            _ => page,
                        });
                        return LRESULT(0);
                    }
                    VK_TAB => return LRESULT(0),
                    _ if ctrl && (matches!(vk, VK_K | VK_O | VK_T | VK_W) || (0x31..=0x34).contains(&vk.0)) => return LRESULT(0),
                    _ if ctrl && vk == VK_A => {
                        tf::set_sel(hwnd, 0, -1);
                        sync_from_edit();
                        return LRESULT(0);
                    }
                    _ if ctrl && vk == VK_C => {
                        let (_, a, b) = edit_text(hwnd);
                        if a == b {
                            if let Some(b) = with(|sp| sp.view.card.as_ref().map(|c| c.body.clone())).flatten().filter(|b| !b.is_empty()) {
                                search::copy_text(&b);
                            }
                            return LRESULT(0);
                        }
                    }
                    _ => {}
                }
                let r = DefSubclassProc(hwnd, msg, wp, lp);
                queue_sync();
                return r;
            }
            let in_acts = with(|sp| sp.view.acts.is_some()).unwrap_or(false);
            // The Applications grid: arrows move in 2D.
            let grid = !in_acts && with(|sp| sp.view.grid && sp.view.card.is_none()).unwrap_or(false);
            let mut moved = None;
            let mut grid_move = None;
            match vk {
                VK_DOWN if grid => grid_move = Some((0, 1)),
                VK_UP if grid => grid_move = Some((0, -1)),
                VK_LEFT if grid && !ctrl && !shift => grid_move = Some((-1, 0)),
                VK_RIGHT if grid && !ctrl && !shift => grid_move = Some((1, 0)),
                VK_DOWN => moved = Some(1),
                VK_UP => moved = Some(-1),
                VK_TAB => {
                    // Tab accepts the inline hint: " — Ask <label>" asks.
                    if !shift && !in_acts && with(|sp| sp.view.return_asks()).unwrap_or(false) {
                        with(|sp| {
                            let q = sp.view.text.clone();
                            sp.ask(&q);
                        });
                        return LRESULT(0);
                    }
                    if !shift {
                        if let Some(c) = with(|sp| sp.completion()).flatten() {
                            set_field(hwnd, &c);
                            return LRESULT(0);
                        }
                    }
                    moved = Some(if shift { -1 } else { 1 });
                }
                VK_NEXT => moved = Some(8),
                VK_PRIOR => moved = Some(-8),
                // Shift+Return: ask the extension's asker (when there is one).
                VK_RETURN if shift && !ctrl && !in_acts && with(|sp| sp.view.can_ask()).unwrap_or(false) => {
                    with(|sp| {
                        let q = sp.view.text.clone();
                        sp.ask(&q);
                    });
                    return LRESULT(0);
                }
                VK_RETURN => {
                    let a = if in_acts {
                        None
                    } else if ctrl && shift {
                        Some(Action::Admin)
                    } else if ctrl {
                        Some(Action::Reveal)
                    } else {
                        Some(Action::Primary)
                    };
                    with(|sp| sp.activate(a));
                    return LRESULT(0);
                }
                VK_ESCAPE => {
                    // Back from the answer card or the actions; then clear the text; then the
                    // filter; then close.
                    if with(|sp| sp.close_card()).unwrap_or(false) {
                        // Back at the results.
                    } else if in_acts {
                        with(|sp| sp.toggle_actions(false));
                    } else if GetWindowTextLengthW(hwnd) > 0 {
                        let _ = SetWindowTextW(hwnd, w!(""));
                        sync_from_edit();
                    } else if with(|sp| sp.view.filter != Filter::All).unwrap_or(false) {
                        with(|sp| sp.set_filter(Filter::All));
                    } else {
                        close();
                    }
                    return LRESULT(0);
                }
                VK_LEFT if in_acts => {
                    with(|sp| sp.toggle_actions(false));
                    return LRESULT(0);
                }
                VK_RIGHT if !ctrl && !shift => {
                    let (_, a, b) = edit_text(hwnd);
                    if a == b && a as i32 == GetWindowTextLengthW(hwnd) && with(|sp| sp.view.selected.is_some()).unwrap_or(false) {
                        with(|sp| sp.toggle_actions(true));
                        return LRESULT(0);
                    }
                }
                _ if ctrl && (0x31..=0x34).contains(&vk.0) => {
                    let f = [Filter::Apps, Filter::Files, Filter::Actions, Filter::Clipboard][(vk.0 - 0x31) as usize];
                    with(|sp| sp.set_filter(f));
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_K => {
                    with(|sp| sp.toggle_actions(sp.view.acts.is_none()));
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_O => {
                    with(|sp| sp.activate(Some(Action::OpenWith)));
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_T => {
                    with(|sp| sp.activate(Some(Action::Terminal)));
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_W => {
                    with(|sp| sp.activate(Some(Action::CloseWindow)));
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_A => {
                    tf::set_sel(hwnd, 0, -1);
                    sync_from_edit();
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_C => {
                    let (_, a, b) = edit_text(hwnd);
                    if a == b {
                        // Nothing selected in the field: copy the answer, or the selected
                        // result's path / value.
                        let body = with(|sp| sp.view.card.as_ref().map(|c| c.body.clone())).flatten();
                        match body {
                            Some(b) if !b.is_empty() => search::copy_text(&b),
                            Some(_) => {}
                            None => {
                                with(|sp| sp.activate(Some(Action::Copy)));
                            }
                        }
                        return LRESULT(0);
                    }
                }
                VK_BACK => {
                    let (text, a, b) = edit_text(hwnd);
                    // Backspace in an empty field removes the filter chip.
                    if text.is_empty() {
                        with(|sp| {
                            if sp.view.filter != Filter::All {
                                sp.set_filter(Filter::All);
                            }
                        });
                        return LRESULT(0);
                    }
                    if ctrl {
                        if a == b {
                            let t: Vec<u16> = text.encode_utf16().collect();
                            let st = tf::word_start(&t, a as usize);
                            SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(st)), Some(LPARAM(a as isize)));
                        }
                        let empty = [0u16];
                        SendMessageW(hwnd, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(empty.as_ptr() as isize)));
                        sync_from_edit();
                        return LRESULT(0);
                    }
                }
                _ => {}
            }
            if let Some((dx, dy)) = grid_move {
                with(|sp| {
                    sp.view.move_grid(dx, dy);
                    sp.ensure_timer();
                    sp.refresh();
                });
                return LRESULT(0);
            }
            if let Some(d) = moved {
                with(|sp| {
                    // The answer card covers the results: nothing to move through.
                    if sp.view.card.is_some() {
                        return;
                    }
                    sp.view.move_sel(d);
                    sp.ensure_timer();
                    sp.refresh();
                });
                return LRESULT(0);
            }
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            queue_sync();
            return r;
        }
        // Return / Esc / Tab / Ctrl+A/K/O/T/W / Ctrl+Backspace would beep or insert a box.
        WM_CHAR if matches!(wp.0, 0x0D | 0x1B | 0x09 | 0x01 | 0x0B | 0x0F | 0x14 | 0x17 | 0x7F | 0x0A) => return LRESULT(0),
        m if tf::changes(m) => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            queue_sync();
            return r;
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            let on = msg == WM_SETFOCUS;
            with(|sp| {
                sp.view.focused = on;
                // The blink starts with the focus and stops without it.
                sp.restart_caret();
                sp.refresh();
            });
            return r;
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}
