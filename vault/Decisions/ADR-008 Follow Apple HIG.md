---
tags: [adr]
status: accepted
date: 2026-12-01
---
# ADR-008 Follow Apple HIG

## Context
Aroot imitates macOS, but each surface was designed by eye from screenshots and a reference video. The result was
inconsistent: inline colours, text cut mid-letter, menus with the wrong structure, no keyboard or screen-reader
access, no Reduce Motion. Arfa asked (2026-12-01) to analyse the full Apple Human Interface Guidelines and follow
all of it, as polished as possible.

## Decision
- The HIG is the design reference for every visible surface and interaction. The applied rules, Windows
  adaptations and gap audits are in [[Design Guidelines]] and its four notes.
- [[Game and Anti-cheat Safety]] keeps precedence. HIG items that need hooks, GPU sampling or idle work are
  adapted or dropped, and the note says why.
- Deliberate exceptions are listed in the "Decided adaptations" table of [[Design Guidelines]]; any new exception
  is added there with its reason.
- Work proceeds area by area (Foundation → Menus → Menu bar extras → Panels → Keyboard/Accessibility → Dock), each
  checked by eye before the next.

## Consequences
- Colours, type and radii come from one palette; no inline colours for meaning.
- Menus need a submenu engine; the menu specs replace today's flat lists.
- Accessibility (keyboard, UI Automation, contrast themes, Reduce Motion) becomes required, not optional.
- Some current defaults change: bar height 26 → 24 DIP; menus no longer follow the "Ultra Clear" glass level.
