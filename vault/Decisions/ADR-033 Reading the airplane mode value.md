---
tags: [adr]
status: accepted
date: 2026-12-20
---
# ADR-033 Reading the airplane mode value

## Context
`Radio.SetStateAsync` can refuse to switch Wi-Fi or Bluetooth. It tells a privacy block (`DeniedByUser`) from a system
block (`DeniedBySystem`), but not that airplane mode is the reason, and that is the case people run into most. There is
no documented way for a desktop app to ask whether airplane mode is on.

## Decision
Read the default value of `HKLM\SYSTEM\CurrentControlSet\Control\RadioManagement\SystemRadioState` (1 = on), only:
- after Windows refused a switch, once, on the worker that tried it;
- to choose the words of the note and the Settings page its row opens.

Never written, never watched, and nothing else depends on it.

## Consequences
- If Windows drops or changes the value, the note says "Couldn't turn on Bluetooth" instead: less, but not wrong.
- Airplane mode itself is still switched in Windows' own page.

Related: [[System Controls]], [[Status Panels]]
