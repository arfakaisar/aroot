//! Files dragged onto the dock (OLE drop target): open with an app, pin, move to a folder or
//! the Trash.

use super::*;

pub(super) enum DropEv {
    Enter(Vec<String>, i32, i32),
    Over(i32, i32),
    Leave,
    Drop(i32, i32),
}

/// Where files dragged over the dock would land.
#[derive(Clone, Copy)]
pub(super) enum DropAt {
    None,
    /// On this item (open with it, into its folder, to the Trash).
    Item(usize),
    /// Pinned in front of this item.
    Gap(usize),
}

/// What opens files dropped on a dock app.
#[derive(Clone)]
pub(super) enum OpenWith {
    Exe(String),
    Aumid(String),
}

#[windows::core::implement(windows::Win32::System::Ole::IDropTarget)]
pub(super) struct DockDrop {
    pub(super) _p: (),
}

/// Files dragged to another display's bottom edge (`dock_visit::Edge`): the Dock comes there for
/// them. The strip itself takes none.
#[windows::core::implement(windows::Win32::System::Ole::IDropTarget)]
pub(super) struct EdgeDrop {
    pub(super) hwnd: HWND,
}

impl EdgeDrop_Impl {
    fn drag(&self, on: bool, effect: *mut windows::Win32::System::Ole::DROPEFFECT) {
        with_app(|a| a.edge_drag(self.hwnd, on));
        refuse(effect);
        run_deferred();
    }
}

fn refuse(effect: *mut windows::Win32::System::Ole::DROPEFFECT) {
    unsafe {
        if let Some(p) = effect.as_mut() {
            *p = windows::Win32::System::Ole::DROPEFFECT_NONE;
        }
    }
}

impl windows::Win32::System::Ole::IDropTarget_Impl for EdgeDrop_Impl {
    fn DragEnter(
        &self,
        obj: windows::core::Ref<windows::Win32::System::Com::IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> windows::core::Result<()> {
        self.drag(!dropped_files(obj.as_ref()).is_empty(), effect);
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut windows::Win32::System::Ole::DROPEFFECT) -> windows::core::Result<()> {
        refuse(effect);
        Ok(())
    }
    fn DragLeave(&self) -> windows::core::Result<()> {
        self.drag(false, std::ptr::null_mut());
        Ok(())
    }
    fn Drop(
        &self,
        _: windows::core::Ref<windows::Win32::System::Com::IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> windows::core::Result<()> {
        self.drag(false, effect);
        Ok(())
    }
}

/// `with_app` for a drop target's call. OLE calls in from inside GetMessage: when the call started
/// frames (the hidden Dock coming up, a mark, the row going back), GetMessage has to return for
/// the first one.
fn drag_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let was = ANIM.with(|a| a.get());
    let r = with_app(f);
    if !was && ANIM.with(|a| a.get()) {
        unsafe {
            let _ = PostMessageW(Some(ctrl_hwnd()), WM_NULL, WPARAM(0), LPARAM(0));
        }
    }
    r
}

/// File paths in a dragged data object (CF_HDROP).
pub(super) fn dropped_files(obj: Option<&windows::Win32::System::Com::IDataObject>) -> Vec<String> {
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Ole::{ReleaseStgMedium, CF_HDROP};
    let Some(obj) = obj else { return Vec::new() };
    let fmt = FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
    let mut out = Vec::new();
    unsafe {
        if let Ok(mut med) = obj.GetData(&fmt) {
            let hdrop = HDROP(med.u.hGlobal.0);
            let n = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            for i in 0..n {
                // Length first, then a buffer that fits it. A path that still comes back cut
                // (or is absurdly long) is skipped: a cut at `\` would name its parent folder,
                // and that folder would go to the Trash or be moved.
                let want = DragQueryFileW(hdrop, i, None) as usize;
                if want == 0 || want > 32_767 {
                    continue;
                }
                let mut buf = vec![0u16; want + 1];
                let len = DragQueryFileW(hdrop, i, Some(&mut buf)) as usize;
                if len == want {
                    out.push(String::from_utf16_lossy(&buf[..len]));
                }
            }
            ReleaseStgMedium(&mut med);
        }
    }
    out
}

/// The files an app is started with, each quoted, and how many of them: a command line is short,
/// and an app opens a window for each.
fn open_args(files: &[String]) -> (String, usize) {
    const FILES: usize = 64;
    const CHARS: usize = 30_000;
    let (mut s, mut n, mut len) = (String::new(), 0, 0);
    for f in files.iter().take(FILES) {
        len += f.encode_utf16().count() + 3;
        if len > CHARS {
            break;
        }
        if n > 0 {
            s.push(' ');
        }
        s.push_str(&format!("\"{f}\""));
        n += 1;
    }
    (s, n)
}

impl windows::Win32::System::Ole::IDropTarget_Impl for DockDrop_Impl {
    fn DragEnter(
        &self,
        obj: windows::core::Ref<windows::Win32::System::Com::IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> windows::core::Result<()> {
        let files = dropped_files(obj.as_ref());
        let e = drag_app(|a| {
            a.drop.keys = keys.0;
            a.dock_drop(DropEv::Enter(files, pt.x, pt.y))
        })
        .unwrap_or_default();
        unsafe {
            if let Some(p) = effect.as_mut() {
                *p = e;
            }
        }
        run_deferred();
        Ok(())
    }
    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut windows::Win32::System::Ole::DROPEFFECT) -> windows::core::Result<()> {
        let e = drag_app(|a| {
            a.drop.keys = keys.0;
            a.dock_drop(DropEv::Over(pt.x, pt.y))
        })
        .unwrap_or_default();
        unsafe {
            if let Some(p) = effect.as_mut() {
                *p = e;
            }
        }
        Ok(())
    }
    fn DragLeave(&self) -> windows::core::Result<()> {
        drag_app(|a| a.dock_drop(DropEv::Leave));
        Ok(())
    }
    fn Drop(
        &self,
        _obj: windows::core::Ref<windows::Win32::System::Com::IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> windows::core::Result<()> {
        let e = drag_app(|a| {
            a.drop.keys = keys.0;
            a.dock_drop(DropEv::Drop(pt.x, pt.y))
        })
        .unwrap_or_default();
        unsafe {
            if let Some(p) = effect.as_mut() {
                *p = e;
            }
        }
        run_deferred();
        Ok(())
    }
}

impl App {
    /// The program that opens files dropped on item `i`: its exe (a .lnk pin is resolved) or,
    /// for a Store app, its AUMID. Cached per drag (resolving a shortcut reads it from disk).
    pub(super) fn open_with(&mut self, i: usize) -> Option<OpenWith> {
        let key = self.dock.items[i].key.clone();
        if let Some(v) = self.drop.open.get(&key) {
            return v.clone();
        }
        let v = match self.dock.items[i].launch.clone() {
            Launch::Aumid(a) => Some(OpenWith::Aumid(a)),
            Launch::Path(p) if p.to_lowercase().ends_with(".exe") => Some(OpenWith::Exe(p)),
            Launch::Path(p) if p.to_lowercase().ends_with(".lnk") => match sysinfo::resolve_lnk(&p) {
                Some(t) if t.to_lowercase().ends_with(".exe") => Some(OpenWith::Exe(t)),
                // A Store app's shortcut resolves to its AUMID (never a path).
                Some(t) if !t.contains('\\') && t.contains('!') => Some(OpenWith::Aumid(t)),
                _ => None,
            },
            _ => None,
        };
        self.drop.open.insert(key, v.clone());
        v
    }

    /// What the dock does with files dropped on item `i` (None = refuses them).
    pub(super) fn drop_effect(&mut self, i: Option<usize>) -> windows::Win32::System::Ole::DROPEFFECT {
        use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE};
        let Some(i) = i else { return DROPEFFECT_NONE };
        if self.drop.files.is_empty() {
            return DROPEFFECT_NONE;
        }
        let it = &self.dock.items[i];
        match (it.kind, it.launch.clone()) {
            (Kind::Trash, _) => DROPEFFECT_MOVE,
            (_, Launch::Path(p)) if self.is_folder(i) => {
                // Like Explorer: same volume moves, another volume copies; Shift / Ctrl force it.
                let (shift, ctrl) = (self.drop.keys & MK_SHIFT.0 != 0, self.drop.keys & MK_CONTROL.0 != 0);
                // Once per folder and drag, not on every DragOver.
                let same = match self.drop.same_vol.get(&p) {
                    Some(&s) => s,
                    None => {
                        let s = shell::same_volume(&self.drop.files[0], &p);
                        self.drop.same_vol.insert(p, s);
                        s
                    }
                };
                if shift || (!ctrl && same) {
                    DROPEFFECT_MOVE
                } else {
                    DROPEFFECT_COPY
                }
            }
            _ if self.open_with(i).is_some() => DROPEFFECT_COPY,
            _ => DROPEFFECT_NONE,
        }
    }

    /// Where dragged files would land at dock-local (x, y), and the drop effect. Over the
    /// middle of an icon that takes them: that icon; elsewhere on the dock, apps and folders
    /// are pinned at the gap (macOS "drag into the Dock to add").
    pub(super) fn drop_at(&mut self, x: f32, y: f32) -> (DropAt, windows::Win32::System::Ole::DROPEFFECT) {
        use windows::Win32::System::Ole::{DROPEFFECT_LINK, DROPEFFECT_NONE};
        if self.drop.files.is_empty() {
            return (DropAt::None, DROPEFFECT_NONE);
        }
        let Some((over, slot)) = self.dock.drop_spot(x, y) else { return (DropAt::None, DROPEFFECT_NONE) };
        if let Some((i, frac)) = over {
            let eff = self.drop_effect(Some(i));
            let middle = (0.25..=0.75).contains(&frac);
            if eff != DROPEFFECT_NONE && (middle || !self.drop.pinnable || self.dock.items[i].kind == Kind::Trash) {
                return (DropAt::Item(i), eff);
            }
        }
        if self.drop.pinnable {
            (DropAt::Gap(slot), DROPEFFECT_LINK)
        } else {
            (DropAt::None, DROPEFFECT_NONE)
        }
    }

    pub(super) fn dock_drop(&mut self, ev: DropEv) -> windows::Win32::System::Ole::DROPEFFECT {
        use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_NONE};
        if self.game_mode {
            return DROPEFFECT_NONE;
        }
        match ev {
            DropEv::Enter(files, x, y) => {
                self.drop.open.clear();
                self.drop.same_vol.clear();
                self.drop.pinnable = !files.is_empty()
                    && files.len() <= 16
                    && files.iter().all(|f| {
                        let l = f.to_lowercase();
                        l.ends_with(".exe") || l.ends_with(".lnk") || std::path::Path::new(f).is_dir()
                    });
                self.drop.files = files;
                if self.dock.wants_hidden() {
                    // Dragging to the hidden dock brings it up (macOS).
                    self.revealed = true;
                    self.update_dock_visibility();
                }
                self.dock_drop(DropEv::Over(x, y))
            }
            DropEv::Over(x, y) => {
                let (lx, ly) = ((x - self.dock.geo.ov_x) as f32, (y - self.dock.geo.ov_y) as f32);
                self.dock.on_move(lx, ly);
                let (at, eff) = self.drop_at(lx, ly);
                let marks = match at {
                    DropAt::Item(i) => (Some(i), None),
                    DropAt::Gap(k) => (None, Some(k)),
                    DropAt::None => (None, None),
                };
                // These events come faster than frames, also while the pointer rests: the next
                // frame shows the last one, and nothing is drawn when nothing changed.
                if self.drop.at != Some((x, y)) || marks != (self.dock.drop_hl, self.dock.drop_gap) {
                    self.drop.at = Some((x, y));
                    (self.dock.drop_hl, self.dock.drop_gap) = marks;
                    self.dock.nudge();
                    self.start_anim();
                }
                eff
            }
            DropEv::Leave => {
                self.drop.at = None;
                self.drop.files.clear();
                self.drop.open.clear();
                self.drop.same_vol.clear();
                self.dock.drop_hl = None;
                self.dock.drop_gap = None;
                self.dock.on_leave();
                self.render_dock();
                self.arm_conceal(400);
                self.start_anim();
                DROPEFFECT_NONE
            }
            DropEv::Drop(x, y) => {
                let (lx, ly) = ((x - self.dock.geo.ov_x) as f32, (y - self.dock.geo.ov_y) as f32);
                let (at, mut eff) = self.drop_at(lx, ly);
                let files = std::mem::take(&mut self.drop.files);
                self.drop.at = None;
                self.dock.drop_hl = None;
                self.dock.drop_gap = None;
                match at {
                    DropAt::Item(i) => {
                        let it = &self.dock.items[i];
                        let (kind, launch) = (it.kind, it.launch.clone());
                        match (kind, launch) {
                            // Done on a worker after this returns: the source must not delete the
                            // files for a "move" before they got there, so it is told "copy".
                            (Kind::Trash, _) => {
                                shell::file_op(files, None, shell::FileOp::Trash, self.dock.fg);
                                eff = DROPEFFECT_COPY;
                            }
                            (_, Launch::Path(p)) if self.is_folder(i) => {
                                let op = if eff == DROPEFFECT_COPY { shell::FileOp::Copy } else { shell::FileOp::Move };
                                shell::file_op(files, Some(p), op, self.dock.fg);
                                eff = DROPEFFECT_COPY;
                            }
                            _ => {
                                match self.open_with(i) {
                                    // Open the files with this app (each quoted).
                                    Some(OpenWith::Exe(p)) => {
                                        let (args, n) = open_args(&files);
                                        if n < files.len() {
                                            log(&format!("dock drop: {n} of {} files opened (more don't fit on a command line)", files.len()));
                                        }
                                        shell::open_async(&p, Some(&args));
                                    }
                                    Some(OpenWith::Aumid(a)) => shell::open_files_with_app(a, files),
                                    None => {}
                                }
                                self.dock.start_bounce(i, false);
                            }
                        }
                    }
                    DropAt::Gap(k) => {
                        let mut at = k;
                        for f in &files {
                            at = self.dock.insert_pin(f, at);
                        }
                        self.save_pins();
                        self.relayout_dock();
                        // Running windows of a newly pinned app move onto its pin.
                        self.one_shot(TIMER_RESCAN, 150);
                    }
                    DropAt::None => {}
                }
                self.drop.open.clear();
                self.drop.same_vol.clear();
                self.dock.on_leave();
                self.render_dock();
                self.arm_conceal(600);
                self.start_anim();
                eff
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_on_a_command_line() {
        let f = |n: usize, len: usize| vec!["x".repeat(len); n];
        assert_eq!(open_args(&[]), (String::new(), 0));
        assert_eq!(open_args(&["C:\\a b.txt".into(), "C:\\c.txt".into()]), ("\"C:\\a b.txt\" \"C:\\c.txt\"".into(), 2));
        assert_eq!(open_args(&f(100, 10)).1, 64);
        // Long paths: as many as fit.
        let (args, n) = open_args(&f(60, 1000));
        assert_eq!(n, 29);
        assert!(args.len() <= 30_000);
    }
}
