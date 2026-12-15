//! The Shut Down / Restart / Log Out alert with its 60 s countdown, and the two shell-mode
//! alerts (ADR-022) that wait for an answer instead: sign out to switch the shell, and restart
//! with File Explorer; and "Sign out to finish" after "Take over Windows" changed (ADR-023).

use super::*;

/// Restart / Shut Down / Log Out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Exit {
    Restart,
    ShutDown,
    LogOut,
    /// The shell setting changed: sign out now (it applies at the next sign-in) or later.
    ShellSignOut,
    /// Shell mode: back to File Explorer for this session (and the next sign-ins).
    ToExplorer,
    /// "Take over Windows" changed: Explorer applies it when it starts again (sign out now or later).
    TakeoverSignOut,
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
            Exit::LogOut | Exit::ShellSignOut | Exit::ToExplorer | Exit::TakeoverSignOut => EWX_LOGOFF,
        }
    }
    pub(super) fn code(self) -> usize {
        match self {
            Exit::Restart => DLG_RESTART,
            Exit::ShutDown => DLG_SHUT_DOWN,
            Exit::LogOut => DLG_LOG_OUT,
            Exit::ShellSignOut => DLG_SHELL_SIGN_OUT,
            Exit::ToExplorer => DLG_TO_EXPLORER,
            Exit::TakeoverSignOut => DLG_TAKEOVER_SIGN_OUT,
        }
    }
    /// The 60 s countdown that runs the action by itself (not for the shell-mode alerts).
    pub(super) fn countdown(self) -> bool {
        matches!(self, Exit::Restart | Exit::ShutDown | Exit::LogOut)
    }
    /// The left button.
    pub(super) fn cancel(self) -> &'static str {
        match self {
            Exit::ShellSignOut | Exit::TakeoverSignOut => "Later",
            _ => "Cancel",
        }
    }
    pub(super) fn question(self) -> &'static str {
        match self {
            Exit::Restart => "Are you sure you want to restart your computer now?",
            Exit::ShutDown => "Are you sure you want to shut down your computer now?",
            Exit::LogOut => "Are you sure you want to quit all apps and log out now?",
            Exit::ShellSignOut => "Sign out now to switch the Windows shell?",
            Exit::ToExplorer => "Restart with File Explorer as the Windows shell?",
            Exit::TakeoverSignOut => "Sign out to finish",
        }
    }
    pub(super) fn verb(self) -> &'static str {
        match self {
            Exit::Restart => "Restart",
            Exit::ShutDown => "Shut Down",
            Exit::LogOut => "Log Out",
            Exit::ShellSignOut => "Sign Out Now",
            Exit::ToExplorer => "Restart",
            Exit::TakeoverSignOut => "Sign Out",
        }
    }
    pub(super) fn info(self, secs: u64) -> String {
        let t = if secs == 1 { "1 second".to_string() } else { format!("{secs} seconds") };
        match self {
            Exit::Restart => format!("If you do nothing, the computer will restart automatically in {t}."),
            Exit::ShutDown => format!("If you do nothing, the computer will shut down automatically in {t}."),
            Exit::LogOut => format!("If you do nothing, you will be logged out automatically in {t}."),
            Exit::ShellSignOut => "The change takes effect the next time you sign in. Save your work first.".into(),
            Exit::ToExplorer => "Aroot keeps running beside File Explorer. Turn shell mode on again in Aroot Settings.".into(),
            Exit::TakeoverSignOut => "Windows hands its keyboard shortcuts over the next time you sign in. Save your work first.".into(),
        }
    }
    /// Segoe Fluent Icons: PowerButton, UpdateRestore, SignOut-like person.
    pub(super) fn glyph(self) -> char {
        match self {
            Exit::Restart => '\u{E777}',
            Exit::ShutDown => '\u{E7E8}',
            Exit::LogOut | Exit::ShellSignOut | Exit::TakeoverSignOut => '\u{E748}',
            Exit::ToExplorer => '\u{E777}',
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
        let radius = crate::ui::radii::icon(rr_ - l);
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
        self.draw_card(rt, brush, &c, 0.0, 0.0, (exit.cancel(), exit.verb()), CardIcon::Glyph(exit.glyph()), hits, (0, 1));
    }

    /// Next countdown tick when the shown number changes.
    pub(super) fn arm_countdown(&self) {
        if let Body::Alert { deadline, exit, .. } = &self.body {
            if !exit.countdown() {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
            let next = if left == 0 { 1 } else { (left - 1) % 1000 + 1 };
            unsafe {
                SetTimer(Some(self.fg), TIMER_COUNT, (next as u32).max(10) + 5, None);
            }
        }
    }
}
