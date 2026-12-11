#!/usr/bin/env python3
# ============================================================================
# live-summary.py: plain-text summary of REAL (live) trading for the GitHub
# status issue, so live results can be read from anywhere (phone included).
#
# Read-only. It only reads files the live process already writes:
#   <out>/live_trades.jsonl   every live buy/sell (real $, paper twin, timing)
#   <out>/live-ledger.json    today's realised total (the daily cap's view)
#   live.log / live.pid       halts, "not done" buys, whether live is running
# plus the wallet's balances from the FREE public Robinhood Chain node (never
# the paid node, no keys). It never trades, signs or changes anything.
#
# Usage (sniper-cron.sh runs it from ~/sniper-bin):
#   python3 -I deploy/live-summary.py [out_dir]
#   out_dir defaults to the newest paper-out/live*/ folder.
# ============================================================================
import datetime
import glob
import json
import collections
import os
import time
import statistics
import sys
import urllib.request

WALLET = os.environ.get("SNIPER_WALLET", "0xA2462149e3b8894532622c65038905A6Eb0f540f")
PUBLIC_RPC = os.environ.get("SNIPER_PUBLIC_RPC", "https://rpc.mainnet.chain.robinhood.com")
WETH = "0x0bd7d308f8e1639fab988df18a8011f41eacad73"
USDG = "0x5fc5360d0400a0fd4f2af552add042d716f1d168"
TZ = datetime.timezone(datetime.timedelta(hours=-5))   # Toronto (EST)


def newest_out():
    """Newest live output folder (by last change of its trade file)."""
    c = [d for d in glob.glob("paper-out/live*") if os.path.exists(os.path.join(d, "live_trades.jsonl"))]
    return max(c, key=lambda d: os.path.getmtime(os.path.join(d, "live_trades.jsonl"))) if c else None


def rpc(method, params):
    """One call to the free public node. None on any failure."""
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    req = urllib.request.Request(PUBLIC_RPC, body, {"Content-Type": "application/json", "User-Agent": "curl/8.5.0"})
    try:
        with urllib.request.urlopen(req, timeout=8) as r:
            return json.loads(r.read()).get("result")
    except Exception:
        return None


def balances():
    eth = rpc("eth_getBalance", [WALLET, "latest"])
    data = "0x70a08231" + WALLET[2:].lower().rjust(64, "0")      # balanceOf(wallet)
    weth = rpc("eth_call", [{"to": WETH, "data": data}, "latest"])
    usdg = rpc("eth_call", [{"to": USDG, "data": data}, "latest"])
    if eth is None:
        return None
    # None = the node did not answer that call (shown as "?", NOT as 0:
    # Dec 10 a failed read showed USDG 0.00 and looked like a drain).
    return int(eth, 16) / 1e18, (int(weth, 16) / 1e18 if weth else None), (int(usdg, 16) / 1e6 if usdg else None)


def load(out):
    """Sells with a close time and their buy's timing attached, in file order."""
    sells, open_buy = [], {}
    for line in open(os.path.join(out, "live_trades.jsonl")):
        try:
            d = json.loads(line)
        except ValueError:
            continue
        key = (d.get("token") or "").lower()
        if d.get("event") == "buy":
            open_buy[key] = d
        elif d.get("event") in ("sell", "sell_nothing") and isinstance(d.get("real_net_usd"), (int, float)):
            # sell_nothing = the coins were gone at sell time (counted as lost).
            d.setdefault("reason", "coins gone")
            b = open_buy.pop(key, {})
            opened = (b.get("pos") or {}).get("opened_unix")
            d["_t"] = (opened + float(d.get("held_s") or 0)) if opened else None
            d["_buy_timing"] = b.get("timing")
            sells.append(d)
    return sells


def money(x):
    return f"-${abs(x):.2f}" if x < 0 else f"+${x:.2f}"


def block(name, ss):
    """One summary line for a group of sells."""
    real = [s["real_net_usd"] for s in ss if isinstance(s.get("real_net_usd"), (int, float))]
    if not real:
        return f"{name:14s} no trades"
    wins = sum(x > 0 for x in real)
    gaps = [s["real_pct"] - s["paper_pct"] for s in ss
            if isinstance(s.get("real_pct"), (int, float)) and isinstance(s.get("paper_pct"), (int, float))]
    gap = f" | live vs paper {statistics.mean(gaps):+.2f}%/trade" if gaps else ""
    return f"{name:14s} {len(real):4d} trades | {wins} won ({100*wins/len(real):.0f}%) | {money(sum(real)):>9s}{gap}"


def pct(vals, q):
    v = sorted(vals)
    return v[min(len(v) - 1, int(q * len(v)))] if v else None


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else newest_out()
    if not out:
        print("no live trading folder found")
        return
    pid = open("live.pid").read().strip() if os.path.exists("live.pid") else ""
    running = bool(pid) and os.path.exists(f"/proc/{pid}")
    print(f"LIVE: {'RUNNING' if running else 'NOT RUNNING'} ({out})")
    # Current live settings: the newest "LIVE MODE ON" line and the last
    # GitHub-applied change (sniper-cron.sh 1b), if any.
    if os.path.exists("live.log"):
        mode = [l for l in open("live.log", errors="replace").readlines()[-30000:] if l.startswith("LIVE MODE ON")]
        if mode:
            print("settings: " + mode[-1].split("|")[1].strip() + " | " + mode[-1].split("|")[2].strip())
    # The cron logs its own "live apply <label>: ..." lines in cron.log.
    if os.path.exists("cron.log"):
        tail = [l.strip() for l in open("cron.log", errors="replace").readlines()[-20000:] if "live apply" in l]
        if tail:
            print("last GitHub live change: " + tail[-1][:160])
    if running:
        try:
            # Process start time: seconds since boot -> wall clock.
            ticks = int(open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[19])
            boot = float(open("/proc/uptime").read().split()[0])
            started = time.time() - boot + ticks / os.sysconf("SC_CLK_TCK")
            print("live process started: " + time.strftime("%b %d %H:%M UTC", time.gmtime(started)))
        except (OSError, ValueError, IndexError):
            pass
    try:
        led = json.load(open(os.path.join(out, "live-ledger.json")))
        print(f"today (daily-cap view, UTC day): {money(led.get('realized_usd', 0.0))} over {led.get('trades', 0)} trades")
    except (OSError, ValueError):
        pass
    S = load(out)
    now = datetime.datetime.now(TZ)

    # Per local day, last 7 days.
    print("\nby day (Toronto):")
    for i in range(6, -1, -1):
        d = (now - datetime.timedelta(days=i)).date()
        ds = [s for s in S if s["_t"] and datetime.datetime.fromtimestamp(s["_t"], TZ).date() == d]
        if ds:
            print("  " + block(d.strftime("%a %b %d"), ds))
    print("\n" + block("last 24 h", [s for s in S if s["_t"] and s["_t"] >= now.timestamp() - 86400]))
    print(block("since start", S))
    for v in ("v3", "v4"):
        print(block(f"  {v.upper()}", [s for s in S if s.get("venue") == v]))
    reasons = {}
    for s in S:
        reasons.setdefault(s.get("reason"), []).append(s.get("real_pct") or 0.0)
    print("exits: " + " | ".join(f"{r} {len(v)} avg {statistics.mean(v):+.1f}%" for r, v in sorted(reasons.items(), key=lambda kv: -len(kv[1]))))

    # Speed (only trades made on the timed build).
    T = [s["_buy_timing"] for s in S if s.get("_buy_timing")]
    if T:
        pre = [t["pre_send_ms"] for t in T if isinstance(t.get("pre_send_ms"), (int, float))]
        blk = [t["blocks_after_rush"] for t in T if isinstance(t.get("blocks_after_rush"), (int, float))]
        r2s = [t["rush_to_send_ms"] for t in T if isinstance(t.get("rush_to_send_ms"), (int, float))]
        print(f"\nspeed ({len(T)} timed buys): prep before send p50 {pct(pre, .5)} ms, p95 {pct(pre, .95)} ms"
              + (f" | rush -> sent p50 {pct(r2s, .5)} ms, p95 {pct(r2s, .95)} ms" if r2s else ""))
        if blk:
            dist = {}
            for b in blk:
                dist[b] = dist.get(b, 0) + 1
            print("  blocks after the rush when our buy landed: " + ", ".join(f"{k}: {v}" for k, v in sorted(dist.items()))
                  + f" (median {statistics.median(blk)}; before the speed build: 3-5)")

    # Problems from the live log (last 24 h of lines is enough for a status page).
    probs = {}
    last_halt = None
    if os.path.exists("live.log"):
        for line in open("live.log", errors="replace").readlines()[-20000:]:
            if "HALTED:" in line:
                last_halt = line.strip()
            if not line.startswith("LIVE"):
                continue
            for key in ("not done", "HALT", "halt", "refus", "stuck", "unknown"):
                if key in line and "refused 0" not in line:
                    probs[key] = probs.get(key, 0) + 1
    try:
        sk = sum(1 for l in open(os.path.join(out, "signals.jsonl")) if '"live_skip":"daily loss cap' in l)
        if sk:
            probs["skipped by daily cap (all time)"] = sk
    except OSError:
        pass
    print("\nproblems in recent log: " + (", ".join(f"{k} x{v}" for k, v in probs.items()) or "none"))
    if last_halt:
        print("last halt line: " + last_halt[:200])
    # Is the paper twin still trading? Age of its last closed trade.
    pt = os.path.join(out, "paper_trades.jsonl")
    if os.path.exists(pt):
        try:
            age_min = (time.time() - os.path.getmtime(pt)) / 60
            print(f"paper twin: last trade written {age_min:.0f} min ago")
            if age_min > 180 and os.path.exists("live.log"):
                # Stalled: show the newest log lines (web addresses blanked).
                import re
                tail = open("live.log", errors="replace").readlines()[-14:]
                print("  newest live.log lines:")
                for ln in tail:
                    print("   " + re.sub(r"(https?|wss?)://\S+", "<url>", ln.rstrip())[:190])
        except OSError:
            pass
    # Why live buys failed (live.log "LIVE: buy <token> not done (<why>)").
    if os.path.exists("live.log"):
        fails = [l.strip() for l in open("live.log", errors="replace").readlines()[-20000:] if l.startswith("LIVE: buy ") and " not done (" in l]
        if fails:
            import re
            why = collections.Counter(re.sub(r"[0-9.]+", "#", l.split(" not done (", 1)[1])[:70] for l in fails[-200:])
            print(f"live buys not done (last {min(len(fails), 200)}): " + "; ".join(f"{k} x{v}" for k, v in why.most_common(4)))
            print("  latest: " + fails[-1][:180])

    b = balances()
    show = lambda v, f: "?" if v is None else format(v, f)  # noqa: E731
    print("wallet: " + (f"{b[0]:.4f} ETH | {show(b[1], '.4f')} WETH | {show(b[2], '.2f')} USDG" if b else "public node did not answer"))

    # Last live records (newest last), so problems can be read from GitHub.
    rows = []
    for line in open(os.path.join(out, "live_trades.jsonl")):
        try:
            rows.append(json.loads(line))
        except ValueError:
            pass
    print("\nlast live records:")
    for d in rows[-10:]:
        t = (d.get("pos") or {}).get("opened_unix")
        when = datetime.datetime.fromtimestamp(t, TZ).strftime("%b %d %H:%M") if t else "      "
        err = str(d.get("error") or d.get("warning") or "")[:90]
        net = d.get("real_net_usd")
        print(f"  {when} {d.get('event',''):12s} {str(d.get('venue','')):3s} {str(d.get('base','')):5s} {(d.get('token') or '')[:10]} "
              f"{str(d.get('reason') or ''):24s} {money(net) if isinstance(net, (int, float)) else '':>8s} {err}")
    # Coins from recent buys still sitting in the wallet (should all be 0).
    data = "0x70a08231" + WALLET[2:].lower().rjust(64, "0")
    held = []
    for tok in dict.fromkeys(d.get("token") for d in rows[-30:] if d.get("token")):
        r = rpc("eth_call", [{"to": tok, "data": data}, "latest"])
        if r and int(r, 16) > 0:
            held.append(f"{tok} ({int(r, 16)} units)")
    print("coins still held from recent buys: " + (", ".join(held) if held else "none"))


if __name__ == "__main__":
    main()
