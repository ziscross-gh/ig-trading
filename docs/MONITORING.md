# MONITORING.md — standing instructions for the engine-monitoring loop

Agent-facing runbook. A recurring monitoring prompt should just say
*"follow docs/MONITORING.md"* plus a short context delta (open positions,
active experiments, pending decisions) — everything stable lives here.

## Each cycle

1. `date -u "+%u %H%M"` → pick the state below.
2. `scripts/engine_status.sh` (and with yesterday's date after midnight UTC if
   positions were open at the rollover). Drill into `/tmp/ig-engine-launchd.log`
   only when the digest shows something that needs it.
3. Report tersely unless something in **Surface** applies. Never repeat old
   summaries; report deltas.

## States and cadence (engine takes new entries 07:00–20:00 UTC; closes happen anytime)

| When (UTC) | State | Wakeup |
|---|---|---|
| Weekday 07:00–20:59 | trading window | ~900 s with open positions or a pending verification; ~1800 s flat/quiet |
| Weekday 21:00–06:59 | overnight | ~3600 s, terse — riders can still close |
| Fri 21:00 → Sun 21:00 | market closed | ~3600 s, terse |
| ~20:00 weekdays | day summary | per-instrument booked P&L + open positions + pending-decision reminders |

## Surface prominently (otherwise: open count + day fills/net + alive)

- Closes: entry→exit, reason, pnl. Classify: trailed/TP win · BE scratch (0.00) ·
  whipsaw stop-out (loss within ~spread-noise distance of entry).
- Engine DEAD / panic / `⚠️ ESCALATE` line in the digest.
- **`DATA: ⚠️ STALE` line in the digest** — the Lightstreamer feed has gone
  silent during market hours (no bar in >20 min). This is the 2026-06-24 /
  2026-06-30 failure mode: the engine runs "alive" but blind (no data → no
  signals → no trades), and it can persist for DAYS. **An autonomous OS-level
  watchdog (`com.igengine.feedwatchdog`, every 2 min) now auto-restarts the
  engine on this within ~22 min** — it should self-heal without you (audit log
  `/tmp/ig-feed-watchdog.log`). If you still see `STALE` persist >25 min, the
  watchdog itself failed: check its log, then manually restart as fallback
  (`launchctl unload && load ~/Library/LaunchAgents/com.igengine.plist`) and
  confirm the next digest shows a fresh bar (`DATA: ... ok`). Report it. Manual
  restart on a confirmed stale feed during market hours remains the one
  exception to "don't restart without approval."
- `too-many-decimal` errors — Fix #6 regression, escalate immediately.
- Risk-gate rejections mentioning risk/reward — per-instrument SL/TP override
  math is off, escalate.
- Entries stacked < 45 min apart on one instrument (evidence for the pending
  entry-spacing suggestion) — flag, don't fix.
- Same-instrument pyramiding (≥3 same-dir legs) or correlated cross-instrument
  USD exposure (≥4 net USD-direction legs) now also auto-alerts to Telegram via
  the autonomous `com.igengine.exposurewatchdog` launchd job (independent of
  this monitoring loop — see AGENTS.md). Still flag it here too; this loop is
  the one that can reason about *why* and whether to propose a fix.
- `exposure-cap blocks N` in the digest 17F line (Phase 18, live 2026-07-07):
  the engine now REJECTS 3rd same-direction legs per instrument and trades
  pushing net USD-direction exposure past 3 legs. Blocks are normal, desired
  behaviour — report the count and what was blocked (grep `Correlated-exposure
  cap` in the log), don't escalate. If a pyramid ≥3 legs or ≥4 net USD legs
  still APPEARS in open positions, the cap failed — escalate that.
- `fx-suspended blocks N` in the 17F line (Phase 19, live 2026-07-18):
  GOLD-only forward test — NEW EURUSD/USDJPY entries are rejected
  (`Entry-disabled epic` in the log). Blocks are desired. Existing FX legs may
  still appear and close normally. If a NEW FX position OPENS after
  2026-07-18, the suspension failed — escalate. Evaluate the test ≈2026-08-01.
- `bypass-adx blocks N` in the 17F line (Phase 20, live 2026-07-23):
  no-H1 VOLATILE bypass entries rejected because ADX < `bypass_min_adx` (22.0) —
  i.e. an M15 signal with no H1 direction confirmation that arrived in no-trend
  chop (`Bypass ADX floor` in the log). Blocks are desired — they're the
  chop-churn entries the 6-week backtest showed were net-negative. Report the
  count; don't escalate. This is expected to be the highest-volume new counter
  since the H1-zero bypass was the dominant GOLD entry path (10/12 last week).
  Watch instead for the inverse: if GOLD entries keep firing AND losing during
  low-ADX periods, the floor isn't gating (check `Bypass ADX floor` is present
  in the log) — flag it. Evaluate alongside GOLD-only ≈2026-08-01.
- Signals repeatedly blocked (H1 gate, trading hours) — count them; they feed
  the standing investigation queue.

## Known noise — do NOT escalate

- 403 `exceeded-account-historical-data-allowance`: weekly REST quota; 17.D
  backoff + tick accumulator handle it.
- Telegram send errors.
- Digest error counters are cumulative for the log day — compare against the
  count already reported, only new ones matter.
- No `Bar analysis` lines for < 18 min is normal M15 cadence, not a stall.
- Daily-trade counter resets on engine restart (restart artifact).

## Hard rules

- NEVER implement strategy/risk/gate changes from monitoring observations —
  propose with evidence and wait for explicit user approval. Track proposals in
  the TASK_TRACKER.md header/pending section.
- Restart (`launchctl unload && load ~/Library/LaunchAgents/com.igengine.plist`)
  only on engine death, a confirmed `DATA: ⚠️ STALE` feed outage, or
  user-approved deploys; say so when you do.
- Reschedule each cycle with the same short prompt (runbook pointer + updated
  context delta) unless the user says stop.
