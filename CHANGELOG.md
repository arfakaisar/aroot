# Changelog

What changed in each release of Aroot, for the people who use it. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the version numbers follow
[Semantic Versioning](https://semver.org/).

The release workflow uses the section of a version as the notes of its release, so a new version needs its
section here before its tag is pushed.

## [Unreleased]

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
