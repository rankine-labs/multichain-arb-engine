#!/usr/bin/env python3
# ============================================================================
# live-gap.py: why does live lose while its paper twin wins? Read-only.
#
# Plain English:
#   The live process runs a paper twin: every paper buy (main group) is
#   either mirrored with real money, refused by live (a "live_skip" row in
#   signals.jsonl, with the reason), or lost in between (live not running,
#   buy error). This script matches every paper trade to what live did and
#   adds up the PAPER result of each group at the live size ($5), per
#   Toronto day. If the trades live took were losers on paper too, live is
#   picking the wrong subset; the skip reasons show which rule did it.
#
# Usage (from ~/sniper-bin):
#   python3 -I deploy/live-gap.py paper-out/live1
#   SIZE=5 DAYS=8 python3 -I deploy/live-gap.py paper-out/live1
# ============================================================================
import collections
import json
import os
import sys
import time

TORONTO = -5 * 3600       # fixed UTC-5 (no DST in Dec)
BLOCK_S = 0.11426
REF_BLOCK = 121975155     # block at 2026-11-24 04:59:18 UTC
REF_UNIX = 1795496358


def unix_of(block):
    return REF_UNIX + (block - REF_BLOCK) * BLOCK_S


def day_of(block):
    return time.strftime("%a %b %d", time.gmtime(unix_of(block) + TORONTO))


def rows(path, must=None):
    """JSON rows of a .jsonl file; only lines containing one of `must` are parsed."""
    if not os.path.exists(path):
        return
    for line in open(path, errors="replace"):
        if must and not any(m in line for m in must):
            continue
        try:
            yield json.loads(line)
        except ValueError:
            continue


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "paper-out/live1"
    size = float(os.environ.get("SIZE", "5"))
    days = float(os.environ.get("DAYS", "8"))
    since_block = REF_BLOCK + (time.time() - days * 86400 - REF_UNIX) / BLOCK_S

    # 1. Live refusals: a live_skip row is written just before the paper
    #    "taken" row of the same pool, which carries the rush block.
    skipped = {}
    pending = None
    for r in rows(os.path.join(out, "signals.jsonl"), ('live_skip', '"taken": true', '"taken":true')):
        if "live_skip" in r:
            pending = (r.get("pool"), r["live_skip"])
        elif r.get("taken") is True:
            if pending and pending[0] == r.get("pool"):
                why = pending[1].split(" (")[0].split(":")[0][:40]
                skipped[(r.get("pool"), r.get("block"))] = why
            pending = None

    # 2. Live buys, keyed by the rush block they followed.
    bought, failed = set(), collections.Counter()
    by_time = collections.defaultdict(list)   # pool -> buy times (older records: no rush block)
    for r in rows(os.path.join(out, "live_trades.jsonl"), ('"buy', )):
        if r.get("event") == "buy":
            rb = (r.get("timing") or {}).get("rush_block")
            if rb:
                bought.add((r.get("pool"), rb))
            elif (r.get("pos") or {}).get("opened_unix"):
                by_time[r.get("pool")].append(r["pos"]["opened_unix"])
        elif r.get("event") == "buy_failed":
            failed[r.get("venue")] += 1

    # 3. Paper trades (main group), grouped by what live did.
    tab = collections.defaultdict(lambda: collections.defaultdict(lambda: [0, 0, 0.0]))  # day -> group -> [n, wins, $]
    total = collections.defaultdict(lambda: [0, 0, 0.0])
    for t in rows(os.path.join(out, "paper_trades.jsonl")):
        if t.get("group") == "young" or not isinstance(t.get("net_usd"), (int, float)) or "open_block" not in t:
            continue
        if t["open_block"] < since_block:
            continue
        key = (t.get("pool"), t["open_block"])
        near = any(abs(unix_of(t["open_block"]) - u) < 60 for u in by_time.get(t.get("pool"), ()))
        if key in bought or near:
            g = "LIVE BOUGHT"
        elif key in skipped:
            g = "live refused: " + skipped[key]
        else:
            g = "live never saw it (off/stuck/error)"
        g += f" [{t.get('venue', '?')}]"
        net = t["net_usd"] * size / (t.get("usd_in") or 100.0)
        for cell in (tab[day_of(t["open_block"])][g], total[g]):
            cell[0] += 1
            cell[1] += net > 0
            cell[2] += net

    print(f"live gap: paper-twin trades by what live did with them (paper result at ${size:g}/trade, last {days:g} days)")
    print("ALL DAYS")
    for g, (n, w, usd) in sorted(total.items(), key=lambda kv: -kv[1][0]):
        print(f"  {g:52s} {n:5d} trades {100 * w / n:3.0f}% won {usd:+8.2f}")
    if failed:
        print("  live buy_failed records: " + ", ".join(f"{v} {n}" for v, n in failed.items()))
    for d in sorted(tab, key=lambda d: time.strptime(d + " 2026", "%a %b %d %Y"))[-4:]:
        print(d)
        for g, (n, w, usd) in sorted(tab[d].items(), key=lambda kv: -kv[1][0])[:6]:
            print(f"  {g:52s} {n:5d} trades {100 * w / n:3.0f}% won {usd:+8.2f}")


if __name__ == "__main__":
    main()
