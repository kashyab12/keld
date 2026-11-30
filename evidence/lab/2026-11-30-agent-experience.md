# Fresh agents on real apps, lab Graviton (2026-11-30)

Each round, three fresh coding agents (Claude, no prior context) got a Linux
arm64 box (c8g.4xlarge, `graviton` in [docs/lab.md](../../docs/lab.md)) with
these staged on it:

- Apple's iOS 27.2 runtime root and Xcode's device types
- Sable's agent
- three app builds: SandboxDemo, InputLab, and Forecast, an original app
  broken on purpose (`modules/sable/fixtures/sim/apps/Forecast`, which lacks a
  required Info.plist key)

Each agent had only AGENTS.md, llms.txt and whatever the installed tool
printed. The tasks:

1. Install Sable.
2. Import the runtime.
3. Create an 'iPhone 17 Pro' on iOS 27.2.
4. Run SandboxDemo and tap + twice.
5. Run InputLab, type into its field and scroll.
6. Take framed screenshots with touch circles.
7. Diagnose and fix Forecast.

Each agent was its own Linux user with its own daemon, and the three ran at
the same time. Times are wall-clock seconds from `date +%s` on the box, and
include the agent's reading and recovery.

## Round 1: main at ae4a67d (install from GitHub)

| Agent | Install | Import | Phone | SandboxDemo | InputLab | Forecast | Total | Outcome |
|---|---|---|---|---|---|---|---|---|
| 1 | 24 | 24 | 6 | 36 | 112 | 50 | 257 | all done |
| 2 | ~45 | ~20 | ~10 | ~25 | ~150 | ~40 | ~317 | all done |
| 3 | 23 | 29 | 14 | 36 | 113 | ~40 | ~282 | InputLab partly: froze after typing |

Every agent hit all of these, now fixed (commit 82fe32a):

- `sable --help` and `sable info` said real apps "do not render yet".
- There was no per-command help, and no user guide for importing a runtime.
  The real-runtime doc covers engine internals.
- `--output` was silently ignored on `run`, `type`, `key` and `swipe`, and
  `--frame` on actions.
- A framed screenshot reported 402x874 and didn't say where the screen sits.
- `app_failed` showed backtrace lines instead of `Fatal error:`, and its hint
  talked about sable-profile.
- The app's `print()` output was lost: stdout was fully buffered when the app
  crashed.
- Logs were flooded with `unimplemented ... purgable_control` lines.
- The app froze after typing then swiping, and Sable reported nothing.
- `type`, `key` and `swipe` printed raw JSON.

Two agents also hit: the licence text read like a refusal; `device ls` had
no device-type column; the installer's PATH note was alarming.

## Round 2: sable-agent-real at 93745f8 (install from that tree)

| Agent | Install | Import | Phone | SandboxDemo | InputLab | Forecast | Total | Outcome |
|---|---|---|---|---|---|---|---|---|
| 4 (CLI) | 54* | 21 | 8 | 32 | 70 | 40 | 225 | all done |
| 5 (MCP over HTTP) | 73* | 14 | 83 | 34 | ~100 | 48 | 401 | all done |
| 6 (CLI) | 56* | 16 | 15 | 25 | 70 | 39 | 271 | all done |

\* Includes 20–50 s lost to the installer failing on the read-only source
tree it was given (`SABLE_SRC`). That is an artifact of this test's staging,
and also a real bug, now fixed. The build itself took 16–17 s.

What round 2 confirmed:

- `sable docs real-apps` alone was enough to go from install to a driven app.
- Taps landed at screenshot coordinates.
- The framed screenshot states the screen offset.
- Each action prints its frame count.
- The stuck warning, `STUCK` in `device ls` and the relaunch hint made recovery
  from the freeze obvious.
- The app's output now appears in `sable logs`.
- Forecast went from crash to fixed in 30–40 s.

Fixed after round 2 (d646d47, d6978f5):

- The installer now builds in a temp directory when the source is read-only,
  and has `--help`.
- `app_failed` now leads with the app's own line before the fatal error
  ("ForecastServer is missing from Info.plist").
- The false stuck warning on a text field's first focus is gone: Sable waits
  3 s more for a frame.
- Action screenshots after `type` and `key` lagged one step; key events now
  settle on a 0.9 s quiet spell.
- The import now confirms the agent and the device types.
- MCP action results now carry `screen_in_image`.
- New warnings when key presses draw nothing, and after three silent actions
  (a main thread blocked on a lock, not spinning).

Checked by hand after the fixes, as a seventh new user:

- Install from a read-only tree took 22 s.
- The import printed its agent, its 89 device types and the next command.
- The Forecast `app_failed` led with the configuration line.
- In InputLab, the field tap, typing and Return drew frames with no false
  warning.

## Open: the freeze after typing then swiping (engine)

InputLab, fresh launch:

```
sable tap 200 128; sable type 'hi sable'; sable key return
sable swipe 200 380 200 220
```

The swipe draws nothing in 3 of 3 runs. The app spins at about 130% CPU,
and no touch reaches the app (no "scroll drag" line in its log).

Ending editing first (`key escape`, or a tap outside the field) doesn't
avoid it. In another run the app blocked instead: its main thread slept in a
futex right after "editing began", typing never arrived, and CPU was idle.

Sable now warns in both cases. The fix belongs to the engine's update-cycle
work.
