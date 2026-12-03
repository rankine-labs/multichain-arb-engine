#!/usr/bin/env bash
# ============================================================================
# analysis-jobs.sh: the read-only report analyses, run in the BACKGROUND.
#
# Plain English:
#   sniper-cron.sh used to run these inline, and they can take minutes on
#   big files. That held the cron lock, which delayed the 15-minute GitHub
#   report and GitHub-applied live restarts. Now the cron starts this script
#   detached; it re-runs each analysis only when its cached output is stale,
#   one at a time, under its own lock. The report just shows the cache files.
#   Read-only: no keys, no transactions, nothing touches the live process.
#
# Usage (from ~/sniper-bin): setsid nohup bash deploy/analysis-jobs.sh &
# ============================================================================
cd "$(dirname "$0")/.." || exit 0
exec 7> .analysis-jobs.lock
flock -n 7 || exit 0   # one copy at a time

L1="paper-out/live1"
# stale FILE MINUTES SCRIPT: true when FILE is missing, older than MINUTES,
# or older than the script that makes it (new code -> fresh numbers).
stale() { [ ! -f "$1" ] || [ -n "$(find "$1" -mmin +"$2" 2>/dev/null)" ] || [ "$3" -nt "$1" ]; }
# run SCRIPT OUT TIMEOUT: run a script on live1, keep the old cache on failure.
run() { timeout "$3" nice python3 -I "$1" "$L1" > "$2.tmp" 2>&1 && mv "$2.tmp" "$2" || mv "$2.tmp" "$2.err"; }

if [ -f "$L1/paper_trades.jsonl" ]; then
  stale paper-out/rules-backtest.txt 360 deploy/rules-backtest.py && run deploy/rules-backtest.py paper-out/rules-backtest.txt 300
  stale paper-out/live-gap.txt 120 deploy/live-gap.py && run deploy/live-gap.py paper-out/live-gap.txt 600
  stale paper-out/paper-insights.txt 360 deploy/paper-insights.py && run deploy/paper-insights.py paper-out/paper-insights.txt 600
fi
if grep -q '"sell_nothing"' "$L1/live_trades.jsonl" 2>/dev/null; then
  stale paper-out/vanished-check.txt 60 deploy/vanished-check.py && run deploy/vanished-check.py paper-out/vanished-check.txt 300
fi
stale paper-out/unknown-v4.txt 1440 deploy/unknown-v4.py && run deploy/unknown-v4.py paper-out/unknown-v4.txt 900
exit 0
