---
tags: [adr]
status: accepted
date: 2026-12-22
---
# ADR-051 Play games on a chosen display

## Context
Silver Palace opens on the AOC (the main display) and, after signing in, jumps to the laptop's panel by itself
(log 2026-12-22: 11:58:09 at 0,0; 12:00:50 at 1920,-297). Arfa wants to choose where games are played.

What a tool usually does, moving the window, is not for us:
- Rule 3 of [[Game and Anti-cheat Safety]]: never touch a game (this one has the ACE anti-cheat).
- Its launcher asks for administrator rights, so the game most likely has them too, and Windows keeps a normal program
  from moving such a window (UIPI).
- Making the chosen display the main one does not help: the AOC already was.

Measured with a borderless window of our own on the laptop's panel (2560 x 1600), the AOC beside it:

| what | the window |
|---|---|
| the laptop's panel goes off | on the AOC at once, 1920 x 1080 |
| the panel comes back after 2-5 s | back on the panel within 0.1 s |
| the same, after the window was resized meanwhile | back on the panel |
| the same, with the panel at another place in the layout | back on the panel |

So a short blink is not enough: the panel has to stay off for as long as the game runs.

## Decision
**Play games on** (`game_display`, off by default): Settings ▸ Games, or Play Games On in the Dock menu of a game.
When a game in front has filled another display for 1 s, every display but the chosen one goes off
(`system/solo.rs`), and Windows moves the game over. They come back 1.5 s after its window is gone
(`app/play_on.rs`; the decision is pure and tested).

- **Only sure games**: on the games list, or a game engine's window class (Unreal, Unity, SDL, Source, CryEngine, Riot).
  "Fills its display" alone is not enough here: Explorer's own overlays do that too (log 2026-12-21).
- **Only when needed**: a game that opens on the chosen display changes nothing, and the other display stays usable.
- **Once per game**. Displays the user turns on meanwhile (Win+P) stay on. After sleep or a lock it may happen once more,
  since Windows turns them on by itself then.
- Not in D3D exclusive full screen.

**The user's layout is never at risk.** The change is applied but not saved in Windows' display database. The displays
come back when the game ends, when Aroot quits, in the crash path, by the guard ([[ADR-030 Taskbar guard and helper processes]])
and at the next start (`displays_off.txt` marks that somebody still has to). When Windows refuses, the mark stays and the next
of these tries again. The guard is started for this also when the taskbar is left alone, and in shell mode. Win+P always works.

## Safety
- No handle to the game, no message to it, its window is not moved. For the game it is as if a cable was pulled.
- No polling: looked at together with game mode; one timer for the two waits. The hide event of the game's window is watched
  (`fullscreen::PLAYED`) like that of `WATCHED`.

## Consequences
- While it lasts, the other displays are dark: no menu bar, Dock or game stats beside the game ([[ADR-026 Menu bar and Dock beside a game]]).
- If the chosen display is connected but switched off by its own button, the game is on a dark screen: Win+P.
- Other apps' windows on a display that goes off move too and come back. Between displays of different scales some draw wrong
  afterwards: Roblox Studio (Qt 5.15) filled a quarter of its window (2026-12-22). What helped: over to the other display and
  back, then minimize and restore. Not handled by Aroot.
- Games that stay where they are put are better served by their own display setting.

Related: [[ADR-038 Displays by identity, Explorer off the UI thread]], [[Configuration]]
