# Security

## Reporting a problem
Please don't open a public issue for a security problem. Use **Report a vulnerability** on the repository's
[Security tab](https://github.com/arfakaisar/aroot/security) instead. If that button is not there, open an issue that
only says you have a security report, without any details, and you will get a private way to send it.

Useful in a report: the Aroot version (logo menu ▸ About Aroot), the Windows build (`winver`), what an attacker needs,
and the steps to see it happen.

Aroot is a spare-time project: there is no promised response time and no bounty. Fixes go into the next release;
only the latest release is supported.

## What counts
Aroot runs as a normal user process, without administrator rights. Reports about these are especially welcome:
- `aroot --admin`, the one fixed operation that runs elevated after Windows' own prompt (DNS, time, privacy switches,
  Windows Update): anything that makes it do something else than its fixed list;
- another program or a web page making Aroot start, delete or end something;
- the identity package and certificate of the optional notification takeover;
- backups of Windows settings that are not put back as they were;
- anything that injects into, hooks or opens a game process
  (see [Game and Anti-cheat Safety](vault/Principles/Game%20and%20Anti-cheat%20Safety.md)).

## What Aroot sends
Aroot has no telemetry and no automatic update check. It makes requests itself in two cases only, both over HTTPS and
without an identifier, cookies or sign-in:
- **Check for Updates…**, when you click it: one request to GitHub for the latest release
  ([ADR-031](vault/Decisions/ADR-031%20Check%20for%20updates.md)).
- **A Weather widget**, once you have added one and chosen a city: the name you search for (once) and then the city's
  position, rounded to two decimals, go to Open-Meteo, at most every 30 minutes while the widget can be seen
  ([ADR-034](vault/Decisions/ADR-034%20Weather%20over%20the%20network.md)).

As with any request, the server sees your IP address. Nothing is sent while a game runs.

## Checking a download
The exe is not code-signed yet. Download it only from this repository's
[releases](https://github.com/arfakaisar/aroot/releases) and compare `Get-FileHash aroot.exe` with `SHA256SUMS.txt` from
the same release.
