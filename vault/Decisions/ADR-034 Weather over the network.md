---
tags: [adr]
status: accepted
date: 2026-12-20
---
# ADR-034 Weather over the network

## Context
A Weather widget needs data Windows does not offer to other programs, so it has to come from a server. Until now
no widget used the network. The rules it must not break: nothing polls, nothing runs while a game does
([[Game and Anti-cheat Safety]]), and nothing about the user leaves the PC without being asked for.

## Decision
### Opt-in
Nothing goes out until the user adds a Weather widget **and** picks a city for it (right-click > Edit "Weather"…).
A widget without a city says so and asks for nothing. Removing the widget ends it.

### The source
[Open-Meteo](https://open-meteo.com): no key, no account. Its free service is for non-commercial use, under 10,000 calls a day, and
the data is under CC BY 4.0, which asks for a link next to the data. The link is in the widget's right-click menu and
in its options; the large size names Open-Meteo.com on the widget. City names come from its geocoding service (GeoNames).

### What is sent
| When | To | What |
|---|---|---|
| Return in the options' city field | `geocoding-api.open-meteo.com` | the typed name, once |
| a visible widget's weather is due | `api.open-meteo.com` | the city's latitude and longitude, rounded to 2 decimals |

Plus the user agent `Aroot`. No cookies, sign-in, referrer, identifier or PC location; redirects are not followed
(`system/http.rs`: WinHTTP, HTTPS only, a bounded answer, time limits). The server sees the PC's IP address, as
with any request. The log never names the place.

### When
- At most every **30 minutes** per place, and only while a widget that shows it is on screen and not wholly under
  the front window. Never in game mode, nor while a listed game runs behind another window (`system/http.rs` looks
  before every request).
- One one-shot timer waits for the next time; with no such widget there is none. It goes by a clock that counts
  sleep, so old weather is asked for at once after a resume.
- A listed game that runs behind another window: looked at again every 5 minutes.
- Errors wait 5 minutes, doubled each time up to 2 hours; a network that comes back or a click on the widget tries
  again (at the earliest a minute after the last try).
- Removing a widget and adding it again, switching the widgets off and on, or choosing another city and the old one
  again does not ask sooner: the last 16 places no widget shows are remembered, in memory, until their next time.
- Each request runs on a short-lived worker.

### What is kept
The last answer, in memory only. While newer data can't be had the widget keeps showing it, with its age once it is
older than 65 minutes. Two widgets with one city share it.

## Consequences
- Users of a commercial product would need Open-Meteo's paid service: the endpoint is one constant.
- After Aroot restarts the first weather takes one request; nothing is cached on disk.
- Location services are not used: the city is typed.

## Related
[[HIG Widgets]], [[Configuration]], [[Event Model]], [[ADR-030 Taskbar guard and helper processes]] (the Open dialog for a
Reminders note runs in a helper process too)
