#!/usr/bin/env python3
# ============================================================================
# revert-check.py: why did live transactions revert? Read-only.
#
# Plain English:
#   Finds the last few "transaction 0x... reverted" hashes in live.log, then
#   for each asks the public chain: who was it sent to, how much ETH it
#   carried, gas used vs the gas limit (out of gas?), and replays it with
#   eth_call on the block before it landed to get the contract's error
#   message. Also shows the wallet's ETH at that block. Never signs or sends.
#
# Usage (from ~/sniper-bin): python3 -I deploy/revert-check.py paper-out/live1
# ============================================================================
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request

RPC = "https://rpc.mainnet.chain.robinhood.com"
WALLET = "0xa2462149e3b8894532622c65038905a6eb0f540f"
NAMES = {  # known contracts on Robinhood Chain (lowercase)
    "0x0bd7d308f8e1639fab988df18a8011f41eacad73": "WETH",
    "0x8366a39cc670b4001a1121b8f6a443a643e40951": "V4 PoolManager",
}
# Common custom error selectors -> names.
ERRORS = {
    "0x08c379a0": "Error(string)",
    "0x4e487b71": "Panic(uint256)",
    "0x39d35496": "V3TooLittleReceived",
    "0x8b063d73": "V4TooLittleReceived",
    "0xbfb22adf": "DeadlinePassed",
    "0x5bf6f916": "TransactionDeadlinePassed",
    "0x7c9c6e8f": "PriceLimitAlreadyExceeded",
    "0x90bfb865": "WrappedError",
    "0x2c4029e9": "ExecutionFailed",
    "0x6190b2b0": "UnsupportedAction",
    "0xa3281672": "InsufficientETH",
    "0x0d2a1f10": "TooLittleReceived?",
}


def rpc(method, params):
    """One JSON-RPC call to the free public node (curl agent, 429 backoff).
    Returns (result, error) so reverts can be read from the error."""
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    req = urllib.request.Request(RPC, body, {"Content-Type": "application/json", "User-Agent": "curl/8.5.0"})
    for attempt in range(5):
        time.sleep(0.3)
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                out = json.loads(r.read())
            return out.get("result"), out.get("error")
        except urllib.error.HTTPError as e:
            if e.code != 429 or attempt == 4:
                raise
            time.sleep(3 * (attempt + 1))
    return None, {"message": "no answer"}


def decode(err):
    """Readable revert reason from an eth_call error."""
    if not err:
        return "no revert when replayed (state changed between blocks: a race)"
    data = err.get("data")
    if isinstance(data, dict):
        data = data.get("data")
    msg = err.get("message", "")
    if not isinstance(data, str) or len(data) < 10:
        return f"{msg} (no data)"
    sel = data[:10]
    if sel == "0x08c379a0" and len(data) >= 138:
        try:
            n = int(data[74:138], 16)
            return "Error: " + bytes.fromhex(data[138:138 + 2 * n]).decode(errors="replace")
        except ValueError:
            pass
    name = ERRORS.get(sel, "unknown error")
    inner = ""
    if sel == "0x90bfb865" and len(data) > 10 + 64 * 4:
        # WrappedError(address target, bytes4 selector, bytes reason, bytes details)
        inner = " inner selector 0x" + data[10 + 64 + 2:10 + 64 + 10]
    return f"{name} {sel}{inner} | {msg[:80]} | data {data[:74]}..."


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "paper-out/live1"
    hashes = []
    log = "live.log" if os.path.exists("live.log") else os.path.join(out, "live.log")
    if os.path.exists(log):
        for line in open(log, errors="replace").readlines()[-30000:]:
            for h in re.findall(r"transaction (0x[0-9a-fA-F]{64}) reverted", line):
                if h not in hashes:
                    hashes.append(h)
    records = []
    lt = os.path.join(out, "live_trades.jsonl")
    if os.path.exists(lt):
        for line in open(lt, errors="replace").readlines()[-3000:]:
            try:
                records.append(json.loads(line))
            except ValueError:
                pass
    print(f"revert check: {len(hashes)} reverted transactions in the recent log; last 5:")
    for h in hashes[-3:]:
        tx, _ = rpc("eth_getTransactionByHash", [h])
        rc, _ = rpc("eth_getTransactionReceipt", [h])
        if not tx or not rc:
            print(f"  {h[:12]} not found on chain")
            continue
        blk = int(rc["blockNumber"], 16)
        to = (tx.get("to") or "").lower()
        val = int(tx.get("value", "0x0"), 16) / 1e18
        gas_lim, gas_used = int(tx["gas"], 16), int(rc["gasUsed"], 16)
        bal, _ = rpc("eth_getBalance", [WALLET, hex(blk - 1)])
        call = {"from": tx["from"], "to": tx["to"], "data": tx["input"], "value": tx.get("value", "0x0"), "gas": tx["gas"]}
        _, err = rpc("eth_call", [call, hex(blk - 1)])
        if err and "historical state" in str(err.get("message", "")):
            # Free node keeps no old state: replay against the current state
            # instead (allowances/balances may differ, but the error type
            # usually shows).
            _, err = rpc("eth_call", [call, "latest"])
            err = err or {"message": "no revert against the current state"}
        oog = " OUT OF GAS?" if gas_used >= gas_lim * 0.97 else ""
        print(f"  {h[:12]} block {blk} to {NAMES.get(to, to[:12])} value {val:.6f} ETH | gas {gas_used}/{gas_lim}{oog} | "
              f"wallet ETH before {int(bal or '0x0', 16) / 1e18:.6f} | input {tx['input'][:10]}")
        print(f"    replay: {decode(err)}")
        # Universal Router execute(bytes,bytes[],uint256 deadline): deadline vs block time.
        inp = tx["input"]
        if inp.startswith("0x3593564c") and len(inp) >= 10 + 64 * 3:
            deadline = int(inp[10 + 128:10 + 192], 16)
            blk_info, _ = rpc("eth_getBlockByNumber", [hex(blk), False])
            ts = int((blk_info or {}).get("timestamp", "0x0"), 16)
            print(f"    deadline {deadline} vs block time {ts} -> {'EXPIRED' if ts > deadline else 'ok'} ({deadline - ts:+d} s)")
        # The other transactions of the same live action (approvals), from live_trades.jsonl.
        for rec in records:
            hs = [t.get("hash") for t in rec.get("txs") or []]
            if h in hs:
                for t in rec.get("txs") or []:
                    th = t.get("hash")
                    st = "?"
                    if th:
                        r2, _ = rpc("eth_getTransactionReceipt", [th])
                        st = ("ok" if r2.get("status") == "0x1" else "FAILED") + f" block {int(r2['blockNumber'], 16)}" if r2 else "no receipt"
                    print(f"    tx {str(t.get('label') or t.get('what'))[:50]}: {str(th)[:12]} {st}")
                print(f"    record: {rec.get('event')} {rec.get('venue')} {rec.get('base')} token {str(rec.get('token'))[:12]} error {str(rec.get('error'))[:90]}")
                break


if __name__ == "__main__":
    main()
