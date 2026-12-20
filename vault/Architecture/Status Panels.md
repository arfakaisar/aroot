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
- Keyboard brightness keys move the slider while Control Center is open (`controls::brightness_watch`, see
  [[System Controls]]); never against a drag.
- **Calendar, "Upcoming"**: a row with a link of its own (`[[Note#Heading]]` or `[text](https://…)` in any cell of its
  table row) opens that. A row without one shows its day in the month (its month, a ring on the day, a chevron on the
  row); the next click opens the dates note at the heading its table is under. The Notification Center has no month, so
  there a click opens the note at once. Vault notes open by vault id (`today::vault_uri`), looked up off the UI thread.
- **What couldn't be read says so and offers "Try Again"** (`A_RETRY`, `Panel::retry`): the Wi-Fi status, the network
  list, the battery, the dates note, the Bluetooth device list. "No adapter", "No battery", "Wi-Fi is off" and a missing
  location permission stay their own states. While the Wi-Fi status is on its way: a small spinner without a label, 10 s
  at most, then "Couldn't read the Wi-Fi status".
- **Text size** (Windows Settings > Accessibility): see [[Rendering and Glass]] › Text size.
- Actions that leave the panel are returned as `Ext` (`Uri`, `Keys`, `WinQuickSettings`, `TogglePercent`).

Test hook: `aroot.exe --panel battery|wifi|control|close`.

Related: [[System Controls]], [[Rendering and Glass]]
