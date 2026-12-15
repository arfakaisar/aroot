---
tags: [architecture, settings, windows, titlebar]
---
# Native Title Bars

Aroot draws the macOS title bar (traffic lights left, centred title) over a window's **native caption**
([[ADR-024 Traffic lights overlay]], `src/ui/traffic.rs`). Apps that draw their own title bar (tabs in the caption,
custom menus) can't get it: there is no caption to cover. Several of them have their own switch for the system
title bar; turning it on makes Aroot's full macOS title bar work there.

System Settings › **Appearance** › "Native title bars": one switch per installed app, opt-in, off by default.
Code: `src/system/apptitle.rs` (catalog, JSONC / `user.js` editing, backup, apply/restore, CLI), row in
`src/ui/settings/panes.rs` (`appearance`), click in `src/app/settings_glue.rs`.

## Apps

| App | File | Key → value | Source |
|---|---|---|---|
| Windows Terminal (stable, Preview, unpackaged) | `%LOCALAPPDATA%\Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json`, `…WindowsTerminalPreview_8wekyb3d8bbwe\…`, `%LOCALAPPDATA%\Microsoft\Windows Terminal\settings.json` | root `"showTabsInTitlebar": false` (default `true`; new windows) | learn.microsoft.com › Windows Terminal › Appearance ("Hide the title bar"), › Install (paths) |
| Visual Studio Code, Insiders, VSCodium, Cursor | `%APPDATA%\Code\User\settings.json` (`Code - Insiders`, `VSCodium`, `Cursor`) | `"window.titleBarStyle": "native"` (`native`/`custom`, default `custom`; full restart) | vscode `src/vs/platform/window/common/window.ts`, `desktop.contribution.ts`. Cursor's own title bar toggle can override it. |
| Firefox | `user.js` in each profile of `%APPDATA%\Mozilla\Firefox\profiles.ini` (`Path=`, `IsRelative=`) | `user_pref("browser.tabs.inTitlebar", 0);` (int: 0 no, 1 yes, 2 default) | mozilla `modules/libpref/init/StaticPrefList.yaml`; libpref docs (user.js read once at startup, never written) |

**Terminal's tab row** (not a Settings row; follows the traffic lights switch, ADR-024 amendment 2026-12-13): while
"Show window buttons as traffic lights" is on, Aroot sets root `"useAcrylicInTabRow": false` in the same Terminal
files (id `terminal-tabrow` in the backup), so a title bar with tabs is opaque and the lights' patch matches it over
a moving wallpaper. Written while Terminal runs (it reloads `settings.json` live and only writes it from its own
Settings page); switching traffic lights off, and `--restore-shell`, put the old value back. Set it back to `true`
by hand while the lights are on and Aroot sets it to `false` again at its next start. Source: learn.microsoft.com ›
Windows Terminal › Appearance ("Acrylic in tab row", global `useAcrylicInTabRow`, default `false`).

Not covered:
- **Obsidian**: Settings › Appearance › Window frame style (Hidden / Obsidian frame / Native frame) exists, but
  which key it writes in `%APPDATA%\obsidian\obsidian.json` is not documented anywhere we could find. Skipped
  until verified (change it once by hand and diff the file).
- **JetBrains IDEs**: per-IDE, per-version option files; not simple enough.
- **Lights-only** (no switch for a native caption; Aroot can only show the traffic lights where their title bar
  is empty): Chrome, Edge, Discord, Spotify, Microsoft Office.

## Rules
- **Only the one key.** JSON(C) files get a textual edit of one top-level member (`apptitle::jsonc`): replaced in
  place, or inserted as the first member on its own line with the next member's indent and the file's line
  ending; comments, order, trailing commas and everything else stay byte for byte. The result is parsed again
  and must hold the value; otherwise nothing is written. Firefox gets one `user_pref` line.
- **Exact backup** before the first write, per file: the value's JSON text (or the whole pref line), or that it
  was missing, and whether the file existed, in `%APPDATA%\aroot\apptitle-backup.json`. Applying again keeps
  the first backup. A backup that can't be read is never overwritten. Firefox copies `user.js` values into
  `prefs.js` at startup, so its `prefs.js` line (present or missing) is saved too and put back on restore.
- **Exact restore**: the original value written back, or the member/line removed (with the comma or line break
  that came with it); a `user.js` Aroot created is deleted again when empty. Files are written next to the
  original and renamed over it.
- **Quit the app first.** A running app may save its settings over ours (Firefox rewrites `prefs.js` on exit),
  so nothing is written while it has a window. Running = any top-level window (EnumWindows) whose owner pid has
  the app's image name in a Toolhelp snapshot; no process is opened ([[Game and Anti-cheat Safety]]). Checked
  only when the Appearance pane opens, on a click and in the CLI: no polling, 0% idle. The row then says
  "Quit <App> first"; the next click checks again.
- Takes effect the next time the app starts.

## Undo
- The switch off (restores that app), `aroot --app-titlebars restore [ids]`, `--restore-shell` and
  `scripts\uninstall.ps1` (both run the restore; running apps stay saved and are reported). Or by hand: set the
  key back in the app's own settings.
- CLI: [[Configuration]] (`--app-titlebars`). Checks: [[Testing Checklist]].
