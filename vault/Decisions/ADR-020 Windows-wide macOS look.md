---
tags: [adr]
status: accepted
date: 2026-12-13
---
# ADR-020 Windows-wide macOS look

## Context
Arfa wants Windows itself, not only the Dock and the menu bar, to look as close to macOS as possible: dark or light
everywhere, a macOS-like accent, macOS-style pointers and a macOS-like wallpaper. Most of what makes Windows look
like Windows (title bars, caption buttons, File Explorer, Start, the taskbar, other apps' chrome and fonts) is drawn
by other processes. Changing those would need code inside them or a patched explorer.exe, which
[[Game and Anti-cheat Safety]] rule 1 forbids. What is left are per-user settings that Windows publishes for exactly
this purpose and reads itself.

## Decision
Settings > Appearance gets a **macOS look** group with four choices and two buttons, **Apply** and **Restore**.
Nothing changes until Apply is pressed; nothing runs afterwards.

What Apply may change (only per-user, documented or Windows-owned values, only under `HKCU`, and only files in
Aroot's own `%APPDATA%\aroot\` folder):

| Choice | What is written | How Windows picks it up |
|---|---|---|
| Appearance: Light / Dark (or Keep) | `Themes\Personalize`: `AppsUseLightTheme`, `SystemUsesLightTheme` (DWORD 1 light / 0 dark), `EnableTransparency` = 1 | `WM_SETTINGCHANGE` "ImmersiveColorSet" |
| Accent colour (on/off) | `DWM`: `AccentColor` (0xAABBGGRR), `ColorizationColor` + `ColorizationAfterglow` (0xC4RRGGBB), `ColorPrevalence` = 0 (no accent on title bars); `Explorer\Accent`: `AccentPalette` (8 x RGBA: light 3/2/1, base, dark 1/2/3, the 8th kept), `AccentColorMenu` (base, ABGR), `StartColorMenu` (dark 1, ABGR); `Themes\Personalize\ColorPrevalence` = 0; `Control Panel\Desktop\AutoColorization` = 0 only when it was on | "ImmersiveColorSet"; a few surfaces only at the next sign-in |
| Pointers (on/off) | Aroot's own cursor files in `%APPDATA%\aroot\cursors\`; `Control Panel\Cursors`: the 14 roles we draw, `(Default)` = "Aroot", `Scheme Source` = 1; `Control Panel\Cursors\Schemes\Aroot` | `SystemParametersInfoW(SPI_SETCURSORS)` |
| Wallpaper (on/off) | Aroot's own wallpaper (light and dark) in `%APPDATA%\aroot\wallpapers\`; `Control Panel\Desktop`: `WallpaperStyle` = "10" (fill), `TileWallpaper` = "0" | `SystemParametersInfoW(SPI_SETDESKWALLPAPER)` |

The accent is the colour picked in Aroot's own swatches; Multicolour (follow Windows) applies macOS blue (#007AFF).
Pointers and wallpapers are **drawn by Aroot** (a small software rasterizer, nothing taken from Apple): a black
arrow with a white outline and a soft shadow, I-beam, pointing hand, an animated working ring, resize and move
arrows, not-allowed, crosshair and help, at 32/48/64/96/128 px in every file (32/48/64 in each frame of the two
animated ones: Windows refuses bigger `.ani` frames) so Windows picks the size for the DPI and pointer size. The wallpaper is a smooth multi-hue wave field at the primary display's resolution.

What is **not** done, and why:
- Title bars, caption buttons, window borders, File Explorer, Start, the taskbar, Notification Center, context menus
  and other apps' controls: drawn inside other processes; changing them means injection or patching explorer
  (rule 1). Only their colours follow the settings above, the way Windows itself applies them.
- System fonts (no San Francisco on Windows, and replacing Segoe UI system-wide breaks layouts in other apps).
- Undocumented calls (`DwmSetColorizationParameters`, the uxtheme ordinals, theme files signed by Microsoft).
- Apple's own cursor or wallpaper files: never shipped, never downloaded.

**Backup and Restore.** Before the first value is changed, every value Apply is about to touch is read and saved
to `%APPDATA%\aroot\look-backup.json` (key, value name, type, data; a value that did not exist is saved as
`"type": "none"` and deleted again on Restore). A later Apply only adds values that are not in the backup yet, so
the backup always holds what Windows had before Aroot's first change. Displays with pictures of their own are saved per
display (`IDesktopWallpaper`) and get them back; a picture Windows refuses keeps the backup. Restore writes everything back, reloads the
cursors and the wallpaper with the same two calls, broadcasts "ImmersiveColorSet" and deletes the backup. The same
happens from `aroot --restore-look`, which `scripts\uninstall.ps1` runs. Restore is greyed out while there is no
backup. A backup file that can't be read is never overwritten: Apply refuses and says so (it may hold the only copy).

**No background work.** Apply and Restore run once, on a short worker thread (the broadcasts must not block the
UI). One follow-up uses an event that already arrives: when Windows switches between light and dark
(`WM_SETTINGCHANGE` "ImmersiveColorSet") and the wallpaper is still Aroot's, the other variant is set. No timers,
no sunset schedule.

## Consequences
- Windows looks much closer to macOS with one click, and goes back with one click.
- A wallpaper from Windows Spotlight or a slideshow comes back as the still picture it showed (Windows keeps no
  documented switch for those modes); Arfa picks Spotlight again in Settings > Personalization if wanted.
- Accent changes reach most surfaces at once; some (Start tiles, older dialogs) only after signing in again.
- Nothing here runs in or near a game: the buttons live in Settings, which never opens in game mode.
- Linked: [[Design Guidelines]] row "Windows look", [[Configuration]] keys `look_*` and `--restore-look`.
