# Contributing

Bug reports, ideas and pull requests are welcome. For anything bigger than a fix, open an issue first, so the work fits
where Aroot is going ([Roadmap](vault/Roadmap.md)).

## Reporting a bug
Use the [bug report form](https://github.com/arfakaisar/aroot/issues/new?template=bug_report.yml). Security problems go
through [SECURITY.md](SECURITY.md) instead.

## Building
Windows 11 x64, Rust `stable-x86_64-pc-windows-gnu` and WinLibs MinGW; Visual Studio is not needed. `windres` from MinGW
must be on `PATH` (it links the manifest, icon and version). See
[Build and Install](vault/Guides/Build%20and%20Install.md).

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build.ps1
```

## Rules
1. **Game and anti-cheat safety comes first**: no injection, no global hooks, no handles to game processes, no work while
   nothing happens. [Game and Anti-cheat Safety](vault/Principles/Game%20and%20Anti-cheat%20Safety.md) is the full list;
   a change that bends a rule needs a decision record in [`vault/Decisions`](vault/Decisions/).
2. **Looks and behaviour follow Apple's Human Interface Guidelines**, with the exceptions listed in
   [Design Guidelines](vault/Design/Design%20Guidelines.md).
3. **Nothing slow on the UI thread**: the disk, the network and other processes are asked from a worker.
4. **No new dependencies** beyond the `windows` crates without a good reason.

## Before a pull request
CI runs the published configuration, and warnings fail it:

```powershell
$env:AROOT_PUBLIC_BUILD = '1'
cargo test --locked
cargo clippy --locked -- -D warnings
```

- Keep a pull request to one subject and match the code around it.
- Add tests for logic that can be tested without Windows on screen. For anything visible, attach a screenshot in light
  and dark mode (look for private windows in it first).
- Update the note in [`vault/`](vault/Home.md) that describes what you changed, and add a line under *Unreleased* in
  [CHANGELOG.md](CHANGELOG.md) if users will notice it.

Contributions are released under the [MIT License](LICENSE).
