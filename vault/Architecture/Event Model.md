---
tags: [architecture, performance]
---
# Event Model

Aroot never polls. Idle = `GetMessageW` blocking = **0% CPU, 0 FPS**.

## Event sources
| Source | Gives us |
|---|---|
| `RegisterShellHookWindow` | window created / destroyed / flashing (→ rescan, bounce) |
| `SetWinEventHook` **out-of-context** | foreground change, cloak/uncloak, `EVENT_OBJECT_SHOW` (flyouts) |
| AppBar `ABN_FULLSCREENAPP` | a fullscreen app/game started |
| `RegisterPowerSettingNotification` | battery %, AC/DC |
| `NotifyNetworkConnectivityHintChange` | how far the link reaches (local, internet); the level itself is read with `GetNetworkConnectivityHint` on the UI thread |
| `NotifyIpInterfaceChange`, `NotifyRouteChange2`, `NotifyUnicastIpAddressChange` | an adapter went up or down, the default route or an address came or went (cable pulled, Wi-Fi dropped): the link is read again 400 ms later (`system/netlink.rs`). Route and address callbacks act on add/delete only (router advertisements refresh lifetimes all day). No route over a connected adapter = offline at once, whatever the hint still says |
| resume (`PBT_APMRESUME*`), power-setting events at the bar | the link is read again (at once and 3 s after a resume): a network event lost while asleep can't leave a stale icon |
| `TaskbarCreated` | Explorer restarted → re-hide taskbar, re-register appbars |
| Clock timer | fires once per minute, aligned to the minute boundary; also samples which second screens are in use (`app/blank.rs`) and gives the desktop widgets the time (`ui/desk`: a widget is drawn again only when its own content changed and it is not covered; their colour follows the foreground event, the Batteries widget the power notifications) |

Out-of-context WinEvents run in our own process — no DLL is loaded anywhere else (see [[Game and Anti-cheat Safety]]).

## Animation loop
When something moves (`ANIM = true`), the loop switches from `GetMessageW` to:
`PeekMessage` drain → `App::frame()` → `PeekMessage` drain again (Composition commits in the same DWM frame) →
wait for the compositor clock (`motion::wait_frame`; every Nth tick when `max_fps` is below the refresh rate). With
monitors at mixed refresh rates and a faster one than the primary, the primary's vblank instead
([[ADR-016 Pace to the primary display]]).
Without a compositor clock: the high-resolution waitable timer + `MsgWaitForMultipleObjectsEx`. The UI thread is
HighQoS while frames run ([[ADR-013 Smooth motion]]).
When `frame()` reports nothing is moving, the loop drops back to blocking.

The dock re-renders only when it moves itself; menu/panel fades only re-present their own surface.

## Timers
`RESCAN` (debounced window list), `GAME1/2` (re-check game mode 1 s / 3.5 s after a foreground change),
`RELAYOUT` (display/DPI change), `KEYS` (send shortcuts after focus is restored),
`PANEL_LOAD` / `PANEL_REFRESH` / `PANEL_BRIGHT`, and `FLYOUT` (see [[Flyout Repositioning]]).
