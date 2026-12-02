---
tags: [architecture, windows-internals]
---
# Flyout Repositioning

`src/system/flyout.rs` moves native Windows flyouts from the bottom corner to macOS-like positions.

| Flyout | Detection | Placement |
|---|---|---|
| Quick Settings (Win+A) | class `ControlCenterWindow` (ShellHost.exe) | top right, under the menu bar |
| Notifications & Calendar (Win+N) | `Windows.UI.Core.CoreWindow` in shellhost / shellexperiencehost | top right |
| Search (Win+S) | `Windows.UI.Core.CoreWindow` in searchhost / searchapp | top center, 1/6 down, clamped above the dock |

## How
1. **Detect** — `EVENT_OBJECT_SHOW` (OBJID_WINDOW, child 0), uncloak, and foreground events post `WM_APP_FLYOUT`.
   The Quick Settings host is *not* visible to `EnumWindows`/`FindWindow`, which is why the show event matters.
2. **Measure** — the host window is much larger than the visible panel. `PrintWindow(PW_RENDERFULLCONTENT)` into a
   DIB, then the bounding box of pixels with RGB sum > 24 (sampled every 3 px). See [[ADR-002 PrintWindow flyout measurement]].
3. **Cache** per hwnd, so the next open is placed correctly from the first frame.
4. **Move** — `SetWindowPos(NOSIZE | NOZORDER | NOACTIVATE | ASYNCWINDOWPOS)`.
5. **Re-measure** while visible: 70 ms × 5, then 200 ms, then 700 ms, up to 200 ticks (content can change size,
   e.g. the Wi-Fi page inside Quick Settings). Known flyouts wait 450 ms first (slide-in animation).

Work area = monitor minus menu bar minus the dock reserve, so flyouts never cover the dock.
Never runs in game mode.

## Gotchas
- UI Automation reports the wrong content rect (the whole host), so it can't be used for measurement.
- Measuring mid slide-in gives an offset result → cache + delayed re-measure.
