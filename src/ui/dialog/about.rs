//! About This PC: the device picture and the spec rows (read on a worker).

use super::*;

pub(super) fn spawn_about(fg: HWND) {
    let target = fg.0 as isize;
    let ok = crate::system::spawn_com("aroot-about", true, move || {
        let info = crate::system::about::read();
        let wall = shell::wallpaper_path().and_then(|p| icons::load_image(&p, 640, 400));
        if let Ok(mut g) = ABOUT_DATA.lock() {
            g.push((target, info, wall));
        }
        let h = HWND(target as *mut _);
        // The window closed meanwhile (game mode): nobody takes the data (about a megabyte).
        if unsafe { PostMessageW(Some(h), WM_DLG_DATA, WPARAM(0), LPARAM(0)).is_err() || !IsWindow(Some(h)).as_bool() } {
            forget_about_data(h);
        }
    });
    if ok.is_err() {
        close(fg);
        shell::shell_open("ms-settings:about", None);
    }
}

/// Drop About data left for window `fg` (closed before it was taken).
pub(super) fn forget_about_data(fg: HWND) {
    let me = fg.0 as isize;
    if let Ok(mut g) = ABOUT_DATA.lock() {
        g.retain(|d| d.0 != me);
    }
}

impl Dlg {
    // ------------------------------------------------------------ About

    pub(super) fn about_height(&self, info: Option<&Info>) -> f32 {
        self.about_layout(info).0
    }

    /// (height, model, subtitle, rows as (label, value, y), button rect, device top)
    #[allow(clippy::type_complexity)]
    pub(super) fn about_layout(&self, info: Option<&Info>) -> (f32, Option<(Text, f32)>, Option<(Text, f32)>, Vec<(Text, Text, f32)>, D2D_RECT_F, f32) {
        let s = self.s;
        let w = ABOUT_W * s;
        let mut y = 46.0 * s;
        let device_top = y;
        y += 126.0 * s + 20.0 * s;
        let mut model = None;
        let mut sub = None;
        let mut rows = Vec::new();
        if let Some(info) = info {
            if let Some(t) = self.text(&self.f.model, &info.model, w - 32.0 * s) {
                let ty = y;
                y += t.h;
                model = Some((t, ty));
            }
            y += 1.0 * s;
            if !info.subtitle.is_empty() {
                if let Some(t) = self.text(&self.f.sub, &info.subtitle, w - 32.0 * s) {
                    let ty = y;
                    y += t.h;
                    sub = Some((t, ty));
                }
            }
            y += 22.0 * s;
            let (lw, vw) = self.about_cols();
            for (label, value) in &info.rows {
                let (Some(lt), Some(vt)) = (self.text(&self.f.label, label, lw), self.text(&self.f.value, value, vw)) else { continue };
                let rh = lt.h.max(vt.h);
                rows.push((lt, vt, y));
                y += rh + 6.0 * s;
            }
        }
        y += 16.0 * s;
        let bw = (self.gfx.measure(&self.f.btn, "More Info…") + 36.0 * s).max(110.0 * s);
        let btn = rf(((w - bw) / 2.0).round(), y, ((w + bw) / 2.0).round(), y + BTN_H * s);
        y += BTN_H * s + 26.0 * s;
        (y.ceil(), model, sub, rows, btn, device_top)
    }

    /// Label column width and value column width (labels right-aligned to a gutter).
    pub(super) fn about_cols(&self) -> (f32, f32) {
        let s = self.s;
        let w = ABOUT_W * s;
        let gutter = ABOUT_GUTTER * s;
        (gutter - 16.0 * s, w - gutter - 8.0 * s - 22.0 * s)
    }

    pub(super) unsafe fn draw_about(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let Body::About { info, .. } = &self.body else { return };
        let s = self.s;
        let w = self.w;
        self.window_body(rt, brush);
        self.traffic_lights(rt, brush, hits);
        let (_, model, sub, rows, btn, top) = self.about_layout(info.as_ref());
        let laptop = info.as_ref().is_none_or(|i| i.laptop);
        self.device(rt, brush, w / 2.0, top, laptop);
        if let Some((t, y)) = &model {
            brush.SetColor(&self.pal.text);
            rt.DrawTextLayout(pt(16.0 * s, y.round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        if let Some((t, y)) = &sub {
            brush.SetColor(&self.pal.text2);
            rt.DrawTextLayout(pt(16.0 * s, y.round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        let (lw, _) = self.about_cols();
        for (lt, vt, y) in &rows {
            brush.SetColor(&self.pal.text);
            rt.DrawTextLayout(pt(16.0 * s, y.round()), &lt.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            brush.SetColor(&self.pal.text2);
            rt.DrawTextLayout(pt(16.0 * s + lw + 8.0 * s, y.round()), &vt.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        self.button(rt, brush, Hit::Btn(0), btn, "More Info…", Look::Normal, hits);
    }

    /// Our own device picture: a laptop (screen + base) or a monitor on a stand, the screen
    /// showing the user's wallpaper. Neutral aluminium in both themes (it's a picture).
    pub(super) unsafe fn device(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, cx: f32, top: f32, laptop: bool) {
        let s = self.s;
        let (sw, sh) = if laptop { (172.0 * s, 110.0 * s) } else { (180.0 * s, 108.0 * s) };
        let lid = rf((cx - sw / 2.0).round(), top.round(), (cx + sw / 2.0).round(), (top + sh).round());
        let alu_hi = col(0.86, 0.865, 0.88, 1.0);
        let alu_lo = col(0.62, 0.63, 0.65, 1.0);
        // Soft shadow under the device.
        brush.SetColor(&col(0.0, 0.0, 0.0, if self.pal.dark { 0.35 } else { 0.14 }));
        let base_y = if laptop { lid.bottom + 7.0 * s } else { lid.bottom + 17.0 * s };
        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, base_y + 2.0 * s), radiusX: sw * 0.52, radiusY: 2.6 * s }, brush);
        // Lid: aluminium rim around a black bezel.
        let r_lid = 8.0 * s;
        brush.SetColor(&col(0.70, 0.71, 0.73, 1.0));
        rt.FillRoundedRectangle(&rr(lid.left, lid.top, lid.right, lid.bottom, r_lid), brush);
        let b = 1.3 * s;
        brush.SetColor(&col(0.06, 0.06, 0.07, 1.0));
        rt.FillRoundedRectangle(&rr(lid.left + b, lid.top + b, lid.right - b, lid.bottom - b, r_lid - b), brush);
        // Screen.
        let bz = if laptop { 5.0 * s } else { 5.5 * s };
        let scr = rf(lid.left + bz, lid.top + bz + 1.0 * s, lid.right - bz, lid.bottom - bz);
        let scr_r = 3.0 * s;
        if let Some(geom) = self.gfx.rounded(scr, scr_r) {
            with_clip(rt, &geom, || {
                match &self.wall_bmp {
                    Some(bmp) => {
                        // Cover fit: crop the image to the screen's aspect.
                        let sz = bmp.GetSize();
                        let (iw, ih) = (sz.width, sz.height);
                        let (tw, th) = (scr.right - scr.left, scr.bottom - scr.top);
                        let k = (tw / iw).max(th / ih);
                        let (cw, ch) = (tw / k, th / k);
                        let src = rf((iw - cw) / 2.0, (ih - ch) / 2.0, (iw + cw) / 2.0, (ih + ch) / 2.0);
                        rt.DrawBitmap(bmp, Some(&scr), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(&src));
                    }
                    None => {
                        if let Some(g) = linear(rt, pt(scr.left, scr.top), pt(scr.right, scr.bottom), &[(0.0, col(0.20, 0.45, 0.95, 1.0)), (0.55, col(0.45, 0.30, 0.85, 1.0)), (1.0, col(0.95, 0.45, 0.55, 1.0))]) {
                            rt.FillRectangle(&scr, &g);
                        }
                    }
                }
                // Glass reflection on the screen.
                if let Some(g) = linear(rt, pt(scr.left, scr.top), pt(scr.left + (scr.right - scr.left) * 0.6, scr.bottom), &[(0.0, col(1.0, 1.0, 1.0, 0.10)), (0.5, col(1.0, 1.0, 1.0, 0.03)), (0.51, col(1.0, 1.0, 1.0, 0.0))]) {
                    rt.FillRectangle(&scr, &g);
                }
            });
        }
        // Camera.
        brush.SetColor(&col(0.20, 0.20, 0.22, 1.0));
        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, lid.top + bz / 2.0 + 0.6 * s), radiusX: 0.9 * s, radiusY: 0.9 * s }, brush);
        if laptop {
            // Base: a thin aluminium slab, wider than the lid, with the opening notch.
            let bw = sw * 1.13;
            let base = rf((cx - bw / 2.0).round(), lid.bottom, (cx + bw / 2.0).round(), lid.bottom + 7.0 * s);
            if let Some(g) = linear(rt, pt(0.0, base.top), pt(0.0, base.bottom), &[(0.0, alu_hi), (0.45, col(0.78, 0.79, 0.81, 1.0)), (1.0, alu_lo)]) {
                let rad = 3.5 * s;
                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rf(base.left, base.top - rad, base.right, base.bottom), radiusX: rad * 1.6, radiusY: rad }, &g);
            }
            // Hinge line and notch.
            brush.SetColor(&col(0.0, 0.0, 0.0, 0.28));
            rt.FillRectangle(&rf(lid.left + 6.0 * s, lid.bottom, lid.right - 6.0 * s, lid.bottom + 0.9 * s), brush);
            brush.SetColor(&col(0.0, 0.0, 0.0, 0.16));
            rt.FillRoundedRectangle(&rr(cx - 15.0 * s, lid.bottom + 0.9 * s, cx + 15.0 * s, lid.bottom + 3.2 * s, 1.4 * s), brush);
        } else {
            // Stand: neck + foot.
            if let Some(g) = linear(rt, pt(cx - 14.0 * s, 0.0), pt(cx + 14.0 * s, 0.0), &[(0.0, alu_lo), (0.5, alu_hi), (1.0, alu_lo)]) {
                rt.FillRectangle(&rf(cx - 13.0 * s, lid.bottom, cx + 13.0 * s, lid.bottom + 13.0 * s), &g);
            }
            if let Some(g) = linear(rt, pt(0.0, lid.bottom + 13.0 * s), pt(0.0, lid.bottom + 17.0 * s), &[(0.0, alu_hi), (1.0, alu_lo)]) {
                rt.FillRoundedRectangle(&rr(cx - 34.0 * s, lid.bottom + 12.5 * s, cx + 34.0 * s, lid.bottom + 17.0 * s, 2.0 * s), &g);
            }
        }
    }
}
