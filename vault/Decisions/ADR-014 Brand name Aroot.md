---
tags: [adr]
status: accepted
date: 2026-12-02
---
# ADR-014 Brand name Aroot

## Context
[[ADR-005 Rebrand to aroot]] named the project `aroot`, all lowercase, in the UI too ("Quit aroot"). Next to
macOS-style names ("Quit Finder", "Dock Settings…") a lowercase product name reads like a typo, and the GitHub page
and README had no clear brand.

## Decision
The product name is **Aroot** (capital A) wherever a person reads it: menus, window titles, dialogs, Settings,
`config.ini` comments, README, vault prose.

Identifiers stay lowercase, so nothing installed breaks:

| Stays `aroot` | Why |
|---|---|
| `aroot.exe`, crate name, CLI (`aroot --panel …`) | scripts, hooks and muscle memory call it |
| `%APPDATA%\aroot`, `%LOCALAPPDATA%\Programs\aroot` | existing settings and installs |
| Run value `aroot`, mutex `Local\aroot.SingleInstance`, window class `arootWnd` | autostart, single instance, IPC |
| `aroot.log`, `AROOT_DEBUG`, `AROOT_PROF`, thread names | logs and tooling |
| GitHub repo path `arfakaisar/aroot` | links and clones |

## Consequences
- UI strings changed in `app.rs`, `settings.rs`, `config.rs`, `dialog.rs`, `shell.rs`, `capture.rs`.
- Vault prose says Aroot; code spans, paths and wikilinks (this file's sibling ADR-005) keep `aroot`.
- New text: "Aroot" for the product, `aroot` only inside code formatting.
