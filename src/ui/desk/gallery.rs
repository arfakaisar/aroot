//! The widget gallery's pictures (Settings > Widgets, macOS "Edit Widgets…"): each widget in each
//! size, drawn by the same code as on the desktop with the same data, in the chosen widget style,
//! on a flat plate in the colour its glass has over the wallpaper. Nothing is subscribed to for
//! them: what no widget on the desktop has asked for shows its empty state, and Weather and
//! Reminders (which have nothing to show before they are set up) made-up content.

use super::*;

/// What the previews show: a snapshot taken when the pane opens and when something in it changes.
#[derive(Clone)]
pub struct Preview {
    data: Data,
    style: WidgetStyle,
    wall: tint::Rgb,
    /// Each kind's options: the first such widget's on the desktop.
    opts: [DeskOpt; DeskKind::ALL.len()],
}

impl Default for Preview {
    fn default() -> Preview {
        Preview { data: Data::default(), style: WidgetStyle::Default, wall: WALL_UNKNOWN, opts: Default::default() }
    }
}

/// A made-up mild day in the sample city (as if it were in this PC's time zone).
fn mild_day(data: &Data) -> weather::Shown {
    use weather::{Day, Forecast, Hour, Sky};
    let (now, n) = (data.unix(), &data.now);
    let here = crate::features::today::days_from_civil(n.year, n.month, n.day) * 86400 + n.hour as i64 * 3600 + n.minute as i64 * 60;
    // To the quarter of an hour, as time zones are (`now` has seconds, `here` doesn't).
    let offset = (here - now + 450).div_euclid(900) * 900;
    let hour = now - now.rem_euclid(3600);
    let today = (now + offset).div_euclid(86400);
    let skies = [Sky::Partly, Sky::Clear, Sky::Cloudy, Sky::Rain, Sky::Clear, Sky::Partly, Sky::Clear];
    let f = Forecast {
        temp: 190,
        sky: Sky::Partly,
        day: true,
        offset,
        hours: (1..=12).map(|k| Hour { time: hour + k * 3600, temp: 190 + [10, 20, 20, 10, 0, -20][(k % 6) as usize], sky: skies[(k % 4) as usize], day: true }).collect(),
        days: (0..7).map(|k| Day { date: today + k, low: 100 + 5 * (k as i32 % 3), high: 200 + 10 * (k as i32 % 4), sky: skies[k as usize] }).collect(),
    };
    weather::Shown { forecast: Some(Arc::new(f)), age: 0, failed: false }
}

impl Preview {
    /// The widgets' own data (none on the desktop: the time and this PC's battery), with `events`.
    pub fn read(style: WidgetStyle, events: Vec<CalEvent>) -> Preview {
        let mut p = with(|d| Preview {
            data: d.data.clone(),
            style,
            wall: d.items.first().map(|w| w.wall).unwrap_or(WALL_UNKNOWN),
            opts: DeskKind::ALL.map(|k| d.items.iter().find(|w| w.kind == k).map(|w| w.want.opt.clone()).unwrap_or_default()),
        })
        .unwrap_or_default();
        p.style = style;
        p.data.read_clock();
        p.data.battery = read_battery();
        p.data.set_events(events);
        p.fill_in();
        p
    }

    /// Something to show for a Weather and a Reminders widget that have no city or note yet.
    fn fill_in(&mut self) {
        let [w, r] = [DeskKind::Weather, DeskKind::Reminders].map(|k| kind_index(k) as usize);
        if self.opts[w].at.is_none() {
            let at = (3732, -12203);
            self.opts[w] = DeskOpt { city: "Cupertino".into(), at: Some(at), ..self.opts[w].clone() };
            self.data.weather.retain(|(a, _)| *a != at);
            self.data.weather.push((at, mild_day(&self.data)));
        }
        if self.opts[r].file.is_empty() {
            let open = ["Water the plants", "Call the dentist", "Return the library books"].iter().enumerate().map(|(i, t)| tasks::Task::sample(t, i)).collect();
            self.opts[r].file = "Reminders.md".into();
            self.data.tasks.push(("Reminders.md".into(), Arc::new(tasks::List { state: tasks::State::Ok, open, ..Default::default() })));
        }
    }

    fn opt(&self, kind: DeskKind) -> &DeskOpt {
        &self.opts[kind_index(kind) as usize]
    }

    /// Changes when the picture of `kind` does (besides the window's palette and scale).
    pub fn key(&self, kind: DeskKind) -> u64 {
        sig(kind, self.opt(kind), &self.data, look::key(self.style, self.wall, look::Glass { clear: true, dark: true }, false))
    }

    /// A widget's width and height, DIP.
    pub fn extent(size: DeskSize) -> (f32, f32) {
        let (w, h) = grid::extent(1.0, size.span());
        (w as f32, h as f32)
    }

    /// A widget's corner, DIP.
    pub const RADIUS: f32 = RADIUS;

    /// The preview as a bitmap of `rt`, `w` x `h` pixels; `s` = the window's scale.
    #[allow(clippy::too_many_arguments)]
    pub fn bitmap(&self, g: &Gfx, rt: &ID2D1RenderTarget, pal: &Palette, kind: DeskKind, size: DeskSize, s: f32, w: f32, h: f32) -> Option<ID2D1Bitmap> {
        let k = w / (Preview::extent(size).0 * s);
        let fonts = Fonts::new(g, s).ok()?;
        let dark = dark_of(pal);
        let wall = if pal.opaque.is_none() && !pal.hc { self.wall } else { WALL_UNKNOWN };
        let lk = look::look(pal, &dark, self.style, 0.0, wall, look::glass(pal, self.style), false);
        let [r, gr, b] = look::behind(&lk, wall, pal);
        unsafe {
            let t = rt.CreateCompatibleRenderTarget(Some(&D2D_SIZE_F { width: w, height: h }), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE).ok()?;
            let c: ID2D1RenderTarget = t.cast().ok()?;
            c.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            c.BeginDraw();
            c.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            // Drawn at the window's scale and shrunk as vectors: the layout of the real one.
            let body = rf(0.0, 0.0, w / k, h / k);
            c.SetTransform(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: 0.0, M32: 0.0 });
            if let (Ok(brush), Some(shape)) = (c.CreateSolidColorBrush(&col(r, gr, b, 1.0), None), g.glass_shape(body, RADIUS * s)) {
                c.FillGeometry(&shape, &brush, None);
            }
            draw::widget(g, &c, &fonts, pal, s, kind, size, self.opt(kind), &self.data, None, &lk, body);
            c.EndDraw(None, None).ok()?;
            t.GetBitmap().ok()
        }
    }

    /// Made-up data for the off-screen renders.
    #[cfg(aroot_dev)]
    pub fn sample(style: WidgetStyle) -> Preview {
        let mut p = Preview { data: shots::sample(10, 9), style, wall: [0.62, 0.74, 0.86], opts: Default::default() };
        p.fill_in();
        p
    }
}
