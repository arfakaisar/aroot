---
tags: [guide, testing]
---
# Testing Checklist

Rule: never inject keystrokes while the user is actively typing — check idle time first, prefer `--panel` and
URIs over simulated keys.

## Verified
- [x] Dock corners clean (antialiased, no square artifacts) — pixel-zoom check
- [x] Icons without white tiles; silhouette shadows
- [x] Control Center: brightness (WMI) and volume read correctly
- [x] Wi-Fi panel: connected SSID, switch state
- [x] Battery panel: %, power mode
- [x] Quick Settings (Win+A) at top right, correct from the first frame via cache
- [x] Notifications (Win+N) at top right
- [x] Search (Win+S) at top center, clamped above the dock
- [x] Idle CPU 0.000 s / 10 s; ~32 MB private
- [x] Build + install from the new repo location; autostart entry written
- [x] Window preview card on hover (live thumbnail of a minimized window, title, close button)
- [x] Idle after the smart dock change: 0.000 s CPU / 10 s, ~20 MB private
- [x] Smart hide: floating window → dock shown; window dragged onto the dock → hidden + pill; maximized → hidden + pill
- [x] Genie minimize (WinForms test window) lands in its dock icon; no dock dip
- [x] Genie v2 (CPU warp): smooth curved edges, rounded corners, no strips; 3–6 ms/frame; capture 30–55 ms
- [x] Reverse genie when clicking the icon of a fully minimized app (posted dock click, WinForms window)

- [x] Unibody menu bar (2026-12-02, own test windows + `aroot --screenshot`): dark `8,7,12`, light `243,243,243` and
  tinted `32,80,140` tops matched to the pixel, text white/black/white; striped top edge-extended with the bands
  aligned; bar clear again after close; real use: Opera GX maximized and two snapped Terminals filled
- [x] Work area reserved again (`0,48,2560,1600`); a test AppBar from another process still works
- [x] Title bar dropped under the bar (simulated `EVENT_SYSTEM_MOVESIZEEND`) moves to the bar's edge; one lower down is left alone
- [x] Idle after the unibody bar: 0.000 s CPU / 10 s
- [x] Appearance rule: light (243) window under a dark system keeps the bar clear; dark and blue windows still join
- [x] Desktop switch (Win+Ctrl+→/←, full-res captures): each desktop slides with its own bar (logo + status), both
  directions; app menus come back on arrival; idle 0.000 s

## Pass of 2026-12-21 (built, unit-tested and rendered; not yet seen live)

### Dock between displays
- [ ] Two displays, Dock visible: rest the pointer on the other display's bottom edge. The old Dock slides down while
  the new one comes up, with no blink of the glass at the start. Try Liquid Glass on and off, light and dark, and both
  directions between displays of different scale.
- [ ] The same with Reduce Motion on (cross-fade, no slide) and with Reduce Transparency on.
- [ ] With a display below the old one: nothing of the sliding Dock shows on it.
- [ ] Start a fullscreen game right after calling the Dock: everything is gone at once.
- [ ] Drag a file from Explorer to the other display's bottom edge and hold it: the Dock comes, and the file can be
  dropped on an app, a folder or the Recycle Bin.
- [ ] Delete a file, then empty the Recycle Bin: the icon follows within about a second, also from an app other than
  Explorer.
- [ ] Click a pinned folder: the list opens at once with icons. Try one on a sleeping or network drive ('Loading…',
  then the list). A second click closes it.
- [ ] Open a window preview and move diagonally up to it across a neighbouring icon: the card stays. Slide along the
  Dock: cards switch at once.
- [ ] Click an icon to minimize its window while the Dock is magnified: the genie ends in that icon.
- [ ] Hidden Dock (smart or auto-hide): pill and bottom edge still react, on 100 % and 150 % or more scale.
- [ ] Change the icon of a pinned shortcut, then open any app: the Dock shows the new icon.
- [ ] Pin an app from a USB drive, restart without the drive, then plug it in: its icon appears.

### Coloured glass edge
- [ ] Settings > Appearance > Coloured glass edge: every glass on the screen changes at once, both ways. The menu bar
  stays as it is.
- [ ] Look at the Dock, a menu, Control Center and widgets over a bright, a dark and a colourful window: a soft line,
  no stripes; text reads as before.
- [ ] Right-click a Dock icon with it on: no seam where the menu leaves the Dock.

### Glass that pours out of the Dock
- [ ] Right-click a Dock icon: the menu rises as a drop, the neck parts, the text is readable as fast as before. Esc
  or a click elsewhere: it flows back.
- [ ] Rest on an icon with open windows: the card pours out behind the magnified icon; leave it and it flows back.
- [ ] Sweep quickly along the icons with cards showing: the card moves without a neck flickering.
- [ ] Open a menu and close it at once, several times fast: no jump, nothing left on the screen.
- [ ] Click a folder stack, and one at the far left or right of the display: the neck stands on its own icon.
- [ ] +N more in a preview card: the card goes and the menu pours.
- [ ] The same on the 200 % display and on the 100 % one, over light and dark windows.
- [ ] Smart hide with a window over the Dock: close a Dock menu; the glass flows back first, then the Dock slides
  away.
- [ ] Turn on Reduce Motion, Reduce Transparency, a contrast theme, Liquid Glass off, then the new switch off: each
  time the plain fade.
- [ ] Start a game or lock the PC with a Dock menu open: everything is gone at once.
- [ ] Release build after the merge (needs the regenerated shaders).

### Dock icons
- [ ] With the default config: Dock icons look sharper and nothing else about the Dock changed.
- [ ] Discord, Clock and Excel sit on the neutral tile like other icons. This is a visible change; confirm it is
  wanted.
- [ ] Open the switcher twice: the second time shows icons at once.
- [ ] Set `dock_compositor=true` with Liquid Glass on. Then try: pointer along the Dock, click, right click, drag to
  reorder, drag off, drop a file on an app and on the Trash.
- [ ] Same option: auto-hide in and out, move the Dock to the other display and back, sleep and wake, start and leave
  a game. No missing or doubled icons should stay.
- [ ] Same option: open menus, previews and Spotlight over the Dock and check that they are above the icons.
- [ ] Compare Task Manager for aroot.exe, dwm.exe and the GPU with the option on and off while moving along the Dock.
- [ ] Set it back to false: the Dock is drawn as before at once.

### Live capsule and timer
- [ ] Play music: the capsule grows in with artwork and title. Pause: it dims and leaves after a minute. Change
  tracks: it doesn't flicker away in between.
- [ ] `aroot --timer 2m`: "2 min", then "1:00" counting in seconds; at the end a chime and the banner "Timer Done".
- [ ] Right-click the clock and start a timer, then pause, resume, add 5 minutes and cancel it from the capsule.
- [ ] Type "timer 10 min" in Spotlight and press Return.
- [ ] Start a timer, restart Aroot: it goes on. Let one end while Aroot is closed: only the banner comes at the next
  start.
- [ ] Wait 10 s after start, then connect Bluetooth headphones: name and battery for about 7 s. Already connected ones
  are not announced at start.
- [ ] Start a timer, then a full-screen game: nothing shows, only the chime sounds, and the banner comes after the
  game.
- [ ] With a game on another display the capsule reads "until 14:05" and doesn't count.
- [ ] An app with many menus on a narrow display: the capsule gives way before any menu does.
- [ ] Turn on Show badges and progress, restart a player that has taskbar buttons, hover its Dock icon: its buttons
  show and work, and play turns into pause at once.
- [ ] Reduce Motion, a contrast theme and a 150 % display: capsule and preview buttons look right.
- [ ] Two displays: the capsule shows on both bars and its menu opens under the one that was clicked.

### Control Center
- [ ] Play music in Spotify, then start a video in a browser: Now Playing stays on Spotify and its buttons control
  Spotify. Pause Spotify in its own window: the video takes over.
- [ ] Pause the music from the Control Center while the video goes on: the music stays shown. Pause and restart the
  video: the video takes over.
- [ ] Click the artwork in the Control Center: the view opens, the time runs, dragging the scrubber jumps there and
  does not spring back.
- [ ] With two players open, pick the other one under "Playing From": title, artwork and buttons change to it.
- [ ] Play a live stream: no scrubber is shown.
- [ ] Control Center > Sound with two apps playing: move each slider, mute one with its speaker symbol, and compare
  with Windows' Volume Mixer.
- [ ] Click Mute Microphone and check in Windows' Sound settings that both the default and the communications device
  are muted, then turn it off again.
- [ ] With a listed game running that has sound: the Sound view names it and offers no slider.
- [ ] Edit Controls: drag a module, resize one, add Mute Microphone, remove one, close, restart Aroot: the arrangement
  is kept. Reset brings the default back.
- [ ] In Edit Controls use only the keyboard: Tab to a module, arrow keys move it, Delete removes it, Esc goes back.
- [ ] Look at the new views with transparency off, animations off and a contrast theme.

### Notifications
- [ ] Get five or more notifications from one app: the stack shows two edges. Click it: it fans out smoothly. Show
  Less closes it.
- [ ] Fill the list beyond the screen: scroll with wheel and touchpad to the last card. Both ends fade and the scroll
  bar shows.
- [ ] Hover a banner for a moment: the actions open and the banners below move down. Move away: it closes, and the
  banner leaves soon after.
- [ ] Sweep the pointer quickly over a banner: the actions do not open.
- [ ] Swipe a banner away starting on one of its buttons.
- [ ] Mute 1 Hour on a banner: it leaves, the next one from that app is only listed, and Unmute brings banners back.
  Restart Aroot within the hour: still muted.
- [ ] Open the Notification Center while banners are up: they leave, and a new notification slides into the list.
- [ ] Keyboard: Up, Down, Right, Left, Delete, the menu key, Return, Tab, Escape.
- [ ] Repeat with Reduce Motion, transparency off, a Windows contrast theme and larger text.
- [ ] Watch the fan-out on the 165 Hz display for dropped frames.
- [ ] Start a game: no banners and no open panel. CPU stays at 0% when idle.

### Mission Control
- [ ] Two displays: Ctrl+Up opens on both, each with its own windows and wallpaper. Clicking a window or empty space
  on the second display works and it does not close by itself when the pointer changes display.
- [ ] Arrow keys go past the last window onto the other display; Tab goes through all windows, then the desktops.
- [ ] In Mission Control press Ctrl+Right to go to another desktop, then Esc: you stay on that desktop. Also try with
  an empty desktop.
- [ ] Drag a normal window to the other display, then a maximized one, then between displays with different scaling:
  right size and place, and Mission Control stays open.
- [ ] Drag a window and press Esc: it glides back. Drop one on a desktop tile: it goes back with a message. Drag an
  administrator app's window: it goes back with a message.
- [ ] Dock icon > Show All Windows with some windows minimized: they show in the row below; picking one restores it
  through the genie.
- [ ] Ctrl+Down and Ctrl+Up inside Mission Control: windows glide between the two views; Ctrl+Down again closes.
- [ ] The Dock (also when set to hide) is above the overlay on its display, and slides away again after closing.
- [ ] With a listed game in full screen: nothing opens and Show All Windows is greyed out. With a listed game in a
  window on another display: that display is left alone.
- [ ] Light and dark, Reduce Motion, transparency off, a contrast theme, larger text.

### Spotlight and Quick Capture
- [ ] Spotlight: search for something, close, reopen, type a new query fast and press Return at once. The new result
  must open.
- [ ] Spotlight: Ctrl+Shift+Return on an app. The administrator prompt comes to the front, and the Dock keeps working
  while it waits.
- [ ] Spotlight: choose a minimized window. It comes back with the genie.
- [ ] Quick Capture: Ctrl+Alt+Space over a light and a dark wallpaper. Check the glass, the shadow, and the panel
  growing out of the field with Tab.
- [ ] Quick Capture: write three lines with Shift+Return, save, and look at the note in Obsidian.
- [ ] Quick Capture: save, then type the next note at once. The window stays and no letters are lost.
- [ ] Quick Capture: type with a Japanese or Chinese IME. The candidate window sits at the caret, and Return first
  confirms the word.
- [ ] Quick Capture: drag to select, double-click a word, scroll a long note, click the round box and the target
  button.
- [ ] Quick Capture: make the note read-only and save. The text comes back with a message.
- [ ] Remove all capture= lines from workflow.ini. The set-up row appears, and Return opens the file.
- [ ] With a game on one display: the shortcut does nothing while the game is in front and works again on the other
  display.
- [ ] Try Reduce Motion, transparency off, a contrast theme and a larger text size.

### Settings and welcome window
- [ ] Settings > General: click "Open Aroot at login" twice; the switch moves each time and matches Task Manager >
  Startup apps
- [ ] Drag Settings by its title bar from the laptop display to the external one and back: the drag is not
  interrupted, text is sharp, and the window fits the display
- [ ] Drag the bottom edge of Settings: the height changes, the width does not
- [ ] Rest on the Size and Magnification sliders and an icon style: the Dock shows it, goes back on leaving, and
  config.ini is unchanged
- [ ] Do the same with the Dock hidden: it comes up, then hides again
- [ ] Alt in the logo menu > Show Welcome…: go through all steps, change something in each and press Skip; the old
  values are back
- [ ] In the welcome window, drag Magnification to Off, release, and reopen Settings: it is off
- [ ] Use the welcome window with the keyboard only: Tab, arrows, Space, Return, Esc
- [ ] Turn on "Show all notifications in Aroot" in the welcome window: Windows' prompt is in front, and the row shows
  the spinner, then the result
- [ ] Start a game with the welcome window open: it is gone at once and comes back at the same step afterwards
- [ ] On a test account without %APPDATA%\aroot\config.ini: the welcome window appears shortly after the first start
  and not on the second
- [ ] Look at the welcome window with Reduce Motion, a contrast theme and 150 % text size

### Pacing and glass
- [ ] With both displays on and awake: cargo test paces_on -- --ignored --nocapture. Each display should report about
  its own rate (75 and 165) and steps close to 1.0 refresh.
- [ ] Dock on the 75 Hz monitor, laptop panel connected: magnify the Dock with AROOT_PROF=1. About 75 fps, small
  'uneven' figure.
- [ ] Dock on the laptop panel: about 165 fps. Open a menu on the other display at the same time: both stay smooth.
- [ ] Minimize a window from one display to a Dock on the other: the genie is smooth across both.
- [ ] Drag a dark, then a white window under the Dock and the glass bar: they fade evenly with no flicker and the fade
  always finishes.
- [ ] Move the pointer over interactive glass and leave: the light eases in and out and nothing keeps running
  afterwards.
- [ ] Live wallpaper with AROOT_DEBUG=1: 'liquid stats DISPLAYn' shows x1, x2 after 60 s without input, x2 on battery,
  x4 with both. Touching the mouse brings x1 back at the next look.
- [ ] Click between apps on one display: the other display's stats show no extra sessions started.
- [ ] Drag a window from one display to the other: the glass on the second is live as soon as the window arrives.
- [ ] Pause the live wallpaper: the glass matches the last picture within about 2 s, then no CPU.
- [ ] Run scripts/measure-cpu.ps1 before and after installing, same wallpaper and Dock, and compare Mcycles/s.
- [ ] Start a game: no aroot-vblank thread and no capture. Leave it: motion and glass return.
- [ ] Unplug and plug the monitor, and sleep/wake: animations go on at the right rate.

### Displays and Explorer
- [ ] Start with dock_display=DISPLAY1 in config.ini: after a moment the file has the display's id and name, and the
  Dock is on the same display.
- [ ] Settings > Desktop & Dock: both display pop-ups list real names. Pick the second display, unplug it (the Dock
  goes to the main display and the row still shows its name), plug it in again (the Dock returns).
- [ ] Plug and unplug a display several times quickly: the Dock, bar and widgets end in the right place and animations
  keep running. Look for 'Explorer took ... ms' in aroot.log.
- [ ] Maximize a window on each display with a menu bar: it stops at the bar, also right after start and after a
  hot-plug.
- [ ] Restart Explorer from Task Manager, also right after switching windows: tray icons return and maximized windows
  still stop at the menu bar.
- [ ] Sleep and wake, and toggle HDR with a menu open: glass looks right, nothing jumps, the menu stays open for HDR.
- [ ] Quit Aroot: the taskbar is back with its own auto-hide setting and the reserved space is gone. Do the same with
  a sign-out.
- [ ] Win+D with three windows, bring one back from the Dock, Win+D again: the desktop shows. Once more: only that
  window returns.
- [ ] Task Manager as administrator: Quit from the Dock menu, the x in its preview, Hide then Show All, and a dimmed
  Window > Zoom.
- [ ] A game on one display with the Dock on another: entering and leaving full screen hides and shows the right
  things.

### Lock screen and games
- [ ] Two displays: press Win+L, wait 10 s, sign in. The menu bar and Dock have not moved, the glass is there, and
  aroot.log has one 'session: back after N s' line and no 'game:' line
- [ ] The same with a menu, Control Center or Spotlight open: it is closed after signing in
- [ ] Sleep and wake (docked, and with the external display plugged in or out while asleep): at most one relayout, no
  black or missing glass
- [ ] Game on the main display, Dock and bar on the laptop: lock and unlock. Nothing moves and the stats panel comes
  back
- [ ] Game on the main display with Discord in front on the laptop: close the game from its own exit; the bar and Dock
  go home within a second without a click. Repeat by minimizing the game
- [ ] Game open, switch to another virtual desktop and back with another window in front: the bar and Dock are beside
  the game again
- [ ] aroot.log has one 'game: ...' line per game start, with the right program, class and reason
- [ ] screen_off_min=5: play a game for over 5 minutes, quit; no display goes black before 5 more minutes. Repeat
  after sleep and after changing 0 to 5
- [ ] A display that is dark: lock and unlock, it is lit again
- [ ] Remote Desktop into the PC: glass is the plain Windows blur and nothing animates; back at the PC both return
- [ ] Fast user switching to another account and back: bar, Dock and glass as before

## Pass of 2026-12-20 (built, unit-tested and rendered; not yet seen live)
- [ ] Glass at rest over a live wallpaper: the Dock's rim and the widgets still look smooth (about 20 and 10 frames a
      second); pointer onto the Dock after 5 s of rest: no hitch, no jump; a window dragged under the Dock for more than
      3 s stays smooth; wallpaper paused: the glass matches it within about a second.
- [ ] Browser in full screen (F11): rest on the top edge: the bar comes down, its menus and tray icons work, it leaves
      with the pointer; tabs at the very top can still be clicked and dragged; a video still plays smoothly.
- [ ] Start a game, also on the second display: no bar from the top edge.
- [ ] Alt-drag a status icon and a tray icon: the order is kept after a restart and is the same on every display.
- [ ] Rest on a status icon: the tip shows after a moment and goes with a click. Battery Saver on: the battery is yellow.
- [ ] About Aroot: Check for Updates answers; with the network off it says so, and Try Again works.
- [ ] Explorer and Task Manager show Aroot's icon and version.
- [ ] Airplane mode on, click Bluetooth in Control Center: the switch goes back with a note; Open Settings… opens the
      airplane mode page.
- [ ] System Settings > Displays open, press the brightness keys: the slider follows. The wheel moves the Sound and
      Display sliders in Control Center; ←/→ and Page Up/Down change the calendar's month.
- [ ] Mission Control with three desktops: click a tile, also one two steps away: it arrives and a window there has
      focus, nothing flashes during the slide; + makes a desktop; × closes the current, the first and another one and
      no window is lost.
- [ ] Mission Control, the keyboard: hold Ctrl and press ←/→ (only the rim moves), let go (it switches); Esc in the middle
      of a switch stops it and no key stays held down.
- [ ] With a listed game running on another display, click a desktop tile: a message, nothing is switched.
- [ ] Widgets: a second Clock set to Tokyo keeps its city and place after a restart. Edit "Clock"… opens beside the
      widget and closes with Esc, a click elsewhere or a game; typing works in it, also on the second display.
- [ ] Weather: nothing loads until a city is chosen; offline it keeps the last data, back online it refreshes.
- [ ] Reminders: tick a task while the note is open in Obsidian and edit the note there: both sides follow.
- [ ] Month in extra large can be dragged and fits both displays; dimming on Always and Never does what it says.
- [ ] A different wallpaper on each desktop: the menu bar's text and the Dock's edge fit after a switch.
- [ ] Now Playing in Control Center: a click on the artwork brings Spotify, then a browser tab that plays, to the front;
      with a live stream the skip buttons are dimmed if the player doesn't offer them.
- [ ] Wi-Fi with more than 8 networks: wheel, Tab and right-click work in the list, also while it refreshes.
- [ ] Battery, Wi-Fi and Calendar open under their icon on each display and over a fullscreen app.
- [ ] Dock previews: press, drag off and let go does nothing; the close button closes.
- [ ] Pointer along the Dock while a video plays elsewhere, and Win+arrow over a live wallpaper: the glass stays smooth.
- [ ] Use Spotlight, then quit Aroot: no new `aroot.exe` 0xC000000D in the event log.

## Pass of 2026-12-19 (built, unit-tested and rendered; not yet seen live). Most important first
- [ ] End task on Aroot in Task Manager: the taskbar comes back with its own auto-hide setting; quitting normally leaves
      no `aroot` process; the guard (`--guard`) stays at 0% CPU.
- [ ] Valorant / Vanguard with the tray host on; then once more with *Show badges and progress* on.
- [ ] Two displays, a fullscreen game closes: bar and Dock come back once, no flash. An app maximized on the second display
      while a browser is fullscreen on the first: no game mode.
- [ ] Dock under load with both displays on: a pacing line "for now" in the log is followed by "back on the primary
      display's vblank".
- [ ] Lock and unlock, sleep and wake: no black or frozen glass. Docked / undocked: the log line `glass gpu:` fits.
- [ ] Dock and glass bar over a dark, then a white window: they turn dark / light with a fade, no flicker over a video.
- [ ] Menu bar: Wi‑Fi arcs drop one at a time walking away; a recording shows the orange dot and names the app; the
      camera shows the green one; nothing during a game.
- [ ] Control Center open: the slider follows the brightness keys and doesn't jump back after a drag.
- [ ] Windows text size 150%: menus, panels, Settings, dialogs and Spotlight grow, nothing is cut off.
- [ ] Menu bar on All Displays (Settings > Menu Bar): a bar on the second display, maximized windows stop below it; the
      bright bar follows the window in front; menus, Control Center and tray icons open on the bar that was clicked; a
      fullscreen video takes only its own display's bar; no bar on a game's display. Unplug, replug, change scale and
      primary; restart Explorer; quit: no leftover reserved space. Back to Main Display: the space returns.
- [ ] Widgets: Now Playing keeps up with Control Center closed (also after sliding to another panel) and its buttons don't take the focus; a Large widget
      pushes others aside and survives a restart; a Bluetooth device's battery appears; the gallery adds and removes.
- [ ] Dock: "+N more" opens the window list, × closes one window and keeps the card; recent documents open in the app.
- [ ] Calendar: an Upcoming row marks its day, a second click opens the note at its heading.
- [ ] Get Info (desktop, Spotlight, About): the sheet comes to the front, no Dock icon, gone with Aroot.
- [ ] macOS look: Apply, then Restore: Windows looks as before.
- [ ] Idle CPU 0.000 s / 10 s with all of this on.

## Not yet verified
- [ ] Unibody bar by hand: maximize/restore Chrome, Explorer (Mica), VS Code, a light app; Snap Layouts halves and
  thirds; minimize a maximized app to the Dock and back (no clear flash); drag a window's title bar up under the bar
  and drop it; snap by dragging to the top edge (must maximize, not be pushed down)
- [ ] 4-finger swipe between desktops (slow, held, and cancelled halfway): bar slides with each desktop, app menus
  fade in on arrival; Alt-Tab and Task View don't list an extra Aroot window
- [ ] Spotlight: magnifier, Ctrl+Space; Ctrl+K actions (Run as Administrator, Show in Explorer, Copy Path), Ctrl+1–4 filters, Windows section (Switch To), `C:` + Tab, `> cmd`, units, clipboard history once turned on; typing, ↑↓, Return opens and the app comes to the front, Ctrl+Return,
      Esc clears then closes, click outside closes, IME; hidden in game mode.
- [ ] Spotlight (macOS 27 layout): dark field in light mode too, panel 14 DIP below it; the empty field lists the four
      categories (click / Return picks one, switch is instant); the inline top hit + its icon in the field, Tab takes it;
      Ctrl+1 grid: arrows in 2D, Return opens, the field jumps up and back in one frame; a contrast theme and Reduce
      Motion. Typing: only real matches below the field, no "Search the web" / "Search in File Explorer" rows; a
      query without a match shows no panel at all, and with no asker Return shakes the field (never a browser;
      Reduce Motion: no shake). With an asker (local build): no "Ask …" row; the hint reads " — Ask …" when
      Return would ask (no match, text ending in "?", or a question word + 3 words such as "kenapa bintang
      bersinar"), ↓ still reaches the results and ↑ from the first goes back to the Ask hint; Tab on the hint and
      Shift+Return ask too; "kenapa bin" with a match still opens the match. The field collapses into a status pill
      (spinner, "Working", words blur in, widens for a longer status), grows down into the card; a long answer
      scrolls (wheel), Ctrl+C copies it, Esc grows it back into the field, typing a new question + Return asks
      again; Reduce Motion snaps. A slow file search shows a spinner at the field's right end. Return on a
      result: the field and panel grow a little as they fade. Idle with the pill up: Spotlight's CPU stays near 0.
- [ ] Control Center: Bluetooth label / right-click opens the device list; connect + disconnect headphones;
      Sound output button switches the output; Focus, Hotspot, Screen Mirroring; Esc goes back, then closes.
- [ ] App menus: Chrome/Opera, File Explorer (Go menu), Terminal, VS Code, Discord items reach the app;
      a Win32 app (Notepad++/regedit) shows its own menus; Help search field.
- [ ] Dock: drag an exe/.lnk/folder into a gap pins it; drop files on a .lnk pin; Trash/Empty Trash with the
      UI staying live; folder icon click closes its stack; double-clicking an app starts it once.
- [ ] Restart… / Shut Down… / Log Out… show Aroot's alert with a countdown (choose Cancel; Esc cancels).
- [ ] About This PC window (data, More Info…, Esc closes); Force Quit… window (list, arrows, confirm sheet: choose Cancel).
- [ ] Wi‑Fi: join a new secured network with the password sheet; wrong password shows "Incorrect password"; Other… joins a hidden network; right-click Forget / Auto‑Join; Alt-click details.
- [ ] Bluetooth: Nearby Devices finds a device in pairing mode; pair with the code sheet; Forget This Device.
- [ ] Display: Night Shift toggle; HDR toggle; Screen Mirroring modes with an external monitor.
- [ ] Toggle Wi-Fi / Bluetooth radio from Control Center
- [ ] Connect to another Wi-Fi network from the panel
- [ ] Dark mode toggle (registry + broadcast)
- [ ] Power mode switching
- [ ] Slider dragging with the mouse (brightness/volume)
- [ ] Autostart after an actual reboot
- [ ] Game mode with real Valorant (Vanguard)
- [ ] Config migration from `%APPDATA%\DockBar` on a clean machine
- [ ] Smart dock by hand: reveal from the bottom edge over a maximized window, conceal on leave
- [ ] Genie zoom fallback: restore a window that was minimized before Aroot started
- [ ] Genie of a maximized 2560-wide window: frame time (expected ~10 ms at the start)
- [ ] Preview: slide between running apps, middle-click close, click a minimized window
- [ ] Fullscreen app (Edge/Chrome F11, YouTube full screen, VLC): menu bar gone, no pill; rest on the bottom edge →
      the Dock slides up over it, leaves again when the pointer goes; Dock menu and Ctrl+Space work over it; Esc out
      of full screen → bar back (debug log `game-eval ... game=false full_app=true`)
- [ ] A fullscreen game not in the list (Unity/Unreal borderless): still game mode, nothing shows at the bottom edge
- [ ] Spotlight opens on the display in use: the laptop while the Dock visits it, the pointer's display otherwise
- [ ] Genie for Win11 Notepad: an automated `SC_MINIMIZE` on it produced no `EVENT_SYSTEM_MINIMIZESTART` in Aroot's
      log (a WinForms window did). Check by hand with the title-bar button on Notepad, Opera, Explorer.
- [ ] Genie robustness pass (2026-11-30), by hand:
  - [ ] Clicks go through the GPU genie: click a window behind it during the animation (it gets the click).
  - [ ] Window on a second monitor: pours across to the dock's monitor and back; never vanishes; no game mode
        (debug log: no `game-eval ... -> true`); maximized there → square corners, normal → rounded at that DPI.
  - [ ] Win+M with 5+ windows: one genie plays to the end, no freeze (debug log: `minimized in a burst`); each
        window then restores with a real genie (`captured minimized`).
  - [ ] Click the icon while the window still pours in: it turns around smoothly. Double-click during a restore:
        no pop, no zoom on top.
  - [ ] Restore, then minimize again right after it lands: a real genie both ways (no zoom fallback).
  - [ ] Restore via Alt+Tab / taskbar while the minimize genie plays: the genie disappears at once.
  - [ ] 5K/6K (or 2× scaled 4K) maximized window: minimize + restore show the genie (no blink, no zoom fallback).
  - [ ] Restore genie, then start a game (or listed game exe) right away: the window does **not** pop in front.
  - [ ] Fullscreen game started while a genie runs still enters game mode (≤ 0.3 s after the genie).
  - [ ] GPU memory: Task Manager "Dedicated GPU memory" of Aroot drops back after the animation, and the device
        goes 8 s after the last genie, also when a minimize got no genie (window not in the dock).
  - [ ] Windows Terminal with `opacity` set only in the default profile, and with `unfocusedAppearance.opacity`:
        the genie uses the profile's value (debug log `look=Tinted(..)`).
- [ ] Terminal genie, seamless (2026-11-30 evening), by hand:
  - [ ] Click Terminal's dock icon (active): the genie starts on the exact window, no blink (`live minimize`).
  - [ ] Minimize button: blurred stand-in, then the genie with the live blur (animated wallpaper keeps moving
        behind it, no seam); note `frames on gpu` (target ≈ 6 ms at 165 Hz).
  - [ ] Restore (also after an Aroot restart): live blur, no seam, no wallpaper frozen inside.
  - [ ] Transparency effects off / energy saver: still a correct genie (matte fallback).
  - [ ] Black-edged frameless app (e.g. a borderless player) minimized before Aroot saw it: no edge cut off.
  - [ ] CPU fallback (force with a GPU failure, or a machine without D3D11): restore starts without a stale frame.

- [ ] Bug-fix pass (2026-11-30), by hand:
  - [ ] Hover an app with 5+ windows on a small/high-DPI screen: the preview card fits, no crash.
  - [ ] `config.ini` saved as UTF-16 (PowerShell 5 `>>`): settings and pins survive a restart.
  - [ ] Kill Aroot in Task Manager, start it with `hide_taskbar=false`: the taskbar comes back.
  - [ ] `uninstall.ps1` after a crash: taskbar restored.
  - [ ] Second launch while running: no message box, no extra dock icon.
  - [ ] Click an active app's icon repeatedly with 3 windows: cycles through all three.
  - [ ] Desktop focused → menu bar "Quit"/"Close Window" are disabled; no Shut Down dialog.
  - [ ] An app that flashes its taskbar button: 3 bounces, then an orange dot; clears on activation.
  - [ ] Drag icons to reorder; drag a running app among pins (pinned); drag a pin up and release (removed).
  - [ ] 30+ items or a portrait monitor: icons shrink to fit, no blur on the neighbouring monitor.
  - [ ] Narrow screen / long app name: menu bar truncates, right-side icons stay clickable.
  - [ ] Wi-Fi/Bluetooth toggles: UI never freezes; denied access reverts the toggle and opens Settings.
  - [ ] Plug in headphones with Control Center open: the volume slider follows the new device.
  - [ ] Brightness drag is smooth and changes the screen.
  - [ ] Wi-Fi panel: list fills in after the scan; connect shows "Connecting…" then the result; Disconnect works.
  - [ ] Now Playing shows the current track (Spotify / browser); play/pause icon follows.
  - [ ] Leave Notifications open > 2 min, close, reopen: still placed at the top.
  - [ ] Change resolution / scale / refresh rate: dock, bar, open panel re-layout; animations use the new rate.
  - [ ] Two monitors, the slower one primary (75 Hz + 165 Hz): `AROOT_PROF=1` dock runs at the primary's rate,
        gap max ≈ one refresh. Unplug: laptop primary, back to the compositor clock (165).
  - [ ] Plug a monitor in / switch the primary: Explorer's taskbars stay hidden; dock and bar move to the primary.
  - [ ] Settings dragged to a monitor of another scale: no `liquid glass: off/on` in the log, menus stay open.
  - [ ] A maximized frameless app (Discord, Obsidian) on the second monitor: no game mode.
  - [ ] Pointer to the middle of the second monitor's bottom edge: the Dock comes up there at that monitor's scale;
        hover magnifies, right-click menu and previews open on that monitor; leaving it, the Dock slides away and is
        back on the primary. Unplug the monitor during a visit: the Dock is home.
  - [ ] Leave the laptop screen alone 5 min (pointer and front window on the monitor): it turns black, the Dock
        and bar stay (no game mode). Pointer onto it or Alt+Tab to a window there: on at once. A video playing in a
        window on the laptop keeps it on; a desktop-only laptop goes black even then.
  - [ ] Ethernet cable in / out: the bar icon turns into ‹•••› / Wi‑Fi arcs within a second; the Wi‑Fi panel shows
        the Ethernet row while wired. Tailscale/VPN as the best route keeps the Wi‑Fi icon.
  - [ ] Cable out with Wi‑Fi off (no link left): the icon goes offline (dim arcs) within a second, not only once
        another network connects. Same after closing the lid on a cable and opening it elsewhere (2026-12-12).
  - [ ] Wi‑Fi switched off / out of range while on Wi‑Fi: offline within a second; back on reconnect.
  - [ ] Edit `menubar=false` + "Reload Aroot": Aroot restarts without the menu bar (and back).
  - [ ] Turn transparency effects off: glass switches to the solid fallback at once.
  - [ ] Trash icon switches between empty and full.
  - [ ] Idle CPU still 0.000 s / 10 s with panels closed (worker threads asleep).

- [ ] Area 1 Foundation (2026-12-01), by hand:
  - [ ] Menus: check glyph, disabled items in tertiary grey, highlight radius, a long window title ends in "…".
  - [ ] Windows contrast theme (Settings > Accessibility > Contrast themes): bar, dock, menus and panels opaque in
        system colours with borders; back to normal when turned off.
  - [ ] "Animation effects" off: no genie, dock intro or bounce; dock slides without overshoot.
  - [ ] Transparency effects off: opaque glass with a hairline, no sheen.
  - [ ] Pick a Windows accent colour: menu highlight, switches and selection follow it (`accent=auto`).
  - [ ] Light wallpaper: menu bar text turns black; mid-tone wallpaper doesn't flicker between the two.
  - [ ] Start Aroot while a game is in front: nothing appears until the game closes.
  - [ ] Quick Capture into a note saved as ANSI or open in an editor: note intact, line endings kept.
  - [ ] Drag an app that is quitting among the pins: the pin stays after it quits.

### Areas 2–6 by hand (2026-12-01)
- [ ] Menus: hover a row with ▸ → submenu opens beside it; move diagonally into it → it stays open; ←/→/Esc work;
      typing letters jumps to a row; a long Window menu scrolls; a chosen row blinks, then the menu fades.
- [ ] Hold Alt in the Window menu → "Minimize All"; logo menu → "Reload Aroot" replaces "Aroot Settings…".
- [ ] Desktop in front (or an app run as administrator): File/Edit/View items are dimmed.
- [ ] App menu → About opens the Properties dialog on Details (also for Store apps such as Terminal).
- [ ] Dock icon menu: windows ✓/◆, Options ▸ Open at Login adds/removes a Startup shortcut, Show All Windows
      opens the preview card, Hide / Alt: Hide Others, Quit.
- [ ] Tray: « lays the hidden icons out in the bar (app menus give way, nothing overlaps), » folds them into the
      chevron (≈250 ms, no frames afterwards); double-click opens the app (Discord, Steam…), right click shows its
      menu (the icons stay out under it), Ctrl+click pins it to the bar, right click on the chevron = Show in Menu
      Bar checklist; they fold when the app comes to the front; a pinned icon in the bar also double-clicks;
      restarting Explorer brings the icons back after ~2 s; maximized windows still stop below the bar.
- [ ] Settings → General: *Hide the Windows taskbar* off shows the taskbar at once, on hides it again;
      Menu Bar → *Show the menu bar* restarts Aroot.
- [ ] **Vanguard**: Valorant runs with the tray host on; vgtray's icon is listed; no anti-cheat complaint.
- [ ] Settings window: every control applies at once; Games → Add Running App…; Esc / Ctrl+W close; Ctrl+Tab
      switches panes; hidden by game mode.
- [ ] Quick Capture: type, click away, reopen → draft still there; Enter → "✓ Saved to …"; Esc clears, Esc closes.
- [ ] Ctrl+Alt+F2 opens the logo menu with the first row lit; Ctrl+Alt+F3 puts a focus ring on the dock.
- [ ] Drag a file onto an app icon (opens with it), onto Trash (Recycle Bin), onto Downloads (copies).
- [ ] Dock on smart-hide while an app flashes → the dock comes up, bounces, goes away again.

## Lessons
- "Buttons don't work" was mostly *semantics*, not dead code: a tray icon's single click often does nothing by
  design (double click opens). Check with `--tray-click` against `traytest.ps1` before blaming the click path.
- Menu picks must not hand the focus back before launching something: the launched app then opens behind.
- The Bash tool on this machine turns `\\` into `\` inside heredocs: write patch scripts with the Write tool.
- Python on Windows writes CRLF in text mode: open files with `newline=''` (the sources are LF).
- Checking menus on Arfa's live screen ("peek") let a click of his land in a menu: render off-screen instead
  (`aroot --menu … --shot`, composite with `scratchpad/tools/mshot.ps1`).
- A topmost window the size of the monitor makes the shell send `ABN_FULLSCREENAPP` → Aroot's game mode. The genie
  overlay is therefore sized to the animation area only and never covers any whole monitor (one edge row is left
  out). `ABN_FULLSCREENAPP` during a genie is re-checked after it, not dropped.
- DWM thumbnails don't render on a `WS_EX_NOREDIRECTIONBITMAP` window; use a layered window (color key) instead.
- A newly shown window (and its thumbnails) appears only after its first paint: call `UpdateWindow` right away, or
  better keep it shown. Measure blinks by sampling a screen pixel in a tight `GetPixel` loop (~7 ms resolution).
- Newly opened windows were never "prepared" (not in the dock list until the rescan) → Opera blinked. Rescan now
  re-prepares. A rescan in the middle of a genie stalled a frame for ~25 ms: rescans wait until it is done.
- D3D: a pixel shader reading a constant buffer needs `PSSetConstantBuffers` too (otherwise it reads 0 → invisible).
- DirectComposition content does not show on a layered window that is drawn with `UpdateLayeredWindow`. It does
  show on `WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT` with a constant
  `SetLayeredWindowAttributes(LWA_ALPHA, 255)` (also Windows.UI.Composition and `HostBackdropBrush`; experiment
  2026-11-30, Win11 26200), and only that combination is click-through: `WS_EX_TRANSPARENT` without
  `WS_EX_LAYERED` still swallows clicks on a top-level window (`WindowFromPoint` hits it).
- Minimize bursts (Win+M): each capture blocks the UI thread 30–55 ms; only the first window of a burst gets one.
- Pacing check: debug log `genie: N frames on gpu, avg X ms, max Y ms` (165 Hz → ~6.0 ms). Measure without a
  screen-sampling test running at the same time (GDI screen reads stall DWM).
- DWM thumbnails draw a window's invisible resize border as **solid black**; crop to `DWMWA_EXTENDED_FRAME_BOUNDS`.
- `PrintWindow(PW_RENDERFULLCONTENT)` renders a window's DWM thumbnails, even off-screen → invisible matting.
- Never "tap ALT" to get foreground rights: apps with a menu enter menu mode and wait (a test window hung 100 s).
  Aroot now uses a zero-length mouse move, then `AttachThreadInput` as a last resort.
- Test windows from a background process can't become foreground (foreground lock); paths that only run for the
  active window must be checked in real use (debug log: `prepared=true`).
- When restarting Aroot by hand: wait until the old process has exited, or the new one shows "already running".

## Liquid Glass ([[ADR-012 Live refraction via screen capture]])
- [x] `--liquid-peek <dir>`: refraction visible at the edges over text; dock clear, menus frosted (2026-12-02)
- [x] `aroot --screenshot` of the live dock: no self-capture (icons not doubled) (2026-12-02)
- [x] `--liquid-bench <dir>`: a still screen costs 0; animation away from the glass gives 4 frames/s (2026-12-02)
- [ ] Wallpaper Engine animating behind the visible dock: DWM 3D and Aroot CPU over 10 s
- [x] `--liquid-bench <dir>` (2026-12-13): animation under the Dock plate and a widget's glass → both render every
  capture frame (~52/s), 0.20 % machine CPU; saver comparison 0.13 %; still → no renders of our own
- [ ] Animated wallpaper (Wallpaper Engine) behind the widgets and the Dock: the refracted copy moves as smoothly as
  the wallpaper beside it (60 Hz panel: 60; AOC 75 Hz: 60); a still wallpaper: Aroot at 0 % CPU
- [ ] Click an app (widgets dim): every widget stays glass (wallpaper detail and the lensed rim visible through the
  tint), the fade is glass throughout, no pop at its end; a window over half a widget: the other half stays live
- [ ] Dock and widgets side by side over a dark and a light wallpaper: same rim (bright line top-left, weaker
  bottom-right), same lens band at the edge, flat centre (`--desk-liquid`, `--liquid-render`)
- [ ] A video playing under the dock; dragging a window under an open menu
- [ ] Menus, Control Center, Spotlight and dialogs live, light + dark
- [ ] Game mode: no capture session, no `d3d11` device, exclusion cleared (Process Explorer); back to normal after
- [ ] Display change / DWM restart: the glass comes back
- Gotchas:
  - A frame pool with 2 buffers capped capture at ~4 frames/s while we hold the newest frame; it needs 3.
  - `MinUpdateInterval` can't be changed on a running session.
  - `BeginDraw` with an update rect fails on a new surface.
  - Never let the capture objects drop in a thread-local destructor at exit: the process hangs while exiting.

## Motion ([[ADR-013 Smooth motion]])
- [x] `AROOT_BENCH=1 aroot --cc-render <dir>`: cached chrome = direct (≤ 2/255), 2–4× faster (2026-12-02)
- [x] `aroot --dock-bench`: magnification frame ≤ 2.1 ms average at 160 % (2026-12-02)
- [x] `--cc-render`: `cc-bloom-30/75`, `cc-press-slider` (lens), `cc-press-switch` (glass knob) look right (2026-12-02)
- [ ] Live, `AROOT_PROF=1`: dock magnification and Control Center opening at 165 fps with 0 late frames
- [ ] Dock magnifying: the glass and the icons move together (no one-frame trail)
- [ ] Control Center: bloom from the icon, fade-out on close, a click right after closing reaches the window behind
- [ ] Reduce Motion on: no bloom (fade only), springs settle without bounce
- [ ] Game mode while a panel fades out: it is gone at once

- [ ] Menu bar: open File, slide right along the bar: every title and status item (Wi‑Fi, Control Center, clock)
  opens at once, and the capsule glides along. Slide back the same way. A click on the next title switches menus.
- [ ] Menu bar: another app comes forward: its titles fade in. A menu closes: the capsule fades out.

## Audit pass 2026-12-05 (by hand)
- [ ] A real game (Valorant/Vanguard or any fullscreen game): nothing of Aroot shows or wakes; changing the game's
  resolution or the wallpaper mid-game does no work until the game ends; `aroot --focus` during the game does nothing.
- [ ] Holding Return on "restart" in Spotlight opens the alert but does not confirm it; the same for Force Quit.
- [ ] Settings: switches move like the Control Center ones; clicking a game chip focuses it, only × removes it;
  releasing the mouse on another control does nothing; moving Settings to a monitor with another scale.
- [ ] Unibody bar over a snapped window in front of a maximized one takes the front window's colour.
- [ ] Genie: a Mica app minimized from its dock icon, a window across two monitors, transparency effects off, a
  maximized 4K window (2x MSAA edges).
- [ ] Liquid Glass after a display change and after `--ui-hide` (glass live again, not frozen).
- [ ] Maximized windows still stop at the menu bar (AppBar space) with the tray host on.
- [ ] Bluetooth Forget on one of two same-model devices forgets only that one.
- [ ] Idle CPU 0.000 s / 10 s after using every surface once.

## Pass of 2026-12-12 (built and tested, not yet seen on screen)
- [ ] Desktop widgets ([[HIG Widgets]]): Clock, Calendar and Batteries in a column top right under the menu bar, on a
  light and a dark wallpaper; full colour with the desktop in front, one colour and dimmed behind an app (350 ms).
- [ ] Widgets stay under every window, never take the focus, are not in Alt+Tab; Win+D keeps them visible and an app
  coming back puts them under it again.
- [ ] Drag a widget: it snaps to a cell, swaps with the one already there, and is there again after a restart;
  right-click: Remove Widget, Edit Widgets… (Settings > Widgets); a click opens the Calendar / Battery panel.
- [ ] Widgets: gone in a game and during `--ui-hide`; right place after a monitor is plugged in or out and after a
  scale change; the clock moves on the minute; idle CPU still 0.000 s / 10 s with them on.
- [ ] Game mode no longer sticks behind an ordinary window ([[ADR-018 Fullscreen report needs a window]]); a
  real game on the second screen with a chat window in front still hides everything.
- [ ] Menus longer than the screen: first and last row whole at either end; the wheel moves the highlight with the
  rows; a wide submenu on a narrow screen stays on it.
- [ ] Dock keyboard (Ctrl+Alt+F3, ↑ for the menu, pick an item): the focus ring goes and Ctrl+Alt+F3 works again.
- [ ] Tray overflow: a click on a hidden icon of an app that updates its tooltip every second (a meter) arrives.
- [ ] Control Center: held Space on Dark Mode switches once; Space on Power Mode does nothing (←/→ choose); the
  Wi‑Fi list scans after the radio is switched on there; a second click on a joining network doesn't restart it.
- [ ] Transparency effects off: menus and panels keep their whole shadow.

## Shell mode ([[ADR-022 Two shell modes]], experimental, not yet tried)
Before: save all work, have a second way in (another admin account or a phone to look this up). Nothing here
changes Windows for good: every step has a way back.
1. Build and install (`scripts\build.ps1`, `scripts\install.ps1`). Run `aroot --shell-dry` and read
   `%APPDATA%\aroot\shots\shell-dry.txt`: the startup items marked `run` are the ones Aroot would start; the
   ones you turned off in Task Manager must say `SKIP`.
2. Settings › General › Windows shell › *Use Aroot as the Windows shell* on. The alert asks *Sign Out Now* /
   *Later*. Check `reg query "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell` shows the
   quoted Aroot path.
3. Sign out and in. Expect: no taskbar, no Explorer desktop; Aroot's bar and Dock; log line
   `shell mode: Shell (…)`. Wallpaper is Windows' own until the desktop window lands.
- [ ] Login items from step 1 started once (Tailscale, vault-sync, …); turned-off ones did not; a restart of
  Aroot (Reload) does not start them again.
- [ ] Maximized windows stop under the menu bar (and above the Dock in `dock_mode=always`); after plugging a
  monitor in or out too.
- [ ] Tray icons in the bar; an app that pops its menu from its tray icon (Tailscale, Discord) opens it next to
  the icon, not in a corner.
- [ ] Win alone (press and release) = Spotlight; Win+Shift+S still takes a screenshot (Snipping Tool); Win+L
  locks; Win+Space / Win+S = Spotlight; Win+R = Spotlight with `>`; Win+Tab = Mission Control; Win+D hides all
  windows, again brings them back; Win+E = File Explorer at the user folder (a window, not a second shell); Win+A
  / Win+N = Control Center; Win+I = Aroot Settings.
- [ ] Minimized windows don't sit as small title bars at the bottom left.
- [ ] Apple menu › System Settings… opens Aroot Settings; Microsoft Store greyed out.
- [ ] A game: hotkeys released (Win+D does nothing in the game), everything hidden, idle CPU 0.000 s / 10 s
  afterwards.
- [ ] Apple menu › *Restart with Explorer…* › Restart: taskbar and desktop come back, Aroot is back beside
  Explorer, the Winlogon value is gone (`reg query` as in step 2 says not found), the next sign-in is normal.

Ways back if anything goes wrong (any one of them):
- Apple menu › *Restart with Explorer…*, or *Quit Aroot* (Explorer starts after it; the next sign-in is shell
  mode again until the switch is off).
- Ctrl+Shift+Esc › Task Manager › *Run new task* › `explorer.exe`, then Settings › General switch off (or the
  next step).
- In Task Manager › *Run new task*: `"%LOCALAPPDATA%\Programs\aroot\aroot.exe" --restore-shell` (removes the
  value, starts Explorer if nothing is the shell).
- Aroot crashes three times before it is up for a minute: it removes the value itself and starts Explorer.
- Last resort, from another account or Safe Mode: `reg delete "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell /f`
  (in another account load the user's hive first), or run `scripts\uninstall.ps1`.

## Take over Windows ([[ADR-023 One Aroot over a hidden Explorer]], built and unit-tested, not yet tried live)
Needs two sign-outs and key presses by hand. Save all work first. Way back at any point: `aroot --takeover off` (or
`--restore-shell`, or `scripts\uninstall.ps1`) and sign out; last resort `reg delete
"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced" /v DisabledHotkeys /f` if the value was
missing before (else put back the value in `%APPDATA%\aroot\takeover-backup.json`).
1. Before: `aroot --takeover-probe | Out-String` (or read `%APPDATA%\aroot\shots\takeover-probe.txt`): expect
   `take over: off`, and only Win+J, Win+Y, Win+Esc, Alt+Esc and the lone Win key free. Note `reg query
   "HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced" /v DisabledHotkeys` (usually not found).
2. Turn on: `aroot --takeover on` with Aroot running. Expect the *Sign out to finish* alert (Later / Sign Out, no
   countdown; Later closes it and nothing happens). `reg query` as above shows `SDANQT` (after your own characters);
   `takeover-backup.json` exists; config.ini has `takeover=true`; `aroot --takeover status | Out-String` says pending.
3. Sign Out (from the alert), sign in. The log has `take over: Aroot answers Win+S, Win+D, Win+A, Win+N, Win+Q,
   Win+T`; `aroot --takeover-probe` says `on` and that the running Aroot holds the letters.
- [x] Win+S and Win+Q: Spotlight; Win+D: Show Desktop; Win+T: the Dock (live 2026-12-13, [[One Aroot]])
- Dropped: Win+A and Win+N. Explorer keeps Win+A registered even with the policy on (build 26300), so it stays Windows'.
- [ ] Still Windows': Win+E (File Explorer), Win+R (Run), Win+X (menu), Win+I (Settings), Win+1…9, Win+Tab,
  Win+Ctrl+←/→, Win+←/→ (Snap), Win+Shift+S, Win+V, Win+L, Ctrl+Esc and the lone Win key (Start).
- [ ] Ctrl+Space, Ctrl+↑, Alt+\` still work (the fallbacks stay).
- [ ] A game in front: the letters do nothing (Win+D does not minimize the game); after the game they work again.
- [ ] Restart Explorer from Task Manager: about 2 s later the letters work again (log line once).
- [ ] Quit Aroot: the letters do nothing (expected, documented); start Aroot: they work again.
- [ ] Idle CPU 0.000 s / 10 s with the switch on.
4. Turn off: `aroot --takeover off`. Expect the alert again; `reg query` shows the value as in step 1 (or not
   found); the backup file is gone; config.ini `takeover=false`; the letters do nothing until the sign-out.
5. Sign out and in: everything as in step 1 (Win+S opens Windows Search, Win+D peeks, Win+A Quick Settings).
- [ ] Parts (Win+A / Win+N, 2026-12-13, unit-tested only). With `takeover_quick_settings=true` and, for Win+N,
  `takeover_notification_center=true` and `notify_takeover=false`: `aroot --takeover on` (or Reload with the switch
  already on). `reg query "HKCU\Software\Policies\Microsoft\Windows\Explorer"` shows `DisableControlCenter` (and
  `DisableNotificationCenter`) = 1; `aroot --takeover status | Out-String` lists each part *written, pending sign-out*.
  Sign out and in: status says *live*; the log has `Aroot answers … Win+A, Win+N`.
  - [ ] Win+A: Aroot's Control Center; Windows' Quick Settings flyout does not open (also not from the clock area).
  - [ ] Win+N: Aroot's Notification Center; Windows' notification/calendar flyout does not open.
  - [ ] With `notify_takeover=true`: the log says the Notification Center part stays off, `DisableNotificationCenter`
    is gone (or as before) and a test toast from another app (e.g. a browser notification) still arrives as an
    Aroot banner and in Aroot's Notification Center.
  - [ ] `aroot --takeover off`: both values gone (or as before), the policy key gone when Aroot made it; after a
    sign-out Win+A / Win+N open Windows' flyouts again.
- [ ] Lone Win key (separately, `win_key_spotlight=true`, Reload): log line, Win alone opens Spotlight on release;
  note whether Start opens too (decides the flag's future, [[One Aroot]]); Win+<letter> combinations don't open
  Spotlight.

## App switcher (2026-12-13, built and rendered, not yet seen on screen)
- [ ] Settings › General › App switcher says what the shortcut does (here: "Alt+Tab is in use by Windows: Alt+\`
  instead"); the log has one line about it; Off frees the chord and Alt+\` reaches the front app again.
- [ ] Hold Alt, tap \`: after ≈120 ms a glass panel in the middle of the display under the pointer, every running app
  once (the Dock's grouping), the front app first, the previous one selected with its name under it.
- [ ] A quick Alt+\` tap switches to the previous app without the panel showing; two quick taps switch back.
- [ ] While held: \` / Shift+\` / ← → / Home / End move; Esc cancels (the app that was in front keeps the focus);
  Return or a click picks; the pointer over an icon selects it (only after it moves).
- [ ] Letting go of Alt on a minimized app brings it back (genie); on an app with several windows they all come
  forward, the last active on top (like a Dock click).
- [ ] Q quits the selected app (its icon leaves the row, a save prompt is the app's own), H hides it (faded icon,
  Window › Show All brings it back); the panel stays open for both.
- [ ] 14+ apps: icons shrink to fit the display width; light and dark wallpaper; transparency effects off (solid
  glass); Reduce Motion: no fade; a contrast theme: accent highlight with a border.
- [ ] Alt+Tab while the panel is open (Alt+\` trigger): Windows' switcher opens and Aroot's closes without
  switching (no stuck panel).
- [ ] Game mode: the chord does nothing (Windows' own Alt+\` behaviour), an open panel closes at the game's start,
  and the chord works again after it; a listed game never shows in the row.
- [ ] Idle CPU 0.000 s / 10 s after using the switcher (the icon workers sleep, no timer once closed).
- [ ] Shell mode (when built): Alt+Tab registers with "auto" (log line "Alt+Tab opens the app switcher (Aroot is
  the shell)"), Tab moves, the key above Tab cycles the selected app's windows.

## Pass of 2026-12-13: own fullscreen detection, notifications (built and tested, not yet seen on screen)
- [ ] Own fullscreen detection: a browser in F11, a borderless game started windowed then switched to borderless
  fullscreen: game mode / fullscreen app as before, without waiting for a focus change. A maximized window with a
  title bar, a snapped window and a frameless maximized app (Discord, Obsidian) never count.
- [ ] Game fullscreen on monitor 2, click Aroot's dock or the desktop on monitor 1: stays hidden; click an ordinary
  window on monitor 1: back (as before). Game closed while in the background: Aroot comes back.
- [ ] Monitor plugged in or out and a scale change while a game runs: game mode stays right (checked 0.5 s after).
- [ ] `aroot --notify "Build done" "All 131 tests passed" --app make`: a banner slides in at the top right under the
  bar (light and dark wallpaper), leaves after 5 s; pointer on it keeps it; the close button on hover clears it; a
  swipe right sends it away but it is still in the Notification Center; three more at once stack, newest on top.
- [ ] Reduce Motion on: banners and the Notification Center fade instead of sliding.
- [ ] Banners never take the focus (typing in an editor goes on while one comes in and when it is clicked).
- [ ] `aroot --panel notifications`: slides in from the right edge; Clear for one app and Clear All; Esc closes;
  arrows move the focus; the Calendar panel's *Notifications…* row opens it; companion mode shows *Windows
  Notifications…* at the bottom.
- [ ] Game mode: `aroot --notify x` while a game runs shows nothing (no window in Spy++/Window Detective, no timer);
  after the game it is in the Notification Center. Focus on: no banner, listed.
- [ ] Tray balloons (Settings › General › *Show tray notifications as banners* on, tray host running): an app's
  balloon appears once as an Aroot banner (Explorer shows no toast for it); a click opens the app's window
  (`NIN_BALLOONUSERCLICK`); the close button sends `NIN_BALLOONTIMEOUT`; an app taking its balloon back removes it.
- [ ] A date in the vault that is today: one banner at the first start of the day, none after a restart that day.
- [ ] Idle CPU still 0.000 s / 10 s with no banner on screen.

## System Settings (2026-12-13, built and rendered, not yet seen on screen)
Renders: `aroot --settings-render all` and `--settings-render all --dark` (every pane light + dark, sample values).
- [ ] Opens from the logo menu (System Settings…), the Dock menu (Desktop & Dock), the tray overflow (Control Center)
      and from any `ms-settings:` link in Aroot (Control Center tiles, the About window) on the matching pane.
- [ ] Sidebar: hover, selection, wheel scrolls the sidebar under the pointer and the content elsewhere; the selected
      pane scrolls into view; Trackpad only on a PC with a touchpad.
- [ ] Search: typing filters the sidebar to panes with matching rows, marks the rows, Return/↓ jumps to the first
      hit; Esc clears, then closes.
- [ ] Back button and Backspace return to the previous pane; ↑/↓ step through the sidebar; About / Storage / Login Items / Date & Time come back to
      General.
- [ ] Every Aroot setting still works where it moved (Desktop & Dock, Menu Bar, Control Center, Widgets, Appearance,
      Accessibility, Games, General › Aroot) and is written to `config.ini` once (sliders on release).
- [ ] Windows values: Wi‑Fi (radio, join with password, Details, Disconnect, Forget), Bluetooth (radio, connect an
      audio device), Sound (volume, mute, output), Displays (brightness, Night Shift, HDR, Use as), Battery (energy
      mode), Keyboard (repeat rate/delay), Mouse (speed, scrolling, primary button), Lock Screen (screen saver),
      Accessibility (animation effects): each matches Windows Settings afterwards.
- [ ] ↗ rows open the Windows page (not Aroot again); Windows Security opens `windowsdefender:`.
- [ ] Read-only lists: Login Items, Notifications apps, Privacy & Security health, Storage, Network adapters.
- [ ] Idle: 0% CPU with the window open and untouched; watchers stop when it closes (and keep running while the
      Control Center panel still needs them).
- [ ] Game mode closes System Settings.
- [ ] General › Windows Integration: "Take over Windows shortcuts" runs the takeover (sign-out alert); "Show all
      notifications in Aroot" runs the notification takeover (UAC + consent prompts).

## System Settings padlock, VPN, Users & Groups (2026-12-13, built, unit-tested and rendered, not yet run live)
Each padlock step shows one UAC prompt; try Cancel once per kind (the row says “Not changed…”, nothing changes).
- [ ] Network › adapter › DNS servers: Manual → type `1.1.1.1, 8.8.8.8` → Apply → UAC → the row shows them and
      `Get-DnsClientServerAddress` agrees; a bad entry (`1.1.1`) keeps the field open with a note; Automatic → back
      to the router's DNS. IPv6 address in the list sets the IPv6 servers.
- [ ] Date & Time: “Set time and date automatically” off/on (W32Time `Type` NoSync/NTP, `w32tm /query /configuration`);
      Sync Now (spinner “Syncing…”, `w32tm /query /status` shows a new last sync); “Set time zone automatically”
      off/on (`tzautoupdate` Start 4/3).
- [ ] Privacy & Security › This PC: Camera / Microphone / Location off → Windows Settings shows the device-wide
      switch off and an app can't use it; on again.
- [ ] Mouse › Natural scrolling (only with a HID mouse): on → replug the mouse → the wheel is reversed; off again.
- [ ] General › Install Updates: spinner “Installing…” for as long as it takes, then “N updates installed” (or
      “No updates to install”, “· Restart to finish”); the ↗ Software Update row still opens Windows Update.
- [ ] While one padlock action runs, the other padlock controls are greyed; closing the window meanwhile is fine
      (the helper finishes on its own).
- [ ] `aroot.log` has one `admin: …` line per run (verb, exit) and `refused` for a hand-typed bad argument.
- [ ] VPN (sidebar under Network): with no configuration the empty state + “Add VPN Configuration…” ↗; with one,
      Connect (saved credentials) → “Connecting…” → Connected; Disconnect; a connect/disconnect from Windows' own
      flyout updates the pane while it is open (and nothing is watched once it is closed: 0% CPU).
- [ ] Users & Groups: the signed-in user's name and Admin/Standard, other enabled local users with their role;
      “Picture and account info”, “Change Password…”, “Add User…” open Windows' pages.

## Notification takeover ([[Notification Takeover]], built and unit-tested, not yet run live)
Unit-tested: the identity manifest, package writing + signing without the SDK, `ShowBanner` backup/restore on
`HKCU\Software\Aroot-test` (deleted after), the helper's message format, the config key. Checked by hand on
this PC: both exes start without the package (`--identity status`, `aroot-notify --status`), the helper without
identity says so and exits; the package and signature are well-formed (Windows rejected only the trust with the
certificate in the user's store, 0x800B0109). Live steps (they show UAC and consent prompts, so they are Arfa's):
- [ ] `scripts\install.ps1`, then `aroot --notify-takeover on` (Aroot running): one UAC prompt (certificate into
  Local Machine › Trusted People), then Windows' "let Aroot access your notifications" prompt → Allow. Log:
  `notification takeover on: registered Aroot_…; access allowed; Windows' banners off for N app(s)` and
  `notification helper: listening`. `aroot --notify-takeover status`: `helper_identity=Aroot_…`, `helper_access=allowed`.
- [ ] Task Manager › Details: `aroot-notify.exe` shows the package name column `Aroot_…`; **aroot.exe does not**; an
  app started from the Dock (Notepad) and a game from the Dock show no package either.
- [ ] Test toast from PowerShell (Windows PowerShell 5.1):
  `[Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime] > $null;`
  `$x=[Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent(1); $x.GetElementsByTagName('text')[0].AppendChild($x.CreateTextNode('Hello from a toast')) > $null;`
  `[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe').Show([Windows.UI.Notifications.ToastNotification]::new($x))`
  → an Aroot banner (PowerShell's icon, the text), no Windows banner from the second toast on (the first toast of an
  app Windows did not list yet still shows Windows' banner once); it is in Aroot's Notification Center and in
  Windows' (Win+N).
- [ ] A real app's toast (Discord, Outlook, Store): title + body right, its icon, light and dark wallpaper.
- [ ] Click the banner: the app opens (as from Start); the toast is gone from Windows' center too. Close button /
  Clear / Clear All in Aroot's center: gone from Windows' center. Clearing it in Windows' center: gone from ours.
- [ ] Game mode (a listed game in front): a toast shows nothing on screen (no Aroot banner, no Windows banner); after
  the game it is in Aroot's Notification Center. Focus on: no banner, listed.
- [ ] Idle CPU: aroot.exe and aroot-notify.exe 0.000 s / 10 s with no toast coming in.
- [ ] Quit Aroot: aroot-notify.exe ends within a second. Start Aroot: it starts again (switch on).
- [ ] If the helper logs `error: NotificationChanged …`: the event is not delivered to desktop processes on this
  build; write it down here (there is no polling fallback by design).
- [ ] `aroot --notify-takeover off`: every app's Windows banner back (Settings › System › Notifications › an app ›
  *Show notification banners* as before), `notify-backup.json` gone, the helper stopped.
- [ ] `scripts\uninstall.ps1`: banners restored, `aroot --identity status` → `registered=no`, one UAC prompt takes
  the certificate out (`certmgr.msc` for the machine: no "Aroot package identity (this PC)" in Trusted People),
  `%APPDATA%\aroot\identity` gone.


## Optimize Windows ([[Windows Tuning]], built and unit-tested, not yet run live)
Unit tests cover the backup round trip on `HKCU\Software\Aroot-test` (present value, missing value, created key),
the id validator, the backup text and the catalog (no value in two tweaks, hive matches scope, nothing near games).
- [ ] `aroot --tune list` / `status` on this PC: states match what Windows Settings shows.
- [ ] Performance pane: switch `tips` on → `tune-backup.json` has its 12 values (`none` for missing ones); off →
      `reg query` shows them exactly as before, the backup file gone.
- [ ] Machine switch (`widgets`): one UAC prompt, the pane greys out, comes back On; sign out → Widgets board gone.
      Switch off → UAC, `AllowNewsAndInterests` gone and the empty `Dsh` key removed.
- [ ] Cancel the UAC prompt: nothing written, the pane comes back unchanged.
- [ ] Insider PC: `telemetry`/`diagtrack` rows greyed with the Insider note; `--tune apply telemetry` refused.
- [ ] Restore Windows Defaults with user + machine tweaks on: user ones at once, then one UAC for the rest.
- [ ] `scripts\uninstall.ps1` with a machine tweak saved: one extra UAC, backup gone (or warned and kept).
- [ ] `gamedvr` on, then a listed game: no change in game behaviour; Game Bar capture says it is off.
- [ ] Login Items: switch a HKCU item off → Task Manager › Startup apps shows it Disabled; on again → Enabled.
- [ ] Idle CPU stays 0% with the Performance pane closed (nothing polls).

## Native title bars ([[Native Title Bars]], built and unit-tested, not yet run live)
Unit tests (temp copies only) cover JSONC insert / replace / remove round trips (comments, trailing commas, CRLF,
one-line files), `user.js` lines, `profiles.ini`, the backup text, and apply → restore with the value present and
missing, a running app left saved, Firefox's `prefs.js` copy put back and a created `user.js` removed.
- [ ] `aroot --app-titlebars list` on this PC: installed apps match, `(running)` while Terminal is open.
- [ ] Appearance pane with Terminal open: its row says `Quit Terminal first`; switching does nothing. Quit, click
      again → on; `settings.json` diff is one added line; next launch has the system title bar and Aroot's lights
      + macOS title bar over it.
- [ ] Switch off → `settings.json` byte-identical to before (`fc /b` against a copy), backup file gone.
- [ ] VS Code / Firefox (where installed): same; Firefox restore also leaves `prefs.js` without the pref.
- [ ] `scripts\uninstall.ps1` with one applied and the app open: warning, backup kept; closed: restored.
- [ ] Idle CPU stays 0% with the Appearance pane open (nothing polls).

## Desktop in companion mode, widgets on the main display (2026-12-13, built, rendered and unit-tested, not yet seen live)
- [ ] Start with the old config.ini (`widget=clock,1,0,0`, `widget=calendar,1,1,0`, `widget=batteries,1,0,1,medium`):
  the widgets come up on the main (primary) display in the same cells; config.ini now has `widgets_display=main`
  and `widget=…,0,…` lines; restarting does not move them again.
- [ ] Settings > Desktop & Dock > Show widgets on: All Displays → a widget can be dragged to the laptop panel;
  Display N → all widgets on that display; unplug it → they are on the main display; Main Display → back.
- [ ] Desktop icons (`desktop_icons=true`, Explorer's `HideIcons=1`): the Desktop + Public Desktop items show on
  the main display under the widgets, over Windows' wallpaper (no visible tint or seam, last row included).
- [ ] Click an icon / rubber-band / double-click opens / drag moves (desktop.txt) / right-click → Aroot's menu
  (Rename, New Folder, Get Info, Move to Trash); rename field shows over the icon and takes typing.
- [ ] Nothing covers apps: open, maximize, snap windows; the desktop stays under all of them and under the widgets;
  starting Aroot does not take focus from the front app.
- [ ] Win+D: icons and widgets over the raised desktop; Win+D again or clicking an app → back under the windows.
- [ ] A fullscreen game / video: the desktop windows hide with the widgets (game mode) and come back after.
- [ ] Settings > Show desktop icons off: no `arootDesktop` window (Spy++), right-click on the desktop is
  Explorer's again; on again → icons back.
- [ ] Idle CPU 0% with the desktop shown (nothing polls; only clicks, folder changes and Show Desktop redraw).
## Traffic lights (ADR-024)
- [ ] `aroot --traffic-test`: `%APPDATA%\aroot\shots\traffic-{native,selfdrawn}-{active,inactive,hover,dark,
      inactive-dark}.png` (title bar strip) and `…-zoom.png` (the top-right corner ×4), plus
      `traffic-synth-{100,125,150,200}-{round,round-hover,maximised}.png` (a hand-drawn Windows 11 corner with the
      patch, every scale). Look at them: the patch can't be told from the title bar (no seam, no colour step; the
      gradient bar continues through it), the window's 1 px border and its rounded corner still show around it,
      nothing of Windows' buttons (white glyphs in the test windows) peeks out, the lights 12 pt from the right edge,
      centred on the buttons' line, grey when inactive (dark grey on a dark bar), glyphs × − ⤢ on hover, square when
      maximised. `traffic-test.txt` ends `ALL PASS` (seam ≤ 3 per channel, zoom light 12 pt in, buttons covered,
      owned, own thread, never activated, an older tint put back, follows a move at once without hiding,
      suspended hides all, the thread ends with its window). Our own off-screen windows only.
      Translucent stand-in (grainy gradient title bar drifting in colour, acrylic backdrop set on it):
      `traffic-glass-{a,b,c}.png` + `…-zoom.png`: the patch carries the grain and the colours on (row mean ≤ 3,
      grain ≥ half the strip's), follows a change reported as capture dirty rect, ≤ 15 Hz in a burst with the last
      change shown; only that plate is watched. With two monitors of different scale: `traffic-glass-dpi-{a,b,back}`
      (off-screen spots nearest each monitor): shown, buttons covered, zoom light 12 pt in at each scale.
      **Motion test on the real screen** (skip with `--no-screen`): our own self-drawn window (always on top, never
      activated) is moved 16 px per composition across the boundary of two monitors of different scale and back,
      three times, child plate and owned plate, with and without a move loop; each frame captured. Lines
      `child set|drag`, `owned set|drag`: blink frames 0, colour flashes 0, frames with Windows' glyphs showing 0,
      child light error max ≤ 2 px (measured 0.0), at rest ≤ 1.5 px. `traffic-motion.csv` (per frame),
      `traffic-motion-{child,owned}-rest-*.png`, `…-{set,drag}-{worst,end}.png`. The self-drawn test window's plate
      is a **child** (line `selfdrawn: the plate is a child of its window`), the native one's owned.
- [ ] Terminal's tab row: with traffic lights on, its `settings.json` has `"useAcrylicInTabRow": false` (an opaque tab
      row; the patch matches it exactly over a moving wallpaper); switch traffic lights off → the old value back
      (or the key gone if it wasn't there); `apptitle-backup.json` holds `terminal-tabrow` only while on.
- [ ] Live: Windows Terminal (acrylic) over an animated Wallpaper Engine wallpaper with Liquid Glass on: the patch
      shows the same grain and colour as the title bar left of it and changes with the wallpaper (no block); with
      glass off it catches up on activation / move end. CPU with Terminal in front and the wallpaper still: 0%.
- [ ] Live (ask Arfa first): Notepad / regedit / a Control Panel applet (native caption) and Chrome / Edge /
      Discord / VS Code / Terminal / Explorer / Settings (self-drawn): lights at the top right where Windows'
      buttons were, the app's own title as it draws it; patch colour = the title bar's, active and inactive
      (activate / deactivate: it follows within ~130 ms), light and dark, after switching Windows' theme / accent.
      Hover anywhere over the lights shows the glyphs; × closes, − minimizes (genie), ⤢ zooms ↔ restores.
      Drag or click on the patch beside the lights: the window moves / zooms / shows its system menu.
- [ ] Drag a window by its title bar, resize it from every edge: the lights stay on it the whole time (no fade, no
      Windows button showing, no colour flash; Terminal / Chrome / VS Code (child plates): glued to the window, no
      trailing at all; native captions: at most one frame of trailing). Drag fast back and forth between the two
      monitors: the lights end in place every time (`AROOT_DEBUG=1`: `traffic: … plate child` / `owned` per window;
      a child that is covered turns `owned from now on`). Maximize ↔ restore, Win+arrow snap, snap layouts,
      minimize ↔ restore: away only during the animation, then in place; maximised / snapped: square corner;
      floating: rounded like the window (8 pt; 4 pt for "round small" windows).
- [ ] A window over the corner of another: the covered window's patch stays under it (owned window, z right).
      A window covering the spot left of another's buttons: that patch keeps its last colour.
- [ ] Move a window to the other monitor (different dpi), by dragging and by Win+Shift+arrow, both ways (laptop
      panel ↔ AOC), native and self-drawn (Terminal, Chrome): the lights never go away and Windows' buttons never
      show, mid-drag included; re-sized, still 12 pt in, colour read again.
- [ ] Click a menu of Aroot's menu bar while a window has lights: they turn grey; back to the app: coloured.
- [ ] Mission Control, `--ui-hide`, a full-screen video (F11): no lights. A listed game: never any lights, nothing
      sent to it (log); game mode hides them before anything else.
- [ ] Settings > Appearance > Windows: switch "Show window buttons as traffic lights" off → gone at once (Windows'
      own buttons back); on → back. `traffic_lights_selfdrawn=false` → self-drawn apps keep their own buttons.
- [ ] After an older Aroot crashed with tinted captions: `aroot --restore-shell` (or a plate starting on that
      window) puts the colours back.
- [ ] Idle CPU stays 0% with lights shown (nothing polls; `AROOT_MSGSTATS=1` shows no traffic wakeups at rest).

## macOS 27 reference pass, other surfaces (2026-12-13)
- [ ] `aroot --notify` three times quickly: each banner springs in from the right edge, passes its place by about
  an eighth of the way and settles in ≈ 400 ms with one small rebound; stacked 6.5 DIP apart. Reduce Motion: a fade.
- [ ] Notification Center: pointer on a card shows a small × on its top-left corner; it clears that one
  notification (a toast leaves Windows' center too); a click elsewhere on the card still opens it.
- [ ] Battery menu: 318 DIP wide, nothing cut off (long "Plugged in, not charging" line, Power Mode segment).
- [ ] Drag a desktop widget (Liquid Glass on): the wallpaper under its rim bends while it follows the pointer; the
  other widgets under it show through (opacity 0.75) but don't bend. Liquid Glass off: DWM's glass, as before.

## Desktop widgets as Liquid Glass (2026-12-13, built and rendered with `--desk-liquid`, not yet seen live)
- [ ] Every style (Default / Dark / Clear / Tinted, small and medium) over a light, a dark and a photo wallpaper:
  clear glass with the wallpaper bent at the rounded rim and a bevel light; content legible; Tinted takes the
  wallpaper's hue; dimmed (an app in front) as before.
- [ ] Still wallpaper, nothing moving: `AROOT_DEBUG=1` liquid stats 0 renders; idle CPU 0.000 s / 10 s.
- [ ] A maximised app over the widgets (dock hidden or on another monitor): liquid stats 0 frames (capture given
  back); restore / move the window away → the widgets render at once (no stale or blank glass).
- [ ] A video playing in a window over a widget: no widget renders while covered; partly covered: last picture kept.
- [ ] Game mode / full screen: widgets hidden, renderer off; back after.

## Idle CPU hunts (tools)
- `AROOT_MSGSTATS=1`: every 10 s the log lists the messages the UI thread woke for at rest (window class, message,
  timer id) and the WinEvent callback counts. `AROOT_DEBUG=1` adds `liquid stats` (capture frames, renders, last
  dirty rect). `AROOT_PROF=1` times animation frames.
- Measure idle only with nothing moving on screen: a busy terminal or a video makes DWM report changes, and the
  glass samples them (2026-12-13: Windows Terminal with a running spinner → full-screen dirty rects at ~23 fps →
  ~0.4 s CPU / 10 s, the same on the v1.0 build and today's).
- [ ] Full-screen dirty fingerprint: with that spinner running (and nothing moving under the glass), the
  `liquid stats` line shows `N full-screen dirty` close to the frame count, `renders` near 0 and the rest as
  `unchanged skipped`; within ~2 s the frame count drops to the slow rate (~20 frames / 5 s) and aroot's CPU is well
  under 0.1 s / 10 s. Then drag a window, or scroll a page, under the dock or menu bar: the glass follows it
  (first change within one slow frame, ≤ 250 ms, then every frame at full rate; `renders` rises again), and the slow rate returns ~1.5 s after it stops.

## Glass at rest (ADR-012, 2026-12-23), `AROOT_DEBUG=1`
- [ ] Live wallpaper, nothing touched: "liquid stats" says `x2` from 10 s on; a mouse move brings `x1` back within a second.
- [ ] After 5 minutes: "nobody there, picture held", no more stats lines, CPU near 0. The mouse: moving again at once. Only typing:
  within a minute. A window that comes to the front by itself: moving again for a moment, then held.
- [ ] Widgets on a display without the Dock: half the rate of those beside the Dock.
- [ ] A caret or spinner behind the Dock shows in the glass; when it stops, "renders" stops too.
- [ ] Transparency effects off: "liquid glass: off", screenshots show the Dock. On again: glass is back everywhere.
- [ ] End a game: no "lens: baked" line before "liquid glass: on".
- [ ] No other glass on the display for over 10 s, then a menu or the hidden Dock: no visible flash of empty glass.
- [ ] Drag a window along the menu bar and over the Dock: the bar's fill and the smart Dock follow as before.

## The Dock moves between displays (`dock_display=follow`, ADR-036)
- [ ] Rest on the other display's bottom edge: the Dock slides out here and up there, sharp from its first frame, and stays.
- [ ] A scroll bar or button at the bottom of a maximized window there can be used without calling the Dock.
- [ ] A fullscreen video there while working here: the Dock comes when called and goes again once the pointer left.
- [ ] Unplug the display it is on: it is on the main one; plug it in again: it goes back. Restart Aroot: the same display.
- [ ] Minimize on the 165 Hz display with the Dock there: the genie as smooth as the Dock (`AROOT_PROF=1`).
- [ ] After a day over a live wallpaper: threads (about 40) and handles (about 1000) in Task Manager have not grown.

## Dock on its own display (`dock_display`, ADR-036)
- [ ] Laptop chosen, monitor is the main display: the Dock never comes up on the monitor, also not from its bottom edge.
- [ ] Unplug the monitor and plug it in again: the Dock stays on the laptop, the menu bar goes back to the monitor.
- [ ] Full screen (F11) on the laptop: the Dock goes, resting on the bottom edge brings it; still away while working on the
  monitor. Full screen on the monitor: the Dock on the laptop stays.
- [ ] A game on the laptop: menu bar and Dock on the monitor while it runs, the Dock back on the laptop after.
- [ ] Laptop unused for `screen_off_min`: black without a Dock; the pointer brings both back.
- [ ] Minimize a window on the monitor: the genie goes to the Dock on the laptop. `AROOT_PROF=1`: about 165 fps while only
  the Dock moves, the monitor's rate for menus.

## Play games on a chosen display (`game_display`, ADR-051)
- [ ] Silver Palace with the AOC chosen: after it jumps to the laptop, the laptop goes dark and the game is on the AOC, sharp
  and at the AOC's resolution; sound and mouse work.
- [ ] Quit the game: the laptop is back within a few seconds, the menu bar, Dock and windows where they were.
- [ ] Win+P > Extend while playing: the laptop stays on (the game may go back to it).
- [ ] Alt+Tab to another app and back while the laptop is dark: nothing changes.
- [ ] Sleep and wake, and unplug the AOC, while the laptop is dark.
- [ ] End Aroot in Task Manager while the laptop is dark: the guard turns it on again.
