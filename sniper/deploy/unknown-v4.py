#!/usr/bin/env python3
# ============================================================================
# unknown-v4.py: are the "unknown v4 pool" skips trades we're missing?
# Read-only.
#
# Plain English:
#   The bot counts a rush on ANY V4 pool it has no key for as "unknown v4
#   pool", including pools it could never trade (no WETH/USDG/ETH side) or
#   pools with an unsafe hook (left out of the key history on purpose).
#   This takes the busiest unknown pool ids from signals.jsonl and looks up
#   each one's creation (PoolManager Initialize event) on chain, then says
#   whether it would be tradable.
#
# Usage (from ~/sniper-bin): python3 -I deploy/unknown-v4.py paper-out/live1
# ============================================================================
import collections
import json
import os
import sys
import time
import urllib.error
import urllib.request

RPC = "https://rpc.mainnet.chain.robinhood.com"
PM = "0x8366a39cc670b4001a1121b8f6a443a643e40951"
INIT = "0xdd466e674ea557f56295e2d0218a125ea4b4f0f6f3307b95f85e6110838d6438"
BASES = {"0x0bd7d308f8e1639fab988df18a8011f41eacad73": "WETH", "0x5fc5360d0400a0fd4f2af552add042d716f1d168": "USDG",
         "0x" + "0" * 40: "ETH"}
RETURNS_DELTA = (1 << 3) | (1 << 2)


def rpc(method, params):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    req = urllib.request.Request(RPC, body, {"Content-Type": "application/json", "User-Agent": "curl/8.5.0"})
    for attempt in range(5):
        time.sleep(0.3)
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                out = json.loads(r.read())
            break
        except urllib.error.HTTPError as e:
            if e.code != 429 or attempt == 4:
                raise
            time.sleep(3 * (attempt + 1))
    if "error" in out:
        raise RuntimeError(str(out["error"])[:100])
    return out["result"]


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "paper-out/live1"
    rushes = collections.Counter()
    for line in open(os.path.join(out, "signals.jsonl"), errors="replace"):
        if "unknown v4 pool" in line:
            try:
                rushes[json.loads(line)["pool"].lower()] += 1
            except (ValueError, KeyError, AttributeError):
                pass
    known = set()
    for f in (os.path.join(out, "v4_pool_keys.json"), os.path.join(os.path.dirname(out.rstrip("/")), "v4_pool_keys.json")):
        try:
            known |= {k.lower() for k in json.load(open(f))}
        except (OSError, ValueError):
            pass
    print(f"unknown v4 pools: {len(rushes)} pools, {sum(rushes.values())} rushes; {sum(1 for p in rushes if p in known)} of them now have a key")
    verdict = collections.Counter()
    head = int(rpc("eth_blockNumber", []), 16)
    for pid, n in rushes.most_common(12):
        try:
            # The free node allows 10M blocks per query: walk back from now.
            logs, hi = [], head
            while hi > 0 and not logs:
                lo = max(0, hi - 9_999_999)
                logs = rpc("eth_getLogs", [{"address": PM, "fromBlock": hex(lo), "toBlock": hex(hi), "topics": [INIT, pid]}])
                hi = lo - 1
        except Exception as e:
            print(f"  {pid[:14]} {n:4d} rushes: lookup failed ({e})")
            verdict["lookup failed"] += n
            continue
        if not logs:
            print(f"  {pid[:14]} {n:4d} rushes: no Initialize found")
            verdict["not found"] += n
            continue
        t, d = logs[0]["topics"], logs[0]["data"][2:]
        c0, c1 = "0x" + t[2][-40:], "0x" + t[3][-40:]
        hooks = "0x" + d[128 + 24:192]
        base = BASES.get(c0) or BASES.get(c1)
        unsafe = int(hooks[-4:], 16) & RETURNS_DELTA
        why = "TRADABLE (missing key)" if base and not unsafe else ("unsafe hook" if base else "no ETH/WETH/USDG side")
        verdict[why] += n
        born = int(logs[0]["blockNumber"], 16)
        print(f"  {pid[:14]} {n:4d} rushes: {why} | base {base or '-'} | hooks {hooks[:10]}.. | created block {born} | key in file now: {'yes' if pid in known else 'NO'}")
    print("top pools by verdict (rushes): " + ", ".join(f"{k} {v}" for k, v in verdict.items()))


if __name__ == "__main__":
    main()
