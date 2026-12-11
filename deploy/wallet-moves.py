#!/usr/bin/env python3
# ============================================================================
# wallet-moves.py: what left (and entered) the sniper wallet lately. Read-only.
#
# Plain English:
#   Lists recent USDG and WETH transfers in and out of the sniper wallet
#   (Transfer events on the public chain), with who sent each transaction.
#   Made to explain balance drops that don't match live trades. Never signs
#   or sends anything.
#
# Usage (from ~/sniper-bin): python3 -I deploy/wallet-moves.py
# ============================================================================
import json
import time
import urllib.error
import urllib.request

RPC = "https://rpc.mainnet.chain.robinhood.com"
WALLET = "0xa2462149e3b8894532622c65038905a6eb0f540f"
TOKENS = {"0x5fc5360d0400a0fd4f2af552add042d716f1d168": ("USDG", 6),
          "0x0bd7d308f8e1639fab988df18a8011f41eacad73": ("WETH", 18)}
TRANSFER = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef"
BACK = 1_200_000   # blocks (~38 h at 0.114 s)
CHUNK = 100_000


def rpc(method, params):
    """JSON-RPC to the free public node (curl agent, 429 backoff)."""
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    req = urllib.request.Request(RPC, body, {"Content-Type": "application/json", "User-Agent": "curl/8.5.0"})
    for attempt in range(5):
        time.sleep(0.3)
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                out = json.loads(r.read())
            if "error" in out:
                raise RuntimeError(str(out["error"])[:100])
            return out["result"]
        except urllib.error.HTTPError as e:
            if e.code != 429 or attempt == 4:
                raise
            time.sleep(3 * (attempt + 1))


def topic(a):
    return "0x" + a.replace("0x", "").rjust(64, "0")


def main():
    head = int(rpc("eth_blockNumber", []), 16)
    data = "0x70a08231" + WALLET[2:].rjust(64, "0")
    bals = []
    for tok, (sym, dec) in TOKENS.items():
        v = rpc("eth_call", [{"to": tok, "data": data}, "latest"])
        bals.append(f"{int(v, 16) / 10 ** dec:.4f} {sym}" if v and v != "0x" else f"? {sym}")
    print("balances now (retried reads): " + " | ".join(bals))
    print(f"wallet moves: USDG/WETH transfers in the last ~38 h (head {head})")
    for tok, (sym, dec) in TOKENS.items():
        for direction, topics in (("OUT", [TRANSFER, topic(WALLET)]), ("IN", [TRANSFER, None, topic(WALLET)])):
            logs, b = [], head - BACK
            while b <= head:
                e = min(head, b + CHUNK - 1)
                logs += rpc("eth_getLogs", [{"address": tok, "fromBlock": hex(b), "toBlock": hex(e), "topics": topics}])
                b = e + 1
            for lg in logs[-8:]:
                amt = int(lg["data"], 16) / 10 ** dec
                other = "0x" + lg["topics"][2 if direction == "OUT" else 1][-40:]
                tx = rpc("eth_getTransactionByHash", [lg["transactionHash"]]) or {}
                sender = (tx.get("from") or "").lower()
                who = "sent by our wallet" if sender == WALLET else f"sent by {sender}"
                print(f"  {sym} {direction} {amt:.4f} {'to' if direction == 'OUT' else 'from'} {other} block {int(lg['blockNumber'], 16)} "
                      f"tx {lg['transactionHash'][:14]} {who}")


if __name__ == "__main__":
    main()
