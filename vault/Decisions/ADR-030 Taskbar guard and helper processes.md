---
tags: [adr]
status: accepted
date: 2026-12-19
---
# ADR-030 Taskbar guard and helper processes

## Context
Aroot hides the Windows taskbar, and safety rule 8 says it always comes back. Every way back ran inside Aroot itself
(`cleanup`, the panic hook, the exception filter). "End task" in Task Manager runs none of them: the PC is left
without any taskbar until Aroot runs again or somebody knows `aroot --restore-taskbar`.

Two smaller risks of the same kind:
- the crash path formatted strings, read and wrote files before and around the taskbar step, so a crash caused by a
  broken heap could stop before the taskbar was back;
- "Get Info" (`SHObjectProperties`) ran in Aroot, and the Properties sheet loads the property pages of other
  programs into the process that shows it. A faulty page took the Dock and the menu bar down with it.

## Decision
### The guard (`system/guard.rs`)
`aroot --guard <pid>`: one more process of our own exe that waits for Aroot to end and, if Aroot did not quit
cleanly, gives the taskbar back.

- **What it holds**: one handle to Aroot itself with `SYNCHRONIZE` only, and Aroot's event `Local\aroot.Guard.<pid>`.
  Nothing of any other process. One wait on the two, without a timeout: no timer, no window, no COM, no settings
  read, 0 CPU. Its working set is trimmed before it waits.
- **When**: started once per run, the first time Aroot hides the taskbar (`hide_taskbar` on), or displays go
  off for a game ([[ADR-051 Play games on a chosen display]]). In shell mode only for the displays (there is no taskbar there).
- **Detached**: `--guard <pid>` only starts `--guard <pid> --wait` and ends, so the guard is not Aroot's child
  ("End process tree" on Aroot leaves it) and it leaves Aroot's job when the job allows it.
- **Never two** for one Aroot: a mutex named after the pid.
- **Clean quit**: Aroot restores everything itself as before and sets the event last; the guard ends without touching
  anything. `--quit`, `install.ps1` and `uninstall.ps1` go this way, so the exe is free when they copy or delete it.
  Sign-out ends the guard like every process of the session.
- **After a kill**: it restores through the same path as `--restore-taskbar` (`shell::restore_taskbar`), trying again
  for a few seconds while Explorer does not answer, then ends. If another Aroot runs by then it does nothing: that one
  wants the taskbar hidden and the saved state is its to keep.

**The saved auto-hide state** (`taskbar_state.txt`) is written once, before Aroot's first change, and an existing file
is never overwritten: it can only come from a run that did not give the state back, and then the live value is
Aroot's own. Two holes closed: an Explorer that hangs answered "0", which was saved as the original (now nothing is
saved or changed, and the next check tries again), and the file is written whole or not at all. Giving it back asks the
same way: no answer is not "restored", so the file stays for the guard or the next start. Aroot and the guard
take turns on it through the mutex `Local\aroot.Taskbar`; the UI thread never waits for it.

### Crash order (`main.rs`)
1. The taskbar (`shell::emergency_restore`): from values kept in statics since it was hidden. No allocation, no
   lock, no file read.
2. The frame-rate trace session, stopped by name.
3. The crash line in the log, from a buffer on the stack into a path prepared at start.
4. Everything that needs the heap (shell mode's Explorer, window style, the traffic lights' plates). If this fails
   too, the taskbar is already back, and the guard is behind it.

### Get Info in a helper (`system/properties.rs`)
`aroot --properties <pid> <page|-> <path>...` shows the sheet in a short-lived process of our own exe and ends when
the last sheet closes. It also ends with Aroot (it waits on a `SYNCHRONIZE` handle to it), so an update or an
uninstall never finds the exe in use. Its windows are not listed in the Dock.

### One registry reader, one backup (`system/reg.rs`, `system/backup.rs`)
Everything Aroot changes in the user's registry is read with `reg::read_exact`, which tells "not there" from "could
not be read", and is saved by `backup` (written to a temporary file, flushed, renamed). The formats on disk did not
change: `backup_fixtures.rs` holds one file of each (macOS look, notifications, Take over Windows 1 and 2, tuning,
app names) and checks that it reads and restores exactly. A backup that can't be read is never overwritten: Apply
refuses instead.

## Consequences
- A killed Aroot no longer leaves a PC without a taskbar.
- One more small `aroot` process while the taskbar is hidden. It looks like a second Aroot in Task Manager; ending it
  costs only the safety net.
- The guard covers the taskbar only. Window style and the macOS look have their own records, put back at the next
  start or by their `--restore-…` flags.
- The first Get Info takes a moment longer (a process start).
- Not covered: killing both processes at once, and power loss. The next start of Aroot still knows the original state.

Related: [[Game and Anti-cheat Safety]], [[Architecture Overview]], [[Shell Mode]],
[[ADR-020 Windows-wide macOS look]], [[ADR-023 One Aroot over a hidden Explorer]]
