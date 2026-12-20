//! The dock: window list, items, clicks, keyboard access, previews and stacks.

use super::*;

impl App {
    /// Bring `h` forward: out of its dock icon (genie) when minimized, else just activated.
    pub(super) fn bring_forward(&mut self, h: HWND) {
        if !self.restore_with_genie(h) {
            self.activate(h);
        }
    }

    /// Activate `h`. With a protected process (a listed game) in front, or in game mode, only
    /// the plain request: no injected input, no shared input state with its thread.
    pub(super) fn activate(&mut self, h: HWND) {
        if self.fg_protected() {
            unsafe {
                shell::restore_window(h);
                let _ = SetForegroundWindow(h);
            }
        } else {
            shell::activate_window(h);
        }
    }

    /// Is the foreground window one aroot keeps its hands off? (Name from the Toolhelp
    /// snapshot only, no handle.)
    pub(super) fn fg_protected(&mut self) -> bool {
        if self.game_mode {
            return true;
        }
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() || self.is_own(fg) {
            return false;
        }
        // A game on another display (ADR-026).
        if sysinfo::is_game_window(fg) {
            return true;
        }
        if self.cfg.is_unreadable() {
            return true;
        }
        // Looked up on the last foreground change (evaluate_game_mode).
        if let Some((h, listed)) = self.game_listed {
            if h == fg.0 as isize {
                return listed;
            }
        }
        let cfg = &self.cfg;
        self.procs.name(sysinfo::window_pid(fg)).is_some_and(|n| cfg.protect(&n.to_lowercase()))
    }

    pub(super) fn open_preview(&mut self, i: usize) {
        // No window thumbnails while a game runs (the Dock on another display: ADR-025).
        if self.game_mode || self.staged() {
            return;
        }
        let it = &self.dock.items[i];
        if !self.cfg.window_previews || it.windows.is_empty() || self.menu.is_open() || self.dock.wants_hidden() {
            return;
        }
        self.show_preview(i);
    }

    /// Open the card for item `i`, or bring an open one up to date with its windows.
    fn show_preview(&mut self, i: usize) {
        let it = &self.dock.items[i];
        let (key, name) = (it.key.clone(), it.name.clone());
        let wins = it.windows.clone();
        let (cx, _) = self.dock.item_anchor(i);
        // Just above the magnified icon (it grows ~mag-1 of its size while hovered).
        let lift = (self.dock.geo.base * (self.dock.geo.mag - 1.0) * 0.6).max(0.0);
        let (mon, s) = self.dock_space();
        let bottom = self.dock.top_screen() - (lift + 8.0 * s) as i32;
        if self.preview.show(&self.gfx, &self.pal, &key, &name, &wins, cx, bottom, mon, s) {
            self.dock.preview_open = true;
            self.render_dock();
            self.start_anim();
        } else if self.dock.preview_open {
            // Switching to an app whose windows can't be previewed closed the old card.
            self.close_preview();
        }
    }

    /// The window list was read again: an open card follows it (windows of its app that opened or
    /// closed) and goes with the last one.
    fn sync_preview(&mut self) {
        if !self.preview.open {
            return;
        }
        match self.dock.items.iter().position(|it| it.key == self.preview.key).filter(|&i| !self.dock.items[i].windows.is_empty()) {
            Some(i) if self.preview.shows(&self.dock.items[i].windows) => {}
            Some(i) => self.show_preview(i),
            None => self.close_preview(),
        }
    }

    /// × on a window in the card: it leaves the card once it is really gone (it may ask to save
    /// first), the others stay.
    fn close_from_preview(&mut self, h: HWND) {
        shell::close_window(h);
        if self.preview.count() <= 1 {
            self.close_preview();
        }
    }

    /// "+N more" in the card: every window of the app as a list, where its Dock menu opens.
    fn preview_more(&mut self) {
        let Some(i) = self.dock.items.iter().position(|it| it.key == self.preview.key) else { return };
        let items = self.item_windows(i);
        let gap = (10.0 * self.dock_space().1) as i32;
        let (ax, ay) = self.dock.item_anchor(i);
        self.menu_ctx = Some(MenuCtx::Item(self.dock.items[i].key.clone()));
        // The menu first: with neither of them open a smart Dock would slide away.
        self.show_menu(items, (ax, ay - gap), true, true);
        self.close_preview();
    }

    pub(super) fn close_preview(&mut self) {
        self.kill(TIMER_PREVIEW_HIDE);
        if self.preview.open || self.dock.preview_open {
            self.preview.hide();
            self.dock.preview_open = false;
            self.render_dock();
            self.update_dock_visibility();
            self.arm_conceal(400);
        }
    }

    pub(super) fn preview_mouse(&mut self, msg: u32, x: f32, y: f32) {
        match msg {
            WM_MOUSEMOVE => {
                self.kill(TIMER_PREVIEW_HIDE);
                if !self.preview.tracking {
                    self.preview.tracking = true;
                    Self::track_leave(self.preview.fg);
                }
                let down = unsafe { GetKeyState(VK_LBUTTON.0 as i32) } < 0;
                self.preview.on_move(&self.gfx, &self.pal, x, y, down);
            }
            WM_MOUSELEAVE => {
                self.preview.on_leave(&self.gfx, &self.pal);
                self.one_shot(TIMER_PREVIEW_HIDE, 260);
            }
            WM_LBUTTONDOWN => self.preview.on_down(&self.gfx, &self.pal, x, y),
            WM_LBUTTONUP => match self.preview.on_up(&self.gfx, &self.pal, x, y) {
                Some(preview::Hit::Window(h)) => {
                    self.close_preview();
                    self.bring_forward(h);
                }
                Some(preview::Hit::Close(h)) => self.close_from_preview(h),
                Some(preview::Hit::More) => self.preview_more(),
                None => {}
            },
            WM_MBUTTONUP => {
                if let Some(preview::Hit::Window(h)) = self.preview.hit(x, y) {
                    self.close_from_preview(h);
                }
            }
            _ => {}
        }
    }

    /// The dock's pins changed (added, removed, reordered): keep them.
    pub(super) fn save_pins(&mut self) {
        self.cfg.pins = self.dock.pin_specs();
        self.save_cfg();
        self.sync_folders();
    }

    /// Note which dock paths are folders (stacks). Only paths not seen before touch the disk:
    /// runs when pins are set and after rescans, never per click or drag step.
    pub(super) fn sync_folders(&mut self) {
        let paths: Vec<&String> = self
            .dock
            .items
            .iter()
            .filter_map(|it| match &it.launch {
                Launch::Path(p) => Some(p),
                _ => None,
            })
            .collect();
        self.folders.retain(|k, _| paths.contains(&k));
        for p in paths {
            if !self.folders.contains_key(p) {
                let l = p.to_lowercase();
                let dir = !l.ends_with(".exe") && !l.ends_with(".lnk") && !l.starts_with("shell:") && std::path::Path::new(p).is_dir();
                self.folders.insert(p.clone(), dir);
            }
        }
    }

    /// Dock item `i` opens a folder (from `sync_folders`).
    pub(super) fn is_folder(&self, i: usize) -> bool {
        matches!(&self.dock.items[i].launch, Launch::Path(p) if self.folders.get(p).copied().unwrap_or(false))
    }

    pub(super) fn rescan(&mut self) {
        if self.game_mode {
            self.pend.rescan = true;
            return;
        }
        self.scan_windows();
        self.sync_preview();
        self.lens_check(true);
        self.bar_fill(false);
        self.render_dock();
    }

    /// The dock's window list from the running windows (no liquid-edge, fill or render pass).
    pub(super) fn scan_windows(&mut self) {
        // The window list changed: drop genie snapshots of windows that are gone (one closed
        // while minimized gets no other event).
        self.genie.prune_dead();
        let cfg = &self.cfg;
        let mut wins = Vec::new();
        self.procs.begin_pass();
        for h in sysinfo::enum_app_windows() {
            let pid = sysinfo::window_pid(h);
            let info = self.procs.info(pid, |n| cfg.protect(n));
            let lname = info.name.to_lowercase();
            // Browser web apps (PWAs) group by their own AUMID, like on the taskbar.
            let web_app = sysinfo::web_app_aumid(h, &lname).and_then(|a| {
                let src = format!("shell:AppsFolder\\{a}");
                sysinfo::shell_display_name_cached(&src).map(|name| (a, src, name))
            });
            let w = if lname == "applicationframehost.exe" {
                match sysinfo::window_aumid(h) {
                    Some(a) => {
                        let src = format!("shell:AppsFolder\\{a}");
                        let name = sysinfo::shell_display_name_cached(&src).unwrap_or_else(|| sysinfo::window_title(h));
                        RunWin { hwnd: h, key: a.to_lowercase(), launch: Launch::Aumid(a), icon_src: src, name }
                    }
                    None => continue,
                }
            } else if let Some((a, src, name)) = web_app {
                RunWin { hwnd: h, key: a.to_lowercase(), launch: Launch::Aumid(a), icon_src: src, name }
            } else if let Some(a) = info.aumid.clone() {
                let src = format!("shell:AppsFolder\\{a}");
                let name = sysinfo::shell_display_name_cached(&src)
                    .or_else(|| info.path.as_deref().map(sysinfo::exe_display_name))
                    .unwrap_or_else(|| info.name.clone());
                RunWin { hwnd: h, key: a.to_lowercase(), launch: Launch::Aumid(a), icon_src: src, name }
            } else if let Some(p) = info.path.clone() {
                RunWin { hwnd: h, key: p.to_lowercase(), name: sysinfo::exe_display_name(&p), icon_src: p.clone(), launch: Launch::Path(p) }
            } else {
                let stem = sysinfo::file_stem(&info.name);
                RunWin { hwnd: h, key: format!("name:{lname}"), launch: Launch::None, icon_src: String::new(), name: stem }
            };
            wins.push(w);
        }
        if self.dock.apply_windows(wins) {
            self.relayout_dock();
            self.start_anim();
        }
        self.mark_dock();
        self.sync_folders();
        if crate::ui::dialog::force_quit_open() {
            crate::ui::dialog::update_force_quit(self.running_apps());
        }
        // New windows get the Window style (ADR-021) on the same event.
        self.style_windows();
        if crate::util::debug() {
            for it in &self.dock.items {
                log(&format!("item {:?} '{}' key={} wins={} leaving={}", it.kind, it.name, it.key, it.windows.len(), it.leaving));
            }
        }
    }

    pub(super) fn relayout_dock(&mut self) {
        let (mon, s) = self.dock_space();
        self.dock.configure(&self.gfx, mon, s, self.cfg.icon_size, self.cfg.magnification);
    }

    /// Full keyboard access to the Dock (Ctrl+Alt+F3): ←/→ move the focus ring, Return opens,
    /// ↑ or the Menu key shows the item's menu, Esc leaves.
    pub(super) fn dock_keyboard(&mut self, on: bool) {
        // (An empty Dock has nothing to focus: it stays a window that never takes the focus.)
        if on == self.dock.kbd.is_some() || (on && self.dock.items.is_empty()) {
            return;
        }
        unsafe {
            let ex = GetWindowLongPtrW(self.dock.fg, GWL_EXSTYLE) as u32;
            let ex = if on { ex & !WS_EX_NOACTIVATE.0 } else { ex | WS_EX_NOACTIVATE.0 };
            SetWindowLongPtrW(self.dock.fg, GWL_EXSTYLE, ex as isize);
        }
        if on {
            self.dock.kbd = Some(0);
            if self.dock.wants_hidden() {
                self.revealed = true;
                self.update_dock_visibility();
            }
            unsafe {
                let _ = SetForegroundWindow(self.dock.fg);
                let _ = SetFocus(Some(self.dock.fg));
            }
        } else {
            self.dock.kbd = None;
            self.arm_conceal(300);
        }
        self.render_dock();
        self.start_anim();
    }

    pub(super) fn dock_key(&mut self, vk: VIRTUAL_KEY) {
        let Some(cur) = self.dock.kbd else { return };
        let n = self.dock.items.len();
        if n == 0 {
            self.dock_keyboard(false);
            return;
        }
        let cur = cur.min(n - 1);
        match vk {
            VK_LEFT => self.dock.kbd = Some((cur + n - 1) % n),
            VK_TAB if unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0 => self.dock.kbd = Some((cur + n - 1) % n),
            VK_RIGHT | VK_TAB => self.dock.kbd = Some((cur + 1) % n),
            VK_HOME => self.dock.kbd = Some(0),
            VK_END => self.dock.kbd = Some(n - 1),
            VK_RETURN | VK_SPACE => {
                // Ctrl+Return: a new instance (like a middle click).
                let new_instance = vk == VK_RETURN && unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                self.dock_keyboard(false);
                self.restore_focus();
                self.click_item(cur, new_instance);
                return;
            }
            VK_UP | VK_APPS => {
                let (ax, _) = self.dock.item_anchor(cur);
                let b = self.dock.rest_bounds();
                let (x, y) = ((ax - self.dock.geo.ov_x) as f32, ((b.top + b.bottom) / 2 - self.dock.geo.ov_y) as f32);
                self.dock_menu(x, y);
                self.menu.on_key(&self.gfx, &self.pal, VK_HOME);
                // Esc in that menu comes back here (see `menu_event`).
                self.dock_kbd_menu = self.menu.is_open().then_some(cur);
                return;
            }
            VK_ESCAPE => {
                self.dock_keyboard(false);
                self.restore_focus();
                return;
            }
            _ => return,
        }
        self.render_dock();
        self.start_anim();
    }

    /// Dock item `i` is a pinned folder (its click shows a stack list).
    pub(super) fn is_stack(&self, i: usize) -> bool {
        self.dock.items[i].kind == Kind::Pinned && self.is_folder(i)
    }

    pub(super) fn stack_menu(&mut self, i: usize, dir: &str) {
        use crate::ui::menu::MenuIcon;
        let entries = shell::stack_entries(dir, 14);
        let px = (16.0 * self.dock_space().1).round() as i32;
        // Icons of files listed before come from the cache (no shell call); it is bounded.
        if self.stack.icons.len() > 256 {
            self.stack.icons.clear();
        }
        let mut items: Vec<MenuItem> = Vec::with_capacity(entries.len() + 2);
        for (k, (name, path)) in entries.iter().enumerate() {
            let mut it = MenuItem::new(name.clone(), CMD_STACK_OPEN).data(k as isize);
            let key = (path.clone(), px);
            let icon = match self.stack.icons.get(&key) {
                Some(p) => Some(p.clone()),
                None => icons::load(path, px).map(|p| {
                    let p = std::sync::Arc::new(p);
                    self.stack.icons.insert(key, p.clone());
                    p
                }),
            };
            if let Some(p) = icon {
                it = it.icon(MenuIcon::Image(p));
            }
            items.push(it);
        }
        if items.is_empty() {
            items.push(MenuItem::new("No Items", 0).enabled(false));
        }
        items.push(MenuItem::sep());
        let name = self.dock.items[i].name.clone();
        items.push(MenuItem::new(format!("Open “{name}” in File Explorer"), CMD_STACK_FOLDER));
        self.stack.dir = dir.to_string();
        self.stack.paths = entries.into_iter().map(|(_, p)| p).collect();
        let gap = (10.0 * self.dock_space().1) as i32;
        let (ax, ay) = self.dock.item_anchor(i);
        self.menu_ctx = Some(MenuCtx::Item(self.dock.items[i].key.clone()));
        self.show_menu(items, (ax, ay - gap), true, true);
    }

    pub(super) fn track_leave(hwnd: HWND) {
        let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
        unsafe {
            let _ = TrackMouseEvent(&mut t);
        }
    }

    /// Mouse on the hidden dock: only the bottom-edge trigger is live.
    pub(super) fn hidden_dock_mouse(&mut self, msg: u32, x: f32, y: f32) {
        match msg {
            WM_MOUSEMOVE => {
                if !self.dock.tracking {
                    self.dock.tracking = true;
                    Self::track_leave(self.dock.fg);
                }
                let hot = self.dock.in_hot_zone(x, y);
                if hot != self.dock.hot {
                    self.dock.hot = hot;
                    self.render_dock();
                    if hot {
                        self.one_shot(TIMER_REVEAL, self.cfg.reveal_delay_ms.max(1));
                    } else {
                        self.kill(TIMER_REVEAL);
                    }
                }
            }
            WM_MOUSELEAVE => {
                self.dock.tracking = false;
                self.kill(TIMER_REVEAL);
                if self.dock.hot {
                    self.dock.hot = false;
                    self.render_dock();
                }
            }
            // Clicking the pill brings the dock up at once.
            WM_LBUTTONDOWN if self.dock.in_hot_zone(x, y) => {
                self.kill(TIMER_REVEAL);
                self.revealed = true;
                self.update_dock_visibility();
                self.arm_conceal(900);
            }
            _ => {}
        }
    }

    pub(super) fn dock_mouse(&mut self, msg: u32, x: f32, y: f32) {
        if msg == WM_LBUTTONUP {
            // A drag holds the mouse capture: always give it back on release.
            unsafe {
                if GetCapture() == self.dock.fg {
                    let _ = ReleaseCapture();
                }
            }
        }
        if self.dock.wants_hidden() && self.dock.fully_hidden() {
            // A drag cut short by the dock hiding: keep the new order.
            if msg == WM_LBUTTONUP && self.dock.take_order_dirty() {
                self.save_pins();
            }
            self.hidden_dock_mouse(msg, x, y);
            return;
        }
        match msg {
            WM_MOUSEMOVE => {
                // Not re-armed mid-drag (the pointer is often off the dock then): the drop does it.
                if !self.dock.tracking && !self.dock.dragging() {
                    self.dock.tracking = true;
                    Self::track_leave(self.dock.fg);
                    // Pointer arrives on the dock: re-check the Recycle Bin state (off-thread).
                    self.dock.refresh_trash(false);
                }
                self.kill(TIMER_CONCEAL);
                if self.dock.on_move(x, y) {
                    // Drag-to-reorder started: keep the mouse even off the dock; no previews.
                    unsafe {
                        SetCapture(self.dock.fg);
                    }
                    self.kill(TIMER_PREVIEW);
                    self.preview_wait = None;
                    self.close_preview();
                }
                if !self.dock.dragging() {
                    self.update_preview_hover();
                }
                self.start_anim();
            }
            // TME_LEAVE is one-shot: the drag ignores this leave, the drop re-arms tracking.
            WM_MOUSELEAVE if self.dock.dragging() => self.dock.tracking = false,
            WM_MOUSELEAVE => {
                if !self.menu.is_open() {
                    self.dock.on_leave();
                }
                self.dock.tracking = false;
                self.kill(TIMER_PREVIEW);
                self.preview_wait = None;
                if self.preview.open {
                    self.one_shot(TIMER_PREVIEW_HIDE, 260);
                }
                self.arm_conceal(380);
                self.start_anim();
            }
            WM_LBUTTONDOWN => {
                // A press on the icon whose stack list is open only closes the list (macOS).
                self.stack.skip_click = match (&self.menu_ctx, self.dock.item_at(x, y)) {
                    (Some(MenuCtx::Item(k)), Some(i)) if self.menu.is_open() && *k == self.dock.items[i].key && self.is_stack(i) => Some(k.clone()),
                    _ => None,
                };
                self.close_menu(false);
                self.kill(TIMER_PREVIEW);
                self.preview_wait = None;
                self.close_preview();
                self.dock.on_down(x, y);
                self.render_dock();
            }
            WM_LBUTTONUP => {
                let mut dropped = true;
                let was_drag = self.dock.dragging();
                match self.dock.on_up(x, y) {
                    crate::ui::dock::DockUp::Click(i) => {
                        dropped = false;
                        if self.stack.skip_click.take().as_deref() != Some(self.dock.items[i].key.as_str()) {
                            self.click_item(i, false);
                        }
                    }
                    // Dragged off the dock: unpin (it fades out where it was dropped).
                    crate::ui::dock::DockUp::Remove(i) => self.toggle_pin(i),
                    crate::ui::dock::DockUp::Reordered => {
                        self.save_pins();
                    }
                    crate::ui::dock::DockUp::None => {}
                }
                if self.dock.take_order_dirty() {
                    self.save_pins();
                }
                if dropped {
                    // The pointer may have been released far from the dock.
                    self.dock.sync_mouse();
                    self.arm_conceal(450);
                }
                if was_drag {
                    // Leave tracking lapsed during the drag: re-arm it (a WM_MOUSELEAVE is
                    // posted at once if the pointer is already off the dock).
                    self.dock.tracking = true;
                    Self::track_leave(self.dock.fg);
                }
                self.render_dock();
                self.start_anim();
            }
            WM_MBUTTONUP => {
                if let Some(i) = self.dock.item_at(x, y) {
                    self.click_item(i, true);
                }
            }
            WM_RBUTTONDOWN if !self.game_mode => {
                if let Some(i) = self.dock.item_at(x, y) {
                    self.jump_prepare(i);
                }
            }
            WM_RBUTTONUP => {
                self.close_preview();
                self.dock_menu(x, y);
            }
            _ => {}
        }
    }

    /// Hover on a running app: previews appear after a short rest; while a card is open,
    /// sliding to another running app switches the card at once (like macOS).
    pub(super) fn update_preview_hover(&mut self) {
        if !self.cfg.window_previews {
            return;
        }
        let hovered = self.dock.hovered().filter(|&i| !self.dock.items[i].windows.is_empty());
        let key = hovered.map(|i| self.dock.items[i].key.clone());
        if self.preview.open {
            match (hovered, key) {
                (Some(i), Some(k)) if k != self.preview.key => self.open_preview(i),
                (Some(_), _) => self.kill(TIMER_PREVIEW_HIDE),
                // Slid onto an app without windows.
                _ if self.dock.hovered().is_some() => self.close_preview(),
                _ => {}
            }
            return;
        }
        if key != self.preview_wait {
            self.preview_wait = key;
            if self.preview_wait.is_some() {
                self.one_shot(TIMER_PREVIEW, PREVIEW_DELAY_MS);
            } else {
                self.kill(TIMER_PREVIEW);
            }
        }
    }

    pub(super) fn launch(&mut self, i: usize) {
        let target = match self.dock.items[i].launch.clone() {
            Launch::Path(p) => Some(p),
            Launch::Aumid(a) => Some(format!("shell:AppsFolder\\{a}")),
            Launch::None => None,
        };
        let ok = target.is_some();
        if let Some(t) = target {
            shell::open_async(&t, None);
            self.last_launch = Some((self.dock.items[i].key.clone(), Instant::now()));
        }
        if ok && self.dock.items[i].kind != Kind::Trash {
            self.dock.start_bounce(i, false);
            self.start_anim();
        }
    }

    pub(super) fn click_item(&mut self, i: usize, new_instance: bool) {
        // Clicking the icon answers an attention request.
        if self.dock.stop_attention(i) {
            self.render_dock();
            self.start_anim();
        }
        // A pinned folder is a stack: its newest files fan out as a list (macOS Downloads).
        if let (Kind::Pinned, Launch::Path(p)) = (self.dock.items[i].kind, self.dock.items[i].launch.clone()) {
            // (During a game no menu: the folder just opens.)
            if !new_instance && !self.game_mode && self.is_folder(i) {
                self.stack_menu(i, &p);
                return;
            }
        }
        // Live z-order (most recent first): the list from the last rescan may be stale.
        let wins = crate::ui::dock::z_sorted(&self.dock.items[i].windows);
        if wins.is_empty() && !new_instance {
            // Still starting (bouncing, or launched a moment ago with Reduce Motion): a second
            // click (double-click habit) must not start a second copy.
            let recent = self.last_launch.as_ref().is_some_and(|(k, t)| *k == self.dock.items[i].key && t.elapsed() < Duration::from_millis(1500));
            if self.dock.launching(i) || recent {
                return;
            }
        }
        if wins.is_empty() || new_instance {
            self.launch(i);
            return;
        }
        unsafe {
            let fg = GetForegroundWindow();
            let root = GetAncestor(fg, GA_ROOTOWNER);
            let active = wins.contains(&fg) || wins.contains(&root);
            if active {
                if wins.len() == 1 {
                    // Genie first (taken from the live window); it minimizes the window behind it.
                    if !self.minimize_with_genie(wins[0]) {
                        shell::minimize_window(wins[0]);
                    }
                } else if let Some(next) = self.dock.next_window(i, &[fg, root]) {
                    // Several windows: each click brings up the next one (stable order, wraps).
                    self.bring_forward(next);
                }
            } else {
                let shown: Vec<HWND> = wins.iter().copied().filter(|&h| !IsIconic(h).as_bool()).collect();
                match shown.first().copied() {
                    // All its windows come forward, in their order, the last active on top (macOS;
                    // like Window > Bring All to Front).
                    Some(target) => {
                        for &h in shown.iter().skip(1).rev() {
                            self.activate(h);
                        }
                        self.activate(target);
                    }
                    // Everything minimized: the most recent window pours back out of the icon.
                    None => self.bring_forward(wins[0]),
                }
            }
        }
    }

    pub(super) fn toggle_pin(&mut self, i: usize) {
        let it = &mut self.dock.items[i];
        match it.kind {
            Kind::Pinned => {
                if it.windows.is_empty() {
                    // No longer pinned: if a window shows up before the fade ends, it comes
                    // back as a plain running app (not as a pin).
                    it.kind = Kind::Running;
                    it.leaving = true;
                } else {
                    it.kind = Kind::Running;
                    let it = self.dock.items.remove(i);
                    let pos = self.dock.items.iter().position(|x| x.kind == Kind::Trash).unwrap_or(self.dock.items.len());
                    self.dock.items.insert(pos, it);
                }
            }
            Kind::Running => {
                if it.pin_spec().is_none() {
                    return;
                }
                it.kind = Kind::Pinned;
                let it = self.dock.items.remove(i);
                let pos = self.dock.items.iter().position(|x| x.kind != Kind::Pinned).unwrap_or(self.dock.items.len());
                self.dock.items.insert(pos, it);
            }
            Kind::Trash => return,
        }
        self.save_pins();
        self.start_anim();
    }
}
