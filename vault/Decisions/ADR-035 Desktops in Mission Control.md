---
tags: [adr]
status: accepted
date: 2026-12-20
---
# ADR-035 Desktops in Mission Control

Amends [[ADR-019 Mission Control overlay]] ("No Spaces").

## Context
macOS shows its Spaces as a strip at the top of Mission Control: click one to go there, + adds one, × closes one,
Ctrl+←/→ moves between them. Windows has virtual desktops, but its documented API (`IVirtualDesktopManager`) can only
say which desktop a window is on and move the caller's own windows. There were two ways to switch:

| | Windows' own shortcuts through `SendInput` | `IVirtualDesktopManagerInternal` |
|---|---|---|
| Documented | yes (Win+Ctrl+←/→/D/F4) | no |
| Windows updates | the same since Windows 10 | interface ids and method order change with builds; a wrong slot calls a random method |
| When it fails | nothing happens, and we see that | crash in Aroot or in Explorer |
| Animation, focus, wallpaper | Windows' own | partly skipped |
| Cost | one desktop per press; only relative steps | straight to any desktop |

## Decision
**The shortcuts**, one at a time, each confirmed before the next.

- **Reading** (`system/spaces.rs`): list, order, names, wallpaper and the current desktop from
  `HKCU\…\Explorer\VirtualDesktops`, read only. `CurrentVirtualDesktop` is beside the list on newer builds and under
  `SessionInfo\<session>\VirtualDesktops` on older ones; the newer place wins, and an id that is not in the list
  counts for nothing. One desktop needs no confirmation.
- **Confirming**: `RegNotifyChangeKeyValue` on both keys, armed again at each change, only while Mission Control is
  open. After a press the registry must show exactly the expected desktop (or a new id, or the closed one gone).
- **State machine** (`ui/mission/switch.rs`): pure and unit-tested; clock, registry, slide and safety checks come in as
  arguments. The number of presses is fixed when it starts.
- **Click / Return on a desktop**: go there and leave Mission Control, as on macOS. **Ctrl+←/→**: the rim moves along the
  strip while Ctrl is held; letting go switches, and Mission Control stays open on that desktop. Waiting for the
  release means no shortcut is ever sent while a key is held.
- **+** = Win+Ctrl+D. Windows also goes to the new desktop; Mission Control stays open there (macOS stays on the old one).
  Win+Ctrl+D stays Windows' own with "Take over Windows" on, though that frees Win+D (checked 2026-12-20 by registering it).
- **Return / Space on the strip** act when the key is let go, so no key is down during a shortcut and no repeat reaches a
  window on the other desktop.
- **×** (or Delete) = go to that desktop, Win+Ctrl+F4, come back. **Windows moves its windows to the desktop beside
  it** (the one on the left; for the first desktop the one on the right). No window is closed. The last desktop has no ×.
- **Slide**: Windows' own animation covers the screen (its switcher window lies above ours). Mission Control turns
  transparent under it, so the slide ends on the desktop and the windows spread out from there. Without the slide
  (animation effects off) the windows change in place.
- **Tiles**: the desktop's wallpaper, decoded at tile size on a worker and kept while it is unchanged, with outlines of
  its windows: frames and desktop ids from `GetWindowDesktopId` on the same worker. No window of another desktop is
  captured or shown as a thumbnail.

## Safety
- Keys are sent only after a click or key in Mission Control, and only with Mission Control in front for the first one.
- **Before every press**: no game mode, no game on another display, no listed game's process anywhere (names from a
  fresh Toolhelp snapshot, no handle; an unreadable config or a failed snapshot counts as a game), no modifier held,
  the current desktop known.
- A game's window is left out by name before its frame or desktop is asked for.
- Nothing runs while Mission Control is closed: watch, timer and state end with it. The one timer is a deadline
  (1.5 s for an answer, 0.25 s for a slide to begin, 3 s for it to end).
- The desktop list is not offered in shell mode: without Explorer nothing answers the shortcuts.

## When it fails
It stops, never presses again, and says why in the strip (a game runs, a key is held, Windows didn't change the
desktop, …). If another window has the front by then, Mission Control closes instead of taking it back. A press that
Windows took only in part is released. A switch stopped half way stays where it is.

## Consequences
- Easier: desktops are visible, named and reachable by mouse and keyboard, with nothing that depends on a build's
  private interfaces.
- Harder: a desktop three tiles away takes three presses and slides past the ones between. Closing another desktop
  shows the trip there and back. Windows can't be dragged to another desktop (no documented API), and desktops can't
  be reordered.
- Undocumented, and the only such dependency: the registry values. If a build moves them, the strip disappears or a
  press ends in "Windows didn't change the desktop"; nothing else breaks.
- With several displays Windows switches them all together, so the strip is on Mission Control's display only.
- Switching, adding and closing are not yet tried live (2026-12-20); the state machine is unit-tested, the strip rendered off-screen.
- Affected notes: [[ADR-019 Mission Control overlay]], [[Smart Dock]], [[Design Guidelines]], [[macOS 27 Gap Analysis]].
