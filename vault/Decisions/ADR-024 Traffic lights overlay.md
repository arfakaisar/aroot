---
tags: [adr]
status: accepted
date: 2026-12-13
---
# ADR-024 Traffic lights overlay

## Context
On macOS every window has its close / minimize / zoom buttons ("traffic lights") at the left of the title bar
([[HIG Visual System]]: 12 pt circles, centres 20 pt apart, #FF5F57 / #FEBC2E / #28C840, glyphs × − ⤢ on hover of the
group, grey when the window is inactive). On Windows the caption buttons are drawn by each app or by DWM inside the
app's frame, at the right. Moving them needs drawing inside other processes, which [[Game and Anti-cheat Safety]]
rule 1 forbids (no injection), and [[ADR-021 Window style via DWM attributes]] found no DWM attribute for it.

Arfa chose (2026-12-13) to have traffic lights on other apps' windows anyway, drawn by Aroot as its own overlay.

## Decision
`src/ui/traffic.rs` (overlay, pure geometry/filter/pixels, unit-tested) and `src/app/traffic_glue.rs` (when, which
window). Config `traffic_lights` (default **on**), `traffic_lights_selfdrawn` (default **on**); `traffic_titlebar` is retired
(see "One mode: lights on the right" below). Settings > Appearance > Windows: "Show window buttons as traffic
lights" and "Traffic lights on apps with their own title bar".

- *(Superseded by "Every window" below: plates are now owned by their window, one per window, each on its own thread.)* **One overlay window of ours**: a per-pixel-alpha layered popup, `WS_EX_LAYERED | WS_EX_TOOLWINDOW |
  WS_EX_NOACTIVATE`, not topmost, **owned by nothing** (no cross-process owner link), never activated
  (`MA_NOACTIVATE`). It sits just above the front window in z-order (`SetWindowPos` after the window above it; top
  of the normal band when that one is topmost), at x = visible frame left (`DWMWA_EXTENDED_FRAME_BOUNDS`) + 12 pt,
  vertically centred in the caption (`DWMWA_CAPTION_BUTTON_BOUNDS`; system caption metrics as a fallback).
- *(Superseded below.)* **Only the front window** (macOS shows them on every window; one overlay keeps it light). While one of Aroot's
  own windows is in front, the last window keeps them, grey.
- **Which windows**: top-level, visible, not minimized, not cloaked, not ours, not the shell, not a tool window,
  `WS_CAPTION` or a custom title bar with caption buttons, room in the caption (taller than the circles, the native
  buttons far enough away, frame ≥ 4× the group), not filling its monitor, not a listed game (by name from the
  Toolhelp snapshot; every process while the list is unknown). **The spot must be empty title bar**: a
  `WM_NCHITTEST` probe at the three centres and the group's right end (`SendMessageTimeout`, `SMTO_ABORTIFHUNG |
  SMTO_BLOCK`, 50 ms each, stops at the first failure) must answer `HTCAPTION` (or `HTSYSMENU`, the app icon the
  lights replace). Tabs (Chrome, Edge, Terminal, Explorer), VS Code's menu and search boxes answer `HTCLIENT` → no
  lights. The answer is kept per (window, size, zoomed); a focus change asks again.
- **Actions**: a click posts `WM_SYSCOMMAND` to that window, the message its own caption buttons send: `SC_CLOSE`,
  `SC_MINIMIZE` (the genie runs as for any minimize), zoom = `SC_MAXIMIZE`, or `SC_RESTORE` when zoomed. A window of an
  elevated app ignores the post (UIPI); nothing else happens.
- **When**: only on events that already arrive ([[Event Model]]): `EVENT_SYSTEM_FOREGROUND`, the front process's
  coalesced `EVENT_OBJECT_LOCATIONCHANGE` (≤ 1 pass per frame), `MOVESIZEEND`, `MINIMIZESTART` of the window (hides
  first), a Settings change. Hidden during the window's own drag (would trail it), in game mode, with a full-screen
  app, in Mission Control, with `--ui-hide`, on quit. No timer, no polling: 0% CPU idle.

### Title bar plate (amended 2026-12-13; superseded by "One mode: lights on the right")
Arfa live: the lights were right, but the Windows title bar stayed around them (icon, left-aligned title, min / max /
close). With `traffic_titlebar` on, the overlay is a **macOS title bar plate** over the window's native caption:
- **Rect**: visible frame left → right, caption top → bottom (to the client area's top when it starts right under the
  caption; under a menu bar the caption's bottom), 1 px inside the frame so DWM's border and shadow stay; edge to
  edge when zoomed (macOS keeps title bars on zoomed windows). Pure `plate_rect`, unit-tested.
- **Look**: light #E9E9E9 → #E3E3E3, dark #2D2D2D → #282828 (inactive lighter, flatter), 1 px separator black 10 % /
  40 %; the title (`GetWindowTextW`: the stored caption, no message sent) centred on the window, 13 pt semibold
  (Inter / Segoe UI Variable), secondary colour when inactive, pushed right of the lights or cut with an ellipsis
  when it would touch them (`title_span`). Light / dark = the window's `DWMWA_USE_IMMERSIVE_DARK_MODE`, else
  Windows' app mode. The lights sit on it as before.
- **Caption colour**: `DWMWA_CAPTION_COLOR` of that window = the plate's top colour, so the 1 px edges blend (the
  attribute [[ADR-021 Window style via DWM attributes]] already uses). Put back (Window style's value, else
  `DWMWA_COLOR_DEFAULT`) when the plate goes to another window, when it is turned off, and on quit. Hiding for a
  drag / minimize / game mode sends nothing (the window keeps the colour meanwhile). A crash leaves the colour on
  that one window until it is closed (cosmetic; no record file).
- **Input**: the plate covers the native buttons (our lights replace them). Drag past the system drag threshold →
  `ReleaseCapture` + `PostMessage(WM_NCLBUTTONDOWN, HTCAPTION, start point)`: the window's own move loop (checked
  on our test window: it reaches `SC_MOVE | HTCAPTION`); double-click → `SC_MAXIMIZE` / `SC_RESTORE` (windows with a maximize
  box); right-click → `WM_POPUPSYSTEMMENU` (0x313, posted) = the window's system menu. A press while one of our
  windows is in front first brings the window forward (`SetForegroundWindow`, allowed: our process is in front).
- **Title updates**: an out-of-context `EVENT_OBJECT_NAMECHANGE` hook on the plate's process only (re-hooked with
  the front window, removed when the plate hides or in game mode); the callback passes on only the plate's own
  window, coalesced to one message. No polling.
- `traffic_titlebar=false`: only the three lights, as before.

### Every window: owned plates on their own threads (amended 2026-12-13)
Arfa live: with one overlay on the front window only, background windows kept Windows' title bar (a mixed look) and
the plate jumped on every focus change; hiding it for a drag flickered. Now (`src/ui/traffic_plate.rs`):
- **A plate per eligible window**: every visible top-level window on the current desktop that passes the filter
  (z-order, top first, at most 32). The UI thread syncs the set on events that already arrive (foreground, top-level
  SHOW / HIDE coalesced into `WM_APP_PLATES` → 120 ms one-shot, the rescan after cloak / minimize, the front app's
  moves settling, Settings) and only **posts** to plates (a `Want`: active, dark, title bar on, suspended). Active
  window = coloured lights + primary title; the others grey lights + secondary title (macOS inactive look). With one
  of Aroot's windows in front all are inactive.
- **Owned by its window**: `SetWindowLongPtrW(plate, GWLP_HWNDPARENT, window)`. Windows keeps the plate right above
  its owner in z-order, hides it while the owner is minimized and takes it along to the owner's virtual desktop: no
  z-order code, nothing jumps on focus changes. Still `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`, not
  topmost, `MA_NOACTIVATE`.
- **Own thread per plate**: an owner in another process attaches the two threads' input queues (the system does
  this for cross-process ownership). So each plate is created and run on a dedicated thread (512 KB stack), never
  the UI thread: a hung window can stall only its own plate's thread; the UI thread never sends to a plate, and on
  quit waits at most 300 ms for the threads, then puts back the caption colours itself.
- **Each plate follows its window** with out-of-context WinEvent hooks scoped to that window's process + thread,
  delivered to the plate's own thread: `MOVESIZESTART/END` (fade out over 4 frames during an interactive move /
  resize, snap back at the end), `MINIMIZESTART/END` (away; back 260 ms after the restore), `LOCATIONCHANGE` (follow;
  a zoom change hides it for 240 ms of animation), `NAMECHANGE` (title), `SHOW / HIDE / CLOAKED / UNCLOAKED` (state;
  the UI thread is told), `DESTROY` (the thread ends). One frame of lag on programmatic moves is unavoidable.
  Per-monitor dpi on the plate's thread; the layout follows `GetDpiForWindow` of its window on every placement.
- **Caption colours**: `DWMWA_CAPTION_COLOR` **and** `DWMWA_TEXT_COLOR` = the plate's top colour (active / inactive),
  so nothing of the native title shows while the plate is away (a drag). Marked with a window property
  (`ArootTrafficTint`); put back (Window style's values, else `DWMWA_COLOR_DEFAULT`) when the plate goes, on quit,
  from the panic hook, and by `aroot --restore-shell` for every still-marked window after a crash.

### Lights only on self-drawn title bars (amended 2026-12-13; generalised below)
Chrome, Edge, Electron (Discord, VS Code), WinUI, Explorer and Terminal draw their own title bar (client area up
into the caption: `Kind::SelfDrawn`). They still answer `WM_NCHITTEST` with `HTMINBUTTON` (8) / `HTMAXBUTTON` (9) /
`HTCLOSE` (20) over their own buttons (that is how Windows offers Snap Layouts there). With
`traffic_lights_selfdrawn` (default **on**):
- The plate's thread asks along the top-right strip (every 4 pt from the frame's right edge, ≤ 200 pt, 10 pt below
  the top; `SendMessageTimeout` 50 ms, `SMTO_ABORTIFHUNG`, stops at the first failure), takes the first run of
  button codes that holds close (`button_span`), narrows each edge to the pixel by halving (`bisect`), checks it is
  60–240 pt × 16–64 pt, and keeps the answer per (frame size, zoomed, dpi).
- The plate covers exactly that rect; background = the title bar colour sampled from the **screen** just left of the
  buttons (`BitBlt` of 4 × 1 screen pixels, most frequent wins; no access to the app), re-sampled 150 ms after an
  activation or theme change; the three lights (12 pt, 8 pt gaps, red-yellow-green left → right) centred in it;
  grey when inactive (dark variant on a dark bar); hover glyphs; a click posts `WM_SYSCOMMAND` `SC_CLOSE` /
  `SC_MINIMIZE` / `SC_MAXIMIZE` or `SC_RESTORE`. The title, tabs and the rest stay as the app draws them; no caption
  colour is set.
- macOS puts the lights at the left; here they take the place of the app's own buttons at the right because the left
  of such title bars holds tabs and menus (Design Guidelines, decided adaptation).

### One mode: lights on the right (amended 2026-12-13, evening)
Arfa live: the title bar plate and the left-hand lights looked "very ugly and not native". Now **one mode for every
window**: the lights take the place of Windows' own caption buttons at the top right (Design Guidelines, decided
adaptation "Window controls"), and the patch under them must read as part of the window.
- **The buttons**: native caption = `DWMWA_CAPTION_BUTTON_BOUNDS` (exact; the probe when DWM gives none);
  self-drawn = the `WM_NCHITTEST` probe as before. 60–240 pt × 16–64 pt, at the frame's top right, or no plate (a
  window with only a close button keeps it). The title bar plate mode, its title drawing and `traffic_titlebar`
  are gone; the app's title stays as the app draws it.
- **No DWM tinting**: plates set no attribute on any window. A window still marked `ArootTrafficTint` by an older
  build gets its caption colours back when a plate starts on it, and from `aroot --restore-shell`.
- **Patch shape** (pure `traffic::patch` / `shape` / `render_patch`, unit-tested): from the group's left − 1.5 pt
  margin − 3 pt feather to the visible frame's right edge − 1 px, from the frame's top + 1 px (the window border
  stays visible) to the group's bottom + 1.5 pt. Top-right corner rounded concentric with the window's (Windows 11:
  8 pt × scale, 4 pt for `DWMWCP_ROUNDSMALL`; square for `DWMWCP_DONOTROUND`, snapped (`IsWindowArranged`), and
  maximised, where it also reaches the frame's edges). Per-pixel alpha: analytic anti-aliased corner, the left edge
  faded in over 3 pt (smoothstep), so there is no hard seam.
- **Patch colour**: read from the screen just left of the patch (12 pt runs, one `BitBlt` of the screen DC) at four
  rows: near the top, the lights' centre line, near the group's bottom, and the margin under it. A row is read only
  where `GetAncestor(WindowFromPoint(p), GA_ROOT)` is the window itself at both ends of the run (else another window
  is in the way: the last colour stays). Each run → the largest group of near-equal colours (±4 per channel, Mica
  grain counts as one), averaged, only if it holds half the run (text and icons are rejected). The patch is a
  vertical gradient through the three title bar rows (flat when they agree), the fourth's colour in the bottom
  margin. Read again: when shown, at the end of every move / resize (now and 180 ms later), after an activation
  change (this window's and the one that lost it: 50 and 130 ms one-shots after the UI thread's `Want` arrives),
  after `WM_DWMCOLORIZATIONCOLORCHANGED` / `WM_THEMECHANGED` / `WM_SETTINGCHANGE("ImmersiveColorSet")` (100 / 300 ms),
  after an animation settles, on `WM_DPICHANGED`, and when the pointer enters the patch.
- **Lights**: 12 pt circles, centres 20 pt apart, red-yellow-green left → right, the zoom light's right edge 12 pt
  from the visible frame's right edge, vertically centred on the buttons' centre line; drawn analytically at device
  pixels at every scale. Inactive: grey (#DDDDDD / #4D4D4D by the title bar's own luminance); the patch keeps the
  app's inactive caption colour. Hover over the group: × − ⤢; pressed darker. A native window without
  `WS_MINIMIZEBOX` / `WS_MAXIMIZEBOX` gets that light grey and inert (Windows greys its own the same way). A press on
  the patch beside the lights drags the window, a double-click zooms, a right-click opens its system menu.
- **Following**: no hiding during a move or resize any more: every coalesced `LOCATIONCHANGE` places the plate at
  once on its own thread; when only the position changed it is a `SetWindowPos(SWP_NOSIZE | SWP_NOACTIVATE |
  SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING)`, pixels are drawn again only when what they show changed.
  Inside a live resize the self-drawn probe is reused (buttons stay at the right); probed again at the end. Away
  only for animations: minimize / restore (260 ms), maximize / restore and snap (`IsZoomed` / `IsWindowArranged`
  change or a > 32 px size jump outside a drag: 240 ms), then placed and read again.
- **Safety**: unchanged table above, minus the DWM caption colour (nothing is set on other windows now). Screen reads
  stay a few dozen pixels per event, never polled; `WindowFromPoint` / `GetAncestor` are window lookups.
- **Limits**: an owned window can't move in the same frame as its owner, so a fast drag may trail by a frame; a
  title bar with a horizontal gradient or an image right under the buttons is approximated by the colours just left
  of them; snap layouts (hover on Windows' maximize button) are out of reach.

### Safety analysis ([[Game and Anti-cheat Safety]])
| Rule | How it holds |
|---|---|
| No injection, no global hooks | Our own window in our own process; the existing out-of-context WinEvent hooks only |
| No handles to other processes | Window handles only (`GetWindowRect`, `DwmGetWindowAttribute`, `GetWindowLong`, `GetWindowThreadProcessId`); the game check is by name from the Toolhelp snapshot, no `OpenProcess` |
| 0% idle | Event-driven; hover through `TrackMouseEvent`; redraws only when the look changes |
| Never over a game | Hidden on entering game mode (before anything else), with a full-screen app, for windows that fill their monitor; nothing is ever sent to a listed game's window (not even the probe) |
| Opt-out | `traffic_lights=false` / the Settings switch: the overlay hides at once and the caption colour goes back; `traffic_titlebar=false`: lights only |
| Owned plates, input queues | Cross-process ownership attaches our plate thread's input queue to the window's thread. Games are filtered (by name, unknown = game, full screen, game mode) **before any plate exists**, so no queue is ever attached to a game's thread; a plate whose window goes full screen hides; game mode suspends every plate (nothing sent). A hung app can stall only its plate's own thread |
| Self-drawn probe | `WM_NCHITTEST` only, `SendMessageTimeout` 50 ms with `SMTO_ABORTIFHUNG`, ≤ ~50 per window and only when its size / zoom / dpi changes; colour from screen pixels (`BitBlt` of the screen DC), never from the app |
| Hooks | Out-of-context `SetWinEventHook` scoped to one non-game window's process + thread per plate; no `SetWindowsHookEx`, nothing loaded into any process |
| Plate | Own window; `DwmSetWindowAttribute(DWMWA_CAPTION_COLOR)` on the eligible front window only (never a game, never in game mode), put back on leave / off / quit; title via `GetWindowTextW` (no message to the app); drag / zoom / system menu are posted messages the app's own title bar would produce |

## Consequences
- macOS-like buttons on every plain-caption window and (lights only, at the right) on self-drawn title bars; native
  captions with content at the left of their title bar keep theirs.
- Up to 32 extra threads (each idle in `GetMessage`); a background window's own location changes (child windows,
  carets moving) wake its plate's thread. A window that is not a fit after its probe keeps an idle hidden plate.
- The self-drawn colour is sampled from the screen: a window overlapping that spot gives a wrong colour until the
  next activation change.
- With the plate (default) classic title bars look like macOS ones: no Windows icon, title or buttons. Without it
  (`traffic_titlebar=false`) the lights cover the app icon and the first ~30 pt of the title text.
- Snap layouts (hover on the native maximize button) and Aero Shake are out of reach on plated windows; Win+arrows
  still work.
- The probe sends at most four messages to the front window per focus change or resize, never to a hung window.
- Testing: `aroot --traffic-test` (two own off-screen windows: native caption and self-drawn), [[Testing Checklist]]
  "Traffic lights".
- 2026-12-13 live: self-drawn title bars may answer the caption-button hit-test codes from a child window (Windows
  Terminal's `DRAG_BAR_WINDOW_CLASS`), so the button scan asks the deepest visible child under each point first.
  Their sampled title colour is taken again after every move (translucent title bars show what is behind them).
  While one of Aroot's own windows is in front, the last app window keeps the active (coloured) lights.
- 2026-12-13 see-through title bars and monitors of another scale:
  - **Translucent title bars** (Windows Terminal's acrylic over a moving wallpaper): a flat sampled colour showed as
    a block. A plate now knows its title bar is see-through from its class (`CASCADIA_HOSTING_WINDOW_CLASS`), a DWM
    backdrop (`DWMWA_SYSTEMBACKDROP_TYPE` Mica / acrylic / tabbed) or by seeing the strip change at a quiet moment
    (same place, same state, > 400 ms after the window's last event). Then the patch body is **the strip's own
    pixels** (12 pt wide, 2 pt left of the patch, the patch's height) mirrored across the patch (`tile_strip`,
    mirrored tiling: no seam at the strip's edge nor between tiles; a pixel > 24 off its row's colour, text or an
    icon edge, takes that colour), with the same feathered left edge and rounded corner. Opaque title bars keep
    the row colours read once per trigger.
  - **Following what shows through**: Liquid Glass's capture already reports each frame's changed rectangles while
    glass is visible. `liquid::watch` lets a translucent plate register its strip; when a frame's dirty rects touch
    it (unknown dirty region = the whole monitor), the capture **posts** `WM_PLATE_LIVE` to that plate's thread. A
    per-plate gate (`liquid::Gate`) posts the first change at once, remembers the rest and lets the plate's own
    67 ms one-shot (`T_LIVE`) take them: ≤ 15 re-reads a second, the last change never lost, nothing when quiet. The
    plate's own redraws never touch the strip (it lies left of the patch); an unchanged read draws nothing. Without
    a capture (glass off) the existing triggers (activation, move end, settle, pointer in) re-read it.
  - **Another monitor's scale**: the lights are laid out for the scale the title bar **shows** at: a per-monitor
    aware window's own dpi (it draws at it; an app that just moved draws at the old one until it rescales), else the
    dpi of the monitor its frame is on (DWM stretches unaware / system-aware windows to it). The probe cache key
    holds both the shown and the monitor dpi, and a change of the shown dpi re-probes **even
    mid-drag** (the old answer at the old scale let Windows' buttons show past the patch). A monitor change is not a
    snap: no 240 ms away, the plate re-probes at once and reads the title bar again after 80 / 250 ms; a size jump
    within 600 ms of it is the app's own rescale. The re-read timers now also re-place a plate that is away only
    because its buttons weren't found yet (it used to stay hidden until the next event). DWM caption button bounds
    that don't fit that scale fall back to the hit-test probe. (`--traffic-test` checks it with off-screen spots nearest
    each monitor; Windows doesn't rescale an off-screen window, so there it is the "not rescaled yet" case.)
- 2026-12-13 amendment: **drag blinks, monitor hops, child plates.** Live complaints: the plate lagged and blinked
  while a window was dragged; dragging fast back and forth between the two monitors left it in the wrong place or
  gone; over Windows Terminal's acrylic tab row on an animated wallpaper the patch never matched.
  - **Causes found** (all removed): (1) a monitor change dropped the probe and re-asked `WM_NCHITTEST` *mid-drag*;
    a probe that found nothing (the app not laid out for the new scale yet) hid the plate, and the cached `None`
    under the same size key kept it hidden (the re-read timers never re-probed): "gone". (2) The screen was re-read
    mid-move (the re-read timers, the plate's own `WM_DPICHANGED`, the translucent live re-read at 15 Hz): DWM still
    showed the window's previous frame, so the strip held the wrong pixels and the patch flashed another colour:
    "blinks". (3) Un-maximizing / un-snapping by dragging hid the plate for 240 ms (treated as an animation).
    (4) A rest timer could fire before the hook's location events were delivered and probe while the window moved.
  - **State machine now**: every location change places the plate from the current frame and the window's current
    dpi, nothing else. Probing and screen reads happen only **at rest** (`T_REST`, 120 ms after the last location
    change, re-armed by each one; never inside `MOVESIZESTART..END`; a rest whose frame differs from the last
    placement counts as motion). While moving or rescaling, the last buttons found are carried over scaled by
    new dpi / old dpi; a probe that finds nothing within 1.5 s of a rescale keeps the carried ones and asks again at
    the next rest. No "hidden until X" state remains: away only while minimized / suspended / settling (one-shot).
  - **Child plates** for title bars in the client area (Terminal, Chrome / Edge / Opera, Electron, VS Code,
    Explorer's tab row): the plate is a **layered child window** of the target, placed in its client coordinates
    at the top right. DWM composes it with its parent, so a move or a monitor hop needs no work and can't lag;
    the parent's rounded corner clips it; minimize / maximize animations carry it (no settle-hide). Conditions and
    guards: the target is per-monitor v2 (the plate thread's own awareness; other awareness keeps the owned plate,
    `SetParent` across awareness needs mixed hosting); the client area starts at the frame's top and reaches its
    right edge (classic NC captions such as Character Map keep the owned plate: children are confined to the client
    area); `WS_EX_NOPARENTNOTIFY` (no `WM_PARENTNOTIFY` sent to the app); one plate per thread as before (a cross-
    process child attaches input queues like an owner does: a hung app stalls only its own plate); it dies with its
    window (`WM_DESTROY` ends the thread). While probing, the plate is made `WS_EX_TRANSPARENT` so the hit-test walk
    (`hit_child`) passes over it. **Checked at rest**: the plate is raised above the app's own children
    (`HWND_TOP`, e.g. Terminal's drag bar re-raises itself on resize), then `WindowFromPoint` at the close light must
    be the plate and the screen there must show the lights' own pixels (a DirectComposition layer of the app can
    cover child windows); either failing turns the plate into an owned popup for good (`to_owned`). An elevated
    target refuses the child (UIPI): owned. Layered child windows need Windows 8+ compatibility in the exe manifest:
    `build.rs` now embeds aroot.exe's own manifest (asInvoker, longPathAware, `supportedOS` 7 / 8 / 8.1 / 10+)
    in place of MinGW's default one (which had no compatibility section: the child was refused).
  - **Owned plates** (NC captions, fallbacks) keep the same state machine and move with `SetWindowPos` alone
    (`SWP_NOREDRAW | SWP_NOCOPYBITS | SWP_NOSENDCHANGING`; pixels and position in one `UpdateLayeredWindow` only
    when the look changed). An always-on-top window's owned plate is created `WS_EX_TOPMOST` (it stayed below it).
  - **Terminal's tab row** is made opaque at the source: while traffic lights are on, Aroot sets Terminal's root
    `"useAcrylicInTabRow": false` (backed up and restored like the native-title-bar keys; switched back when the
    lights go off and by `--restore-shell`; Terminal reloads it live). The strip read is exact again; the mirrored
    strip stays only as the fallback for other translucent title bars.
  - **Measured** (`--traffic-test` motion test on the real screen, AOC 1920×1080 at 96 dpi + laptop at 192 dpi to
    its right; our own self-drawn window moved 16 px per composition (`DwmFlush`), across the boundary and back three
    times, 252 frames per run, with and without a move loop): child plate **0 blink frames, 0 colour flashes, 0
    frames with Windows' glyphs showing, light error 0.0 px mean / 0.0 px max**, 0.0 px at rest; owned plate after
    the fixes 0 blink frames, 0 flashes, 0.0 px in the final runs. Before the rest guard (4) the owned plate stalled
    for 16 frames after a rescale (error up to 207 px, 15 frames with Windows' glyphs); the first child prototype
    without the real-position check drifted 21 px after the monitor round trip (Windows had moved the child with
    its parent's rescale), now re-placed from its real rect.

## Amendment 2026-12-13 (live, after wave 10)
- Order on the right: green, yellow, red from left to right (close outermost, where Windows' close was); Arfa's choice.
- Windows Terminal (drag bar window) gets an owned plate: its composition layer covers child windows. WinUI 3 windows (e.g. Apple Music) keep the child plate, raised again at once whenever the window's children change order or one shows (`EVENT_OBJECT_REORDER` / `EVENT_OBJECT_SHOW`, scoped to that window's thread): their caption-button child raises itself, and - [] x showed through.
- No bottom margin: the patch ends at the button group's bottom (a margin strip showed over Terminal's see-through content).
- ~~A press on the patch outside the lights starts the window's move loop at once~~ (superseded below: with the hand-off at the press the window stood still during the drag and jumped to the pointer on release).
- Drag from the patch (2026-12-14, live bug, measured on our own windows with one synthetic drag while Arfa was idle): the press brings the window forward and is held (captured) by the plate; past the system drag threshold it is handed to the window's own move loop by a posted `WM_SYSCOMMAND` `SC_MOVE | HTCAPTION` at the press point (the message the lights already use; snap, shake and dragging out of maximized stay Windows' own; the grabbed point stays under the pointer). **Not `WM_NCLBUTTONDOWN`**: a self-drawn title bar hit-tests that message's point itself, and under the plate that point is the app's own caption button. On a throwaway-profile Edge window: Edge captured the pointer as for a press on its minimize button and never entered a move loop (`GetGUIThreadInfo`: capture = Edge, no `GUI_INMOVESIZE`), so the window stood still (Arfa saw a jump on release in Opera GX); the same press with `SC_MOVE | HTCAPTION` dragged it 1:1 every frame. A plain Win32 window worked either way (DefWindowProc trusts `HTCAPTION`), which is why the first checks passed. From the hand-off until `EVENT_SYSTEM_MOVESIZEEND` the plate is `WS_EX_TRANSPARENT` (the pointer is over the window itself; with the plate under it, early moves went to the plate when the window wasn't in front yet); if no loop starts within 800 ms the plate takes the pointer again. A click without a drag does nothing more; a double-click zooms; a right-click opens the system menu.
- Opera GX (2026-12-14): it sets a Mica backdrop (`DWMWA_SYSTEMBACKDROP_TYPE` 2) but paints its title bar opaque, so the see-through path tiled the patch from the strip left of it, which there is Opera's red search button: red streaks across the patch. Mica and tabbed Mica no longer count as see-through (static, wallpaper-tinted: the row colours carry them); only acrylic and Terminal do. The re-read when the pointer enters the patch now waits 250 / 500 ms, so a neighbouring button's fading hover highlight is no longer read as the title bar's colour. The rows above the lights are read one by one (a thin top border, Opera GX's red line, stays a line instead of a red haze blended down to the lights' row; the blend starts from the last of them). A plate's first rest is armed as soon as it is placed, so a child plate is checked even when its window never moves (after a restart Opera GX kept an invisible child plate, its own buttons showing, until it was moved; now owned within a second).
- Windows Terminal drag (2026-12-14, measured on our own Terminal windows, one synthetic drag each while Arfa was idle): its move loop can't be driven from outside. A posted `SC_MOVE` (or `WM_NCLBUTTONDOWN`, to the window or to its drag bar) only takes the capture; a sent one (`SendMessage` or `SendNotifyMessage`) runs the loop (`GUI_INMOVESIZE`) but the window doesn't follow the pointer; with an unowned plate nothing starts at all. A drag from Terminal's own title bar follows 1:1. So for Terminal (known by `DRAG_BAR_WINDOW_CLASS`) the plate keeps the pointer and moves the window itself (`SetWindowPos`, asynchronous): a maximized window is restored under the pointer at the same share of its width; let go at a screen's top edge it zooms, at its left or right edge it fills that half of the work area (edges shared with another monitor don't count). No snap preview, Snap Layouts or shake there. Every other app keeps the system loop.
- Opera GX in front (2026-12-14): red streaks were back while it was active. The see-through test ("the strip changed while the window did nothing") fired on Opera's own hover highlight of its search button, which sits in the strip, and see-through is sticky. Reads taken while the pointer is over the title bar (or within 24 pt below it) no longer count for that test, nor serve as the reference for the next read.
- Owned plates (Terminal, native captions) still trail a fast drag by about a frame: an owned window moved after the event can't be composed in the same frame. Only child plates are frame-exact.
- The child visibility check also compares the whole patch with the screen (more than 2 % of its opaque pixels off by > 40 → owned), not only the lights (inactive grey lights on a dark title bar were too close to tell).
- Apps that draw their own buttons inside the client area without answering the caption hit-test (e.g. a frameless Qt launcher) get no plate: there is nothing to find them by.
- WinUI 3 windows: re-raising the child plate on reorder still let - [] x flash through during drags (the event arrives after the frame). Now the app's caption-button child window (`ReunionWindowingCaptionControls`) gets an empty window region while its plate exists (plain `SetWindowRgn`, no injection; marked with a window property): it is neither drawn nor clicked, and our lights are the only buttons. The plate's thread takes the region off when it ends (window closed, lights off, Aroot quits); after a crash `--restore-shell` clears every marked one, and a running Aroot re-applies it anyway.
