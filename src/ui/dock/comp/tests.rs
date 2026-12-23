//! The compositor path without a screen: what it decides, and what a frame changes.

use super::*;

#[test]
fn software_goes_only_after_the_visuals_were_there() {
    // Shown for the first time: placed, then up, then alone.
    let a = turn(false, true, true);
    assert_eq!(a, Turn { up: false, alone: false, settling: true });
    let b = turn(a.up, true, false);
    assert_eq!(b, Turn { up: true, alone: false, settling: true });
    let c = turn(b.up, true, false);
    assert_eq!(c, Turn { up: true, alone: true, settling: false });
    // Another display: software again until the visuals have moved along.
    assert_eq!(turn(true, true, true), Turn { up: false, alone: false, settling: true });
    // Hidden: nothing to wait for, no more frames.
    assert_eq!(turn(true, false, false), Turn { up: false, alone: false, settling: false });
}

/// Going back to software for whatever reason: no more frames are asked for, and the window waits
/// for the software picture.
#[test]
fn going_back_to_software_ends_the_frames() {
    let Ok(bd) = crate::ui::backdrop::Backdrop::new() else { return };
    let mut s = Stage::new(&bd.compositor(), HWND::default(), HWND::default());
    (s.up, s.settling) = (true, true);
    STAGE.with(|t| *t.borrow_mut() = Some(s));
    lower();
    assert!(!settling());
    assert_eq!(with(|s| (s.up, s.leaves)), Some((false, true)));
    settle();
    assert_eq!(with(|s| s.leaves), Some(false));
    // A game: nothing is left to do later.
    with(|s| s.settling = true);
    release();
    assert!(!settling());
    shots::forget();
}

#[test]
fn the_window_keeps_its_place_on_a_display() {
    let mon = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
    let a = place(RECT::default(), mon, 900);
    assert_eq!(a, RECT { left: -1920, top: 900, right: 0, bottom: 1080 });
    // It grows for a taller Dock and doesn't shrink for a lower one.
    let b = place(a, mon, 850);
    assert_eq!(b.top, 850);
    assert_eq!(place(b, mon, 920), b);
    // A display of another size starts over.
    let other = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
    assert_eq!(place(b, other, 1200), RECT { left: 0, top: 1200, right: 2560, bottom: 1440 });
}

#[test]
fn the_mouse_area_changes_rarely_and_covers_the_dock() {
    let mut last = None;
    let mut sent = 0;
    for i in 0..200 {
        // A plate growing and shrinking by 40 px.
        let d = 20.0 * (i as f32 * 0.1).sin();
        let want = rf(300.0 - d, 80.0, 900.0 + d, 160.0);
        let z = hold(last, want, 6.0);
        assert!(z.left <= want.left && z.right >= want.right && z.top <= want.top && z.bottom == want.bottom);
        assert!(want.left - z.left <= 12.0 && z.right - want.right <= 13.0);
        sent += (last != Some(z)) as u32;
        last = Some(z);
    }
    assert!(sent < 60, "{sent}");
}

/// A software Direct3D device: the test needs no graphics card.
fn warp() -> Option<ID3D11Device> {
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    let mut d = None;
    unsafe { D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d), None, None) }.ok()?;
    d
}

#[test]
fn a_moving_icon_uploads_nothing() {
    // (No compositor in this session, or no software device: nothing to test with.)
    let (Ok(g), Ok(bd), Some(dev)) = (Gfx::new(), crate::ui::backdrop::Backdrop::new(), warp()) else { return };
    let s = Surface::new(&g, 8, 8).unwrap();
    let bmp = |w: f32| unsafe {
        let t = s.rt.CreateCompatibleRenderTarget(Some(&D2D_SIZE_F { width: w, height: w }), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE).unwrap();
        t.BeginDraw();
        t.Clear(Some(&col(1.0, 0.0, 0.0, 1.0)));
        t.EndDraw(None, None).unwrap();
        t.GetBitmap().unwrap()
    };
    let (small, large, plate) = (bmp(16.0), bmp(32.0), bmp(64.0));
    let scene = |x: f32, big: bool, keys: &[u64]| Scene {
        mon: RECT { left: 0, top: 0, right: 800, bottom: 600 },
        ov: RECT { left: 100, top: 500, right: 700, bottom: 600 },
        alpha: 1.0,
        plate: Some((plate.clone(), rf(0.0, 20.0, 400.0, 100.0), 12.0)),
        sep: None,
        cells: keys
            .iter()
            .map(|&key| Cell {
                key,
                layers: [None, Some((if big { large.clone() } else { small.clone() }, rf(x, 40.0, x + 20.0, 60.0), 1.0)), None, None, None],
                warm: [Some(small.clone()), Some(large.clone())],
            })
            .collect(),
        top: [None, None],
    };
    unsafe {
        let mut t = Tree::new(&bd.compositor(), &dev, 1, HWND::default()).unwrap();
        t.apply(&g, &scene(10.0, false, &[1, 2, 3]), (0, 480)).unwrap();
        assert_eq!(t.pics.len(), 3, "both sizes and the plate, once each");
        let v = t.groups[0].parts[1].v.clone();
        assert_eq!(v.Offset().unwrap(), Vector3 { X: 10.0, Y: 40.0, Z: 0.0 });
        assert_eq!(t.root.Offset().unwrap(), Vector3 { X: 100.0, Y: 20.0, Z: 0.0 });
        // Magnified and elsewhere: the same visual, no new picture.
        t.apply(&g, &scene(30.0, true, &[1, 2, 3]), (0, 480)).unwrap();
        assert_eq!(t.pics.len(), 3);
        assert_eq!(v.Offset().unwrap().X, 30.0);
        assert_eq!(v.Size().unwrap(), Vector2 { X: 20.0, Y: 20.0 });
        // Another order keeps the visuals, a removed icon's goes.
        t.apply(&g, &scene(30.0, true, &[3, 1]), (0, 480)).unwrap();
        assert_eq!(t.groups.iter().map(|g| g.key).collect::<Vec<_>>(), [3, 1]);
        assert_eq!(t.groups[1].parts[1].v, v);
        assert_eq!(t.row.Children().unwrap().Count().unwrap(), 2);
        // Pictures nobody shows go after a while.
        let mut sc = scene(30.0, false, &[]);
        sc.plate = None;
        for _ in 0..PIC_FRAMES + 70 {
            t.apply(&g, &sc, (0, 480)).unwrap();
        }
        assert!(t.pics.is_empty());
    }
}
