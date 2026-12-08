#!/usr/bin/env python3
# ============================================================================
# paper-insights.py: where does the paper strategy make and lose money?
# Read-only.
#
# Plain English:
#   Takes the last N days of main-group paper trades (live's paper twin),
#   joins each with the facts recorded when it was bought (pool age,
#   creator share, bundle share, buy/sell flow before entry) and slices the
#   results many ways, at the live size ($5). Also counts the buy signals we
#   SKIP, by reason, so we can see where more signals could come from.
#   Each line: trades | % won | $ total | $ per trade.
#
# Usage (from ~/sniper-bin):
#   python3 -I deploy/paper-insights.py paper-out/live1
#   SIZE=5 DAYS=7 python3 -I deploy/paper-insights.py paper-out/live1
# ============================================================================
import collections
import json
import os
import sys
import time

TORONTO = -5 * 3600
BLOCK_S = 0.11426
REF_BLOCK = 121975155
REF_UNIX = 1795496358


def unix_of(block):
    return REF_UNIX + (block - REF_BLOCK) * BLOCK_S


def rows(path, must=None):
    if not os.path.exists(path):
        return
    for line in open(path, errors="replace"):
        if must and not any(m in line for m in must):
            continue
        try:
            yield json.loads(line)
        except ValueError:
            continue


def bucket(v, edges, labels):
    """Label of the first edge v is below (last label if none)."""
    if v is None:
        return "unknown"
    for e, l in zip(edges, labels):
        if v < e:
            return l
    return labels[-1]


class Tab:
    """Trades, wins and $ per label."""

    def __init__(self, title):
        self.title, self.d = title, collections.defaultdict(lambda: [0, 0, 0.0])

    def add(self, label, net):
        c = self.d[label]
        c[0] += 1
        c[1] += net > 0
        c[2] += net

    def show(self, order=None, min_n=5):
        print(self.title)
        keys = order or sorted(self.d, key=lambda k: -self.d[k][2])
        for k in keys:
            if k not in self.d or self.d[k][0] < min_n:
                continue
            n, w, usd = self.d[k]
            print(f"  {str(k):24s} {n:5d} | {100 * w / n:3.0f}% | {usd:+8.2f} | {usd / n:+.3f}/trade")


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "paper-out/live1"
    size = float(os.environ.get("SIZE", "5"))
    days = float(os.environ.get("DAYS", "7"))
    since = time.time() - days * 86400

    # Facts recorded at buy time (taken signal rows), and skip reasons.
    facts = {}
    skips = collections.Counter()
    for r in rows(os.path.join(out, "signals.jsonl"), ('"taken"',)):
        b = r.get("block")
        if not isinstance(b, int) or unix_of(b) < since:
            continue
        if r.get("taken") is True:
            facts[(r.get("pool"), b)] = r
        elif r.get("taken") is False and r.get("group") != "young":
            skips[(r.get("why") or "?").split(" (")[0].split(":")[0][:34]] += 1

    trades = []
    for t in rows(os.path.join(out, "paper_trades.jsonl")):
        if t.get("group") == "young" or not isinstance(t.get("net_usd"), (int, float)) or "open_block" not in t:
            continue
        if unix_of(t["open_block"]) < since:
            continue
        t["_net"] = t["net_usd"] * size / (t.get("usd_in") or 100.0)
        t["_f"] = facts.get((t.get("pool"), t["open_block"]), {})
        trades.append(t)
    trades.sort(key=lambda t: t["open_block"])
    if not trades:
        print("paper insights: no trades")
        return
    tot = sum(t["_net"] for t in trades)
    wins = sum(t["_net"] > 0 for t in trades)
    print(f"paper insights: {len(trades)} trades, last {days:g} days, at ${size:g}: {100 * wins / len(trades):.0f}% won, {tot:+.2f} "
          f"({len(facts)} with buy-time facts)")

    venue = Tab("by pool type:")
    hour = Tab("by Toronto time of day:")
    age = Tab("by coin (pool) age at buy:")
    nth = Tab("by how many times we already traded this coin today:")
    flow = Tab("by buyers vs sellers before entry:")
    creator = Tab("by creator's share of supply:")
    bundle = Tab("by share bought in the launch bundle:")
    exits = Tab("by exit:")
    per_day = collections.Counter()
    stops = {"3": 0.0, "5": 0.0, "7": 0.0}
    have_shadow = 0
    for t in trades:
        n, f, rug = t["_net"], t["_f"], (t["_f"].get("rug") or {})
        venue.add(f"{t.get('venue')}/{t.get('base')}", n)
        h = time.gmtime(unix_of(t["open_block"]) + TORONTO).tm_hour
        hour.add(bucket(h, [4, 8, 12, 16, 20, 24], ["00-04", "04-08", "08-12", "12-16", "16-20", "20-24"]), n)
        a = rug.get("pool_age_s")
        age.add(bucket(a, [3600, 3 * 3600, 12 * 3600, 48 * 3600, 1e12], ["<1 h", "1-3 h", "3-12 h", "12-48 h", ">48 h"]), n)
        d = time.strftime("%m-%d", time.gmtime(unix_of(t["open_block"]) + TORONTO))
        k = (d, (t.get("token") or "").lower())
        per_day[k] += 1
        nth.add(bucket(per_day[k], [2, 4, 7, 11, 1e9], ["1st", "2nd-3rd", "4th-6th", "7th-10th", "11th+"]), n)
        pf = t.get("pre_flow") or {}
        b, s = pf.get("buys") or 0, pf.get("sells") or 0
        flow.add(bucket(b / s if s else 99, [1, 2, 4, 1e9], ["sellers >= buyers", "buyers 1-2x", "buyers 2-4x", "buyers 4x+"]), n)
        cs = rug.get("creator_share")
        creator.add(bucket(cs, [0.001, 0.05, 0.2, 2], ["~0%", "0-5%", "5-20%", "20%+"]), n)
        bs = rug.get("bundle_share")
        bundle.add(bucket(bs, [0.001, 0.1, 0.3, 2], ["~0%", "0-10%", "10-30%", "30%+"]), n)
        exits.add(t.get("reason"), n)
        sh = t.get("shadow_sl") or {}
        if sh:
            # shadow value = net if sold when the price first crossed that
            # stop; missing = never crossed, so the trade ends as it did.
            # (Approximate for stops wider than the real one.)
            have_shadow += 1
            for x in stops:
                v = sh.get(x)
                stops[x] += (v if isinstance(v, (int, float)) else t["net_usd"]) * size / (t.get("usd_in") or 100.0)
    for tab in (venue, hour, age, nth, flow, creator, bundle, exits):
        tab.show(order=None if tab not in (hour, age, nth) else
                 {hour: ["00-04", "04-08", "08-12", "12-16", "16-20", "20-24"],
                  age: ["<1 h", "1-3 h", "3-12 h", "12-48 h", ">48 h", "unknown"],
                  nth: ["1st", "2nd-3rd", "4th-6th", "7th-10th", "11th+"]}[tab])
    if have_shadow:
        print(f"stop-loss level, approx (same {have_shadow} trades): " + " | ".join(f"{x}%: {v:+.2f}" for x, v in stops.items()))
    # Take-profit study (after_exit.jsonl, recorded from Dec 3): after a
    # take-profit sale, how high did the chart go within one more hold period?
    tp = [r for r in rows(os.path.join(out, "after_exit.jsonl")) if r.get("group") == "main" and r.get("reason") == "take_profit"]
    if tp:
        n = len(tp)
        line = " | ".join(f"+{x}%: {100 * sum(r['peak_after_pct'] >= x for r in tp) / n:.0f}%" for x in (10, 15, 20, 30))
        back = 100 * sum(r["trough_after_pct"] <= 0 for r in tp) / n
        print(f"after a take-profit ({n} sales), chart went on to reach {line}; fell back below entry {back:.0f}%")
    pk = [t for t in trades if isinstance(t.get("peak_pct"), (int, float))]
    if pk:
        sl = [t for t in pk if t.get("reason") == "stop_loss"]
        if sl:
            print(f"stop-loss trades ({len(sl)}): {100 * sum(t['peak_pct'] >= 3 for t in sl) / len(sl):.0f}% were up 3%+ first, "
                  f"{100 * sum(t['peak_pct'] >= 5 for t in sl) / len(sl):.0f}% up 5%+ first")
    # Exit lab (exit_lab.jsonl, from Dec 4): every exit plan on the same
    # trades, from the chart. Compare plans with each other, per venue.
    lab = [r for r in rows(os.path.join(out, "exit_lab.jsonl")) if r.get("group") == "main" and isinstance(r.get("plans_pct"), dict)]
    if lab:
        lab.sort(key=lambda r: r.get("open_block", 0))
        h = len(lab) // 2
        groups = [(v, [r for r in lab if v == "all" or r.get("venue") == v]) for v in ("all", "v3", "v4")]
        groups += [("1st half", lab[:h]), ("2nd half", lab[h:])]
        # Per-venue halves: a plan must win on its venue in both halves.
        for v in ("v3", "v4"):
            vl = [r for r in lab if r.get("venue") == v]
            vh = len(vl) // 2
            groups += [(f"{v} 1st half", vl[:vh]), (f"{v} 2nd half", vl[vh:])]
        # Wider trails were added Dec 6: compare them on the trades that have them.
        wide = [r for r in lab if "trail10_5" in r["plans_pct"]]
        if len(wide) >= 10:
            wide.sort(key=lambda r: r.get("open_block", 0))
            wparts = [(v, [r for r in wide if v == "all" or r.get("venue") == v]) for v in ("all", "v3", "v4")]
            for v in ("v3", "v4"):
                vl = [r for r in wide if r.get("venue") == v]
                wparts += [(f"{v} 1st half", vl[:len(vl) // 2]), (f"{v} 2nd half", vl[len(vl) // 2:])]
            for ven, part in wparts:
                if len(part) >= 10:
                    tot = {n: sum(r["plans_pct"][n] for r in part) for n in ("tp5", "tp20", "trail", "trail5_5", "trail8_4", "trail10_5")}
                    print(f"exit lab wide trails {ven} ({len(part)} trades): " + " | ".join(f"{n} {v:+.0f}" for n, v in tot.items()) + f"  -> best {max(tot, key=tot.get)}")
        for ven, part in groups:
            if len(part) < 10:
                continue
            names = list(part[0]["plans_pct"])
            tot = {n: sum(r["plans_pct"].get(n, 0) for r in part) for n in names}
            best = max(tot, key=tot.get)
            print(f"exit lab {ven} ({len(part)} trades, sum of % moves): " + " | ".join(f"{n} {tot[n]:+.0f}" for n in names) + f"  -> best {best}")
    # Size study: every main trade is also priced (buy at entry, sell at
    # the same exit moment) at each size in SNIPER_SIZES. Rows have
    # "ladder_for" in paper_trades.jsonl. Shows what bigger trades would
    # really make after our own price impact.
    lad = [r for r in rows(os.path.join(out, "paper_trades.jsonl"), ('"ladder_for"',))
           if r.get("group") != "young" and isinstance(r.get("ladder"), list) and unix_of(r.get("open_block") or 0) >= since]
    if lad:
        by = collections.defaultdict(lambda: [0, 0, 0.0])
        for r in lad:
            for e in r["ladder"]:
                u, n = e.get("usd"), e.get("net")
                if isinstance(u, (int, float)) and isinstance(n, (int, float)):
                    c = by[u]
                    c[0] += 1
                    c[1] += n > 0
                    c[2] += n
        print(f"size study ({len(lad)} trades; real quotes at each size, same exit moment):")
        for u, c in sorted(by.items()):
            # % per trade = average net as a share of the size (shows impact eating the edge).
            print(f"  ${u:>6g}: {c[0]:4d} trades {100 * c[1] / c[0]:3.0f}% won | total {c[2]:+9.2f} | {100 * c[2] / c[0] / u:+.2f}% per trade")
    print("signals skipped (main group), top reasons: " + ", ".join(f"{k} {v}" for k, v in skips.most_common(10)))


if __name__ == "__main__":
    main()
