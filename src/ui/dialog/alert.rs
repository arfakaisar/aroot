//! The Shut Down / Restart / Log Out alert with its 60 s countdown.

use super::*;

/// Restart / Shut Down / Log Out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Exit {
    Restart,
    ShutDown,
    LogOut,
}

impl Exit {
    pub fn from_flags(f: EXIT_WINDOWS_FLAGS) -> Exit {
        if f.0 & EWX_REBOOT.0 != 0 {
            Exit::Restart
        } else if f.0 & EWX_SHUTDOWN.0 != 0 {
            Exit::ShutDown
        } else {
            Exit::LogOut
        }
    }
    pub fn flags(self) -> EXIT_WINDOWS_FLAGS {
        match self {
            Exit::Restart => EWX_REBOOT,
            Exit::ShutDown => EWX_SHUTDOWN | EWX_POWEROFF,
            Exit::LogOut => EWX_LOGOFF,
        }
    }
    pub(super) fn code(self) -> usize {
        match self {
            Exit::Restart => DLG_RESTART,
            Exit::ShutDown => DLG_SHUT_DOWN,
            Exit::LogOut => DLG_LOG_OUT,
        }
    }
    pub(super) fn question(self) -> &'static str {
        match self {
            Exit::Restart => "Are you sure you want to restart your computer now?",
            Exit::ShutDown => "Are you sure you want to shut down your computer now?",
            Exit::LogOut => "Are you sure you want to quit all apps and log out now?",
        }
    }
    pub(super) fn verb(self) -> &'static str {
        match self {
            Exit::Restart => "Restart",
            Exit::ShutDown => "Shut Down",
            Exit::LogOut => "Log Out",
        }
    }
    pub(super) fn info(self, secs: u64) -> String {
        let t = if secs == 1 { "1 second".to_string() } else { format!("{secs} seconds") };
        match self {
            Exit::Restart => format!("If you do nothing, the computer will restart automatically in {t}."),
            Exit::ShutDown => format!("If you do nothing, the computer will shut down automatically in {t}."),
            Exit::LogOut => format!("If you do nothing, you will be logged out automatically in {t}."),
        }
    }
    /// Segoe Fluent Icons: PowerButton, UpdateRestore, SignOut-like person.
    pub(super) fn glyph(self) -> char {
        match self {
            Exit::Restart => '\u{E777}',
            Exit::ShutDown => '\u{E7E8}',
            Exit::LogOut => '\u{E748}',
        }
    }
}
/// Restart / Shut Down / Log Out (logo menu, Spotlight): aroot's alert; the Windows task dialog
/// only when the alert can't be shown.
pub fn confirm_exit(flags: EXIT_WINDOWS_FLAGS) {
    if !request(Exit::from_flags(flags).code()) {
        shell::confirm_exit(flags);
    }
}

impl Dlg {
    pub(super) fn secs(&self) -> u64 {
        match &self.body {
            Body::Alert { deadline, frozen, .. } => frozen.unwrap_or_else(|| {
                let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
                left.div_ceil(1000)
            }),
            _ => 0,
        }
    }

    /// The alert's symbol: a graphite squircle (system app icon look) with a white glyph.
    pub(super) unsafe fn system_icon(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: D2D_RECT_F, glyph: char) {
        let s = self.s;
        let (l, t, rr_, b) = (r.left, r.top, r.right, r.bottom);
        let inset = 4.0 * s;
        let (l, t, rr_, b) = (l + inset, t + inset, rr_ - inset, b - inset);
        let radius = (rr_ - l) * 0.225;
        let Some(geom) = self.gfx.squircle(l, t, rr_, b, radius) else { return };
        // Drop shadow under the icon.
        brush.SetColor(&col(0.0, 0.0, 0.0, 0.18));
        rt.SetTransform(&(Matrix3x2::translation(0.0, 1.2 * s) * current(rt)));
        rt.FillGeometry(&geom, brush, None);
        rt.SetTransform(&(Matrix3x2::translation(0.0, -1.2 * s) * current(rt)));
        if let Some(g) = linear(rt, pt(0.0, t), pt(0.0, b), &[(0.0, col(0.47, 0.48, 0.52, 1.0)), (1.0, col(0.22, 0.23, 0.26, 1.0))]) {
            rt.FillGeometry(&geom, &g, None);
        }
        // Rim light.
        if let Some(g) = linear(rt, pt(0.0, t), pt(0.0, b), &[(0.0, col(1.0, 1.0, 1.0, 0.35)), (0.5, col(1.0, 1.0, 1.0, 0.06)), (1.0, col(1.0, 1.0, 1.0, 0.12))]) {
            rt.DrawGeometry(&geom, &g, (0.8 * s).max(1.0), None);
        }
        brush.SetColor(&col(1.0, 1.0, 1.0, 0.96));
        let v: Vec<u16> = glyph.to_string().encode_utf16().collect();
        rt.DrawText(&v, &self.f.glyph, &rf(l, t, rr_, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }

    pub(super) unsafe fn draw_alert(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let Body::Alert { exit, .. } = &self.body else { return };
        let s = self.s;
        let c = self.card(exit.question(), &exit.info(self.secs()), &exit.info(COUNTDOWN), self.w);
        let r = rf(0.0, 0.0, self.w, self.h);
        let radius = ALERT_R * s;
        self.shadow(rt, brush, r, radius);
        // Alert material: regular glass, a little thicker than a menu (bigger surface).
        let tint = if self.pal.dark { col(0.17, 0.17, 0.18, 0.80) } else { col(0.965, 0.965, 0.97, 0.82) };
        draw_glass(&self.gfx, rt, r, radius, s, &self.pal, tint, false);
        self.draw_card(rt, brush, &c, 0.0, 0.0, exit.verb(), CardIcon::Glyph(exit.glyph()), hits, (0, 1));
    }

    /// Next countdown tick when the shown number changes.
    pub(super) fn arm_countdown(&self) {
        if let Body::Alert { deadline, .. } = &self.body {
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
            let next = if left == 0 { 1 } else { (left - 1) % 1000 + 1 };
            unsafe {
                SetTimer(Some(self.fg), TIMER_COUNT, (next as u32).max(10) + 5, None);
            }
        }
    }
}
