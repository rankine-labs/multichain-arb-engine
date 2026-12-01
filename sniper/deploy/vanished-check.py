#!/usr/bin/env python3
# ============================================================================
# vanished-check.py: where did the coins go? Read-only.
#
# Plain English:
#   Live sometimes finds the wallet holds none of a coin it bought
#   ("sell_nothing" in live_trades.jsonl). For each such case this script
#   asks the public chain:
#     1. Did the buy really deliver the coins to our wallet? (Transfer logs
#        in the buy's receipt)
#     2. Did any coins leave the wallet afterwards, and to whom, in which
#        transaction? (Transfer logs "from our wallet" after the buy)
#     3. What does the wallet hold now?
#   It also says whether each outgoing transaction was sent BY our wallet
#   (our own sell) or by someone else (creator/contract took them).
#   It never signs or sends anything.
#
# Usage (from ~/sniper-bin):
#   python3 -I deploy/vanished-check.py paper-out/live1
# ============================================================================
import json
import os
import sys
import time
import urllib.error
import urllib.request

RPC = "https://rpc.mainnet.chain.robinhood.com"   # free public node (read-only)
WALLET = "0xa2462149e3b8894532622c65038905a6eb0f540f"   # sniper wallet
TRANSFER = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef"
CHUNK = 20000          # blocks per eth_getLogs call (~38 min)
LOOK_AHEAD = 200000    # how far after the buy to look for coins leaving (~6 h)


def rpc(method, params):
    """One JSON-RPC call. The public node refuses Python's default agent."""
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    req = urllib.request.Request(RPC, body, {"Content-Type": "application/json", "User-Agent": "curl/8.5.0"})
    # The free node rate-limits (HTTP 429): pace every call, back off and retry.
    for attempt in range(6):
        time.sleep(0.25)
        try:
            with urllib.request.urlopen(req, timeout=20) as r:
                out = json.loads(r.read())
            break
        except urllib.error.HTTPError as e:
            if e.code != 429 or attempt == 5:
                raise
            time.sleep(2 * (attempt + 1))
    if "error" in out:
        raise RuntimeError(str(out["error"])[:120])
    return out["result"]


def topic_addr(a):
    """Address as a 32-byte log topic."""
    return "0x" + a.lower().replace("0x", "").rjust(64, "0")


def addr_of(topic):
    return "0x" + topic[-40:]


def load_cases(out_dir):
    """Each sell_nothing record with the buy that opened it (same token, latest before)."""
    p = os.path.join(out_dir, "live_trades.jsonl")
    last_buy, cases = {}, []
    for line in open(p, errors="replace"):
        try:
            d = json.loads(line)
        except ValueError:
            continue
        tok = (d.get("token") or "").lower()
        if d.get("event") == "buy":
            last_buy[tok] = d
        elif d.get("event") == "sell_nothing":
            cases.append((d, last_buy.get(tok)))
    return cases


def check(sell, buy):
    """Plain-English findings for one vanished coin."""
    tok = (sell.get("token") or "").lower()
    lines = [f"coin {tok} ({sell.get('venue')}, {sell.get('base')}), counted {sell.get('real_net_usd', 0):+.2f} USD"]
    if not buy:
        return lines + ["  no buy record found in the log"]
    hashes = [t.get("hash") for t in buy.get("txs") or [] if t.get("hash")]
    lines.append(f"  buy: {len(hashes)} tx, bot recorded {buy.get('tokens')} tokens, tx {', '.join(h[:12] for h in hashes)}")
    buy_block = None
    got = 0
    for h in hashes:
        rc = rpc("eth_getTransactionReceipt", [h])
        if not rc:
            lines.append(f"  tx {h[:12]}: no receipt")
            continue
        blk = int(rc["blockNumber"], 16)
        buy_block = max(buy_block or 0, blk)
        lines.append(f"  tx {h[:12]}: status {'ok' if rc['status'] == '0x1' else 'FAILED'}, block {blk}")
        for lg in rc.get("logs", []):
            t = lg.get("topics", [])
            if lg["address"].lower() == tok and t and t[0] == TRANSFER and len(t) >= 3 and addr_of(t[2]) == WALLET:
                got += int(lg["data"], 16)
    lines.append(f"  coins delivered to our wallet by the buy: {got}")
    if buy_block is None:
        return lines
    # Would the new pre-buy check (src/burnscan.rs) have caught it? Look for
    # an outsider burning a normal wallet's coins in the 20k blocks BEFORE our buy.
    first = min(int(rpc("eth_getTransactionReceipt", [h])["blockNumber"], 16) for h in hashes)
    before = []
    b = max(0, first - 20000)
    while b < first:
        e = min(first - 1, b + 9999)
        before += rpc("eth_getLogs", [{"address": tok, "fromBlock": hex(b), "toBlock": hex(e),
                                       "topics": [TRANSFER, None, [topic_addr("0xdead"), topic_addr("0x0")]]}])
        b = e + 1
    caught = None
    for lg in reversed(before[-8:]):
        holder = addr_of(lg["topics"][1])
        if holder == "0x" + "0" * 40:
            continue
        sender = ((rpc("eth_getTransactionByHash", [lg["transactionHash"]]) or {}).get("from") or "").lower()
        if sender and sender != holder and rpc("eth_getCode", [holder, "latest"]) in ("0x", None):
            caught = f"{sender} burned holder {holder} at block {int(lg['blockNumber'], 16)}"
            break
    lines.append(f"  new pre-buy check: {len(before)} burn(s) before our buy -> " + (f"WOULD HAVE SKIPPED ({caught})" if caught else "would NOT have caught it"))
    head = int(rpc("eth_blockNumber", []), 16)
    end = min(head, buy_block + LOOK_AHEAD)
    outs = []
    b = buy_block
    while b <= end:
        e = min(end, b + CHUNK - 1)
        logs = rpc("eth_getLogs", [{"address": tok, "fromBlock": hex(b), "toBlock": hex(e), "topics": [TRANSFER, topic_addr(WALLET)]}])
        outs += logs
        b = e + 1
    if not outs:
        lines.append("  no coins ever left our wallet in a normal transfer (balance changed without a Transfer event: rebasing or a rigged balance)")
    for lg in outs[:6]:
        tx = rpc("eth_getTransactionByHash", [lg["transactionHash"]]) or {}
        sender = (tx.get("from") or "").lower()
        who = "OUR wallet (our own sell/approve path)" if sender == WALLET else f"someone else {sender} (not us)"
        lines.append(f"  out: {int(lg['data'], 16)} to {addr_of(lg['topics'][2])} block {int(lg['blockNumber'], 16)} "
                     f"tx {lg['transactionHash'][:12]} sent by {who}")
    if len(outs) > 6:
        lines.append(f"  ... {len(outs) - 6} more outgoing transfers")
    bal = rpc("eth_call", [{"to": tok, "data": "0x70a08231" + topic_addr(WALLET)[2:]}, "latest"])
    lines.append(f"  wallet holds now: {int(bal, 16) if bal and bal != '0x' else 0}")
    return lines


def main():
    out_dir = sys.argv[1] if len(sys.argv) > 1 else "paper-out/live1"
    cases = load_cases(out_dir)
    print(f"vanished-coin check: {len(cases)} case(s) in {out_dir}")
    for sell, buy in cases[-5:]:
        try:
            for ln in check(sell, buy):
                print(ln)
        except Exception as e:  # network or node trouble: say so, keep going
            print(f"  check failed: {e}")


if __name__ == "__main__":
    main()
