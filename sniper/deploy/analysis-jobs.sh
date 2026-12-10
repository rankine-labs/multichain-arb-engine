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

# Why live transactions reverted (replayed on chain), every 30 min.
if grep -q "reverted" live.log 2>/dev/null; then
  stale paper-out/revert-check.txt 30 deploy/revert-check.py && run deploy/revert-check.py paper-out/revert-check.txt 300
fi
# Wallet token moves (USDG/WETH in and out), hourly.
stale paper-out/wallet-moves.txt 60 deploy/wallet-moves.py && run deploy/wallet-moves.py paper-out/wallet-moves.txt 300
if [ -f "$L1/paper_trades.jsonl" ]; then
  stale paper-out/rules-backtest.txt 360 deploy/rules-backtest.py && run deploy/rules-backtest.py paper-out/rules-backtest.txt 300
  stale paper-out/live-gap.txt 360 deploy/live-gap.py && run deploy/live-gap.py paper-out/live-gap.txt 600
  stale paper-out/paper-insights.txt 360 deploy/paper-insights.py && run deploy/paper-insights.py paper-out/paper-insights.txt 600
fi
if grep -q '"sell_nothing"' "$L1/live_trades.jsonl" 2>/dev/null; then
  stale paper-out/vanished-check.txt 60 deploy/vanished-check.py && run deploy/vanished-check.py paper-out/vanished-check.txt 300
fi
# V4 pool keys catch-up (pools created since the last read), hourly, on the
# free public node (read-only). The running bot re-reads the file every
# 10 min. Result line goes to v4-catchup.log; the report shows its tail.
if [ -f deploy/v4-history.py ] && [ -f paper-out/v4_history_progress.json ] && stale paper-out/v4-catchup.stamp 60 deploy/v4-history.py; then
  V4_RESCAN_FROM=118000000 SNIPER_RHC_HTTP="https://rpc.mainnet.chain.robinhood.com" timeout 1800 nice python3 deploy/v4-history.py paper-out > /dev/null 2>> v4-catchup.log \
    && echo "ok $(date -u '+%m-%d %H:%M')" > paper-out/v4-catchup.stamp || echo "FAILED $(date -u '+%m-%d %H:%M')" > paper-out/v4-catchup.stamp
fi
stale paper-out/unknown-v4.txt 1440 deploy/unknown-v4.py && run deploy/unknown-v4.py paper-out/unknown-v4.txt 900
exit 0
