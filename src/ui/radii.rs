//! Corner radii: the one source of truth (DIP at scale 1, multiply by the display scale).
//!
//! Values follow macOS 27 as measured from reference footage and Apple's concentric-corner
//! rule (an inner shape near a container's corner uses the container's radius minus the
//! padding between them). Measurements and sources: vault › Design › HIG Visual System ›
//! "Corner radii (2026-12-13)".

/// Aroot's own windows (dialogs, About, Force Quit): one radius for every window, as in
/// macOS 27 (≈13–15 pt measured).
pub const WINDOW: f32 = 14.0;
/// Alerts (Shut Down / Restart / Log Out, the Force Quit confirmation sheet).
pub const ALERT: f32 = 26.0;
/// Popovers and status menus (Wi‑Fi, Battery, Calendar, Dock previews): ≈17 pt measured.
pub const POPOVER: f32 = 17.0;
/// Pull-down and context menus.
pub const MENU: f32 = 12.0;
/// Padding between a menu's edge and its highlighted row.
pub const MENU_PAD: f32 = 6.0;
/// A menu's highlighted row (concentric with the menu).
pub const MENU_ITEM: f32 = inner(MENU, MENU_PAD);
/// A highlighted row in a popover (Wi‑Fi, Battery, Calendar): a fixed shape, the rows sit 6 in
/// and mostly away from the corners.
pub const POPOVER_ROW: f32 = 8.0;
/// Cards inside panels: Control Center modules, Notification Center cards.
pub const CARD: f32 = 14.0;
/// Control Center: its modules (`CARD`) inset by 12.
pub const CONTROL_CENTER: f32 = CARD + 12.0;
/// Notification banners and the Notification Center list: cards (`CARD`) inset by 8.
pub const BANNER: f32 = CARD + 8.0;
/// Desktop widgets, small (164 pt) and medium alike (macOS keeps one radius per family).
pub const WIDGET: f32 = 22.0;
/// Spotlight's result panel under the capsule field (the field itself is a capsule).
pub const SPOTLIGHT_PANEL: f32 = 26.0;
/// The app switcher's panel and its selection (selection inset by 6).
pub const SWITCHER: f32 = 18.0;
pub const SWITCHER_ITEM: f32 = 12.0;
/// The Dock plate, as a share of its height: concentric with its icon tiles (the tile's
/// `ICON` corner plus the room between tile and plate, at the Dock's macOS 27 paddings;
/// `dock.rs` test `plate_concentric`).
pub const DOCK_PLATE: f32 = 0.32;
/// App icon tiles (continuous-corner squircle), as a share of the visible side.
pub const ICON: f32 = 0.225;
/// System Settings: grouped rows (inset cards).
pub const SETTINGS_GROUP: f32 = 10.0;
/// Text fields with a rectangular shape (PIN, password).
pub const FIELD: f32 = 6.0;
/// The segmented control's inset track.
pub const SEGMENT: f32 = 7.0;
/// Desktop icon selection: the icon's plate and the name's plate.
pub const SELECTION_ICON: f32 = 6.0;
pub const SELECTION_LABEL: f32 = 4.0;
/// Other apps' windows as Windows 11 draws them (DWMWA_WINDOW_CORNER_PREFERENCE: round 8 px,
/// round-small 4 px). Mission Control's thumbnails use it; it cannot be enlarged without
/// injecting into the other process.
pub const DWM_WINDOW: f32 = 8.0;

/// Concentric inner radius: `outer` minus the padding between the two edges, never below
/// 4 DIP (HIG Visual System rule 35) unless the outer radius is itself smaller.
pub const fn inner(outer: f32, padding: f32) -> f32 {
    let r = outer - padding;
    let min = if outer < 4.0 { 0.0 } else { 4.0 };
    if r < min { min } else { r }
}

/// A squircle icon tile's corner for a tile of `side`.
pub fn icon(side: f32) -> f32 {
    side * ICON
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concentric() {
        assert_eq!(inner(26.0, 12.0), 14.0);
        assert_eq!(inner(12.0, 10.0), 4.0, "floor at 4");
        assert_eq!(inner(3.0, 2.0), 1.0, "small outers keep their own shape");
        assert_eq!(CONTROL_CENTER - 12.0, CARD);
        assert_eq!(BANNER - 8.0, CARD);
        assert_eq!(MENU_ITEM, 6.0);
        assert_eq!(POPOVER_ROW, 8.0);
    }
}
