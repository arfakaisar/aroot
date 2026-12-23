//! `--notify-render`: the Notification Center off screen, in the states a person can bring it to.

use super::*;

/// One picture of the Notification Center.
#[derive(Clone, Default)]
pub struct NcShot {
    pub groups: Vec<Group>,
    pub mutes: Vec<MuteView>,
    pub events: Vec<crate::features::CalEvent>,
    pub windows_link: bool,
    /// The pointer on this card (by its place in the list).
    pub hover: Option<usize>,
    /// The keyboard on this card.
    pub focus: Option<usize>,
    /// The stacks to fan out (group keys), and how long ago that was (None: done).
    pub open: Vec<String>,
    pub after_ms: Option<u32>,
    /// The notification whose actions show.
    pub acts: Option<u64>,
    /// The display's height in DIP (0: tall), and how far down the list is (views).
    pub height: u32,
    pub scroll: f32,
}

impl Panel {
    fn nc_settle(&mut self, g: &Gfx, pal: &Palette, ms: u32) {
        for _ in 0..ms / 8 {
            if !self.nc_step(0.008) {
                break;
            }
            self.relayout(g, pal);
        }
    }

    pub(super) fn nc_sample(g: &Gfx, pal: &Palette, shot: &NcShot, s: f32) -> Result<Panel> {
        let mut p = Panel::offscreen(g, pal.dark)?;
        p.kind = Some(PanelKind::Notifications);
        p.top = (20.0 * s) as i32;
        let h = if shot.height == 0 { 3000 } else { (shot.height as f32 * s) as i32 };
        p.mon = RECT { left: 0, top: 0, right: 4000, bottom: h };
        p.set_scale(s);
        p.anchor = (3000, 3000);
        p.cal_events = shot.events.clone();
        p.set_notifications(shot.groups.clone(), shot.mutes.clone());
        p.nc_windows_link = shot.windows_link;
        p.relayout(g, pal);
        for k in &shot.open {
            p.nc_turn(g, pal, k, true);
        }
        p.nc_settle(g, pal, shot.after_ms.unwrap_or(4000));
        if let Some(n) = shot.acts {
            p.nc_actions(g, pal, n);
            p.nc_settle(g, pal, 4000);
        }
        if shot.scroll != 0.0 {
            p.list_page(g, pal, shot.scroll);
        }
        let card = |i: usize| p.els.iter().filter_map(|e| e.rect_id()).map(|r| r.1).filter(|id| is_card(*id)).nth(i);
        (p.hover, p.kbd_focus) = (shot.hover.and_then(card), shot.focus.and_then(card));
        Ok(p)
    }
}

/// Draw `shot` into the PNG `path` (no window). Returns a report line, with the cost of a frame
/// when `AROOT_BENCH=1`.
pub fn render_nc_shot(g: &Gfx, pal: &Palette, shot: &NcShot, s: f32, path: &std::path::Path) -> String {
    let bg = Some(if pal.dark { col(0.11, 0.13, 0.19, 1.0) } else { col(0.66, 0.74, 0.84, 1.0) });
    let mut p = match Panel::nc_sample(g, pal, shot, s) {
        Ok(p) => p,
        Err(e) => return format!("failed {}: {e}", path.display()),
    };
    let mut bench = String::new();
    if std::env::var("AROOT_BENCH").is_ok_and(|v| v == "1") {
        // The live path: DWM draws the glass face.
        let t0 = Instant::now();
        for _ in 0..60 {
            p.render(g, pal);
        }
        let draw = t0.elapsed().as_secs_f64() * 1000.0 / 60.0;
        let t0 = Instant::now();
        for _ in 0..60 {
            p.relayout(g, pal);
        }
        bench = format!(" {draw:.2} ms drawn, {:.2} ms laid out and drawn", t0.elapsed().as_secs_f64() * 1000.0 / 60.0);
    }
    p.shot_bg = bg;
    set_sim_backdrop(bg);
    p.render(g, pal);
    let r = match p.surf.save_png(path) {
        Ok(()) => format!("wrote {} ({}x{} px){bench}", path.display(), p.surf.w, p.surf.h),
        Err(e) => format!("failed {}: {e}", path.display()),
    };
    set_sim_backdrop(None);
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::notify::{Icon, BLUE, G_BELL};

    fn group(key: &str, ids: std::ops::Range<u64>) -> Group {
        let icon = Icon::Glyph(G_BELL, BLUE);
        let notes = ids.map(|id| NoteView { id, title: format!("Title {id}"), body: "A line of text that says what happened.".into(), when: "now".into(), icon: icon.clone(), opens: true }).collect();
        Group { key: key.into(), app: key.to_uppercase(), icon, notes, muted: false }
    }

    fn panel(g: &Gfx, pal: &Palette, height: u32, groups: Vec<Group>) -> Panel {
        Panel::nc_sample(g, pal, &NcShot { groups, height, ..Default::default() }, 1.0).unwrap()
    }

    fn setup() -> (Gfx, Palette) {
        (Gfx::new().unwrap(), Palette::new(true, 0.5, crate::config::Accent::Blue))
    }

    fn cards(p: &Panel) -> Vec<u64> {
        p.els.iter().filter_map(|e| e.rect_id()).filter(|r| is_card(r.1)).filter_map(|r| p.nc.note_at(r.1)).collect()
    }

    fn click(p: &mut Panel, g: &Gfx, pal: &Palette, id: u32) -> Option<Ext> {
        let (r, view) = scroll::find(&p.els, id).unwrap();
        let (x, y) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
        assert!(view.is_none_or(|v| wg::inside(&v, x, y)), "it is in view");
        let (x, y) = (x + p.margin, y + p.margin);
        p.on_down(g, pal, x, y);
        let r = p.on_up(g, pal, x, y);
        p.nc_settle(g, pal, 4000);
        r
    }

    #[test]
    fn a_stack_opens_shows_all_and_closes() {
        let (g, pal) = setup();
        let mut p = panel(&g, &pal, 0, vec![group("a", 1..8), group("b", 20..21)]);
        assert_eq!(cards(&p), [1, 20], "one card per app");
        let (h, front) = (p.h, p.nc.card_of(1).unwrap());
        assert!(click(&mut p, &g, &pal, front).is_none(), "a stack fans out, it opens nothing");
        assert_eq!(cards(&p), [1, 2, 3, 4, 5, 6, 7, 20]);
        assert!(p.h > h);
        // Now each card opens its own, and its × clears only that one.
        let five = p.nc.card_of(5).unwrap();
        assert!(matches!(click(&mut p, &g, &pal, five), Some(Ext::Notify(Request::Open(5)))));
        assert!(matches!(p.nc_click(&g, &pal, five - A_NC_NOTE + A_NC_DISMISS), Some(Ext::Notify(Request::Dismiss(5)))));
        let less = A_NC_LESS + p.nc.apps.find(&"a".to_string()).unwrap();
        assert!(click(&mut p, &g, &pal, less).is_none());
        assert_eq!(cards(&p), [1, 20]);
        assert_eq!(p.h, h);
        // The × of a closed stack clears what it stands for.
        assert!(matches!(p.nc_click(&g, &pal, front - A_NC_NOTE + A_NC_DISMISS), Some(Ext::Notify(Request::ClearGroup(k))) if k == "a"));
    }

    #[test]
    fn a_long_list_scrolls_to_its_last_card() {
        let (g, pal) = setup();
        let apps = |n: u64| (0..n).map(|i| group(&format!("app{i}"), i * 10..i * 10 + 1)).collect();
        let mut p = panel(&g, &pal, 600, apps(20));
        assert!(p.h <= 580.0, "{}", p.h);
        assert_eq!(cards(&p).len(), 20);
        let last = p.nc.card_of(190).unwrap();
        let (r, v) = scroll::find(&p.els, last).unwrap();
        assert!(r.top > v.unwrap().bottom, "below the view");
        // ↑ from nowhere goes to the last one, which comes into view.
        assert!(p.on_key(&g, &pal, VK_UP.0, false).is_none());
        assert_eq!(p.kbd_focus, Some(last));
        let (r, v) = scroll::find(&p.els, last).unwrap();
        assert!(r.bottom <= v.unwrap().bottom + 0.5 && r.top >= v.unwrap().top);
        assert!(matches!(p.on_key(&g, &pal, VK_RETURN.0, false), Some(Ext::Notify(Request::Open(190)))));
        // Delete clears it and goes on to the one before (there is none after).
        assert!(matches!(p.on_key(&g, &pal, VK_DELETE.0, false), Some(Ext::Notify(Request::Dismiss(190)))));
        assert_eq!(p.kbd_focus, p.nc.card_of(180));
        // Home: back at the top.
        p.on_key(&g, &pal, VK_HOME.0, false);
        assert_eq!(p.lists.offset(scroll::List::Notes as usize), 0.0);
        // Shorter again: no list to scroll, nothing left over.
        p.on_key(&g, &pal, VK_END.0, false);
        p.set_notifications(apps(2), Vec::new());
        p.relayout(&g, &pal);
        p.nc_settle(&g, &pal, 4000);
        assert!(!p.els.iter().any(|e| matches!(e, El::List(_))));
        assert_eq!(p.lists.offset(scroll::List::Notes as usize), 0.0);
    }

    #[test]
    fn a_press_stays_on_its_card_when_the_list_changes() {
        let (g, pal) = setup();
        let mut p = panel(&g, &pal, 0, vec![group("a", 1..2), group("b", 2..3)]);
        let (r, _) = scroll::find(&p.els, p.nc.card_of(2).unwrap()).unwrap();
        let at = ((r.left + r.right) / 2.0 + p.margin, r.top + 20.0 + p.margin);
        p.on_down(&g, &pal, at.0, at.1);
        // Another one comes in on top: what is under the pointer now isn't what was pressed.
        p.set_notifications(vec![group("c", 9..10), group("a", 1..2), group("b", 2..3)], Vec::new());
        p.relayout(&g, &pal);
        p.nc_settle(&g, &pal, 4000);
        assert!(p.on_up(&g, &pal, at.0, at.1).is_none(), "nothing opens by mistake");
    }

    #[test]
    fn actions_and_muted_apps() {
        let (g, pal) = setup();
        let mut quiet = group("a", 1..4);
        quiet.muted = true;
        let mut p = panel(&g, &pal, 0, vec![quiet, group("b", 9..10)]);
        // The menu key on a stack: no Open there, its Clear is the stack's.
        p.kbd_focus = p.nc.card_of(1);
        p.on_key(&g, &pal, VK_APPS.0, false);
        p.nc_settle(&g, &pal, 4000);
        let ids = |p: &Panel| p.els.iter().filter_map(|e| e.rect_id()).map(|r| r.1).filter(|i| (A_NC_ACT..A_NC_UNMUTE).contains(i)).collect::<Vec<_>>();
        assert_eq!(ids(&p), [A_NC_ACT + ACT_MUTE, A_NC_ACT + ACT_CLEAR]);
        assert!(matches!(p.nc_click(&g, &pal, A_NC_ACT + ACT_MUTE), Some(Ext::Notify(Request::Unmute(k))) if k == "a"));
        p.nc_actions(&g, &pal, 9);
        p.nc_settle(&g, &pal, 4000);
        assert_eq!(ids(&p).len(), 3);
        assert!(matches!(p.nc_click(&g, &pal, A_NC_ACT + ACT_MUTE), Some(Ext::Notify(Request::Mute(k, app))) if k == "b" && app == "B"));
        // The muted app's row has its way back, also without any notification.
        p.set_notifications(Vec::new(), vec![MuteView { key: "a".into(), app: "A".into(), until: "15:04".into() }]);
        p.relayout(&g, &pal);
        p.nc_settle(&g, &pal, 4000);
        let un = A_NC_UNMUTE + p.nc.apps.find(&"a".to_string()).unwrap();
        assert!(matches!(click(&mut p, &g, &pal, un), Some(Ext::Notify(Request::Unmute(k))) if k == "a"));
    }

    #[test]
    fn a_turned_stack_glides_into_view_in_a_window_that_keeps_its_size() {
        let (g, pal) = setup();
        let mut groups: Vec<Group> = (0..12).map(|i| group(&format!("app{i}"), i * 10..i * 10 + 1)).collect();
        groups[4] = group("many", 40..45);
        let mut p = panel(&g, &pal, 600, groups);
        let k = scroll::List::Notes as usize;
        p.nc_turn(&g, &pal, "many", true);
        assert_eq!(p.lists.offset(k), 0.0, "no jump");
        let (mut last, mut sizes) = (0.0, vec![p.surf.h]);
        while p.nc_step(1.0 / 60.0) {
            p.relayout(&g, &pal);
            let off = p.lists.offset(k);
            assert!((off - last).abs() < 80.0, "{last} to {off} in one frame");
            last = off;
            sizes.push(p.surf.h);
        }
        sizes.dedup();
        assert!(sizes.len() <= 2, "the surface is made at most twice: {sizes:?}");
        // All of it shows now, its last card included.
        let (r, v) = scroll::find(&p.els, p.nc.card_of(44).unwrap()).unwrap();
        assert!(last > 0.0 && r.bottom <= v.unwrap().bottom + 0.5);
        // The same for a panel that grows: made for the whole move, then for where it ends.
        let mut p = panel(&g, &pal, 0, vec![group("a", 1..8), group("b", 20..21)]);
        p.nc_turn(&g, &pal, "a", true);
        let mut sizes = vec![p.surf.h];
        while p.nc_step(1.0 / 60.0) {
            p.relayout(&g, &pal);
            sizes.push(p.surf.h);
        }
        sizes.dedup();
        assert!(sizes.len() <= 2, "{sizes:?}");
    }

    #[test]
    fn scrolling_measures_no_text() {
        let (g, pal) = setup();
        let mut p = panel(&g, &pal, 500, vec![group("a", 1..30)]);
        p.nc_turn(&g, &pal, "a", true);
        p.nc_settle(&g, &pal, 4000);
        let text = |p: &Panel| p.els.iter().find_map(|e| if let El::Nc(NcEl::Card(c)) = e { c.text.clone() } else { None }).unwrap();
        let a = text(&p);
        p.relayout(&g, &pal);
        assert!(Rc::ptr_eq(&a, &text(&p)));
    }
}
