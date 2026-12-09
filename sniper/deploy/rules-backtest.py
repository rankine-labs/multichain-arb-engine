#!/usr/bin/env python3
# ============================================================================
# rules-backtest.py: would the new live settings have helped? Read-only.
#
# Plain English:
#   Replays every recorded main-group paper trade (young test excluded) in
#   block order, scaled to the live trade size ($5 by default), and applies
#   what live would actually do:
#     - V3 10-minute cooldown after a stop-loss (already live)
#     - up to N positions open at once (1 = today's live)
#     - daily loss cap: a buy is allowed only if
#           -(today's realized) + size * (open positions + 1) <= cap
#       (same rule as live; resets at UTC midnight)
#     - optional per-coin rules (the ones just built):
#         stop-streak: 3 stop-losses on a coin within 30 min -> coin blocked
#                      until UTC midnight
#         repeat-buy:  max 3 buys of a coin per 30 min
#   Skipped trades simply don't happen. Paper fills are optimistic (no
#   missed fills, no vanished coins), so read the numbers as "relative",
#   not as a promise.
#
# Usage (from ~/sniper-bin):
#   python3 -I deploy/rules-backtest.py paper-out/live1 [more run folders]
#   SIZE=5 DAYS=7 python3 -I deploy/rules-backtest.py paper-out/live1
# ============================================================================
import collections
import json
import os
import sys
import time

BLOCK_S = 0.11426          # measured Robinhood Chain seconds per block
REF_BLOCK = 121975155      # block at 2026-11-24 04:59:18 UTC (from the wallet export)
REF_UNIX = 1795496358      # same moment as unix seconds
V3_COOL_S = 600            # V3 cooldown after a stop-loss (live setting)


def unix_of(block):
    """Approximate unix seconds of a block."""
    return REF_UNIX + (block - REF_BLOCK) * BLOCK_S


def load(dirs, days):
    """Closed main-group paper trades from the run folders, de-duplicated,
    limited to the last `days` days, sorted by open block."""
    seen, out = set(), []
    since = time.time() - days * 86400
    for d in dirs:
        p = os.path.join(d, "paper_trades.jsonl")
        if not os.path.exists(p):
            continue
        for line in open(p):
            try:
                t = json.loads(line)
            except ValueError:
                continue
            if not isinstance(t.get("net_usd"), (int, float)) or "open_block" not in t or t.get("group") == "young":
                continue
            if unix_of(t["open_block"]) < since:
                continue
            key = (t["open_block"], (t.get("token") or "").lower())
            if key in seen:
                continue
            seen.add(key)
            t["_open"] = unix_of(t["open_block"])
            t["_close"] = unix_of(t.get("close_block") or t["open_block"] + 525)  # ~60 s if missing
            out.append(t)
    # Buy-time facts (pool age) from the paper "taken" signal rows.
    ages = {}
    for d in dirs:
        p = os.path.join(d, "signals.jsonl")
        if not os.path.exists(p):
            continue
        for line in open(p, errors="replace"):
            if '"taken": true' not in line and '"taken":true' not in line:
                continue
            try:
                r = json.loads(line)
            except ValueError:
                continue
            rug = r.get("rug") if isinstance(r, dict) else None
            a = rug.get("pool_age_s") if isinstance(rug, dict) else None
            if isinstance(a, (int, float)):
                ages[(r.get("pool"), r.get("block"))] = a
    for t in out:
        t["_age"] = ages.get((t.get("pool"), t["open_block"]))
    out.sort(key=lambda t: t["open_block"])
    return out


def replay(trades, size, max_open, cap, streak=0, buys_max=0, streak_win=1800, day_max=0, flow_max=0.0, min_age=0, skip_hours=(), v4_cool=0):
    """Replay with the live rules. streak = stop-losses in 30 min that block a
    coin till UTC midnight (0 = off); buys_max = max buys of a coin per 30 min
    (0 = off). Returns (kept trades with scaled net, skip counts)."""
    opens = []                               # (close time, coin) of open positions
    realized = collections.defaultdict(float)  # UTC day -> realized $ (closed so far)
    pending = []                             # (close time, day, net) not yet realized
    stops = collections.defaultdict(list)    # coin -> stop-loss close times
    buys = collections.defaultdict(list)     # coin -> buy times
    blocked_until = {}                       # coin -> unix time
    last_v3_stop = {}
    last_v4_stop = {}                        # coin -> close time
    kept, skips = [], collections.Counter()
    for t in trades:
        now = t["_open"]
        coin = (t.get("token") or "").lower()
        # Close anything finished by now (realize its result on its close day).
        opens = [o for o in opens if o[0] > now]
        still = []
        for c, d, n in pending:
            if c <= now:
                realized[d] += n
            else:
                still.append((c, d, n))
        pending = still
        day = int(now // 86400)
        if streak and blocked_until.get(coin, 0) > now:
            skips["stop-streak block"] += 1
            continue
        # V4 re-entry cooldown after a stop-loss (test; live has none on V4).
        if v4_cool and t.get("venue") == "v4" and coin in last_v4_stop and now - last_v4_stop[coin] < v4_cool:
            skips["v4 cooldown"] += 1
            continue
        if t.get("venue") == "v3" and coin in last_v3_stop and now - last_v3_stop[coin] < V3_COOL_S:
            skips["v3 cooldown"] += 1
            continue
        # Minimum pool age (unknown age counts as too young).
        if min_age and (t.get("_age") is None or t["_age"] < min_age):
            skips["pool younger than min"] += 1
            continue
        # Toronto hours to sit out.
        if skip_hours and time.gmtime(now - 5 * 3600).tm_hour in skip_hours:
            skips["hour off"] += 1
            continue
        # Per-coin daily limit (Toronto day): at most day_max trades.
        if day_max and len([b for b in buys[coin] if int((b - 5 * 3600) // 86400) == int((now - 5 * 3600) // 86400)]) >= day_max:
            skips["coin day limit"] += 1
            continue
        # Rush already one-sided: buyers >= flow_max x sellers before entry.
        pf = t.get("pre_flow") or {}
        if flow_max and (pf.get("buys") or 0) >= flow_max * max(pf.get("sells") or 0, 1):
            skips["one-sided rush"] += 1
            continue
        if buys_max and len([b for b in buys[coin] if now - b < 1800]) >= buys_max:
            skips["repeat-buy limit"] += 1
            continue
        if any(c == coin for _, c in opens):
            skips["coin already open"] += 1
            continue
        if len(opens) >= max_open:
            skips["slots full"] += 1
            continue
        if -realized[day] + size * (len(opens) + 1) > cap:
            skips["daily cap"] += 1
            continue
        usd_in = t.get("usd_in") or 100.0
        net = t["net_usd"] * size / usd_in
        kept.append((t, net))
        opens.append((t["_close"], coin))
        pending.append((t["_close"], int(t["_close"] // 86400), net))
        buys[coin].append(now)
        if t.get("reason") == "stop_loss":
            if t.get("venue") == "v3":
                last_v3_stop[coin] = t["_close"]
            elif t.get("venue") == "v4":
                last_v4_stop[coin] = t["_close"]
            s = [x for x in stops[coin] if t["_close"] - x < streak_win] + [t["_close"]]
            stops[coin] = s
            if streak and len(s) >= streak:
                blocked_until[coin] = (int(t["_close"] // 86400) + 1) * 86400
                stops[coin] = []
    return kept, skips


def line(name, kept, skips):
    """One summary line: total, trades, win rate, worst day, max drawdown."""
    by_day = collections.defaultdict(float)
    eq = peak = dd = 0.0
    wins = 0
    for t, n in kept:
        by_day[time.strftime("%m-%d", time.gmtime(t["_close"]))] += n
        eq += n
        peak = max(peak, eq)
        dd = min(dd, eq - peak)
        wins += n > 0
    tot = sum(n for _, n in kept)
    wr = 100 * wins / len(kept) if kept else 0
    worst = min(by_day.values()) if by_day else 0
    top = ", ".join(f"{k} {v}" for k, v in skips.most_common(3))
    return f"{name:30s} {tot:+7.2f} | {len(kept):4d} trades {wr:3.0f}% won | worst day {worst:+6.2f} | max dip {dd:+6.2f} | skipped: {top}"


def main():
    size = float(os.environ.get("SIZE", "5"))
    days = float(os.environ.get("DAYS", "7"))
    dirs = sys.argv[1:] or ["paper-out/live1"]
    trades = load(dirs, days)
    if not trades:
        print("rules backtest: no paper trades found in", " ".join(dirs))
        return
    span = (trades[-1]["_open"] - trades[0]["_open"]) / 86400
    print(f"rules backtest: {len(trades)} paper trades over {span:.1f} days, replayed at ${size:g}/trade (paper fills, optimistic)")
    for max_open in (1, 2, 3):
        print(line(f"{max_open} at once, no new rules", *replay(trades, size, max_open, 15)))
    # Stop-streak: N stop-losses on a coin within W minutes -> blocked till
    # UTC midnight. V3 already waits 10 min after each stop, so short windows
    # rarely fire on V3.
    # Live today: 4 stops in 60 min. Cuts tested on top of it.
    live = dict(streak=4, streak_win=3600, v4_cool=120)  # what is live (Dec 9)
    print(line("LIVE NOW (4 stops/60m, V4 cool 2m)", *replay(trades, size, 1, 15, **live)))
    known = sum(t.get("_age") is not None for t in trades)
    print(f"(pool age known for {known} of {len(trades)} trades)")
    for ma in (1800, 3600, 7200):
        print(line(f"+ pool at least {ma // 60} min old", *replay(trades, size, 1, 15, min_age=ma, **live)))
    off = tuple(range(8, 12)) + tuple(range(16, 20))
    print(line("+ off 08-12 & 16-20 Toronto", *replay(trades, size, 1, 15, skip_hours=off, **live)))
    for cool in (60, 300):
        print(line(f"+ V4 cooldown {cool // 60} min after a stop", *replay(trades, size, 1, 15, **{**live, "v4_cool": cool})))
    # Out-of-sample check: first half vs second half of the period.
    half = len(trades) // 2
    for nm, part in (("1st half", trades[:half]), ("2nd half", trades[half:])):
        print(line(f"{nm}: LIVE NOW", *replay(part, size, 1, 15, **live)))
        for cool in (60, 300):
            print(line(f"{nm}: + V4 cooldown {cool // 60} min", *replay(part, size, 1, 15, **{**live, "v4_cool": cool})))
    for streak in ():
        for win in (30, 60, 90):
            print(line(f"{streak} stops in {win}m", *replay(trades, size, 1, 15, streak=streak, streak_win=win * 60)))


if __name__ == "__main__":
    main()
