---
tags: [architecture, notifications]
---
# Notification Takeover

Every app's notification (toast) shown as an Aroot banner and listed in Aroot's Notification Center, with
Windows' own banners off. Part of [[One Aroot]] / [[ADR-023 One Aroot over a hidden Explorer]]. Off by default
(`notify_takeover`, `aroot --notify-takeover on|off|status`); Settings gets the switch.

## Pipeline
```
app posts a toast ──► Windows' notification center (Explorer, as always; banner off per app)
                          │  UserNotificationChangedTrigger → Windows runs the package's background task
                          ▼  (aroot_bgtask.dll in backgroundTaskHost.exe) → posts WM_HELPER_SYNC
             aroot-notify.exe  (package identity, listener access)
                 GetNotificationsAsync, compared with the ids it already told Aroot about
                 reads: AppInfo (AUMID, display name, logo → %APPDATA%\aroot\toast-icons),
                        ToastGeneric texts (first line = title, rest = body)
                          │  WM_COPYDATA "arootToasts" (only from the helper Aroot started)
                          ▼
             aroot.exe  system::toasts  → WM_APP_NOTIFY/NOTIFY_TOASTS → app::notify_glue
                 notify_post: into the list; a banner unless game mode or Focus
```
- **Click on our banner / row**: the app opens by its AUMID (`IApplicationActivationManager::ActivateApplication`,
  falling back to `shell:AppsFolder\<AUMID>` for desktop apps), and the toast leaves Windows' center.
- **Close, Clear, Clear All** in Aroot's center: `RemoveNotification(id)` in Windows' center too (the helper does it).
  All ids go in one message, from a worker: the helper may be reading Windows' list for some seconds.
- **A message that doesn't arrive** (Aroot was busy, Windows' list couldn't be read) isn't lost: the helper keeps the toast
  as untold and compares again after 2 s, at most 5 times per wake-up from Windows, then with the next toast.
- **The app's icon** is loaded on a worker; the first toast of an app waits for it. Nothing is loaded in game mode.
- **A toast leaving Windows' center** (the app withdrew it, or it was cleared there): it leaves ours.
- **Game mode**: no banner, the toast only goes into the list (as tray balloons and `--notify`). Windows shows no
  banner either (it is off per app).
- **New apps**: `ShowBanner=0` is written for every app Windows lists when the takeover is turned on, and for each
  new AUMID the first time one of its toasts arrives (so that first toast still had Windows' banner).

## What is lost
- A toast's **buttons, inline reply, inputs, progress bars, images and hero art**: the listener only gives the
  visual bindings; there is no API to invoke another app's toast actions. A click opens the app as from Start, not
  at the toast's own `launch` argument.
- **Sound** follows Windows' own per-app setting (whether it still plays with the banner off is a live check).
- Toasts already in Windows' center when Aroot starts are not imported (only ones that arrive while it runs).

## Why a helper exe
`UserNotificationListener` needs package identity. Only `aroot-notify.exe` carries the `<msix>` manifest element
(`build.rs`), so only it runs with Aroot's identity. aroot.exe never does: whether children of a sparse-packaged
process inherit its identity is not documented, and Aroot launches apps and games (Dock, Spotlight, desktop). Game
safety wins: nothing Aroot launches may run inside a package. The helper launches nothing, has no window but a
message-only one, sleeps in `MsgWaitForMultipleObjects` on Aroot's process and ends with it.

## Identity route (`system::identity`, `aroot --identity install|remove|status`)
A sparse package ("packaging with external location"): manifest only, `uap10:AllowExternalContent`,
`runFullTrust` + `unvirtualizedResources` + `uap3:userNotificationListener`, one application
(`Executable="aroot-notify.exe"`, `uap10:TrustLevel="mediumIL"`, `uap10:RuntimeBehavior="win32App"`,
`AppListEntry="none"`), external location = Aroot's install folder.

No Windows SDK is needed: the package is written with Windows' packaging API (`IAppxFactory`) and signed with
`SignerSignEx2` (mssign32.dll, Appx SIP) by a self-signed `CN=Aroot` code-signing certificate created on the PC.
The certificate's RSA key is deleted right after signing, so nothing else can be signed with it; the signed package
and the `.cer` stay in `%APPDATA%\aroot\identity` so a moved install re-registers without signing again. The
identity package's version (`identity::VERSION`) is independent of Aroot's: bump it only when the manifest changes.

What was tested on build 26300 (Home, Developer Mode off, no admin):
| Route | Result |
|---|---|
| Unsigned package (`OID.2.25.311729368913984317654407730594956997722=1` publisher), `RegisterPackageByUriAsync` + `AllowUnsigned`, per user | refused: "an unsigned package cannot include Executable activations" (only an all-users install as administrator takes them: [Create an unsigned MSIX package](https://learn.microsoft.com/en-us/windows/msix/package/unsigned-package)) |
| Loose `Add-AppxPackage -Register` with `-ExternalLocation` | refused: 0x80073CFF, needs Developer Mode |
| Self-signed package, certificate in **CurrentUser**\TrustedPeople, `AddPackageByUriAsync` | package and signature parsed, refused at trust: 0x800B0109 "root certificate must be trusted" |
| Self-signed package, certificate in **LocalMachine**\TrustedPeople | the documented route ([Grant package identity by packaging with external location](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/grant-identity-to-nonpackaged-apps), [troubleshooting signature errors](https://learn.microsoft.com/en-us/windows/msix/msix-troubleshooting-guide)); not run here because it needs UAC |

So `--identity install` does: write + sign (once) → if the certificate is not in LocalMachine\TrustedPeople, run
`aroot --identity trust <cer> <sha256>` elevated (**one UAC prompt, the first time only**; the `.cer` lies in a folder
the user can write to, so the elevated step accepts only the certificate with that hash, and only one that is `CN=Aroot`,
signed with its own key, for code signing only and not a CA; a certificate trusted earlier stays as it is) → `AddPackageByUriAsync` per user (no admin). `remove` unregisters the package
and, if our certificate is in the machine store, takes it out with `aroot --identity untrust` (one UAC prompt; when it is
declined the saved files stay, so `status` keeps telling the truth).
With a certificate from a public CA, the release would ship the package signed once and the UAC step would go
(see ADR-023 consequences).

## Windows' banners (`system::toasts`)
Per app `ShowBanner=0` (DWORD) under `HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\<AUMID>`;
`ShowInActionCenter` is not touched, so the toasts stay in Windows' center where the listener reads them. Before a
value is first written its old state (a DWORD, or "absent") goes to `%APPDATA%\aroot\notify-backup.json` (same
format as `look-backup.json`); later writes never overwrite a saved value. Turn-off, `--restore-shell` and the
uninstaller write every saved value back exactly (absent values are deleted again) and only then delete the backup.
Unit-tested on a throwaway key under `HKCU\Software\Aroot-test`, never on the real key during development.

## Turning it on (`toasts::set_takeover(true)`, on a worker)
1. `identity::install()` (UAC once).
2. `aroot-notify --request-access`: Windows' consent prompt for notification access (once; later it is
   Settings › Privacy & security › Notifications).
3. `ShowBanner=0` for every app Windows lists (with backup).
4. The app saves `notify_takeover=true` and starts the helper (`--listen <window> <pid>`).

If the helper reports `no-identity` or `access=denied` (also when access is taken away later), it says so
(`TakeoverState.helper`, the log) and exits; there is no polling fallback.

## When the helper can't run
Windows' banners must never stay off with nobody showing ours. Windows tells Aroot when the helper's process ends
(`RegisterWaitForSingleObject`). It is started once more after 3 s; when it ends again within 10 minutes, or its exe is
missing, the takeover turns itself off, Windows' banners come back and the reason stands under the switch.

At start the backup decides, not only config.ini: banners off but `notify_takeover=false` (the file was deleted, reset or
edited) → they are restored; config.ini not readable → Aroot shows the banners for that session.

## Why a background task (tested on build 26300, 2026-12-13)
- `UserNotificationListener.NotificationChanged` subscribes fine from the identity helper but is **never raised** in
  a desktop process (community reports agree: no DualApiPartition). Reading (`GetNotificationsAsync`) works.
- A Win32 COM background task (`SetTaskEntryPointClsid`) only accepts `TimeTrigger`: `UserNotificationChangedTrigger`
  and `SystemTrigger` fail with 0x80070032 (`aroot-notify --bg-probe <file>` shows it).
- Windows' notification database is memory-mapped: no file-change event to wake on.
- What works: an in-package WinRT class (`aroot_bgtask.dll`, `windows.activatableClass.inProcessServer` +
  `windows.backgroundTasks` "general", entry point `Aroot.NotificationTask`), the same pattern the Windows App SDK
  uses for desktop apps. Windows loads it in the package's own `backgroundTaskHost.exe` on every toast; it only
  posts `WM_HELPER_SYNC` (let through UIPI with `ChangeWindowMessageFilterEx`) to the helper, which then reads the
  list itself. The helper registers the task when it starts (in place of an older registration) and takes its own away
  when Aroot quits, so nothing runs for toasts while Aroot is closed. Identity package 1.2.0.0. Measured: a toast reaches the helper in < 1 s; the
  helper idles at 0.000 s CPU / 10 s, 3 MB.

## Safety
- No injection, no hooks, no polling: Windows wakes the package's own background task on a toast; it posts one
  message to the helper; `WM_COPYDATA` to Aroot. The task DLL loads only into the package's own host process.
- No handle to any other process: the helper opens only its parent (Aroot) for `SYNCHRONIZE`.
- Game mode hides every banner; toasts only go into the list.
- Everything written is per user (`HKCU`, `%APPDATA%`, a per-user package) except the one certificate in
  LocalMachine\TrustedPeople, which the uninstaller removes.
