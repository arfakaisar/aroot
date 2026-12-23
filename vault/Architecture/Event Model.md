---
tags: [architecture, performance]
---
# Event Model

Aroot never polls. Idle = `GetMessageW` blocking = **0% CPU, 0 FPS**.

## Event sources
| Source | Gives us |
|---|---|
| `RegisterShellHookWindow` | window created / destroyed / flashing (→ rescan, bounce) |
| `RegNotifyChangeKeyValue` on Explorer's desktop list | a virtual desktop switched, added, closed, renamed; only while Mission Control is open ([[ADR-035 Desktops in Mission Control]]) |
| `SetWinEventHook` **out-of-context** | foreground change, cloak/uncloak, `EVENT_OBJECT_SHOW` (flyouts) |
| AppBar `ABN_FULLSCREENAPP` | a fullscreen app/game started |
| `RegisterPowerSettingNotification` | battery %, AC/DC |
| `NotifyNetworkConnectivityHintChange` | how far the link reaches (local, internet); the level itself is read with `GetNetworkConnectivityHint` on the UI thread |
| `NotifyIpInterfaceChange`, `NotifyRouteChange2`, `NotifyUnicastIpAddressChange` | an adapter went up or down, the default route or an address came or went (cable pulled, Wi-Fi dropped): the link is read again 400 ms later (`system/netlink.rs`). Route and address callbacks act on add/delete only (router advertisements refresh lifetimes all day). No route over a connected adapter = offline at once, whatever the hint still says |
| WLAN notifications (MSM: signal quality, connected, roamed) | how strong the joined Wi-Fi is (`system/wifisignal.rs`). Registered only while the bar shows and its icon stands for a joined Wi-Fi. They come every few seconds, so the callback only compares: the UI thread is woken when the number of lit arcs changes (steps 34 / 67, ±5 dead band) |
| Media Foundation sensor activity monitor, Core Audio capture sessions, `RegNotifyChangeKeyValue` on the location consent store | an app began or stopped using the camera, the microphone or the location (`system/inuse.rs`): one thread asleep on three events, only while the bar shows |
| `HSHELL_LANGUAGE` (shell hook) | the keyboard layout changed: the input item reads the front app's layout 120 ms later; also read on each foreground change (`system/inputlang.rs`) |
| resume (`PBT_APMRESUME*`), power-setting events at the bar | the link is read again (at once and 3 s after a resume): a network event lost while asleep can't leave a stale icon |
| `WM_DWMCOMPOSITIONCHANGED`; the first foreground change after the lock screen | DWM restarted: the same relayout as a display change; unlocked: the glass captures start again (`app/glass_glue.rs`, [[ADR-029 Glass that follows its backdrop]]) |
| `TaskbarCreated` | Explorer restarted → re-hide taskbar, re-register appbars |
| Clock timer | fires once per minute, aligned to the minute boundary; also samples which second screens are in use (`app/blank.rs`) and gives the desktop widgets the time (`ui/desk`: a widget is drawn again only when its own content changed and it is not covered; their colour follows the foreground event, the Batteries widget the power notifications; Bluetooth battery levels, which have no change event, are read on this tick on a worker while such a widget shows and a device is connected) |
| Weather timer | one-shot, only while a Weather widget with a city can be seen: the next request, at most every 30 minutes ([[ADR-034 Weather over the network]]) |
| Note folders | `FindFirstChangeNotificationW`, one waiting thread per note a Reminders widget shows (`features/tasks.rs`); ends when it hides or a game starts |
| Raw mouse input (`RegisterRawInputDevices`, no hook) | somebody is back, only while Liquid Glass holds its picture after 5 minutes without input; the first message unregisters it (`ui/liquid/wake.rs`). Never the keyboard, never in game mode |
| `WM_DEVICECHANGE` (a volume arrived) | Windows' own broadcast: the notes of the Reminders widgets on screen are read again (one may be on that drive) |

Out-of-context WinEvents run in our own process — no DLL is loaded anywhere else (see [[Game and Anti-cheat Safety]]).

Traffic lights ([[ADR-024 Traffic lights overlay]]): the UI thread syncs the set of plates (≤ 32) on events that already arrive (foreground, top-level SHOW / HIDE posted as one coalesced `WM_APP_PLATES` → 120 ms one-shot, the rescan after cloak / minimize, the front app's moves settling, a Settings change) and only **posts** to plates. Each plate runs on **its own thread** with out-of-context WinEvent hooks scoped to its window's process + thread (`MOVESIZESTART..MINIMIZEEND`, `OBJECT_DESTROY..HIDE`, `LOCATIONCHANGE..NAMECHANGE`, `CLOAKED..UNCLOAKED`), coalesced into one message per burst; a plate over a title bar in its window's client area is a **child** of that window (composed with it by DWM: a move or monitor hop costs nothing and can't lag), else an owned popup that follows each location change with one `SetWindowPos`. Each location change only places the plate; probing (`WM_NCHITTEST`) and screen reads wait for **rest** (`T_REST`, a 120 ms one-shot re-armed by each location change, never inside MOVESIZESTART..END), where a child plate is also checked (under the pointer, visible). One-shot timers only (settle after a minimize / zoom animation 240–260 ms for owned plates, re-sample a self-drawn title bar after an activation change). Hover uses `TrackMouseEvent`. Idle: every plate thread sits in `GetMessage`; a background window's own location changes (child windows, carets moving) do wake its plate thread. A plate over a **translucent** title bar registers its sample strip with Liquid Glass's capture (`liquid::watch`): frames whose dirty rects touch it post `WM_PLATE_LIVE` to the plate, gated to ≤ 15 Hz by a 67 ms one-shot that also takes the last change; nothing while the screen there is still, and nothing extra when glass is off (the existing triggers re-read). A move onto a monitor of another dpi carries the last buttons over (scaled) and re-probes and re-reads at rest; the translucent live re-read is skipped while the window moves.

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
