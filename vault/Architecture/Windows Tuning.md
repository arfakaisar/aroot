---
tags: [architecture, settings, windows]
---
# Windows Tuning ("Optimize Windows")

System Settings › **Performance**: a short, fixed list of conservative Windows settings that make Windows lighter
under Aroot. Part of [[One Aroot]] / [[ADR-023 One Aroot over a hidden Explorer]]. Code: `src/system/tune.rs`
(catalog, backup, apply/restore, CLI), pane in `src/ui/settings/panes.rs` (`performance`).

## Rules
- Each tweak is a few **registry values** only. No services stopped now, no files deleted, no scheduled tasks, no
  apps removed. Nothing touches games ([[Game and Anti-cheat Safety]]): Game Mode, the Xbox services, SysMain and
  Prefetch are left alone on purpose (they help games or are SSD-neutral; the "it makes Windows faster" claims
  are not reliable).
- **Exact backup** before the first write of a tweak: every value it touches, present (type + data) or missing,
  and the keys that did not exist yet, go to `%APPDATA%\aroot\tune-backup.json`. Applying again keeps the first
  backup (the real original). A backup that can't be read is never overwritten (nothing is written then).
- **Exact restore**: each value written back (deleted when it was missing), keys Aroot created removed when
  empty again, the tweak dropped from the backup; an empty backup file is deleted.
- **User** tweaks write HKCU only and apply in Aroot's process. **Machine** tweaks write HKLM: one elevated run
  `aroot --tune apply <ids>` / `--tune restore [ids]` (ShellExecuteExW `runas` on a worker, one UAC prompt per
  click; the pane greys out until it is back). Ids are checked against the catalog in both processes; one
  unknown id refuses the whole call.
- The elevated process is the same user on a normal admin account, so it uses the same `%APPDATA%` backup. With a
  standard account plus someone else's admin password the backup would land in the other profile: not supported.
- Insider builds (`WindowsSelfHost\Applicability` has a branch): the two telemetry tweaks are refused (the
  Insider Program needs optional diagnostic data; Windows Update would stop offering builds).

## The tweaks
| id | Scope | What it sets | Why | Takes effect |
|---|---|---|---|---|
| `tips` | user | ContentDeliveryManager `SubscribedContent-338387/338388/338389/338393/353694/353696/310093Enabled`=0, `SystemPaneSuggestionsEnabled`=0, `SoftLandingEnabled`=0, `RotatingLockScreenOverlayEnabled`=0; `UserProfileEngagement\ScoobeSystemSettingEnabled`=0; `Notifications\Settings\Windows.SystemToast.Suggested\Enabled`=0 | no suggested apps, tips, "finish setting up", lock screen facts, suggested notifications | now |
| `autoinstall` | user | ContentDeliveryManager `SilentInstalledAppsEnabled`, `PreInstalledAppsEnabled`, `OemPreInstalledAppsEnabled`=0 | Windows stops installing promoted apps by itself | now |
| `startrec` | user | Explorer\Advanced `Start_IrisRecommendations`=0, `Start_AccountNotifications`=0 | Start stops recommending tips/new apps/account offers (recent files untouched) | now |
| `websearch` | user | `Search\BingSearchEnabled`=0 | Search looks on this PC only (newer builds may ignore it: use `searchweb`) | sign-out |
| `background` | user | `BackgroundAccessApplications\GlobalUserDisabled`=1, `Search\BackgroundAppGlobalToggle`=0 | Store apps' background tasks stop: memory, battery. Some Store apps' notifications/alarms may be late | sign-out |
| `adid` | user | `AdvertisingInfo\Enabled`=0 | no advertising ID for apps | now |
| `tailored` | user | `Privacy\TailoredExperiencesWithDiagnosticDataEnabled`=0 | no tailored offers from diagnostic data | now |
| `gamedvr` | user | `HKCU\System\GameConfigStore\GameDVR_Enabled`=0, `GameDVR\AppCaptureEnabled`=0, `HistoricalCaptureEnabled`=0 | no background recording while gaming (helps games); Game Bar capture off too | now |
| `startdelay` | user | `Explorer\Serialize\StartupDelayInMSec`=0, `WaitForIdleState`=0 | login items without Explorer's ~10 s pause (SSD; keep off on a HDD). Explorer-shell mode only | sign-out |
| `widgets` | machine | `Policies\Microsoft\Dsh\AllowNewsAndInterests`=0 | Widgets board and its WebView processes off (Aroot has desktop widgets) | sign-out |
| `searchweb` | machine | `Policies\Microsoft\Windows\Explorer\DisableSearchBoxSuggestions`=1, `Policies\...\Windows Search\DisableWebSearch`=1, `ConnectedSearchUseWeb`=0 | nothing typed in Search goes to Bing | sign-out |
| `searchui` | machine | `Policies\...\Windows Search\DisableSearch`=1 | Windows' own search panel gone; Spotlight replaces it. **Does not stop indexing** (Spotlight reads `SystemIndex` over OLE DB). File Explorer's search box may go too | sign-out |
| `telemetry` | machine | `Policies\...\DataCollection\AllowTelemetry`=1 | required diagnostic data only: the minimum Home honours (0 is Enterprise-only). Settings then says "managed by your organisation". Not on Insider | restart |
| `diagtrack` | machine | `SYSTEM\CurrentControlSet\Services\DiagTrack\Start`=4 (usually 2) | Connected User Experiences and Telemetry service doesn't start. Feedback Hub can't send diagnostics. Not on Insider | restart |
| `doupload` | machine | `Policies\...\DeliveryOptimization\DODownloadMode`=0 | updates download from Microsoft only, never uploaded to other PCs | restart |
| `activity` | machine | `Policies\...\System\PublishUserActivities`=0, `UploadUserActivities`=0 | no activity history collected or uploaded | sign-out |

### Left out on purpose
- Taskbar buttons (`TaskbarDa`, `ShowTaskViewButton`, `SearchboxTaskbarMode`, `ShowCopilotButton`): Aroot hides the
  taskbar already; `TaskbarDa` is also write-protected on current builds (UCPD driver). The `widgets` policy is the
  one that really stops Widgets.
- Copilot policy `TurnOffWindowsCopilot`: no effect on the Copilot app; uninstall the app instead.
- `DisableWindowsConsumerFeatures`: Enterprise/Education only, ignored on Home.
- `LetAppsRunInBackground` policy: the user switch above is enough and reversible per user.
- Visual effects: already in Accessibility (Animation effects in Windows); Aroot's own motion doesn't depend on it.
- SysMain, Prefetch, Xbox services, Game Mode, Windows Update itself, Defender: never.

## Undo
- Settings › Performance: switch off (restores that tweak), or **Restore Windows Defaults** (this user's at once,
  the PC's in one elevated run).
- `aroot --tune restore` (as administrator for machine tweaks), `aroot --restore-shell`, `scripts\uninstall.ps1`
  (asks for an administrator once if machine tweaks were saved; the backup is kept and reported otherwise).
- By hand: every value is listed in `tune-backup.json` (`type: none` = it was missing: delete it).
- A switch turned off that Aroot never set (no backup) is left as it is (logged): Aroot doesn't guess defaults.

## Login Items
General › Login Items switches this user's items (HKCU `Run`, the user's Startup folder) through HKCU
`Explorer\StartupApproved\Run` / `StartupFolder`, the format Task Manager uses (12 bytes: `02` on / `03` off, then
the FILETIME it was switched off). HKLM and common-folder items stay read-only (Task Manager, administrator);
RunOnce items run once and can't be switched. API: `shell::startup::login_items()`, `set_login_item()`.
