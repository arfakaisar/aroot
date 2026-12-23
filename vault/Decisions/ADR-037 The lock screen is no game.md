---
tags: [adr]
status: accepted
date: 2026-12-21
---
# ADR-037 The lock screen is no game

## Context
- The lock screen (`LockApp.exe`, class `Windows.UI.Core.CoreWindow`) fills the main display and is no app by its
  class, so every lock and every wake was taken for a game: the menu bar and the Dock moved to the other display, or
  everything hid, Liquid Glass stopped, and all of it came back after the sign-in.
- Aroot only guessed the lock from the window in front, and only for the glass (ADR-029). Captures ran behind it.
- A game that quit, hid or was minimized behind another window beside the staged bar went unnoticed until the next
  focus change: the hook looked at the watched window only in full game mode.
- `screen_off_min` counted the time asleep, in a game or with the setting off as time unused, so the second display went
  black within a minute afterwards.
- These are bugs in sequences, hard to repeat by hand: the rules sat between the calls that read Windows.

## Decision
### The decisions are pure (`app/decide.rs`)
What is in front (`look`), what follows (`step`: keep, wait, stage, hide, show), where the bar and the Dock live
(`stage_home`, `dock_display`), and whether a display goes dark (`blank.rs`: `tick`, `goes_dark`). They read Windows
through one trait (`World`), one question at a time and only when it matters. `game_mode.rs` answers it (rectangles,
classes, names from the process snapshot; no process is opened) and does what the step says. The tests play sequences
on a made-up desk with the real rectangles rule: lock during a game, sleep, unplug, primary swap, a game that starts
or quits behind the lock screen or another window.

### The session says when nobody is there (`app/session.rs`)
`WTSRegisterSessionNotification` on a hidden window of its own that posts each notice on (none is lost while the app is
busy). Locked, or its screen handed to another user, the session is **away**:
- nothing is judged and nothing moves; the state from before stays, a game behind the lock included;
- Liquid Glass captures end (`liquid::pause`; the glass keeps its last picture), no animation starts, the game
  stats and their one-second reader rest, menus, panels and Spotlight close.

**Back** is one step: unused displays are lit, a layout only if the displays really changed, the glass once, then one
look at the window in front. It comes with the first window in front after the unlock, or 1.5 s after the notice.

Only the lock screen's own window is exempt, never the class: other `CoreWindow`s may be games.

**A lost notice must not freeze game detection.** If an ordinary window is in front while the last word was "locked",
Windows is asked (`WTSQuerySessionInformation`), at every look and at the clock's minute; in doubt the session is open.
Without any notice, the lock screen in front still says it.

### Remote Desktop
In a remote session (`SM_REMOTESESSION`): DWM's glass and Reduce Motion, whatever Windows' own setting says
(`reduce_motion=off` still wins). Both come back with the session at the PC.

### A game behind another window
Hide, close, minimize, cloak and uncloak of the watched game window always lead to a look, staged or in full game mode.
A game on another virtual desktop stays remembered, so it counts again when that desktop comes back with another window
in front. A moment without any window in front no longer ends full game mode while the game still fills its display.

### Dark displays
Time nobody counted is no time unused: after a game, sleep, the lock or a change of the setting every display starts
over. Waking or unlocking lights all of them. The Dock used on a display counts as use.

### Log
One line per game: program, window class, reason, display. A wrong guess can be told from it.

## Consequences
- Game detection got stricter, never looser, except for `LockApp.exe`.
- No new hook, timer at rest or process access. One more hidden window, one wtsapi32 registration.
- A new decision about games belongs into `decide.rs`, with a sequence test.

Related: [[ADR-018 Fullscreen report needs a window]], [[ADR-026 Menu bar and Dock beside a game]],
[[ADR-029 Glass that follows its backdrop]], [[ADR-036 Dock on its own display]], [[Event Model]]
