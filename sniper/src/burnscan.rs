// ============================================================================
// burnscan.rs: "balance wiper" scam check, before a buy.
//
// Plain English:
//   Three coins we bought (Nov 25 - Dec 1, -$20) were wiped from our wallet
//   seconds after the buy: an OUTSIDE wallet sent a transaction that moved
//   all our coins to the burn address (0x...dead). We never signed it; the
//   coin's own code lets that wallet delete holders' balances.
//
//   This check looks at the coin's recent history for the same pattern
//   before we buy:
//     a Transfer of the coin from a holder to a burn address (0x...dead or
//     0x0), in a transaction sent by SOMEONE ELSE, where the holder is a
//     normal wallet (no contract code: pools and routers legitimately move
//     coins on others' behalf).
//   One such event = the coin is rigged: skip it, block it, and remember the
//   wallet that did it. Known wipers are also flagged on sight.
//
//   Clean results are cached for a short time per coin so repeated rushes on
//   the same coin don't pay for the scan again.
// ============================================================================
use crate::sellcheck::Rpc;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// ERC-20 Transfer(address,address,uint256) event topic.
pub const TRANSFER: &str = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";
/// Burn destinations, as 32-byte topics: 0x...dead and the zero address.
pub const DEAD_TOPIC: &str = "0x000000000000000000000000000000000000000000000000000000000000dead";
pub const ZERO_TOPIC: &str = "0x0000000000000000000000000000000000000000000000000000000000000000";
/// Wallets seen wiping OUR coins on chain (vanished-check, Dec 1).
pub const KNOWN_WIPERS: [&str; 2] = ["0xbae538011874261e3fb4ca6aa03cacb2766c4d81", "0x617b0f55176af296191381eae6be0cbc9114614e"];
/// How far back to look (blocks; ~0.114 s each, so 20k ~ 38 min), in
/// chunks small enough for the node's log-range limit.
pub const LOOK_BACK: u64 = 20_000;
pub const CHUNK: u64 = 10_000;
/// At most this many burn events are looked at closely (each costs 1-2 calls).
pub const MAX_BURNS: usize = 8;
/// A clean result is trusted for this long per coin.
pub const CLEAN_FOR: Duration = Duration::from_secs(120);

/// Last 20 bytes of a 32-byte topic, as a lowercase 0x address.
pub fn addr_of(topic: &str) -> String {
    let t = topic.trim_start_matches("0x");
    format!("0x{}", &t[t.len().saturating_sub(40)..]).to_ascii_lowercase()
}

/// The scam pattern for one burn: the coins belonged to `holder` (a normal
/// wallet, no code), but the transaction was sent by `sender`, someone else.
pub fn is_wipe(holder: &str, sender: &str, holder_is_contract: bool) -> bool {
    !holder_is_contract && !sender.is_empty() && !holder.eq_ignore_ascii_case(sender)
}

/// Remembers clean coins (briefly) and wipers found (for good).
#[derive(Default)]
pub struct BurnScan {
    clean: HashMap<String, Instant>,
    pub wipers: HashSet<String>,
}

impl BurnScan {
    pub fn new() -> Self {
        let mut s = BurnScan::default();
        s.wipers.extend(KNOWN_WIPERS.iter().map(|a| a.to_string()));
        s
    }

    /// Ok(None) = no wipe seen; Ok(Some(why)) = rigged coin; Err = the scan
    /// could not be completed (the caller treats that as "not checked").
    pub fn check(&mut self, rpc: &Rpc, token: &str, head: u64) -> Result<Option<String>, String> {
        let tok = token.to_ascii_lowercase();
        if self.clean.get(&tok).is_some_and(|t| t.elapsed() < CLEAN_FOR) {
            return Ok(None);
        }
        // Burn transfers of this coin in the last LOOK_BACK blocks, newest last.
        let mut burns: Vec<Value> = Vec::new();
        let start = head.saturating_sub(LOOK_BACK);
        let mut b = start;
        while b <= head {
            let e = (b + CHUNK - 1).min(head);
            let logs = rpc.call("eth_getLogs", json!([{ "address": tok, "fromBlock": format!("0x{b:x}"), "toBlock": format!("0x{e:x}"),
                                                         "topics": [TRANSFER, Value::Null, [DEAD_TOPIC, ZERO_TOPIC]] }]))?;
            burns.extend(logs.as_array().cloned().unwrap_or_default());
            b = e + 1;
        }
        // Newest first: a wiper usually strikes right after a buy.
        for lg in burns.iter().rev().take(MAX_BURNS) {
            let topics = lg["topics"].as_array().cloned().unwrap_or_default();
            if topics.len() < 3 {
                continue;
            }
            let holder = addr_of(topics[1].as_str().unwrap_or(""));
            if holder == "0x0000000000000000000000000000000000000000" {
                continue; // a mint-and-burn, not someone's balance
            }
            let tx = rpc.call("eth_getTransactionByHash", json!([lg["transactionHash"]]))?;
            let sender = tx["from"].as_str().unwrap_or("").to_ascii_lowercase();
            if self.wipers.contains(&sender) {
                return Ok(Some(format!("known wiper {sender} burned a holder's coins")));
            }
            if sender == holder {
                continue; // the holder burned their own coins
            }
            let code = rpc.call("eth_getCode", json!([holder, "latest"]))?;
            let is_contract = code.as_str().is_some_and(|c| c.len() > 2);
            if is_wipe(&holder, &sender, is_contract) {
                self.wipers.insert(sender.clone());
                return Ok(Some(format!("{sender} burned holder {holder}'s coins (tx {})", lg["transactionHash"].as_str().unwrap_or("?"))));
            }
        }
        self.clean.insert(tok, Instant::now());
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wipe_pattern() {
        // Outsider burns a normal wallet's coins: the scam.
        assert!(is_wipe("0xaaaa", "0xbbbb", false));
        // Holder burns their own coins: fine.
        assert!(!is_wipe("0xAAAA", "0xaaaa", false));
        // A pool/router (contract) moves coins on a trader's behalf: fine.
        assert!(!is_wipe("0xpool", "0xtrader", true));
        assert_eq!(addr_of(DEAD_TOPIC), "0x000000000000000000000000000000000000dead");
        assert!(BurnScan::new().wipers.contains("0xbae538011874261e3fb4ca6aa03cacb2766c4d81"));
    }
}
