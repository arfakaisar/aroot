---
tags: [adr]
status: accepted
date: 2026-11-29
---
# ADR-003 Software Direct2D

## Context
The app must never compete with games for the GPU and should be invisible to anti-cheat heuristics around
GPU/overlay usage.

## Decision
Draw with a Direct2D **software** `DCRenderTarget` into a DIB and present with `UpdateLayeredWindow`.
Bake expensive things (icons, dock glass, labels) into bitmaps once; animation frames only blit them.

## Consequences
- Zero GPU usage from our process; DWM still composites the layered windows.
- CPU cost only while animating (~24% of one E-core during hover magnification).
- Large surfaces would be slow — keep surfaces tight (dock overlay sized to content, not full screen).
