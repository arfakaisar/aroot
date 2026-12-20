---
tags: [adr]
status: accepted
date: 2026-12-20
---
# ADR-031 Check for updates

## Context
Aroot never said which version it is, and nothing told anybody that a newer one exists. Until now it made no network
request of its own: a promise worth keeping as small as possible. An updater that runs by itself would mean polling, a
background service or an exe that replaces itself, for a program that hides the taskbar and runs beside anti-cheat.

## Decision
One request, only when the user clicks **Check for Updates** (About Aroot) or **Check for Updates…** (Settings >
General). `system/update.rs`:

- **What is sent**: `GET https://api.github.com/repos/arfakaisar/aroot/releases/latest` through WinHTTP (`system/http.rs`), user agent
  `Aroot`, two fixed headers. No version, no identifier, no cookies, no Windows sign-in (WinHTTP authentication is off). GitHub
  sees an IP address, as with any web page.
- **Where it runs**: on a worker that ends with the answer. Each step (name, connection, sending, each read) has 5 s, no read
  starts after 15 s, the answer is at most 1 MB, redirects are not followed. One request at a time: a second click
  waits for the first answer.
- **What is believed**: status 200 and a JSON object with `draft` and `prerelease` false and a `tag_name` that is a
  plain `1.2.3` or `v1.2.3`. Anything else is "couldn't check". Only the version number is used. The button opens a fixed
  address in the browser, never one from the answer.
- **What it never does**: check by itself, at start or on a timer; download, replace or start anything.
- **Games**: in game mode the window closes and can't open. While a listed game runs, in front or not, the click is answered with
  "not while a game is running" and nothing is sent.

The states are in the About window: checking, up to date, version X available (Open Release Page), couldn't check (Try
Again).

## Consequences
- Users have to look themselves. Accepted: the check is for people who want it.
- If the repository is renamed, GitHub answers with a redirect and old versions say "couldn't check".
- GitHub allows a limited number of requests per address and hour without sign-in; past it the window says so.
- A release has to be published (not a draft or pre-release) with a `vX.Y.Z` tag to be found.

Related: [[Game and Anti-cheat Safety]], [[Architecture Overview]], [[Build and Install]]
