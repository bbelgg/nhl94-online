# Smooth play: test checklist

The checklist for real screens and real players (what docs/SMOOTH_PLAY_PLAN.md
section 5 could not check with bots) is the site's test page, `test.html`
(source: [web/test.html](../web/test.html)). Testers tick what they checked,
write what they saw and press Send there.

- While a game runs, the page records the frame pacing and sound numbers every
  30 seconds in the browser ([web/measure.js](../web/measure.js)); they go with
  the next report, so testers don't need the console. `report()` in the console
  still prints the current window.
- Reports are stored by [web/server/nhl94reports.mjs](../web/server/nhl94reports.mjs)
  behind nginx (`/api/report`), one JSON line each, without the sender's IP
  address. Install it and read the reports with
  [web/deploy/deploy_reports.sh](../web/deploy/deploy_reports.sh)
  (`install`, `fetch`).
- What the numbers mean: `lock_k` ticks per screen refresh when locked (0 =
  not locked), `slips` repeated or skipped frames, `p99` the slowest 1 % of
  frame times (target below 14 ms), `audio_underruns` sound gaps.
