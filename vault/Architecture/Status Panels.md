---
tags: [architecture, ui]
---
# Status Panels

`src/ui/panel/` — one `Panel` (bg + fg window pair) that rebuilds its element list per kind.

| Kind | Width (DIP) | Contents |
|---|---|---|
| Battery | 292 | %, power source, time remaining, power mode segmented control, Show Percentage, Battery Settings… |
| Wi-Fi | 300 | Wi-Fi switch, Ethernet (when a cable carries the internet: name, "Connected · speed"), Connected Network, Other Networks (click = connect by profile), Wi-Fi Settings…, Windows Network List… |
| Control | 324 | Wi-Fi / Bluetooth / Share card, Dark Mode, Screenshot, Project, Display + Sound sliders, Now Playing, Windows Quick Settings…, System Settings… |

## Elements
`El::{Card, Text, Glyph, Circle, Row, Switch, Slider, Seg, Sep, Battery}` — laid out in DIP × scale, hit-tested
in reverse order. Glyphs use Segoe Fluent Icons (fallback Segoe MDL2 Assets).

## Behaviour
- Opens under the clicked menu bar icon, right-aligned; fade-in 0.16 s (ease-out).
- While a panel is open, hovering another status icon switches panels (like macOS).
- Closes on deactivate (`WM_ACTIVATE` inactive), Esc, or a click outside.
- Slow data (WMI brightness, Bluetooth radio, Wi-Fi scan results) loads 30 ms *after* the panel shows.
- Brightness writes are throttled (`PANEL_BRIGHT`, 60 ms); the left end of the volume slider toggles mute.
- Actions that leave the panel are returned as `Ext` (`Uri`, `Keys`, `WinQuickSettings`, `TogglePercent`).

Test hook: `aroot.exe --panel battery|wifi|control|close`.

Related: [[System Controls]], [[Rendering and Glass]]
