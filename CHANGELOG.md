# Changelog

What changed in each release of Aroot, for the people who use it. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the version numbers follow
[Semantic Versioning](https://semver.org/).

The release workflow uses the section of a version as the notes of its release, so a new version needs its
section here before its tag is pushed.

## [Unreleased]

### Added
- **Play games on** in System Settings > Games, and in the Dock menu of a game: choose the display you play on. A game that
  opens on another display, or jumps there later, moves over, and the other displays stay off until you quit it. The game
  itself is never touched.
- **The Dock moves between displays and stays**, as on macOS: rest the pointer on a display's bottom edge and it comes
  over, until you call it to another one. It remembers the display after a restart.
- **Show the Dock on** in Settings ▸ Desktop & Dock: the display in use (above), the main display only, or one display
  of your choice, apart from the menu bar.
- Calling the Dock to another display is one motion: the old Dock slides down while the new one comes up. With Reduce
  Motion they cross-fade.
- Drag files to the bottom edge of another display and hold them there: the Dock comes to them.
- Dock icons follow app updates and changed shortcuts without a restart.
- Menus, folder stacks and window previews pour out of the Dock's glass like a drop and flow back into it (Liquid
  Glass; Settings > Desktop & Dock > Pour menus out of the Dock).
- Coloured glass edge, off by default: the rim of the glass splits light like a prism (Liquid Glass; Settings >
  Appearance).
- Experiment, off by default: `dock_compositor=true` lets Windows' compositor move the Dock's icons (needs Liquid
  Glass).
- A live capsule in the menu bar while something runs: a timer with a ring that empties, the music that plays with its
  artwork, or headphones that just connected with their battery. Click it for the controls.
- Timers: right-click the clock, type "timer 10 min" in Spotlight, or run `aroot --timer 10m`. A running timer
  survives a restart and ends with a banner and a chime.
- Window previews show an app's own buttons (previous, play, next, mute) under its window. Part of "Show badges and
  progress".
- System Settings > Control Center > Live Activities: turn the capsule, or only its music, off.
- Now Playing opens as its own view in the Control Center: large artwork, the position in the track that you can drag,
  big buttons, and a list of players to choose from.
- Control Center > Sound shows a volume slider and mute for each app that has sound.
- Mute Microphone: one switch for the microphones used for recording and for calls, with their real state.
- Edit Controls: arrange, resize, add and remove the Control Center's modules. New ones to add: Night Shift, Mute
  Microphone, HDR and Screenshot.
- Notification Center: an app's notifications are a stack. Click it to fan it out, Show Less to close it, or clear the
  whole stack.
- Rest the pointer on a banner for Open, Mute 1 Hour and Dismiss. The same actions are on a card in the Notification
  Center (right-click or the menu key).
- Mute an app for one hour: no banners, its notifications are still listed. Muted apps are shown in the Notification
  Center with Unmute.
- Notification Center by keyboard: arrows go from card to card and open or close a stack, Delete clears, Home, End and
  the Page keys scroll.
- Mission Control opens on every display at once, each with its own windows and the desktop strip. Mouse, Tab, arrow
  keys and Esc work across all of them.
- App Exposé: Show All Windows in a Dock icon's menu shows every window of that app side by side, the minimized ones
  in a row below. In Mission Control, Ctrl+Down does it for the selected window's app and Ctrl+Up goes back.
- Drag a window in Mission Control onto another display to move it there.
- Quick Capture is now a glass field like Spotlight: pick the note with Tab, write several lines with Shift+Return,
  and see a check mark when it is saved.
- A prefix typed in Quick Capture lights up in its note's colour and switches the target as you type.
- Quick Capture says why a note could not be saved and gives you the text back.
- A welcome window for new users: four short steps for the look, the Dock, the menu bar and permissions, each
  previewed live and easy to skip. Open it again from System Settings > General, or by holding Alt in the logo menu.
- Rest the pointer on Dock size, magnification, Liquid Glass or icon style in System Settings to see it on your Dock
  before you choose.
- System Settings can be made taller or shorter by dragging its top or bottom edge.
- Animations follow the refresh rate of the display they are on, on every display.
- On battery, or after a minute without input, the glass follows a live wallpaper at half the rate.
- Settings shows your displays by name (Built-in Display, or the monitor's model) instead of Display 1 and Display 2.
- The log notes when Aroot's own threads, handles or graphics objects have grown, to help find leaks.
- Aroot knows when the PC is locked: live glass, new animations and game stats pause until you are back.
- Over Remote Desktop Aroot uses lighter glass and no motion.
- The log says once per game what was taken for a game and why.

### Changed
- **Liquid Glass looks like macOS 27's.** The picture behind it folds back on itself along the edge as in thick glass, colours
  behind it stay strong instead of turning grey, and the light runs along the top and bottom edge in the colour of what
  is there. It bends the same at every corner radius, so menus have it too.
- Control Center has no panel behind it any more: every control is a piece of glass of its own over a slightly dimmed screen.
- A Dock on the fastest display runs its menus, previews and genie at that display's refresh rate.
- The strip that calls the Dock is one row of pixels: scroll bars and buttons at the bottom of a window stay yours.
- Folders in the Dock open their list right away, also on slow drives; the icons fill in.
- The Recycle Bin icon changes when Windows reports a change instead of being checked on every window change.
- The Dock draws less: nothing when nothing changed, badges only once, and a much smaller picture while it is hidden.
- Dock animations start one frame earlier.
- With that on, a window preview flows back into the Dock when it closes instead of vanishing at once, and a Dock that
  hides itself waits for it.
- Sharper icons in the Dock, the app switcher and Spotlight: each is scaled once from its largest picture to the exact
  size it is shown at.
- Round icons such as Discord sit on the same tile as other icons.
- The app switcher gives back the memory of icons it no longer shows when it closes, and all of it when a game starts.
- A right click on the menu bar's clock opens a timer menu.
- Clicking the artwork in the Control Center opens the Now Playing view; "Open <player>" there brings the player to
  the front.
- Games with sound are named in the Sound view, but Aroot never reads or changes their volume.
- The Notification Center scrolls, and its cards move smoothly when something comes in or is cleared.
- Banners leave when the Notification Center opens, and none appear over it.
- Show All Windows opens App Exposé instead of the preview card.
- Moving the selection in Mission Control redraws only what changed.
- Quick Capture adds only the new lines to a note. The rest of the file, its encoding and its line ends stay
  untouched.
- Pressing the Quick Capture shortcut again closes it. Your draft is kept.
- Choosing a minimized window in Spotlight brings it back with the genie effect.
- System Settings opens on the display you are using and keeps its place when dragged to a display with another scale.
- Turning on "Show all notifications in Aroot" shows that it is waiting for Windows, and says why if it fails.
- Animation steps follow whole screen refreshes, so motion stays even when a frame wakes up late.
- Glass turning light or dark now fades in step with all other animations.
- Switching apps or moving a window only speeds up the glass on that window's display.
- The Dock and widgets remember a display itself, not its Windows number. They should find it again after a driver
  update or on another port, and return when it is plugged in again. Old settings are converted by themselves.
- After sleep or an HDR change with the same displays, open menus stay open and nothing moves.
- Waking or unlocking the PC lights every display; the count for unused displays starts over.
- Using the Dock on a display counts as using that display.

### Fixed
- Liquid Glass left a thread and about 15 handles behind each time it changed its rate over a moving wallpaper. After
  some hours Windows could run out of memory for the glass.
- The Dock stayed on top of a fullscreen video on another display while you worked elsewhere.
- With magnification off, the names above the icons did not appear or did not go away.
- A hidden Dock could come back magnified with no pointer on it.
- The genie flew over an app in full screen on the Dock's display.
- Keyboard focus in the Dock (Ctrl+Alt+F3) keeps it up.
- Moving diagonally from a Dock icon to its window preview no longer switches to the neighbour's preview.
- Minimized windows now land on the magnified icon under the pointer instead of beside it.
- Icons that could not be loaded at sign-in (a drive that was not ready) are tried again.
- The highlighted Dock icon no longer jumps when apps open or close under the pointer.
- Dragging files over the Dock no longer redraws it on every mouse event.
- Dock icons at rest were slightly soft because they were scaled by about one percent.
- Apps with only a small icon showed it tiny inside a thin frame at large sizes.
- A video in the browser no longer replaces the music that is still playing in Now Playing, and the buttons keep
  controlling the player that is shown.
- The Play/Pause button corrects itself when a player ignores the command.
- Notifications beyond an app's newest three, or below the edge of the screen, could not be reached.
- A click could open the wrong notification if a new one arrived at the same moment.
- Times like "5m ago" stood still while the Notification Center was open.
- Clear All could hang for many seconds when the notification helper did not answer.
- Esc in Mission Control after switching desktops no longer jumps back to the desktop you came from.
- Pressing Return, Tab or a shortcut quickly in Spotlight no longer acts on the results of the previous search.
- Opening files, terminals and administrator prompts from Spotlight no longer freezes the Dock and the menu bar.
- Reopening Spotlight right after closing an answer no longer leaves it deaf to typing.
- Quick Capture no longer closes while you are typing the next note.
- The Quick Capture shortcut is given back while a game is in front, also when the menu bar stays on another display.
- The "Open Aroot at login" switch now moves when you click it.
- System Settings no longer takes its height from the main display when it is on another one.
- Clicking the notification switch twice while it was turning on could leave it in the wrong state.
- Keyboard focus in System Settings stays on the same item when a list such as Wi-Fi changes order.
- An animation that started just as another one ended could fail to run.
- A clock or badge changing under the glass no longer restarts screen capture each time.
- The Dock, menus and animations no longer wait for Explorer to reserve screen space, for example when a display is
  plugged in.
- A second display change, a theme change or a sign-out that arrives while Aroot is busy is no longer lost.
- An Explorer restart right after Aroot refreshed the tray icons is no longer missed, so windows keep stopping at the
  menu bar.
- Win+D shows the desktop again if you opened or brought back a window in between.
- Close and Quit now also reach apps that run as administrator, and Show All brings them back. Zoom is dimmed where
  Windows does not allow it.
- Aroot ends completely when an installer closes it.
- A full-screen report from one display no longer cancels the one from another.
- Log lines written at the same moment no longer run into each other.
- Locking the PC or waking it from sleep no longer moves the menu bar and Dock or starts game mode.
- When a game closes, hides or is minimized behind another window, the menu bar and Dock come back at once instead of
  at the next click.
- A second display no longer goes black right after a game, after sleep or right after turning the setting on.
- A game on another virtual desktop is recognised again when you switch back to it.
- A full-screen snip or Alt+Tab is no longer taken for a game that hides the menu bar and the Dock.
- Windows' own notification banners come back when Aroot can't show any (notification access taken away, the helper
  missing, config.ini reset); System Settings says why. A notification is no longer lost while Aroot is busy.
- Edits made by hand in config.ini are no longer overwritten before "Reload Aroot", and it applies all of them at once.
- Displays that went off for a game are turned on again after a crash also with the Windows taskbar left alone, and
  again later when Windows refused the first time.
- Restoring the macOS look gives each display its own picture back.
- Spotlight finds files whose name looks like a web address, such as deploy.sh.
- Every file dropped on a Dock app is opened, as far as Windows' command line allows, not only the first 64.
- The traffic lights come back by themselves after a game and after Mission Control.
- The certificate step of the notification takeover, which runs as administrator, accepts only the certificate that
  Aroot just made.
- The app switcher never offers a game, also one that is not in the list.
- Turning "Single-colour icons" off gives the tray icons their colours back at once.
- Mission Control follows windows that open or close while it is up, and its shortcut turns it back while it is closing.
- A Dock icon could stay a letter after the Dock was called to another display. The app switcher shows new app icons,
  and tries those that could not be loaded again.
- Projects and Spotlight commands open in Windows PowerShell when PowerShell 7 is not installed.
- System Settings: the keyboard works again after a Wi-Fi password or DNS servers, text can be pasted, the arrow keys
  move "Delay until repeat", Battery and Network stay current, and Back works after a search.
- Desktop icons keep their places when the file with them cannot be read for a moment. Holding Return or Delete acts
  once, and renaming a shortcut keeps it a shortcut.
- Force Quit never moves its question to another app of the same name.
- Watching a screen share in Discord in full screen is no longer taken for a game.
- White text on desktop widgets reads over a live wallpaper too.
- Touchpads scroll the Force Quit list and the widget options at a normal pace.
- Notes that could not be saved come back in the order they were written.

## [1.2.0] - 2026-12-20

### Added
- **About Aroot** in the logo menu, with the version. `aroot --version` prints it in a terminal.
- **Check for Updates…** in Settings ▸ General and in About Aroot. It asks GitHub for the latest release, only when
  you click it, and opens the release page in your browser. Nothing is downloaded or installed by itself.
- An icon and version details for the exe files, as Explorer and Task Manager show them.
- The log names the version at every start.
- **Desktops in Mission Control**: a strip of your virtual desktops with their names and wallpapers. Click one to go
  there, + for a new one, × to close one. Nothing is switched while a game runs.
- **The menu bar over fullscreen apps**: rest the pointer on the top edge and it comes down. Never over a game.
- Alt-drag a status icon to change the order in the menu bar, and rest on an icon to see what it is.
- **Weather** widget (optional). Nothing is sent until you choose a city for it; then the city's rounded position goes to
  Open-Meteo, at most every 30 minutes while the widget can be seen.
- **Reminders** widget: the open tasks of a Markdown note, to tick off.
- Widgets have options (a city for the Clock, one heading of your dates for Calendar and Month), can be added more than
  once, and Calendar and Month come in extra large. Dimming behind windows can be set to automatic, always or never.
- A refused Wi-Fi or Bluetooth switch says why, for example airplane mode, with a way to the right settings page.
- The wheel moves the Sound and Display sliders, and the keyboard changes the calendar's month.
- The Wi-Fi and Bluetooth lists scroll instead of stopping after a few entries.
- **Now Playing**: click the artwork or title to bring the player to the front. Buttons the player doesn't offer are dimmed.
- The logo menu says when config.ini couldn't be read, and the Workflow menu when the Quick Capture shortcut is taken.

### Changed
- **Liquid Glass uses less of the processor at rest** over a moving wallpaper. It is back at its full rate the moment you
  use the Dock or a widget. Measured with a live wallpaper: about 0.5 s of CPU per 10 s instead of 0.7.
- The traffic lights read a title bar that stays the same less and less often, up to once a second.
- The battery is yellow while Battery Saver is on.
- The Battery, Wi-Fi and Calendar panels open under the left edge of their icon, as on macOS.
- Window previews in the Dock: a bigger close button, no app name repeated in the titles, and a pressed look.

### Fixed
- Aroot could end with an error report (0xC000000D) when it was quit after using Spotlight.
- The brightness slider in System Settings follows the brightness keys.
- Mission Control could show windows of another virtual desktop right after a switch.
- A System Settings page could go on watching Wi-Fi, Bluetooth or Focus after it was left.
- The menu bar could stay away after a game on another display, when an app had been in full screen before.
- With "game on another display" turned off, an app in full screen could bring the menu bar back while a game ran.
- "Take over Windows" puts a policy value that was there before back exactly as it was.
- The uninstall steps in the README also put Windows' own settings back.

## [1.1.0] - 2026-12-20

### Added
- **Menu bar on every display** (Settings ▸ Menu Bar). Each bar names the app in front on its own display and dims
  while you work elsewhere. The default is still the main display only.
- **Status at a glance**: Wi-Fi strength, a wired network symbol, a dot while an app uses the camera or microphone, and
  the keyboard layout when you have more than one.
- **Desktop widgets**: Clock, Calendar, Month, Batteries (with Bluetooth devices) and Now Playing, in up to three sizes,
  added from a gallery.
- **System Settings**: Aroot's own settings and the common Windows ones in one macOS-style window with search.
- **Notifications** (optional): every app's notifications as macOS-style banners, with a Notification Center.
- **Take over Windows** (optional, with exact backup and restore): frees shortcuts such as Win+S and Win+D for Aroot.
- **Performance** settings that make Windows lighter, each with an exact way back.
- **Mission Control** and an **app switcher**.
- **Dock**: recent documents in an app's right-click menu, richer window previews, and optional badges and progress bars
  (off by default).
- **Dock on other displays and over fullscreen apps**: it comes up from the bottom edge. Spotlight opens on the display
  in use.
- **Games on another display**: the menu bar and the Dock wait on the free display while a game fills one, never on the
  game's display. A game stats panel shows FPS, load and temperature.
- **Traffic lights** on other apps' windows (optional), drawn by Aroot without touching the app.
- A second screen can turn black after a time without use.

### Changed
- **Liquid Glass** turns light or dark with what is behind it, has a sharper rim and handles HDR displays.
- Looks closer to macOS 27 throughout, with the Inter font.
- Menus, panels, Settings, dialogs and Spotlight follow the Windows text size.
- Animations keep their pace with displays of different refresh rates.
- Get Info opens in a process of its own, so a faulty property page can't take the menu bar down.

### Fixed
- The Windows taskbar comes back by itself when Aroot is ended from Task Manager.
- The network icon goes offline the moment the last connection is gone.
- Game mode no longer stays on after a fullscreen report with no window behind it.
- Holding Return can no longer confirm Shut Down, Restart or Force Quit.
- Forgetting a Bluetooth device removes only that device.
- The games list can't be emptied by accident.
- Many smaller fixes in menus, the Dock, the tray icons, panels and Spotlight.

## [1.0.0] - 2026-12-03

The first public release.

### Added
- **Liquid Glass** that bends and blurs a live copy of what is behind it, with a specular rim.
- **Dock**: magnification, launch bounce, live window previews, smart hide, drag and drop, folder stacks.
- **Genie** minimize and restore into the real Dock icon, on the GPU only while it plays.
- **Menu bar** with the front app's menus, glass menus you can slide between, tray icons and an overflow strip.
- **Control Center**, Wi-Fi, Battery and Calendar panels.
- **Spotlight** (Ctrl+Space) with instant answers.
- **About This PC**, **Force Quit** and **Settings**.
- **Game mode**: no injection, no global hooks, no handles to game processes, and every window hidden while a game runs.

[Unreleased]: https://github.com/arfakaisar/aroot/compare/v1.2.0...HEAD
[1.2.0]: https://github.com/arfakaisar/aroot/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/arfakaisar/aroot/compare/v1.0.0...v1.1.0
[1.0.0]: https://github.com/arfakaisar/aroot/releases/tag/v1.0.0
