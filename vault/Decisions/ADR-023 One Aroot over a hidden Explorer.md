---
tags: [adr]
status: accepted
date: 2026-12-13
---
# ADR-023 One Aroot over a hidden Explorer

## Context
[[ADR-022 Two shell modes]] made Aroot optionally the Windows shell. On Windows Home that loses Store/UWP
apps, the Settings app and toast notifications, and it splits Aroot into two products. Arfa wants one Aroot that
loses nothing and shows macOS everywhere ([[One Aroot]]).

## Decision
Aroot always runs over Explorer, which stays as the hidden engine. Aroot draws every visible surface and takes
over what Explorer lets go of through values Explorer itself reads:
- taskbar hidden (as today), desktop icons hidden and drawn by Aroot;
- Win+letter chords released with `DisabledHotkeys` and registered by Aroot; the lone Win key registered
  directly if Start then stays closed;
- every app's notifications read through `UserNotificationListener` with package identity for aroot.exe
  (sparse package), Windows' own banners turned off per app (`ShowBanner=0`), shown as Aroot banners;
- Aroot System Settings replaces the Settings app for every pane with an API; the rest opens Windows Settings.

One "Take over Windows" switch writes these values after backing them up, asks for one sign-out, and Restore
(also `--restore-shell`, the uninstaller) puts every value back. Shell mode leaves the Settings window and stays
only as a developer flag.

## Consequences
- Store apps, Settings, Snap, virtual desktops and toasts keep working; nothing is injected or hooked.
- Ctrl+Esc and Alt+Tab stay Windows'; the Settings app keeps its look when it has to open.
- Package identity needs a signing certificate (self-signed locally; a real one for releases, see Roadmap
  "code signing"). Built ([[Notification Takeover]]): Aroot writes and signs the identity package itself (Windows'
  packaging API + `SignerSignEx2`, no SDK) with a per-PC self-signed `CN=Aroot` certificate whose key is deleted
  after signing. Windows accepts that only with the certificate in **Local Machine** › Trusted People (the user's
  store gives 0x800B0109; unsigned packages with an application are all-users/admin only; loose registration needs
  Developer Mode), so turning the takeover on costs **one UAC prompt** the first time, and uninstalling one more.
- If the signing story changes (a certificate from a public CA, e.g. Azure Trusted Signing): sign the identity
  package once in the release workflow, ship it next to the exe, and `--identity install` only registers it per
  user: no UAC, no machine store, nothing signed on the user's PC. The helper's `<msix publisher>` (`build.rs`)
  must then equal that certificate's subject, and `identity::VERSION` must change (a new publisher is a new
  package family: the listener consent is asked again).
- The identity sits on `aroot-notify.exe`, not aroot.exe: children of a packaged process may inherit its identity
  (undocumented for sparse packages), and Aroot launches apps and games.
- Explorer's ≈ 300 MB stays. Supersedes ADR-022 (Arfa agreed 2026-12-13).

## Notes
- 2026-12-13, switch built ([[One Aroot]] › Implementation): `DisabledHotkeys` gets `SDANQT` only (Spotlight ×2,
  Show Desktop, Control Center, Notification Center, Dock focus). Win+E/R/X/I and the digits stay Explorer's
  because Aroot has no better equivalent. The switch only writes `DisabledHotkeys`; desktop icons, taskbar,
  notifications and policies stay with their own features. The lone Win key is a separate config flag
  (`win_key_spotlight`, default off) until the live test says whether Start stays closed.
- 2026-12-13, live: after one sign-out Aroot answers Win+S/Q/D/T; Win+A and Win+N stay Windows' (not in the
  taskbar's hotkey list, handled by policies, see One Aroot). The lone Win key opens Start even when registered,
  so `win_key_spotlight` stays off. Notification takeover runs live through the package's background task.
