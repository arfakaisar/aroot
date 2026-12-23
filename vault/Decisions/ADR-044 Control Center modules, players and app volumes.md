---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-044 Control Center modules, players and app volumes

## Context
The Control Center had a fixed grid. Now Playing showed whatever Windows called the current media session, so a video
opened in a browser took the place and the buttons of the music that was still playing. The volume of a single app and
the microphone's mute were only in Windows' own settings.

## Decision
- **Which player** (`system/media.rs`, `choose`): the one shown stays while it plays. One the user picked or controlled
  here also stays while it is paused, until another *starts* to play. Else Windows' current session. Browsers are not
  left out: music plays in them too. The commands go to the player shown; the media key only stands in when it would
  reach that same player.
- **A button is only as true as the player's answer**: it flips at once, and the session is read again after every
  command (900 ms, a seek 1.3 s), so a player that ignores it puts it back.
- **Position and list of players** are read, and their events subscribed to, only while the Now Playing view is open.
  The scrubber goes on by itself from the last report, with one timer shot per second, only in that view and only while
  something plays. A range that makes no sense (empty, over a day, long not told) shows no scrubber.
- **App volumes** (`system/mixer.rs`): documented Core Audio on its own worker, only while the Sound view is open, from
  Windows' session events. A session's app comes from the process snapshot, its name and icon from the Dock; no process
  is opened. **Games** ([[Game and Anti-cheat Safety]]) are named and nothing more: no level read, no listener, nothing
  set. With an unreadable list of games no app is shown.
- **Microphone**: one mute for the default recording *and* the default calls device. One muted of two is not "muted",
  and the row says which one is still on.
- **Modules** (`ui/panel/modules.rs`, `control_center`): an ordered list with sizes, packed first fit into four columns.
  Empty is the grid as it always was. Names a newer version wrote stay in the file. Edit Controls is a view of the
  panel, not a mode of the grid, so a module in the hand can never be switched by accident.

## Consequences
- A click on the module's artwork opens the Now Playing view, as every other module does; "Open <player>" there brings
  the player to the front.
- An app without a window or a pin in the Dock is listed by its exe name with a plain tile.
- Volumes are those on the default output; an app that plays to another one is only in Windows' Volume Mixer (linked).

Related: [[ADR-012 Live refraction via screen capture]], [[Configuration]], [[Design Guidelines]]
