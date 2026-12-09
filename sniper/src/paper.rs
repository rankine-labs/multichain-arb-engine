// ============================================================================
// PAPER TRADER (Robinhood Chain): the fast buy/sell idea, live, no money.
//
// Plain English:
//   1. Watch every Uniswap V3, V4 and V2 trade on Robinhood Chain (coins
//      priced in WETH, USDG or native ETH), straight from a node.
//   2. RUSH = at least 3 different buyers in one coin within ~1 second and
//      the price up >= 2% (the only rule that beat random entries in our
//      research). Single big buys are ignored: they lost money.
//      "Different buyers" = different wallets RECEIVING the tokens in the
//      swap log (the V3 Swap "recipient"). Limit: when people trade through
//      a router that receives the tokens itself, several real people can
//      look like one buyer (we under-count, the safe direction), and one
//      person using several wallets still looks like several buyers.
//   3. Safety filters, cheapest first. Any one failing skips the rush:
//        - "blocked token": the token is on our permanent blocklist (it
//          failed a trap check or we could not price its sale before).
//        - "no sell history": we have not yet seen at least MIN_SELLS
//          people sell this token into this pool since we started.
//        - "already jumped": the price already rose more than MAX_RISE_PCT
//          from just before the first rush buy; we would be buying the top.
//        - "unsafe": the tax/trap check (0.1% of the pool) failed.
//        - "too thin": no size in the size list survives an instant round
//          trip with <= AUTO_MAX_RT loss (fees plus our own price impact).
//        - "unsafe: real size": the trap check with OUR exact token amount
//          (all of it sold back) failed.
//   4. Size: the "auto" size (largest list size that passed the round-trip
//      test), capped at MAX_USD. Then "buy": ask Uniswap's own on-chain
//      price contract (QuoterV2) exactly how many tokens that buys right now.
//      Real pool maths, real fee, real depth. Nothing is signed or sent.
//   5. Sell at +TP%, -SL%, or after HOLD seconds, whichever comes first,
//      again with a real on-chain quote. Gas is estimated and subtracted.
//      If the sale can't even be priced, the trade counts as lost in full
//      (its own size) and the token goes on the blocklist.
//   6. One trade at a time (risk rule). Every trade and every rush we had to
//      skip is written to disk; a status line prints every minute.
//
// Honest limits (shown in the report):
//   - Reads trades from a node, ~0.1-0.3 s behind the sequencer feed, so this
//     is the "slower bot" version. The arb bot's copy would be faster.
//   - A quote is pool maths: it doesn't catch tokens that tax or block
//     transfers. (The sell-check covers that before any real money.)
//   - Our own buy isn't in the pool, so later prices don't include it; for
//     small sizes that's minor.
//
// Config (environment variables):
//   SNIPER_RHC_HTTP      node (default: free public Robinhood RPC)
//   SNIPER_OUT           output folder (default paper-out/<unix time>)
//   SNIPER_DURATION_SECS stop after (0 = until closed)
//   SNIPER_SIZES         size list in USD (default 25,50,100); every trade
//                        is also priced at each size (size study)
//   SNIPER_MAX_USD       largest trade size allowed (default 50)
//   SNIPER_AUTO_MAX_RT_PCT  max instant round-trip loss for a size (1.5)
//   SNIPER_PAPER_USD     size used ONLY if SNIPER_SIZES is empty (default 50)
//   SNIPER_MIN_SELLS     sells of the token seen in the pool before we buy (3)
//   SNIPER_MAX_RISE_PCT  skip if price already rose more than this (8)
//   SNIPER_TAXCHECK      off = skip both trap checks (default on)
//   SNIPER_TP_PCT / SNIPER_SL_PCT / SNIPER_HOLD_SECS   exits (5 / 5 / 10)
//   SNIPER_RUSH_BUYS / SNIPER_RUSH_WINDOW_S / SNIPER_RUSH_RISE_PCT  (3 / 1 / 2)
//   SNIPER_RHC_POLL_MS   how often to ask the node (default 1000)
//   SNIPER_RHC_POLL_NIGHT_MS  faster polling in the night window (off if unset)
//   SNIPER_NIGHT_HOURS   night window, Toronto hours (default 20-8)
//   SNIPER_PUSH=1        use websocket push instead (each pushed log is a
//                        paid Chainstack request: off by default)
//   SNIPER_ENGINE=1      quotes from our own arbsim engine copy, node as
//                        fallback (speed step 2; settings in engine.rs)
//   SNIPER_LATE_BLOCKS   race check: re-quote every buy and sell this many
//                        blocks after we decide (default 2, see below)
//
// YOUNG-POOL TEST GROUP (paper only, off unless SNIPER_YOUNG_TEST=1):
//   A rush skipped ONLY because its pool is younger than
//   SNIPER_MIN_POOL_AGE_SECS (and at least SNIPER_YOUNG_MIN_AGE_SECS old,
//   default 0) is still written as "pool too young" for the main results,
//   then goes through every other filter and the same buy/exit logic as a
//   separate "young" test trade:
//     - its own slots: SNIPER_YOUNG_MAX_POSITIONS (default 2), each at most
//       SNIPER_YOUNG_USD (default 50); it never uses or blocks main slots or
//       the main money cap (it does wait if a main trade holds that coin)
//     - every line it writes carries "group":"young" and "pool_age_s"; the
//       report leaves those lines out of every main number and shows them
//       in their own "young pool test group" section
//     - never copied by the live trader, so it can't touch the live daily
//       loss ledger
//     - a failed trap check or a rug on a young trade still blocks that
//       token and creator for everyone (it protects main trades too), and
//       its result counts in the coin cooling-off history like any trade
//   Polled rushes and feed wake-up rushes go through the same code here, so
//   both are routed the same way.
//
// Blocklist: saved to <out>/blocked_tokens.json and loaded at start, so a
// restart keeps it. Entries never expire during a run. Delete the file (or
// a line in it) by hand to forgive a token.
//
// Venues (SNIPER_VENUES, default "v3,v4,v2"; details in venue.rs):
//   v3  Uniswap V3 pools (our factory), priced by QuoterV2.
//   v4  Uniswap V4 pools (one PoolManager), priced by V4Quoter. Pool keys
//       come from Initialize events (kept in <out>/v4_pool_keys.json); old
//       pools are looked up once in the background; if that fails, their
//       rushes are skipped as "unknown v4 pool". Pools whose hook can change
//       swap amounts are skipped as "unsafe hook". Native-ETH pools are
//       included (priced as ETH). V4 swap logs don't name the buyer, so a
//       V4 rush's transactions are looked up and the SIGNING wallets are
//       counted; too few = "few real buyers".
//   v2  Uniswap V2 pairs (our factory), priced with reserves maths (0.30%).
//   Every venue goes through the SAME filters, sizes, exits and race check.
//   The trap check for V4 moves tokens to/from the PoolManager (it holds
//   every V4 pool's coins). The report splits results per venue.
//   SNIPER_V4_LOOKUP=off   don't search history for old V4 pools.
//
// Race check: the normal quote is taken the instant we decide, which assumes
// our transaction would land on that exact price. In reality it lands at
// least one block later, after other traders. So every buy and every sell is
// quoted a second time once the chain is LATE_BLOCKS blocks further on. That
// "late" result is written as an extra line ("late_for") and summed in the
// report, next to the optimistic total. Nothing waits for it: the trader
// keeps running and finishes these re-quotes as the blocks arrive.
// ============================================================================
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ruint::aliases::U256;
use serde_json::{json, Value};

use crate::fourmeme::{hex, hex_u64, keccak};
use crate::rhc::{base_decimals, sig_v3_swap, sig_v4_init, sig_v4_swap, V4_POOL_MANAGER};
use crate::rhc_report::token_price;
use crate::sellcheck::Rpc;
use crate::venue::{self, Venue, VenueKind, V4Key};

/// Uniswap V3 on Robinhood Chain (src/config/knownAddresses.ts ROBINHOOD_V3).
pub const V3_FACTORY: &str = "0x1f7d7550b1b028f7571e69a784071f0205fd2efa";
pub const V3_QUOTER_V2: &str = "0x33e885ed0ec9bf04ecfb19341582aadcb4c8a9e7";
pub const WETH: &str = "0x0bd7d308f8e1639fab988df18a8011f41eacad73";
pub const USDG: &str = "0x5fc5360d0400a0fd4f2af552add042d716f1d168";
/// Robinhood Chain block time in seconds (pool ages, look-back windows).
pub const BLOCK_SECS: f64 = 0.105;
/// Extra gas per swap on top of the quoter's estimate (router, transfers).
const GAS_OVERHEAD: u64 = 60_000;

// ---------------------------------------------------------------------------
// Quotes
// ---------------------------------------------------------------------------

/// Anything that can price a swap. Real one asks the chain; tests use a fake.
pub trait Quoter {
    /// (amount out, gas estimate) for swapping `amount_in` of token_in in
    /// the pool described by `venue` (V3 fee tier, V4 key or V2 pair).
    fn quote(&self, venue: &Venue, token_in: &str, token_out: &str, amount_in: U256) -> Result<(U256, u64), String>;
    /// Gas price in wei.
    fn gas_price(&self) -> Result<U256, String>;
}

fn word_addr(a: &str) -> String {
    format!("{:0>64}", a.trim_start_matches("0x").to_ascii_lowercase())
}

/// calldata for QuoterV2.quoteExactInputSingle((tokenIn, tokenOut, amountIn, fee, sqrtPriceLimitX96))
pub fn data_quote(token_in: &str, token_out: &str, fee: u32, amount_in: U256) -> String {
    let sel = hex(&keccak(b"quoteExactInputSingle((address,address,uint256,uint24,uint160))")[..4]);
    format!("0x{sel}{}{}{amount_in:064x}{:064x}{:064x}", word_addr(token_in), word_addr(token_out), fee, 0)
}

pub struct ChainQuoter {
    pub rpc: Rpc,
}

/// One read-only contract call: (to, calldata) -> the raw answer as hex
/// text, or None when the source gave no data. The node (ChainQuoter) and
/// the local engine copy (engine.rs EngineQuoter) both plug in here, so the
/// quote maths below is written once and both sources price identically.
pub type EthCall<'a> = dyn Fn(&str, &str) -> Result<Option<String>, String> + 'a;

/// Plain English: price one swap through `call`. V3 asks QuoterV2, V4 asks
/// V4Quoter (the real swap, hook included, inside a reverted simulation),
/// V2 reads the pair's reserves and applies the 0.30% fee formula.
pub fn quote_via(call: &EthCall, venue: &Venue, token_in: &str, token_out: &str, amount_in: U256) -> Result<(U256, u64), String> {
    match venue {
        Venue::V3 { fee } => {
            let r = call(V3_QUOTER_V2, &data_quote(token_in, token_out, *fee, amount_in))?;
            let h = r.ok_or("quote: no data")?;
            let h = h.trim_start_matches("0x");
            if h.len() < 64 * 4 {
                return Err("quote: short answer".into());
            }
            // returns (amountOut, sqrtPriceX96After, initializedTicksCrossed, gasEstimate)
            let out = U256::from_str_radix(&h[0..64], 16).map_err(|e| e.to_string())?;
            let gas = u64::from_str_radix(h[192..256].trim_start_matches('0'), 16).unwrap_or(150_000);
            Ok((out, gas))
        }
        Venue::V4 { key } => {
            let zfo = venue::v4_zero_for_one(key, token_in).ok_or("v4 quote: token not in pool")?;
            let r = call(venue::V4_QUOTER, &venue::data_v4_quote(key, zfo, amount_in)?)?;
            venue::parse_v4_quote(&r.ok_or("v4 quote: no data")?)
        }
        Venue::V2 { pair, token0 } => {
            // getReserves() = 0x0902f1ac
            let r = call(pair, "0x0902f1ac")?;
            let (r0, r1) = venue::v2_reserves(r.as_deref().unwrap_or("")).ok_or("v2 quote: reserves unreadable")?;
            let (r_in, r_out) = if token_in.eq_ignore_ascii_case(token0) { (r0, r1) } else { (r1, r0) };
            let out = venue::v2_amount_out(amount_in, r_in, r_out);
            if out.is_zero() {
                return Err("v2 quote: empty pool".into());
            }
            Ok((out, venue::V2_SWAP_GAS))
        }
    }
}

impl ChainQuoter {
    /// eth_call against the node's "latest" block (or an exact block, hex).
    pub fn eth_call_at(&self, to: &str, data: &str, block: &str) -> Result<Option<String>, String> {
        let r = self.rpc.call("eth_call", json!([{"to": to, "data": data}, block]))?;
        Ok(r.as_str().map(str::to_string))
    }

    /// The same quote, priced at an exact block (side-by-side check).
    pub fn quote_at(&self, venue: &Venue, token_in: &str, token_out: &str, amount_in: U256, block: &str) -> Result<(U256, u64), String> {
        quote_via(&|to, data| self.eth_call_at(to, data, block), venue, token_in, token_out, amount_in)
    }
}

impl Quoter for ChainQuoter {
    fn quote(&self, venue: &Venue, token_in: &str, token_out: &str, amount_in: U256) -> Result<(U256, u64), String> {
        self.quote_at(venue, token_in, token_out, amount_in, "latest")
    }
    fn gas_price(&self) -> Result<U256, String> {
        let r = self.rpc.call("eth_gasPrice", json!([]))?;
        U256::from_str_radix(r.as_str().unwrap_or("0x0").trim_start_matches("0x"), 16).map_err(|e| e.to_string())
    }
}

/// ETH price in USDG from the deepest WETH/USDG fee tier.
pub fn eth_usd(q: &dyn Quoter) -> Option<f64> {
    let one = U256::from(10u64).pow(U256::from(18));
    [500u32, 3000, 100, 10000]
        .iter()
        .filter_map(|f| q.quote(&Venue::V3 { fee: *f }, WETH, USDG, one).ok())
        .map(|(out, _)| f64::from(out) / 1e6)
        .fold(None, |a: Option<f64>, x| Some(a.map_or(x, |y| y.max(x))))
}

// ---------------------------------------------------------------------------
// Pool facts and rush detection (pure, testable)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Pool {
    pub token: String,
    /// "WETH", "USDG" or (V4 only) "ETH".
    pub base: &'static str,
    /// The base coin's address (0x000..0 for native ETH).
    pub base_addr: String,
    pub token_is0: bool,
    /// LP fee in millionths, for display (V3 also uses it to pick the pool).
    pub fee: u32,
    /// Which exchange type, with what its quoter needs.
    pub venue: Venue,
}

impl Pool {
    /// "v3" / "v4" / "v2", for files and the report.
    pub fn venue_name(&self) -> &'static str {
        self.venue.kind().name()
    }
}

#[derive(Clone, Debug, Default)]
struct PoolState {
    last_price: Option<f64>,
    /// Recent buys: (block, buyer wallet, price just BEFORE this buy).
    buys: VecDeque<(u64, String, f64)>,
    /// (block, last price in block), recent
    prices: VecDeque<(u64, f64)>,
    cooldown_until: u64,
    /// Order flow (follow-through study): (block, true = price up / buy,
    /// false = price down / sell) for the last FLOW_BLOCKS blocks.
    flow: VecDeque<(u64, bool)>,
}

/// How far back the order-flow record goes (~65 s of blocks).
pub const FLOW_BLOCKS: u64 = 620;
/// The pre-entry flow window (~60 s).
pub const PRE_FLOW_BLOCKS: u64 = 571;
/// When the early follow-through check runs after a buy.
pub const EARLY_CHECK: Duration = Duration::from_secs(15);

pub struct Rules {
    pub buys: usize,
    pub window_blocks: u64,
    pub rise_pct: f64,
}

/// A rush, ready to trade.
#[derive(Clone, Debug, PartialEq)]
pub struct RushSig {
    pub pool: String,
    pub block: u64,
    pub price: f64,
    /// Price just before the first buy of this rush (for "already jumped").
    pub start_price: f64,
    /// The different buyer ids in the rush window (wallets, or transaction
    /// hashes for V4, which are looked up before trading).
    pub buyers: Vec<String>,
}

#[derive(Default)]
pub struct Detector {
    pools: HashMap<String, PoolState>,
}

impl Detector {
    /// Feed one swap (in order). `buyer` is the wallet that received the
    /// tokens (see swap_buyer). Returns a rush if this swap completes one.
    pub fn on_swap(&mut self, pool: &str, block: u64, buyer: &str, price: f64, r: &Rules) -> Option<RushSig> {
        let st = self.pools.entry(pool.to_string()).or_default();
        // (rest below; the rush test itself is shared with on_late_swap)
        if let Some(prev) = st.last_price {
            if price > prev {
                st.buys.push_back((block, buyer.to_string(), prev));
            }
            if price != prev {
                st.flow.push_back((block, price > prev));
            }
        }
        while st.flow.front().is_some_and(|(b, _)| *b + FLOW_BLOCKS < block) {
            st.flow.pop_front();
        }
        st.last_price = Some(price);
        match st.prices.back_mut() {
            Some((b, p)) if *b == block => *p = price,
            _ => st.prices.push_back((block, price)),
        }
        // Forget anything older than two windows.
        let lo = block.saturating_sub(r.window_blocks - 1);
        while st.buys.front().is_some_and(|(b, _, _)| *b < lo) {
            st.buys.pop_front();
        }
        while st.prices.len() > 2 && st.prices[1].0 < lo {
            st.prices.pop_front();
        }
        Self::rush_test(st, pool, block, price, r)
    }

    /// Is there a rush now (at `block`, current price `price`)? Shared by
    /// on_swap and on_late_swap so both use exactly the same rule.
    fn rush_test(st: &mut PoolState, pool: &str, block: u64, price: f64, r: &Rules) -> Option<RushSig> {
        let lo = block.saturating_sub(r.window_blocks - 1);
        if block < st.cooldown_until || st.buys.iter().filter(|(b, _, _)| *b >= lo).count() < r.buys {
            return None;
        }
        // Count DIFFERENT buyer wallets, not buy events: one wallet splitting
        // its buy into many pieces is not a crowd.
        let buyers: HashSet<&str> = st.buys.iter().filter(|(b, _, _)| *b >= lo).map(|(_, w, _)| w.as_str()).collect();
        if buyers.len() < r.buys {
            return None;
        }
        // Price just before the window.
        let p0 = st.prices.iter().rev().find(|(b, _)| *b < lo).map(|(_, p)| *p)?;
        if 100.0 * (price / p0 - 1.0) < r.rise_pct {
            return None;
        }
        st.cooldown_until = block + r.window_blocks;
        let start_price = st.buys.iter().find(|(b, _, _)| *b >= lo).map_or(p0, |(_, _, before)| *before);
        let mut ids: Vec<String> = buyers.into_iter().map(str::to_string).collect();
        ids.sort();
        Some(RushSig { pool: pool.to_string(), block, price, start_price, buyers: ids })
    }

    /// Feed wake-up (feedwake.rs): a swap that arrives OUT OF ORDER, because
    /// the other source already showed this pool's newer swaps (the feed
    /// missed this one and polling found it later). Its buyer still counts
    /// (in its own block), but the pool's price and price history stay as
    /// they are (they already include this swap's effect). `is_buy` comes
    /// from the swap's own amounts. Same rush rule as on_swap, tested at the
    /// pool's newest block and price.
    pub fn on_late_swap(&mut self, pool: &str, block: u64, buyer: &str, price: f64, is_buy: bool, r: &Rules) -> Option<RushSig> {
        let st = self.pools.get_mut(pool)?;
        let (newest, now) = (st.prices.back()?.0, st.last_price?);
        if is_buy {
            // Price just before it: the last recorded price of an earlier block.
            let before = st.prices.iter().rev().find(|(b, _)| *b < block).map_or(price, |(_, p)| *p);
            let at = st.buys.iter().position(|(b, _, _)| *b > block).unwrap_or(st.buys.len());
            st.buys.insert(at, (block, buyer.to_string(), before));
        }
        let at = st.flow.iter().position(|(b, _)| *b > block).unwrap_or(st.flow.len());
        st.flow.insert(at, (block, is_buy));
        Self::rush_test(st, pool, newest, now, r)
    }

    /// Buys and sells in this pool from `from_block` on (order-flow study).
    pub fn flow(&self, pool: &str, from_block: u64) -> (u32, u32) {
        let Some(st) = self.pools.get(pool) else { return (0, 0) };
        st.flow.iter().filter(|(b, _)| *b >= from_block).fold((0, 0), |(b, s), (_, up)| if *up { (b + 1, s) } else { (b, s + 1) })
    }

    pub fn last_price(&self, pool: &str) -> Option<f64> {
        self.pools.get(pool).and_then(|s| s.last_price)
    }

    /// Drop everything known about one detector key (used when an unknown
    /// V4 pool's key arrives: its old prices may have been the wrong way up).
    pub fn forget(&mut self, pool: &str) {
        self.pools.remove(pool);
    }
}

/// Who bought, from a V3 Swap log: topic 2 is the "recipient" (the wallet
/// that received what came out of the pool). Topic 1 is the "sender", which
/// is usually a router contract, so it says little about the real buyer.
/// Limit: a router that takes delivery itself hides the real wallet. If the
/// recipient is missing (malformed log), fall back to the transaction hash
/// so the old behaviour (one buy per transaction) still applies.
pub fn swap_buyer(log: &Value) -> String {
    let recipient = log["topics"]
        .as_array()
        .and_then(|t| t.get(2))
        .and_then(|t| t.as_str())
        .map(|t| t.trim_start_matches("0x"))
        .filter(|t| t.len() == 64)
        .map(|t| format!("0x{}", t[24..].to_ascii_lowercase()));
    recipient.unwrap_or_else(|| log["transactionHash"].as_str().unwrap_or("").to_string())
}

/// Is a 64-hex-digit signed number (int256) below zero? (Top bit set.)
fn word_is_negative(w: &str) -> bool {
    w.len() == 64 && w.chars().next().and_then(|c| c.to_digit(16)).is_some_and(|d| d >= 8)
}

/// Was this V3 swap a SELL of the token? A V3 Swap log's first two data
/// words are amount0 and amount1, from the pool's point of view: negative =
/// the pool paid that coin out. A sell means the pool paid out the BASE
/// coin (WETH/USDG). The base is token1 when the token is token0, and the
/// other way round.
pub fn is_sell_swap(words: &[&str], token_is0: bool) -> bool {
    let base_word = if token_is0 { words.get(1) } else { words.first() };
    base_word.is_some_and(|w| word_is_negative(w))
}

/// How many sells of its token each pool has shown since we started.
#[derive(Default)]
pub struct SellHistory {
    counts: HashMap<String, u64>,
}

impl SellHistory {
    /// Count one more sell in this pool.
    pub fn record(&mut self, pool: &str) {
        *self.counts.entry(pool.to_string()).or_default() += 1;
    }
    /// Sells seen in this pool so far (0 if none).
    pub fn count(&self, pool: &str) -> u64 {
        self.counts.get(pool).copied().unwrap_or(0)
    }
    /// Has this pool shown enough sells for us to believe people can sell?
    pub fn enough(&self, pool: &str, min_sells: u64) -> bool {
        self.count(pool) >= min_sells
    }
}

/// Percent the price rose from `start` to `now` (None if start is not > 0).
pub fn rise_pct(start: f64, now: f64) -> Option<f64> {
    (start > 0.0).then(|| 100.0 * (now / start - 1.0))
}

/// "Already jumped": the rush has already lifted the price more than
/// `max_pct`, so most of the move is behind us. An unreadable start price
/// counts as jumped (we skip what we can't measure).
pub fn already_jumped(start: f64, now: f64, max_pct: f64) -> bool {
    rise_pct(start, now).is_none_or(|r| r > max_pct)
}

/// Rug guard measurements for a trade we take (logged, not used as a rule
/// yet): pool age, the pool creator's share of the coin's supply now, and
/// the "bundle" share (coins bought out of the pool in its first ~2 s).
/// Only for pools we saw being created; V4 has no bundle figure (all V4
/// pools share one PoolManager balance). About 3 node requests.
fn rug_measure(rpc: &Rpc, creators: &mut crate::rugguard::Creators, ages: &crate::rugguard::PoolAges, safety_cache: &mut HashMap<String, Value>, pool: &str, info: &Pool, block: u64) -> Value {
    // Safety checklist (measure only, safety.rs): once per coin.
    let born_block = ages.get(pool).map(|b| b.block);
    let creator_now = creators.creator(rpc, ages, pool);
    let safety = safety_cache
        .entry(info.token.to_ascii_lowercase())
        .or_insert_with(|| crate::safety::measure(rpc, &info.token, pool, born_block, creator_now.as_deref(), matches!(info.venue, Venue::V3 { .. })))
        .clone();
    let Some(born) = ages.get(pool).cloned() else { return json!({"pool_age_s": null, "safety": safety}) };
    let age = block.saturating_sub(born.block) as f64 * BLOCK_SECS;
    let u = |v: Result<Value, String>| v.ok().and_then(|x| x.as_str().and_then(crate::rugguard::hex_u128));
    let supply = u(rpc.call("eth_call", json!([{"to": info.token, "data": "0x18160ddd"}, "latest"])));
    let creator = creators.creator(rpc, ages, pool);
    let creator_share = match (&creator, supply) {
        (Some(c), Some(sup)) => {
            let bal = u(rpc.call("eth_call", json!([{"to": info.token, "data": format!("0x70a08231{:0>64}", c.trim_start_matches("0x"))}, "latest"])));
            bal.and_then(|b| crate::rugguard::share(b, sup))
        }
        _ => None,
    };
    let bundle = match (&info.venue, supply) {
        (Venue::V4 { .. }, _) | (_, None) => None,
        (_, Some(sup)) => rpc
            .call("eth_getLogs", json!([{"address": info.token, "fromBlock": format!("0x{:x}", born.block), "toBlock": format!("0x{:x}", born.block + 20), "topics": [crate::venue::SIG_TRANSFER]}]))
            .ok()
            .and_then(|v| crate::rugguard::bundle_share(v.as_array().map(Vec::as_slice).unwrap_or(&[]), pool, sup)),
    };
    json!({"pool_age_s": age, "creator": creator, "creator_share": creator_share, "bundle_share": bundle, "safety": safety})
}

/// Room for one more position? Never two in the same token, at most
/// `max_positions` open, and (when the size is known) open money plus this
/// trade within `max_total_usd`. `open` = (token, usd) of each open position.
pub fn has_room(open: &[(&str, f64)], token: &str, usd: Option<f64>, max_positions: usize, max_total_usd: f64) -> bool {
    if open.len() >= max_positions || open.iter().any(|(t, _)| t.eq_ignore_ascii_case(token)) {
        return false;
    }
    let used: f64 = open.iter().map(|(_, u)| u).sum();
    usd.is_none_or(|u| used + u <= max_total_usd + 1e-9)
}

/// What size to trade, or None = "too thin" (skip).
///   - `sizes` is the configured size list. If it is EMPTY there is no auto
///     size, so we use `fallback` (SNIPER_PAPER_USD), still capped.
///   - Otherwise `auto` (from pick_auto) must be above zero, then it is
///     raised to at least the smallest list size and capped at `max_usd`.
///     The cap wins if the two disagree: the cap is the safety limit.
pub fn decide_size(auto: f64, sizes: &[f64], max_usd: f64, fallback: f64) -> Option<f64> {
    let positive = |x: f64| (x > 0.0).then_some(x);
    if sizes.is_empty() {
        return positive(fallback.min(max_usd));
    }
    if auto <= 0.0 {
        return None;
    }
    let floor = sizes.iter().cloned().fold(f64::INFINITY, f64::min);
    positive(auto.max(floor).min(max_usd))
}

// ---------------------------------------------------------------------------
// Permanent blocklist (saved next to the run's other files)
// ---------------------------------------------------------------------------

/// Tokens we will never buy again: token address -> why it was blocked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blocklist {
    pub tokens: BTreeMap<String, String>,
}

impl Blocklist {
    /// The file name inside the output folder.
    pub const FILE: &'static str = "blocked_tokens.json";

    /// Read the blocklist. A missing file is an empty list (first run). A
    /// file we can't read or understand is an ERROR, so the trader refuses
    /// to start instead of quietly forgetting tokens that hurt us.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("blocklist {}: {e}", path.display())),
        };
        let tokens: BTreeMap<String, String> =
            serde_json::from_str(&text).map_err(|e| format!("blocklist {} is damaged ({e}); fix or delete it", path.display()))?;
        Ok(Blocklist { tokens: tokens.into_iter().map(|(k, v)| (k.to_ascii_lowercase(), v)).collect() })
    }

    /// Write the blocklist. Written to a temp file first and then renamed,
    /// so a crash mid-write can't leave a half-written file behind.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&self.tokens).map_err(|e| e.to_string())?;
        fs::write(&tmp, text).map_err(|e| e.to_string())?;
        fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    /// Is this token blocked right now? (Addresses compared in lower case.)
    /// A temporary entry ("temp:<until unix ms>:<why>") counts only until
    /// its time is up.
    pub fn contains(&self, token: &str) -> bool {
        self.contains_at(token, now_unix_ms())
    }

    pub fn contains_at(&self, token: &str, now_ms: u64) -> bool {
        match self.tokens.get(&token.to_ascii_lowercase()) {
            None => false,
            Some(why) => temp_until(why).is_none_or(|until| now_ms < until),
        }
    }

    /// Block a token for good. Returns true if the list changed (so the
    /// caller saves). A permanent reason replaces a temporary one; otherwise
    /// the first reason is kept.
    pub fn add(&mut self, token: &str, why: &str) -> bool {
        let k = token.to_ascii_lowercase();
        if let Some(old) = self.tokens.get(&k) {
            if temp_until(old).is_none() || temp_until(why).is_some() && temp_until(old) >= temp_until(why) {
                return false;
            }
        }
        self.tokens.insert(k, why.to_string());
        true
    }

    /// Block a token only until `until_ms` (unix ms).
    ///
    /// Why: a coin minutes old often fails the trap check for launch-time
    /// reasons (launch taxes, anti-bot limits) that are gone an hour later,
    /// when the coin becomes tradable for the main group. A permanent block
    /// then throws away good trades. Rugs (exit failed) stay permanent.
    pub fn add_temp(&mut self, token: &str, why: &str, until_ms: u64) -> bool {
        self.add(token, &format!("temp:{until_ms}:{why}"))
    }
}

/// Expiry time of a temporary blocklist reason, None if permanent.
pub fn temp_until(why: &str) -> Option<u64> {
    why.strip_prefix("temp:")?.split(':').next()?.parse().ok()
}

fn now_unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Skip reasons we count separately in the report (in report order). Each
/// skip line in signals.jsonl has a "why" starting with one of these.
/// Matching takes the FIRST reason a "why" starts with, so "unsafe hook"
/// must stay before "unsafe" (the trap check, always last).
/// How many rushes this pool had in the `window` blocks BEFORE `block`
/// (the rush at `block` itself is not counted). Used by the skip-first-
/// rush filter (SNIPER_MIN_PRIOR_RUSHES).
pub fn prior_rushes(hist: &VecDeque<u64>, block: u64, window: u64) -> usize {
    hist.iter().filter(|&&b| b < block && b + window >= block).count()
}

/// Remember a rush (all rushes, traded or skipped, like the study that
/// found the rule). Keeps at most 500 per pool and drops ones over 2 h old.
pub fn note_rush(hist: &mut VecDeque<u64>, block: u64, window: u64) {
    hist.push_back(block);
    while hist.len() > 500 || hist.front().is_some_and(|&b| b + 2 * window < block) {
        hist.pop_front();
    }
}

/// Where the balance-wiper check runs (SNIPER_BURNSCAN).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BurnScanOn {
    Off,
    V4,
    All,
}

impl BurnScanOn {
    pub fn from(v: Option<&str>) -> Self {
        match v.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("off") | Some("0") => BurnScanOn::Off,
            Some("all") => BurnScanOn::All,
            _ => BurnScanOn::V4,
        }
    }
    pub fn covers(&self, venue: &str) -> bool {
        match self {
            BurnScanOn::Off => false,
            BurnScanOn::All => true,
            BurnScanOn::V4 => venue == "v4",
        }
    }
}

/// One hour in blocks (for the skip-first-rush window).
pub const HOUR_BLOCKS: u64 = (3600.0 / BLOCK_SECS) as u64;

pub const SKIP_REASONS: [&str; 16] = [
    "blocked token",
    "pool too young",
    "pool age unknown",
    "first rush",
    "blocked creator",
    "coin cooling off",
    "stop-loss cooldown",
    "repeat-buy limit",
    "unsafe hook",
    "unknown v4 pool",
    "no sell history",
    "already jumped",
    "few real buyers",
    "too thin",
    "rigged coin",
    "unsafe",
];
/// Index of the trap-check reason ("unsafe") in SKIP_REASONS.
const UNSAFE_IDX: usize = SKIP_REASONS.len() - 1;

/// Suffix for the "mirror" detector of a V4 pool whose key we don't know
/// (we can't tell which coin is the token, so we watch the price both ways
/// up; see run()). Never a real pool id.
pub const MIRROR: &str = "~inv";

/// The pool id a detector key belongs to (strips the mirror suffix).
pub fn base_pool_id(detector_key: &str) -> &str {
    detector_key.strip_suffix(MIRROR).unwrap_or(detector_key)
}

// ---------------------------------------------------------------------------
// The paper position
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Position {
    pub pool: String,
    pub info: Pool,
    pub opened: Instant,
    pub open_block: u64,
    pub base_in: U256,
    pub tokens: U256,
    pub entry_price: f64,
    pub gas_in: u64,
    pub usd_per_base: f64,
    /// This trade's own size in USD (auto size, capped).
    pub usd_in: f64,
    /// Size study: the same trade priced at other sizes (usd, base_in, tokens).
    pub ladder: Vec<(f64, U256, U256)>,
    /// The size the auto-sizer would have picked (0 = none viable).
    pub auto_usd: f64,
    /// Race check: tokens the same buy would have got LATE_BLOCKS blocks
    /// later (None until that re-quote has run, or if it failed).
    pub late_tokens: Option<U256>,
    /// Stop-loss study (measure only): for each tighter stop level, the real
    /// net result if we had sold the first time the chart crossed it
    /// (None = never crossed). Levels: SHADOW_STOPS.
    pub shadow: Vec<Option<f64>>,
    /// Follow-through study: buys/sells in the ~60 s before we bought.
    pub pre_flow: (u32, u32),
    /// Follow-through study: at ~15 s, buys/sells since we bought and (when
    /// sellers kept up with buyers) the real net of selling right then.
    pub early: Option<Value>,
    /// Young-pool test group: Some(pool age in seconds at the rush) for a
    /// young test position, None for a normal (main) one.
    pub young_age: Option<f64>,
    /// Take-profit study: highest and lowest chart move (fraction vs entry)
    /// seen while the position was open.
    pub peak: f64,
    pub trough: f64,
}

/// Take-profit study: after a position closes, keep watching its chart for
/// one more hold period to see how much higher (or lower) it went. Written
/// to after_exit.jsonl (measure only, never trades).
#[derive(Clone, Debug)]
pub struct AfterWatch {
    pub pool: String,
    pub open_block: u64,
    pub entry_price: f64,
    pub reason: String,
    pub exit_gain: f64,
    pub until: Instant,
    pub peak: f64,
    pub trough: f64,
    pub young: bool,
}

/// Tighter stop losses studied without trading on them (chart drop, as a
/// fraction): what would selling at -3%, -5% or -7% have made?
pub const SHADOW_STOPS: [f64; 3] = [0.03, 0.05, 0.07];

// ---------------------------------------------------------------------------
// Race check: re-quote each trade a few blocks late (we never land instantly)
// ---------------------------------------------------------------------------

/// If a late re-quote keeps failing (node hiccup), keep retrying for this
/// many blocks past its due block (~2 s), then record it as failed.
pub const LATE_GIVE_UP_BLOCKS: u64 = 20;

/// The block at which a late re-quote should run: the block we decided at,
/// plus how many blocks late we assume we land.
pub fn late_due(decided_block: u64, late_blocks: u64) -> u64 {
    decided_block + late_blocks
}

/// Has the trader seen the chain reach `due` yet? (No block seen = not yet.)
pub fn is_due(due: u64, last_block: Option<u64>) -> bool {
    last_block.is_some_and(|b| b >= due)
}

/// Should we stop retrying a late re-quote that keeps failing?
pub fn gave_up(due: u64, last_block: u64) -> bool {
    last_block >= due + LATE_GIVE_UP_BLOCKS
}

/// How much worse the late price is than the optimistic one, in percent.
/// Both inputs are "what you get per unit" (higher is better for us), so
/// +1.0 means the late fill was 1% worse; negative means it was better.
/// None if the optimistic number is zero (nothing to compare against).
pub fn slip_pct(optimistic: f64, late: f64) -> Option<f64> {
    (optimistic > 0.0).then(|| 100.0 * (1.0 - late / optimistic))
}

/// Middle value of a list (average of the two middle ones if even).
pub fn median(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let m = s.len() / 2;
    Some(if s.len().is_multiple_of(2) { (s[m - 1] + s[m]) / 2.0 } else { s[m] })
}

/// State of one late re-quote.
#[derive(Clone, Debug, PartialEq)]
pub enum LateQuote {
    /// Not run yet (or failed and still retrying).
    Pending,
    /// Worked: (amount out, gas estimate).
    Done(U256, u64),
    /// Kept failing until we gave up; holds the last error.
    Failed(String),
}

/// The exit half of a race check, filled in when the sell is decided.
#[derive(Clone, Debug)]
pub struct LateExit {
    /// Block at which to re-quote the sell.
    pub due: u64,
    /// The optimistic sell result (base out), if the instant quote worked.
    pub opt_out: Option<U256>,
}

/// One trade's race check: the same buy and sell, priced a few blocks late.
#[derive(Clone, Debug)]
pub struct LateTrade {
    pub pool: String,
    pub info: Pool,
    pub open_block: u64,
    pub base_in: U256,
    pub usd_per_base: f64,
    /// Tokens the optimistic (instant) buy quote gave.
    pub opt_tokens: U256,
    pub buy_due: u64,
    pub buy: LateQuote,
    /// None while the position is still open.
    pub exit: Option<LateExit>,
    /// Young test group: pool age (None = main trade). Tags the late line.
    pub young_age: Option<f64>,
}

/// Do whatever part of one race check is due now. Order is always: late buy
/// first, then (once the sell has been decided and its block is reached)
/// the late sell. Returns the finished "late_for" line when the trade's race
/// check is complete; the caller writes it and drops the job. Never waits.
pub fn step_late(t: &mut LateTrade, last_block: u64, q: &dyn Quoter, eth_usd: f64) -> Option<Value> {
    // Step 1: the late buy (same money in, same pool and fee).
    if t.buy == LateQuote::Pending && last_block >= t.buy_due {
        match q.quote(&t.info.venue, &t.info.base_addr, &t.info.token, t.base_in) {
            Ok((toks, gas)) if !toks.is_zero() => t.buy = LateQuote::Done(toks, gas),
            other => {
                if gave_up(t.buy_due, last_block) {
                    t.buy = LateQuote::Failed(format!("{other:?}"));
                }
            }
        }
    }
    // Step 2: the late sell, only once the sell is decided and due.
    let ex = t.exit.clone()?;
    if last_block < ex.due {
        return None;
    }
    let entry_slip = |late: U256| slip_pct(f64::from(t.opt_tokens), f64::from(late));
    let mut base = json!({"late_for": t.pool, "token": t.info.token, "open_block": t.open_block, "venue": t.info.venue_name()});
    tag_group(&mut base, t.young_age);
    let with = |mut v: Value, extra: Value| {
        if let (Some(m), Some(e)) = (v.as_object_mut(), extra.as_object()) {
            m.extend(e.clone());
        }
        v
    };
    match t.buy.clone() {
        // Still retrying the buy: wait (bounded by LATE_GIVE_UP_BLOCKS).
        LateQuote::Pending => None,
        // Late buy impossible: we would never have held the coin.
        LateQuote::Failed(e) => Some(with(base, json!({"late_net_usd": null, "late_failed": "buy", "error": e}))),
        LateQuote::Done(late_tokens, gas_in) => match q.quote(&t.info.venue, &t.info.token, &t.info.base_addr, late_tokens) {
            Ok((out, gas_out)) => {
                let gp = q.gas_price().unwrap_or(U256::ZERO);
                let (_, net) = pnl_usd(t.base_in, out, t.info.base, t.usd_per_base, gas_in + gas_out + 2 * GAS_OVERHEAD, gp, eth_usd);
                // Exit slip compares price per token sold (the two sells can be
                // different sizes, because the late buy got a different amount).
                let per = |o: U256, toks: U256| f64::from(o) / f64::from(toks).max(1.0);
                let exit_slip = ex.opt_out.and_then(|o| slip_pct(per(o, t.opt_tokens), per(out, late_tokens)));
                Some(with(
                    base,
                    json!({"late_net_usd": net, "entry_slip_pct": entry_slip(late_tokens), "exit_slip_pct": exit_slip,
                           "late_tokens": late_tokens.to_string(), "late_base_out": out.to_string()}),
                ))
            }
            Err(e) if gave_up(ex.due, last_block) => Some(with(base, json!({"late_net_usd": null, "late_failed": "exit", "error": e, "entry_slip_pct": entry_slip(late_tokens)}))),
            Err(_) => None, // try again next loop
        },
    }
}

// ---------------------------------------------------------------------------
// Speed (step 1): faster night polling, parallel size study, delay logging
// ---------------------------------------------------------------------------

/// How long to wait before the next node poll: the night setting inside
/// the night window, the normal one otherwise.
pub fn poll_now(cfg: &Config, now: SystemTime) -> Duration {
    match cfg.poll_night {
        Some(n) if crate::livetrade::in_hours(cfg.night, crate::livetrade::toronto_hour(now)) => n,
        _ => cfg.poll,
    }
}

/// One priced size: (usd, base amount in, tokens out, buy gas, round-trip cost).
/// Round-trip cost is None when the sell-back quote failed.
pub type Rung = (f64, U256, U256, u64, Option<f64>);

/// Size study, all sizes at once: each size gets its own thread doing a buy
/// quote then a sell-back quote, so the whole ladder costs two node round
/// trips instead of two per size. Sizes that fail or give zero are dropped.
/// Results keep the order of `sizes`.
pub fn price_ladder(q: &(dyn Quoter + Sync), venue: &Venue, base: &str, token: &str, sizes: &[(f64, U256)]) -> Vec<Rung> {
    std::thread::scope(|sc| {
        let jobs: Vec<_> = sizes
            .iter()
            .map(|&(usd, raw)| {
                sc.spawn(move || {
                    let (toks, gas) = q.quote(venue, base, token, raw).ok()?;
                    if toks.is_zero() {
                        return None;
                    }
                    let rt = q.quote(venue, token, base, toks).ok().map(|(back, _)| 1.0 - f64::from(back) / f64::from(raw).max(1.0));
                    Some((usd, raw, toks, gas, rt))
                })
            })
            .collect();
        jobs.into_iter().filter_map(|j| j.join().ok().flatten()).collect()
    })
}

/// Delay record for one buy (all times in milliseconds).
///   behind   blocks between the rush block and the newest block the node
///            told us about when we asked (time the rush sat waiting for us)
///   fetch    how long the log request itself took
///   work     from logs in hand to the buy being ready (checks + quotes)
///   total    our best estimate of rush block -> buy ready
pub fn delay_json(behind_blocks: u64, fetch_ms: f64, work_ms: f64, ladder_ms: f64, check_ms: f64) -> Value {
    let wait = behind_blocks as f64 * BLOCK_SECS * 1000.0;
    json!({
        "behind_blocks": behind_blocks,
        "wait_ms": wait.round(),
        "fetch_ms": fetch_ms.round(),
        "work_ms": work_ms.round(),
        "ladder_ms": ladder_ms.round(),
        "check_ms": check_ms.round(),
        "total_ms": (wait + fetch_ms + work_ms).round(),
    })
}

/// Percentile (0..100) of a list, nearest rank. None when empty.
pub fn pct(v: &[f64], p: f64) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let i = ((p / 100.0) * (s.len() as f64 - 1.0)).round() as usize;
    Some(s[i.min(s.len() - 1)])
}

/// Report section: how fast we were from rush block to buy ready.
pub fn delay_section(sig: &[Value]) -> String {
    let get = |k: &str| -> Vec<f64> { sig.iter().filter_map(|l| l["delay"][k].as_f64()).collect() };
    let total = get("total_ms");
    if total.is_empty() {
        return String::new();
    }
    let line = |name: &str, v: &[f64]| format!("  {name:<6} p50 {:>5.0} | p95 {:>5.0} | worst {:>5.0}\n", pct(v, 50.0).unwrap_or(0.0), pct(v, 95.0).unwrap_or(0.0), pct(v, 100.0).unwrap_or(0.0));
    let mut t = format!("speed (rush block -> buy ready, ms, {} buys):\n", total.len());
    t += &line("total", &total);
    t += &line("wait", &get("wait_ms"));
    t += &line("fetch", &get("fetch_ms"));
    t += &line("work", &get("work_ms"));
    t
}

/// Auto-size rule: the LARGEST size whose instant round trip (buy, then sell
/// straight back) loses at most `max_rt` (fees + our own price impact).
/// Thin pools => small size, deep pools => bigger size; capped by the list.
pub fn pick_auto(round_trips: &[(f64, f64)], max_rt: f64) -> f64 {
    round_trips.iter().filter(|(_, loss)| *loss <= max_rt).map(|(usd, _)| *usd).fold(0.0, f64::max)
}

/// Should we ask for a real sale quote now? Only when the chart says we
/// might be near a target (saves node requests): within 60% of the profit
/// target, past half the stop, crossing a tighter stop being studied, or
/// out of time.
pub fn worth_quoting(chart_gain: f64, held: Duration, tp: f64, sl: f64, hold: Duration) -> bool {
    chart_gain >= 0.6 * tp || chart_gain <= -0.5 * sl.min(SHADOW_STOPS[0] * 2.0) || held >= hold
}

/// "5,3" (percent) -> (0.05, 0.03); anything else -> None (trailing off).
pub fn parse_trail(v: Option<&str>) -> Option<(f64, f64)> {
    let (a, b) = v?.trim().split_once(',')?;
    let (a, b) = (a.trim().parse::<f64>().ok()?, b.trim().parse::<f64>().ok()?);
    (a > 0.0 && b > 0.0 && b < 100.0).then_some((a / 100.0, b / 100.0))
}

/// Trailing stop hit: the high so far reached `arm` and the move is now
/// `back` or more below that high.
pub fn trail_hit(trail: Option<(f64, f64)>, peak: f64, gain: f64) -> bool {
    trail.is_some_and(|(arm, back)| peak >= arm && gain <= peak - back)
}

/// Exit decision on the REAL result of selling now (net after fees, our
/// own price impact and gas, as a fraction of what we paid). The chart
/// price is only used to decide when to ask (worth_quoting).
pub fn exit_on_quote(net_gain: f64, held: Duration, tp: f64, sl: f64, hold: Duration) -> Option<&'static str> {
    exit_reason(net_gain, held, tp, sl, hold)
}

/// Coin cutoff: this coin's closed trades within `window` lost more than
/// `max_loss` (USD) in total. `hist` = (unix seconds when closed, net USD).
pub fn coin_cooling(hist: &[(u64, f64)], now: u64, window: Duration, max_loss: f64) -> bool {
    let w = window.as_secs();
    let sum: f64 = hist.iter().filter(|(t, _)| now.saturating_sub(*t) < w).map(|(_, n)| n).sum();
    sum < -max_loss
}

/// Stop-loss cooldown: true while this coin's last stop-loss (unix
/// seconds, main trades only) is less than `cool` ago. The caller passes the
/// venue's own cooldown (V3: SNIPER_SL_COOL_SECS_V3, V4: _V4); V2 is never
/// cooled; a zero `cool` turns it off.
pub fn sl_cooling(venue: &Venue, last_sl: Option<u64>, now: u64, cool: Duration) -> bool {
    !matches!(venue, Venue::V2 { .. }) && !cool.is_zero() && last_sl.is_some_and(|t| now.saturating_sub(t) < cool.as_secs())
}

/// How many of `times` (unix seconds) fall within the last `window`.
pub fn recent_count(times: &[u64], now: u64, window: Duration) -> usize {
    times.iter().filter(|t| now.saturating_sub(**t) < window.as_secs()).count()
}

/// Unix ms of the next UTC midnight (when a stop-streak block ends).
pub fn next_utc_midnight_ms(now_s: u64) -> u64 {
    (now_s / 86_400 + 1) * 86_400 * 1000
}

/// Unix time in seconds.
fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Coin cutoff memory that survives restarts: closed trades from EVERY run
/// folder next to ours (paper-out/*/paper_trades.jsonl) within `window`.
/// Without this a restart forgot run 6/7's worst coin and re-lost $33 on it.
pub fn load_coin_history(out: &Path, window: Duration) -> HashMap<String, Vec<(u64, f64)>> {
    let mut h: HashMap<String, Vec<(u64, f64)>> = HashMap::new();
    let since = unix_now().saturating_sub(window.as_secs());
    let Some(parent) = out.parent() else { return h };
    let Ok(dirs) = fs::read_dir(parent) else { return h };
    for d in dirs.flatten() {
        let Ok(text) = fs::read_to_string(d.path().join("paper_trades.jsonl")) else { continue };
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            let (Some(tok), Some(ms), Some(net)) = (v["token"].as_str(), v["wall_ms"].as_u64(), v["net_usd"].as_f64()) else { continue };
            if v["reason"].is_string() && ms / 1000 >= since {
                h.entry(tok.to_ascii_lowercase()).or_default().push((ms / 1000, net));
            }
        }
    }
    h
}

/// Why we'd exit right now, if at all.
pub fn exit_reason(gain: f64, held: Duration, tp: f64, sl: f64, hold: Duration) -> Option<&'static str> {
    if gain >= tp {
        Some("take_profit")
    } else if gain <= -sl {
        Some("stop_loss")
    } else if held >= hold {
        Some("time")
    } else {
        None
    }
}

/// Dollar result of a closed trade (base amounts in raw units).
pub fn pnl_usd(base_in: U256, base_out: U256, base: &str, usd_per_base: f64, gas_units: u64, gas_price: U256, eth_usd: f64) -> (f64, f64) {
    let d = 10f64.powi(base_decimals(base));
    let gross = (f64::from(base_out) - f64::from(base_in)) / d * usd_per_base;
    let gas_usd = gas_units as f64 * f64::from(gas_price) / 1e18 * eth_usd;
    (gross, gross - gas_usd)
}

// ---------------------------------------------------------------------------
// Live loop
// ---------------------------------------------------------------------------

pub struct Config {
    /// Sizes to price every trade at, for the size study (USD).
    pub sizes: Vec<f64>,
    /// Auto-size: max instant round-trip loss allowed (0.015 = 1.5%).
    pub auto_max_rt: f64,
    /// Run the tax/trap check before every buy (SNIPER_TAXCHECK=off disables).
    pub taxcheck: bool,
    /// Balance-wiper scam check before a buy (SNIPER_BURNSCAN: v4 default,
    /// all, off). V4 only by default: every wiped coin so far was V4, and it
    /// adds node calls to the buy path.
    pub burnscan: BurnScanOn,
    pub http: String,
    /// Optional websocket node (e.g. Chainstack). When set, swaps are PUSHED
    /// to us as each block is made (eth_subscribe "logs") instead of asking
    /// the node over and over: faster, and only a handful of requests a day.
    pub wss: Option<String>,
    pub out: PathBuf,
    pub duration: Option<Duration>,
    /// Fallback size, used only when the size list is empty.
    pub usd: f64,
    /// Largest trade size allowed (SNIPER_MAX_USD).
    pub max_usd: f64,
    /// Positions open at the same time (never two in one token).
    pub max_positions: usize,
    /// Most money in open positions at once, in USD.
    pub max_total_usd: f64,
    /// Sells of the token a pool must have shown before we buy.
    pub min_sells: u64,
    /// Skip pools younger than this (seconds). Run 5: every rug was < 2 min.
    pub min_pool_age_s: f64,
    /// SNIPER_MIN_POOL_AGE_SECS_V4: a shorter age rule for Uniswap V4 pools
    /// (unset = same as everything else). Nov 20: V4 pools 15-60 min old
    /// were clean for 3 days in the young test group (0 rugs over 189 V4
    /// young trades); every recent rug was V3.
    pub min_pool_age_v4_s: Option<f64>,
    /// Skip a rush unless the pool had at least this many rushes in the
    /// hour before (0 = off). Run 10b: a coin's first rush in an hour lost
    /// money (49 past trades, 24% wins, -$54); later rushes paid.
    pub min_prior_rushes: usize,
    /// Coin cutoff: skip a coin whose closed trades lost more than this
    /// (USD) within cut_window. 0 = off.
    pub cut_loss_usd: f64,
    pub cut_window: Duration,
    /// Stop-loss cooldown (V3 only): after a coin stops us out, skip that
    /// coin's V3 rushes for this long. Zero = off. Nov 24 test on 4 days of
    /// paper (1,056 trades): V3 at 10 min went +$277 -> +$335 with a third of
    /// the trades and no losing day (worst day -$162 -> +$6). On V4 it cost
    /// money (+$1,788 -> +$1,345), so V4 is never cooled.
    pub sl_cool_v3: Duration,
    /// V4 re-entry cooldown after a stop-loss (Dec 9 backtest: 2 min beat
    /// no cooldown in both halves with trailing exits).
    pub sl_cool_v4: Duration,
    /// Stop-streak rule (all venues, main trades): this many stop-losses on
    /// one coin within `streak_window` blocks the coin until the next UTC
    /// midnight. 0 = off. SNIPER_COIN_STOPS_MAX / SNIPER_COIN_STOPS_WINDOW_MIN.
    pub streak_stops: usize,
    pub streak_window: Duration,
    /// Repeat-buy limit (all venues, main trades): at most this many buys of
    /// one coin within `buys_window`. 0 = off.
    /// SNIPER_COIN_BUYS_MAX / SNIPER_COIN_BUYS_WINDOW_MIN.
    pub buys_max: usize,
    pub buys_window: Duration,
    /// At start, look back this many minutes for pool creations (pools
    /// older than this count as old enough).
    pub age_backfill_min: f64,
    /// Skip if the rush already lifted the price more than this (percent).
    pub max_rise_pct: f64,
    pub tp: f64,
    pub sl: f64,
    pub hold: Duration,
    /// Trailing-stop exit per venue (exit lab "trail"): once the chart is up
    /// `arm`, sell when it falls `back` below its high; no fixed take-profit,
    /// stop-loss unchanged, max time `trail_hold`. SNIPER_TRAIL_V3 /
    /// SNIPER_TRAIL_V4 = "5,3" (percent); unset = off (fixed take-profit).
    pub trail_v3: Option<(f64, f64)>,
    pub trail_v4: Option<(f64, f64)>,
    pub trail_hold: Duration,
    pub rules: Rules,
    pub poll: Duration,
    /// Faster polling during night hours (SNIPER_RHC_POLL_NIGHT_MS, off if
    /// unset). Night is when the money is made, so we pay for speed then.
    pub poll_night: Option<Duration>,
    /// Night window in Toronto hours (SNIPER_NIGHT_HOURS, default 20-8).
    pub night: Option<(u32, u32)>,
    /// Race check: how many blocks after deciding we assume our tx lands.
    pub late_blocks: u64,
    /// Exchange types to watch (SNIPER_VENUES, default v3,v4,v2).
    pub venues: Vec<VenueKind>,
    /// Look up old V4 pools' keys from history (SNIPER_V4_LOOKUP, default on).
    pub v4_lookup: bool,
    /// Young-pool test group (SNIPER_YOUNG_TEST=1; off by default).
    pub young: YoungCfg,
}

/// Settings of the young-pool test group (paper only, see the file top).
#[derive(Clone, Debug, PartialEq)]
pub struct YoungCfg {
    /// SNIPER_YOUNG_TEST=1 turns it on. Off = the trader behaves as before.
    pub on: bool,
    /// Pools younger than this are skipped even by the test (seconds, default 0).
    pub min_age_s: f64,
    /// Young test positions open at once (default 2), separate from main.
    pub max_positions: usize,
    /// Largest young test trade in USD (default 50, same as main's cap).
    pub usd: f64,
}

impl YoungCfg {
    /// Read the SNIPER_YOUNG_* settings.
    pub fn from_env() -> Self {
        let f = |k: &str, d: f64| std::env::var(k).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(d);
        YoungCfg {
            on: std::env::var("SNIPER_YOUNG_TEST").map(|v| v.trim() == "1").unwrap_or(false),
            min_age_s: f("SNIPER_YOUNG_MIN_AGE_SECS", 0.0).max(0.0),
            max_positions: (f("SNIPER_YOUNG_MAX_POSITIONS", 2.0) as usize).max(1),
            usd: f("SNIPER_YOUNG_USD", 50.0),
        }
    }

    /// Off (what every test and older caller gets).
    pub fn off() -> Self {
        YoungCfg { on: false, min_age_s: 0.0, max_positions: 2, usd: 50.0 }
    }

    /// Most money in young test positions at once.
    pub fn max_total_usd(&self) -> f64 {
        self.max_positions as f64 * self.usd
    }
}

/// Does a rush on a pool of this age go to the young test group? Only when
/// the test is on, the main rule would skip it as "pool too young", and it
/// is at least the test's own minimum age. (Unknown age never qualifies:
/// that rush is already skipped as "pool age unknown".)
pub fn goes_young(age: Option<f64>, min_pool_age_s: f64, y: &YoungCfg) -> bool {
    y.on && crate::rugguard::too_young(age, min_pool_age_s) && age.is_some_and(|a| a >= y.min_age_s)
}

/// Room for one more YOUNG test position: young slots and the young money
/// cap only (main slots and money are never used), and never a coin that
/// any position, main or young, already holds. `usd` None = size not known yet.
pub fn young_has_room(main_open: &[(&str, f64)], young_open: &[(&str, f64)], token: &str, usd: Option<f64>, y: &YoungCfg) -> bool {
    !main_open.iter().any(|(t, _)| t.eq_ignore_ascii_case(token)) && has_room(young_open, token, usd, y.max_positions, y.max_total_usd())
}

/// Should the live trader copy this paper position? Never a young one.
pub fn live_mirrors(young: bool) -> bool {
    !young
}

/// Mark a file line as part of the young test group (no-op for main lines,
/// so main lines stay exactly as before).
pub fn tag_group(line: &mut Value, young_age: Option<f64>) {
    if let Some(a) = young_age {
        line["group"] = json!("young");
        line["pool_age_s"] = json!(a.round());
    }
}

/// Is this file line from the young test group?
pub fn is_young_line(v: &Value) -> bool {
    v["group"] == "young"
}

impl Config {
    /// Minimum pool age for this venue (V4 may have its own, shorter rule).
    pub fn min_age_for(&self, venue: &Venue) -> f64 {
        match (venue, self.min_pool_age_v4_s) {
            (Venue::V4 { .. }, Some(v4)) => v4,
            _ => self.min_pool_age_s,
        }
    }

    pub fn from_env() -> Self {
        let unix = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let f = |k: &str, d: f64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let block_ms = 105.0;
        Config {
            http: std::env::var("SNIPER_RHC_HTTP").unwrap_or_else(|_| crate::rhc::DEFAULT_HTTP.into()),
            // Push costs one paid request per pushed log (Chainstack bills
            // every websocket message), so it is used only with SNIPER_PUSH=1.
            wss: std::env::var("SNIPER_RHC_WSS").ok().filter(|s| !s.trim().is_empty()).filter(|_| std::env::var("SNIPER_PUSH").as_deref() == Ok("1")),
            sizes: std::env::var("SNIPER_SIZES").unwrap_or_else(|_| "25,50,100".into()).split(',').filter_map(|x| x.trim().parse().ok()).collect(),
            auto_max_rt: std::env::var("SNIPER_AUTO_MAX_RT_PCT").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(1.5) / 100.0,
            taxcheck: std::env::var("SNIPER_TAXCHECK").map(|v| v != "off").unwrap_or(true),
            burnscan: BurnScanOn::from(std::env::var("SNIPER_BURNSCAN").ok().as_deref()),
            out: PathBuf::from(std::env::var("SNIPER_OUT").unwrap_or_else(|_| format!("paper-out/{unix}"))),
            duration: Some(f("SNIPER_DURATION_SECS", 0.0)).filter(|d| *d > 0.0).map(Duration::from_secs_f64),
            usd: f("SNIPER_PAPER_USD", 50.0),
            max_usd: f("SNIPER_MAX_USD", 50.0),
            max_positions: (f("SNIPER_MAX_POSITIONS", 3.0) as usize).max(1),
            max_total_usd: f("SNIPER_MAX_TOTAL_USD", 150.0),
            min_sells: f("SNIPER_MIN_SELLS", 3.0) as u64,
            min_pool_age_s: f("SNIPER_MIN_POOL_AGE_SECS", 120.0),
            min_pool_age_v4_s: std::env::var("SNIPER_MIN_POOL_AGE_SECS_V4").ok().and_then(|v| v.trim().parse().ok()),
            min_prior_rushes: f("SNIPER_MIN_PRIOR_RUSHES", 0.0) as usize,
            cut_loss_usd: f("SNIPER_COIN_CUT_USD", 15.0),
            cut_window: Duration::from_secs_f64(f("SNIPER_COIN_CUT_HOURS", 6.0) * 3600.0),
            sl_cool_v3: Duration::from_secs_f64(f("SNIPER_SL_COOL_SECS_V3", 0.0).max(0.0)),
            sl_cool_v4: Duration::from_secs_f64(f("SNIPER_SL_COOL_SECS_V4", 0.0).max(0.0)),
            streak_stops: f("SNIPER_COIN_STOPS_MAX", 0.0).max(0.0) as usize,
            streak_window: Duration::from_secs_f64(f("SNIPER_COIN_STOPS_WINDOW_MIN", 30.0).max(1.0) * 60.0),
            buys_max: f("SNIPER_COIN_BUYS_MAX", 0.0).max(0.0) as usize,
            buys_window: Duration::from_secs_f64(f("SNIPER_COIN_BUYS_WINDOW_MIN", 30.0).max(1.0) * 60.0),
            age_backfill_min: f("SNIPER_AGE_BACKFILL_MIN", 15.0),
            max_rise_pct: f("SNIPER_MAX_RISE_PCT", 8.0),
            tp: f("SNIPER_TP_PCT", 5.0) / 100.0,
            sl: f("SNIPER_SL_PCT", 5.0) / 100.0,
            hold: Duration::from_secs_f64(f("SNIPER_HOLD_SECS", 10.0)),
            trail_v3: parse_trail(std::env::var("SNIPER_TRAIL_V3").ok().as_deref()),
            trail_v4: parse_trail(std::env::var("SNIPER_TRAIL_V4").ok().as_deref()),
            trail_hold: Duration::from_secs_f64(f("SNIPER_TRAIL_HOLD_SECS", 120.0)),
            rules: Rules {
                buys: f("SNIPER_RUSH_BUYS", 3.0) as usize,
                window_blocks: ((f("SNIPER_RUSH_WINDOW_S", 1.0) * 1000.0 / block_ms).round() as u64).max(1),
                rise_pct: f("SNIPER_RUSH_RISE_PCT", 2.0),
            },
            // 1 s: two requests a second (~173k a day) whatever the volume.
            poll: Duration::from_millis(f("SNIPER_RHC_POLL_MS", 1000.0) as u64),
            // 0.4 s at night: ~5 requests a second for 12 h (~216k), about
            // 300k a day in total, well inside the node plan.
            poll_night: Some(f("SNIPER_RHC_POLL_NIGHT_MS", 0.0)).filter(|m| *m > 0.0).map(|m| Duration::from_millis(m as u64)),
            night: crate::livetrade::parse_hours(&std::env::var("SNIPER_NIGHT_HOURS").unwrap_or_else(|_| "20-8".into())).ok().flatten(),
            late_blocks: f("SNIPER_LATE_BLOCKS", 2.0) as u64,
            // A bad list is caught in run() (venues_from_env) so the error is shown.
            venues: venue::parse_venues(&std::env::var("SNIPER_VENUES").unwrap_or_else(|_| "v3,v4,v2".into())).unwrap_or_default(),
            v4_lookup: std::env::var("SNIPER_V4_LOOKUP").map(|v| v != "off").unwrap_or(true),
            young: YoungCfg::from_env(),
        }
    }
}

/// The venue list from SNIPER_VENUES, with the error text if it is bad.
pub fn venues_from_env() -> Result<Vec<VenueKind>, String> {
    venue::parse_venues(&std::env::var("SNIPER_VENUES").unwrap_or_else(|_| "v3,v4,v2".into()))
}

/// Look up a pool: must be a Uniswap V3 pool (our factory) with exactly one
/// side WETH or USDG. One batched request.
pub fn pool_info(url: &str, agent: &ureq::Agent, pool: &str) -> Option<Pool> {
    pool_info_checked(url, agent, pool).ok().flatten()
}

/// One batched node request; each answer is Ok(result), or Err when the
/// node did not really answer (network error, rate limit, overload).
/// A revert (the address isn't a pool) is a real answer: Ok("0x").
///
/// Why this matters (run 10 bug, Nov 16): a failed lookup used to be saved
/// as "not a tradeable pool" for the whole run. Right after a restart the
/// node was busy, every hot V3 pool failed once, and the bot ignored all V3
/// trading for over an hour. Failures are now retried instead of remembered.
fn batch_answers(url: &str, agent: &ureq::Agent, body: &Value) -> Result<Value, String> {
    crate::sellcheck::count_calls(body.as_array().map_or(1, |a| a.len() as u64));
    let mut r = agent.post(url).send_json(body).map_err(|e| format!("send: {e}"))?;
    let v: Value = r.body_mut().read_json().map_err(|e| format!("read: {e}"))?;
    if !v.is_array() {
        return Err(format!("not a batch answer: {}", v.to_string().chars().take(120).collect::<String>()));
    }
    Ok(v)
}

/// Result for request `id` in a batch answer (see batch_answers).
pub fn batch_get(v: &Value, id: u64) -> Result<String, String> {
    let x = v.as_array().and_then(|a| a.iter().find(|x| x["id"] == id)).ok_or("missing answer")?;
    if let Some(r) = x["result"].as_str() {
        return Ok(r.to_string());
    }
    let msg = x["error"]["message"].as_str().unwrap_or("").to_ascii_lowercase();
    if x["error"]["code"] == 3 || msg.contains("revert") {
        return Ok("0x".into()); // a real "no": not a pool
    }
    Err(format!("node error: {}", x["error"]))
}

/// V3 pool lookup. Ok(None) = the node answered and it's not a pool we can
/// trade (remember that). Err = no real answer (retry later).
pub fn pool_info_checked(url: &str, agent: &ureq::Agent, pool: &str) -> Result<Option<Pool>, String> {
    let call = |id: u64, sel: &str| json!({"jsonrpc": "2.0", "id": id, "method": "eth_call", "params": [{"to": pool, "data": sel}, "latest"]});
    // token0, token1, fee, factory
    let body = json!([call(1, "0x0dfe1681"), call(2, "0xd21220a7"), call(3, "0xddca3f43"), call(4, "0xc45a0155")]);
    let v = batch_answers(url, agent, &body)?;
    let (r1, r2, r3, r4) = (batch_get(&v, 1)?, batch_get(&v, 2)?, batch_get(&v, 3)?, batch_get(&v, 4)?);
    Ok(v3_pool_from(&r1, &r2, &r3, &r4))
}

/// The V3 part that needs no node (testable): raw answers -> pool.
pub fn v3_pool_from(r1: &str, r2: &str, r3: &str, r4: &str) -> Option<Pool> {
    let addr = |h: &str| (h.len() >= 66).then(|| format!("0x{}", h.trim_start_matches("0x")[24..64].to_ascii_lowercase()));
    let (t0, t1, factory) = (addr(r1)?, addr(r2)?, addr(r4)?);
    if factory != V3_FACTORY {
        return None; // other V3 forks: the Uniswap quoter can't price them
    }
    let fee = u32::from_str_radix(r3.trim_start_matches("0x").trim_start_matches('0'), 16).ok()?;
    let p = crate::rhc::PoolInfo { token0: t0.clone(), token1: t1.clone(), fee_ppm: Some(fee as u64) };
    let (token, base, token_is0) = p.sides()?;
    if base == "ETH" {
        return None;
    }
    let base_addr = if token_is0 { t1 } else { t0 };
    Some(Pool { token, base, base_addr, token_is0, fee, venue: Venue::V3 { fee } })
}

/// Look up a Uniswap V2 pair: must come from our V2 factory (not a fork,
/// e.g. PancakeSwap V2 emits the same events with a different fee) with
/// exactly one side WETH or USDG. One batched request.
pub fn v2_pool_info(url: &str, agent: &ureq::Agent, pair: &str) -> Option<Pool> {
    v2_pool_info_checked(url, agent, pair).ok().flatten()
}

/// V2 pair lookup; same Ok(None) vs Err meaning as pool_info_checked.
pub fn v2_pool_info_checked(url: &str, agent: &ureq::Agent, pair: &str) -> Result<Option<Pool>, String> {
    let call = |id: u64, sel: &str| json!({"jsonrpc": "2.0", "id": id, "method": "eth_call", "params": [{"to": pair, "data": sel}, "latest"]});
    // token0, token1, factory
    let body = json!([call(1, "0x0dfe1681"), call(2, "0xd21220a7"), call(4, "0xc45a0155")]);
    let v = batch_answers(url, agent, &body)?;
    let (r1, r2, r4) = (batch_get(&v, 1)?, batch_get(&v, 2)?, batch_get(&v, 4)?);
    let addr = |h: &str| (h.len() >= 66).then(|| format!("0x{}", h.trim_start_matches("0x")[24..64].to_ascii_lowercase()));
    let (Some(t0), Some(t1), Some(factory)) = (addr(&r1), addr(&r2), addr(&r4)) else { return Ok(None) };
    Ok(v2_pool_from(pair, &t0, &t1, &factory))
}

/// The V2 part of v2_pool_info that needs no node (testable).
pub fn v2_pool_from(pair: &str, t0: &str, t1: &str, factory: &str) -> Option<Pool> {
    if !factory.eq_ignore_ascii_case(venue::V2_FACTORY) {
        return None;
    }
    let p = crate::rhc::PoolInfo { token0: t0.to_string(), token1: t1.to_string(), fee_ppm: Some(venue::V2_FEE_PPM as u64) };
    let (token, base, token_is0) = p.sides()?;
    if base == "ETH" {
        return None; // V2 pairs can't hold native ETH
    }
    let base_addr = if token_is0 { t1 } else { t0 }.to_string();
    Some(Pool { token, base, base_addr, token_is0, fee: venue::V2_FEE_PPM, venue: Venue::V2 { pair: pair.to_ascii_lowercase(), token0: t0.to_string() } })
}

/// A tradable pool from a V4 key: exactly one side WETH, USDG or native
/// ETH. (Hook safety is checked at rush time, so those rushes are counted.)
pub fn v4_pool(key: &V4Key) -> Option<Pool> {
    let p = crate::rhc::PoolInfo { token0: key.currency0.clone(), token1: key.currency1.clone(), fee_ppm: Some(key.fee_ppm() as u64) };
    let (token, base, token_is0) = p.sides()?;
    let base_addr = if token_is0 { key.currency1.clone() } else { key.currency0.clone() };
    Some(Pool { token, base, base_addr, token_is0, fee: key.fee_ppm(), venue: Venue::V4 { key: key.clone() } })
}

/// Which event a log is, for the venues we watch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LogKind {
    /// A pool was created (V3 PoolCreated / V2 PairCreated): its age.
    Created,
    V3Swap,
    V4Swap,
    V4Init,
    V2Swap,
    V2Sync,
}

/// The event ids (topic0) to subscribe to / ask for, per enabled venue.
pub fn topics_for(venues: &[VenueKind]) -> Vec<(String, LogKind)> {
    let mut t = Vec::new();
    for v in venues {
        match v {
            VenueKind::V3 => {
                t.push((sig_v3_swap(), LogKind::V3Swap));
                t.push((crate::rugguard::SIG_V3_POOL_CREATED.to_string(), LogKind::Created));
            }
            VenueKind::V4 => {
                t.push((sig_v4_swap(), LogKind::V4Swap));
                t.push((sig_v4_init(), LogKind::V4Init));
            }
            VenueKind::V2 => {
                t.push((venue::sig_v2_swap(), LogKind::V2Swap));
                t.push((venue::sig_v2_sync(), LogKind::V2Sync));
                t.push((crate::rugguard::SIG_V2_PAIR_CREATED.to_string(), LogKind::Created));
            }
        }
    }
    t
}

/// Classify a log by its topic0 (V4 events only count from the real PoolManager).
pub fn log_kind(log: &Value, topics: &[(String, LogKind)]) -> Option<LogKind> {
    let t0 = log["topics"].as_array()?.first()?.as_str()?.to_ascii_lowercase();
    let k = topics.iter().find(|(t, _)| *t == t0)?.1;
    let from_pm = log["address"].as_str().is_some_and(|a| a.eq_ignore_ascii_case(V4_POOL_MANAGER));
    match k {
        LogKind::V4Swap | LogKind::V4Init if !from_pm => None,
        k => Some(k),
    }
}

/// Ask the node who signed each transaction (one batched request).
fn tx_signers(url: &str, agent: &ureq::Agent, hashes: &[String]) -> Result<HashMap<String, String>, String> {
    if hashes.is_empty() {
        return Ok(HashMap::new());
    }
    let body: Vec<Value> = hashes
        .iter()
        .enumerate()
        .map(|(i, h)| json!({"jsonrpc": "2.0", "id": i + 1, "method": "eth_getTransactionByHash", "params": [h]}))
        .collect();
    crate::sellcheck::count_calls(body.len() as u64);
    let mut r = agent.post(url).send_json(Value::Array(body)).map_err(|e| format!("tx lookup: {e}"))?;
    let v: Value = r.body_mut().read_json().map_err(|e| format!("tx lookup: bad reply: {e}"))?;
    Ok(venue::signers_from_replies(&v))
}

/// Background helper: works out old V4 pools' keys from a swap's receipt
/// (venue::match_v4_key), so the lookup never holds up the trading loop.
/// Send it (pool id, swap tx hash); it answers (id, key or None).
/// Budget: venue::KeyLookupBudget (60 receipts an hour, each pool once an hour).
/// (requests out: pool id + tx hash, answers in: pool id + key if found)
type V4Lookup = (std::sync::mpsc::Sender<(String, String)>, std::sync::mpsc::Receiver<(String, Option<V4Key>)>);

fn spawn_v4_lookup(url: String) -> V4Lookup {
    let (req_tx, req_rx) = std::sync::mpsc::channel::<(String, String)>();
    let (ans_tx, ans_rx) = std::sync::mpsc::channel::<(String, Option<V4Key>)>();
    std::thread::spawn(move || {
        let rpc = Rpc::new(&url);
        let mut budget = venue::KeyLookupBudget::default();
        for (id, tx) in req_rx {
            let hour = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() / 3600).unwrap_or(0);
            if !budget.take(&id, hour) {
                let _ = ans_tx.send((id, None));
                continue;
            }
            let key = rpc
                .call("eth_getTransactionReceipt", json!([tx]))
                .ok()
                .and_then(|r| venue::match_v4_key(&id, &venue::currencies_from_receipt(&r)));
            if ans_tx.send((id, key)).is_err() {
                break;
            }
        }
    });
    (req_tx, ans_rx)
}

/// Per-venue tallies for the status line.
#[derive(Clone, Debug, Default)]
struct VenueTally {
    rushes: u64,
    trades: u64,
    wins: u64,
    pnl: f64,
}

/// Race check: when a position closes, tell its late job when to re-quote
/// the sell (decision block + late blocks) and what the instant sell gave.
fn schedule_late_exit(late: &mut [LateTrade], p: &Position, last_block: Option<u64>, late_blocks: u64, opt_out: Option<U256>) {
    let decided = last_block.unwrap_or(p.open_block);
    if let Some(t) = late.iter_mut().find(|t| t.pool == p.pool && t.open_block == p.open_block && t.exit.is_none()) {
        t.exit = Some(LateExit { due: late_due(decided, late_blocks), opt_out });
    }
}

fn words(data: &str) -> Vec<&str> {
    let d = data.trim_start_matches("0x");
    (0..d.len() / 64).map(|i| &d[i * 64..i * 64 + 64]).collect()
}

pub fn run(cfg: Config) -> Result<(), String> {
    if cfg.venues.is_empty() {
        return Err(venues_from_env().err().unwrap_or_else(|| "SNIPER_VENUES: no venues".into()));
    }
    fs::create_dir_all(&cfg.out).map_err(|e| e.to_string())?;
    let open = |n: &str| OpenOptions::new().create(true).append(true).open(cfg.out.join(n)).map(BufWriter::new).map_err(|e| e.to_string());
    let (mut f_trades, mut f_sig, mut f_meta) = (open("paper_trades.jsonl")?, open("signals.jsonl")?, open("meta.jsonl")?);
    // Take-profit study rows (AfterWatch), measure only.
    let mut f_after = open("after_exit.jsonl")?;
    let mut after: Vec<AfterWatch> = Vec::new();
    // Exit lab rows (exitlab.rs), measure only.
    let mut f_lab = open("exit_lab.jsonl")?;
    let mut labs: Vec<crate::exitlab::Lab> = Vec::new();
    let write = |f: &mut BufWriter<std::fs::File>, v: Value| -> Result<(), String> {
        serde_json::to_writer(&mut *f, &v).map_err(|e| e.to_string())?;
        f.write_all(b"\n").map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())
    };
    let rpc = Rpc::new(&cfg.http);
    // Speed step 2 (engine.rs): with SNIPER_ENGINE=1, quotes come from our
    // own arbsim engine copy (node as automatic fallback). Unset = the plain
    // node quoter, exactly as before.
    let (ecfg, ewarn) = crate::engine::EngineConfig::from_env();
    if let Some(w) = ewarn {
        eprintln!("paper: {w}");
    }
    let quoter = crate::engine::EngineQuoter::new(ChainQuoter { rpc: Rpc::new(&cfg.http) }, &cfg.http, &ecfg, &cfg.out)?;
    if ecfg.on {
        eprintln!(
            "paper: engine quotes ON (socket {}, timeout {} ms, at {}, check mode {}, feed forward {})",
            ecfg.socket,
            ecfg.timeout.as_millis(),
            ecfg.at,
            if ecfg.check { "ON: trades use the node's answer" } else { "off" },
            if ecfg.forward { "on" } else { "off" }
        );
    }
    let mut taxcheck = crate::taxcheck::Checker::default();
    let mut burnscan = crate::burnscan::BurnScan::new();
    let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).build().new_agent();
    let mut eth = eth_usd(&quoter).ok_or("could not price ETH in USDG (node or quoter unreachable)")?;
    let mut eth_at = Instant::now();
    let wall_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let venue_names: Vec<&str> = cfg.venues.iter().map(|v| v.name()).collect();
    write(
        &mut f_meta,
        json!({"event": "start", "wall_ms": wall_ms, "usd": cfg.usd, "sizing": "auto", "max_usd": cfg.max_usd, "max_positions": cfg.max_positions, "max_total_usd": cfg.max_total_usd, "sizes": cfg.sizes,
               "min_sells": cfg.min_sells, "min_pool_age_s": cfg.min_pool_age_s, "coin_cut_usd": cfg.cut_loss_usd, "coin_cut_hours": cfg.cut_window.as_secs_f64() / 3600.0, "sl_cool_v3_s": cfg.sl_cool_v3.as_secs_f64(), "sl_cool_v4_s": cfg.sl_cool_v4.as_secs_f64(), "coin_stops_max": cfg.streak_stops, "coin_stops_window_min": cfg.streak_window.as_secs_f64() / 60.0, "coin_buys_max": cfg.buys_max, "coin_buys_window_min": cfg.buys_window.as_secs_f64() / 60.0, "max_rise_pct": cfg.max_rise_pct, "tp": cfg.tp, "sl": cfg.sl, "hold_s": cfg.hold.as_secs_f64(),
               "rush_buys": cfg.rules.buys, "window_blocks": cfg.rules.window_blocks, "rise_pct": cfg.rules.rise_pct,
               "node": crate::probe::redact(&cfg.http), "push": cfg.wss.as_deref().map(crate::probe::redact), "eth_usd": eth, "late_blocks": cfg.late_blocks,
               "venues": venue_names, "v4_lookup": cfg.v4_lookup}),
    )?;
    // Young-pool test group: its settings go in meta.jsonl only when it is on
    // (off = meta.jsonl exactly as before).
    if cfg.young.on {
        write(&mut f_meta, json!({"event": "young_test", "min_age_s": cfg.young.min_age_s, "max_positions": cfg.young.max_positions, "usd": cfg.young.usd, "main_min_pool_age_s": cfg.min_pool_age_s}))?;
        eprintln!(
            "paper: YOUNG-POOL TEST ON (paper only, never live): pools {:.0}s..{:.0}s old trade in {} separate slot(s) of up to ${}",
            cfg.young.min_age_s, cfg.min_pool_age_s, cfg.young.max_positions, cfg.young.usd
        );
    }
    // Permanent blocklist: load what earlier runs in this folder learned.
    let block_path = cfg.out.join(Blocklist::FILE);
    let mut blocklist = Blocklist::load(&block_path)?;
    // Rug guard: pool ages and blocked creators (see rugguard.rs).
    let mut ages = crate::rugguard::PoolAges::default();
    let mut creators = crate::rugguard::Creators::load(&cfg.out)?;
    // Real birth blocks from chain lookups, shared by all runs
    // (paper-out/pool_births.json). Closes the restart hole: a pool we did
    // not see being created gets its real age looked up, not assumed old.
    let births_path = cfg.out.parent().unwrap_or(&cfg.out).join(crate::rugguard::Births::FILE);
    let mut births = crate::rugguard::Births::load(births_path);
    eprintln!("paper: {} pool birth blocks loaded from earlier lookups", births.map.len());
    // Rush history per pool for the skip-first-rush filter. Reloaded from
    // this run's own signals file so a restart doesn't forget the last hour.
    let mut rush_hist: HashMap<String, VecDeque<u64>> = HashMap::new();
    if cfg.min_prior_rushes > 0 {
        if let Ok(text) = fs::read_to_string(cfg.out.join("signals.jsonl")) {
            for line in text.lines() {
                if let Ok(v) = serde_json::from_str::<Value>(line) {
                    // A young test line repeats a rush already in the file
                    // (as "pool too young"): count each rush once.
                    if is_young_line(&v) {
                        continue;
                    }
                    if let (Some(p), Some(b)) = (v["pool"].as_str(), v["block"].as_u64()) {
                        rush_hist.entry(p.to_ascii_lowercase()).or_default().push_back(b);
                    }
                }
            }
        }
        for h in rush_hist.values_mut() {
            h.make_contiguous().sort_unstable();
            while h.len() > 500 {
                h.pop_front();
            }
        }
        eprintln!("paper: skip-first-rush on (need {} rush(es) in the hour before); remembered {} pools", cfg.min_prior_rushes, rush_hist.len());
    }
    // Safety checklist results per coin (measure only).
    let mut safety_cache: HashMap<String, Value> = HashMap::new();
    // V4 pool keys seen by earlier runs in this folder (a damaged file only
    // costs us those pools, so it is reported, not fatal).
    let keys_path = cfg.out.join(venue::V4Keys::FILE);
    let mut v4keys = venue::V4Keys::load(&keys_path).unwrap_or_else(|e| {
        eprintln!("paper: V4 pool keys not loaded ({e}); starting empty");
        venue::V4Keys::default()
    });
    // Plus every V4 pool from the chain's history (deploy/v4-history.py
    // writes paper-out/v4_pool_keys.json, shared by all runs). Each key is
    // re-checked against its id on load. Old pools stop being "unknown".
    let shared_keys = cfg.out.parent().map(|p| p.join(venue::V4Keys::FILE));
    let mut keys_reload = Instant::now();
    if let Some(shared) = &shared_keys {
        match venue::V4Keys::load(shared) {
            Ok(k) => eprintln!("paper: {} V4 pool keys added from the history read", v4keys.merge(k)),
            Err(e) => eprintln!("paper: shared V4 pool keys not loaded ({e})"),
        }
    }
    eprintln!(
        "paper: writing to {} | venues {} | ETH ${eth:.0} | auto size, max ${} | TP {}% SL {}% hold {}s | {} blocked tokens, {} V4 pool keys loaded",
        cfg.out.display(),
        venue_names.join(","),
        cfg.max_usd,
        cfg.tp * 100.0,
        cfg.sl * 100.0,
        cfg.hold.as_secs_f64(),
        blocklist.tokens.len(),
        v4keys.len()
    );

    // LIVE MODE (off by default). SNIPER_MODE=live asks for real trades that
    // mirror paper decisions (see livetrade.rs). If it is asked for and the
    // gate is closed, refuse to start: never silently run paper instead.
    let mut live: Option<crate::livetrade::LiveTrader> = None;
    if std::env::var("SNIPER_MODE").map(|m| m.trim().eq_ignore_ascii_case("live")).unwrap_or(false) {
        let mut lt = crate::livetrade::LiveTrader::from_env(&cfg.http, &cfg.out)?;
        eprintln!("LIVE MODE ON: wallet {} | ${:.2} a trade | daily loss cap ${:.2} | {}", lt.address(), lt.gate.max_trade_usd, lt.gate.max_day_loss_usd, lt.status());
        // Left over from a crash or restart: sell them before anything else.
        let leftover: Vec<String> = lt.opens.iter().map(|p| p.pool.clone()).collect();
        for pool in leftover {
            match lt.sell(&pool, "leftover after restart", true, None, eth) {
                Ok(n) => eprintln!("LIVE: leftover position sold, real ${n:+.2}"),
                Err(e) => eprintln!("LIVE: leftover position NOT sold ({e}); it keeps a live slot until it is"),
            }
        }
        live = Some(lt);
    }
    // Event ids to watch, for the enabled venues (one subscription, OR'ed).
    let topics = topics_for(&cfg.venues);
    let topic_list: Vec<String> = topics.iter().map(|(t, _)| t.clone()).collect();
    // Rug guard look-back: pools created in the last few minutes, so a
    // pool born just before we started is not mistaken for an old one.
    {
        let born_topics: Vec<String> = topics.iter().filter(|(_, k)| matches!(k, LogKind::Created | LogKind::V4Init)).map(|(t, _)| t.clone()).collect();
        let head = rpc.call("eth_blockNumber", json!([])).map(|v| hex_u64(Some(&v))).unwrap_or(0);
        let back = (cfg.age_backfill_min * 60.0 / BLOCK_SECS) as u64;
        let mut a = head.saturating_sub(back);
        while head > 0 && !born_topics.is_empty() && a <= head {
            let b = (a + 1999).min(head);
            match rpc.call("eth_getLogs", json!([{"fromBlock": format!("0x{a:x}"), "toBlock": format!("0x{b:x}"), "topics": [born_topics]}])) {
                Ok(v) => {
                    for l in v.as_array().into_iter().flatten() {
                        if let Some((p, born)) = crate::rugguard::decode_created(l, V3_FACTORY) {
                            ages.insert(&p, born);
                        }
                    }
                }
                Err(e) => eprintln!("paper: pool-age look-back failed for {a}..{b} ({e}); those pools count as old"),
            }
            a = b + 1;
        }
        eprintln!("paper: rug guard: {} pools created in the last {} min | skip pools < {}s | {} blocked creators", ages.len(), cfg.age_backfill_min, cfg.min_pool_age_s, creators.list.tokens.len());
    }
    // Push mode: a websocket thread hands us each matching log as it happens.
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Speed step 3 (feedwake.rs): swaps found in the sequencer feed and
    // confirmed on the engine wake this loop up. Off unless SNIPER_FEED_WAKE=1
    // (and the engine is on); off = nothing below changes anything.
    let (wcfg, wwarn) = crate::feedwake::WakeConfig::from_env(ecfg.on);
    if let Some(w) = wwarn {
        eprintln!("paper: {w}");
    }
    let wake = wcfg.on.then(|| crate::feedwake::Shared::new(stop.clone()));
    let (tap_tx, tap_rx) = match &wake {
        Some(_) => {
            let (t, r) = std::sync::mpsc::sync_channel::<(Instant, std::sync::Arc<str>)>(256);
            (Some(t), Some(r))
        }
        None => (None, None),
    };
    // Feed forwarder for the engine (its own threads; never touches this loop).
    // With feed wake-up its one feed connection also feeds the wake-up tap.
    let fwd = (ecfg.on && ecfg.forward).then(|| crate::engine::spawn_forwarder_tap(&ecfg, stop.clone(), tap_tx.clone()));
    let tap_stats = match (&tap_tx, ecfg.forward) {
        (Some(t), false) => Some(crate::engine::spawn_tap_reader(&ecfg.feed, stop.clone(), t.clone())),
        _ => None,
    };
    drop(tap_tx);
    let wake_rx = match (&wake, tap_rx) {
        (Some(sh), Some(rx)) => Some(crate::feedwake::spawn_worker(sh.clone(), &ecfg.socket, ecfg.timeout, wcfg.wait, rx)),
        _ => None,
    };
    let mut f_wake = match &wake {
        Some(_) => Some(open(crate::feedwake::FILE)?),
        None => None,
    };
    if wake.is_some() {
        eprintln!(
            "paper: FEED WAKE-UP ON: swaps from the sequencer feed, confirmed on the engine | node poll {} while the feed is healthy, normal pace if no frame for {} s",
            wcfg.poll_when_feed.map_or("at the normal pace".to_string(), |p| format!("every {} ms", p.as_millis())),
            wcfg.stale.as_secs()
        );
        write(&mut f_meta, json!({"event": "feedwake", "poll_when_feed_ms": wcfg.poll_when_feed.map(|p| p.as_millis() as u64), "stale_s": wcfg.stale.as_secs(), "wait_ms": wcfg.wait.as_millis() as u64}))?;
    }
    let mut merge = crate::feedwake::Merge::default();
    // Feed health as last reported (for "went stale" / "healthy again" lines).
    let mut wake_healthy = false;
    let mut wake_stats_at = Instant::now();
    // When the node was last polled (feed wake-up decides when it is due).
    let mut last_poll: Option<Instant> = None;
    // Pools traded recently (watch list) and whether the list must be rebuilt.
    let mut active: HashMap<String, Instant> = HashMap::new();
    let mut watched: HashSet<String> = HashSet::new();
    let mut watch_dirty = false;
    let mut watch_at = Instant::now();
    // Signers the feed recovered (V4 rushes count wallets without a node lookup).
    let mut feed_signers: HashMap<String, String> = HashMap::new();
    let mut feed_signer_order: VecDeque<String> = VecDeque::new();
    // Newest block the feed showed (for "behind" on feed rushes).
    let mut feed_head: Option<u64> = None;
    let mut engine_meta_at = Instant::now();
    let log_rx = cfg.wss.clone().map(|url| {
        let (ltx, lrx) = std::sync::mpsc::channel::<Value>();
        let (stop2, tl, shown) = (stop.clone(), topic_list.clone(), crate::probe::redact(&url));
        std::thread::spawn(move || {
            let subs = [crate::ws::Sub { label: "logs", params: json!(["logs", {"topics": [tl]}]), fallback: None }];
            crate::ws::run(
                &url,
                &subs,
                crate::ws::Clock::new(),
                &stop2,
                |_, _, v| {
                    crate::sellcheck::count_calls(1); // each pushed log is billed
                    let _ = ltx.send(v.clone());
                },
                // Never print a node link (it holds the API key).
                |_, up, d| eprintln!("paper: push node {} ({})", if up { "UP" } else { "DOWN" }, if d.contains("://") { crate::probe::redact(&d) } else { d }),
            );
        });
        eprintln!("paper: swaps pushed from {shown}");
        lrx
    });
    // HOT-POOL WEBSOCKET (wshot.rs): pushed swaps for the few hot pools,
    // off unless SNIPER_WS_HOT=1; plus its free cost estimate (default on).
    // Not with SNIPER_PUSH (that already pushes every swap on the chain).
    let (hcfg, hwarn) = crate::wshot::WsHotCfg::from_env();
    if let Some(w) = hwarn {
        eprintln!("paper: {w}");
    }
    let ws_topics = crate::wshot::Topics::from_paper(&topics);
    let hot_on = hcfg.needs_hot_set() && log_rx.is_none();
    // One clock for every source's "seen at" times (the feed wake-up's when on).
    let clock0 = wake.as_ref().map_or_else(Instant::now, |sh| sh.born);
    let ms_of = |t: Instant| t.saturating_duration_since(clock0).as_millis() as u64;
    let ws_sh = (hcfg.on && log_rx.is_none()).then(|| crate::wshot::Shared::new(stop.clone(), clock0));
    let ws_rx = ws_sh.as_ref().map(|sh| crate::wshot::spawn(std::env::var("SNIPER_RHC_WSS").unwrap_or_default(), cfg.http.clone(), hcfg.clone(), ws_topics.clone(), sh.clone()));
    // Swap dedupe and source timing (feedwake.rs Merge) for any push source.
    let merging = wake.is_some() || ws_sh.is_some();
    let mut f_ws = if hot_on { Some(open(crate::wshot::FILE)?) } else { None };
    let mut hot_rules = crate::wshot::HotRules {
        window_ms: hcfg.active.as_millis() as u64,
        min_age_s: cfg.min_pool_age_s,
        young_min_age_s: cfg.young.on.then_some(cfg.young.min_age_s),
        max_pools: hcfg.max_pools,
        max_v4: hcfg.max_v4,
        max_swaps_per_min: hcfg.max_swaps_per_min,
    };
    // Swaps a minute per pool: bot-churned pools stay off the WebSocket.
    let mut hot_rate = crate::wshot::RateMeter::default();
    // Hard off switch (wshot::ws_off): WebSocket paused, polling does all.
    let mut ws_paused = false;
    let mut hot = crate::wshot::HotSet::default();
    let mut hot_act = crate::wshot::Activity::default();
    let mut hot_at: Option<Instant> = None;
    let mut hot_dirty = false;
    let mut est = crate::wshot::Estimator::default();
    let mut est_recent: Option<f64> = None;
    // Budget brake on the hot list size (wshot::budget_scale).
    let mut ws_scale = 1.0f64;
    let mut ws_brake_at = Instant::now();
    let mut ws_healthy = false;
    let mut ws_head: Option<u64> = None;
    let mut ws_stats_at = Instant::now();
    if hot_on {
        write(&mut f_meta, json!({"event": "wshot", "on": ws_sh.is_some(), "estimate": hcfg.estimate, "max_pools": hcfg.max_pools, "max_v4": hcfg.max_v4,
                                  "active_min": hcfg.active.as_secs() / 60, "renew_s": hcfg.renew_min.as_secs(), "stale_s": hcfg.stale.as_secs(),
                                  "poll_when_ws_ms": hcfg.poll_when_ws.map(|p| p.as_millis() as u64), "budget_day": hcfg.budget_day}))?;
        eprintln!(
            "paper: hot-pool WebSocket {} | free estimate {} | hot set: up to {} pools + {} V4 ids traded in the last {} min that pass the cheap filters",
            if ws_sh.is_some() { "ON (pushed swaps for hot pools; polling stays on as backup)" } else { "off" },
            if hcfg.estimate { "on" } else { "off" },
            hcfg.max_pools,
            hcfg.max_v4,
            hcfg.active.as_secs() / 60
        );
    }
    // Old V4 pools: background history lookups (off with SNIPER_V4_LOOKUP=off).
    let lookup = (cfg.venues.contains(&VenueKind::V4) && cfg.v4_lookup).then(|| spawn_v4_lookup(cfg.http.clone()));
    let mut v4_asked: HashSet<String> = HashSet::new();
    // Pool address (V3/V2) or pool id (V4) -> what we know. None = known and
    // not tradable. Missing = not looked up yet (or a V4 pool with no key).
    let mut pools: HashMap<String, Option<Pool>> = HashMap::new();
    // Pools whose lookup failed (node busy): when we last tried, to retry later.
    let mut info_retry: HashMap<String, Instant> = HashMap::new();
    let mut n_info_fail: u64 = 0;
    // Latest V2 reserves per pair, from Sync events.
    let mut v2_res: HashMap<String, (U256, U256)> = HashMap::new();
    let mut det = Detector::default();
    let mut sells = SellHistory::default();
    // Open positions (up to max_positions, one per token, max_total_usd in all).
    let mut positions: Vec<Position> = Vec::new();
    let mut last_block: Option<u64> = None;
    let (mut n_trades, mut n_wins, mut total, mut n_rush, mut n_skipped) = (0u64, 0u64, 0.0f64, 0u64, 0u64);
    let mut n_unsafe = 0u64; // rushes skipped by the tax/trap check
    let mut n_filtered = 0u64; // rushes skipped by the other safety filters
    // Young test group tallies (status line only): trades, wins, net USD.
    let (mut y_trades, mut y_wins, mut y_total) = (0u64, 0u64, 0.0f64);
    let mut tally: BTreeMap<&'static str, VenueTally> = BTreeMap::new();
    // Coin cutoff: each coin's closed trades (when, net USD).
    let mut coin_hist = load_coin_history(&cfg.out, cfg.cut_window);
    // Stop-loss cooldown: coin -> unix seconds of its last main-trade stop-loss.
    let mut last_sl: HashMap<String, u64> = HashMap::new();
    // Per-coin protection: recent stop-loss and buy times (main trades).
    let mut stop_times: HashMap<String, Vec<u64>> = HashMap::new();
    let mut buy_times: HashMap<String, Vec<u64>> = HashMap::new();
    if cfg.streak_stops > 0 {
        eprintln!("paper: stop-streak rule on: {} stop-losses on a coin within {:.0} min block it until UTC midnight", cfg.streak_stops, cfg.streak_window.as_secs_f64() / 60.0);
    }
    if cfg.buys_max > 0 {
        eprintln!("paper: repeat-buy limit on: at most {} buys of a coin per {:.0} min", cfg.buys_max, cfg.buys_window.as_secs_f64() / 60.0);
    }
    if !cfg.sl_cool_v3.is_zero() {
        eprintln!("paper: stop-loss cooldown on: V3 coins skipped for {:.0} min after a stop-loss", cfg.sl_cool_v3.as_secs_f64() / 60.0);
    }
    eprintln!("paper: coin cutoff: remembered {} coins' recent trades from earlier runs", coin_hist.len());
    // Put a token on the blocklist and save the file right away.
    let block = |bl: &mut Blocklist, token: &str, why: &str| {
        if bl.add(token, why) {
            eprintln!("paper: BLOCKED {token} ({why})");
            if let Err(e) = bl.save(&block_path) {
                eprintln!("paper: could not save blocklist ({e})");
            }
        }
    };
    // Trap-check failure: on a pool younger than the main age rule the
    // block lasts only until the pool reaches that age (then the coin is
    // checked again); on an old enough pool it is permanent.
    let block_check = |bl: &mut Blocklist, token: &str, why: &str, age_s: Option<f64>, min_age: f64| -> bool {
        let left = age_s.map(|a| min_age - a).filter(|l| *l > 0.0);
        let changed = match left {
            Some(l) => bl.add_temp(token, why, now_unix_ms() + (l * 1000.0) as u64),
            None => bl.add(token, why),
        };
        if changed {
            eprintln!("paper: BLOCKED {token} ({why}){}", left.map(|l| format!(" for {:.0} min (young pool)", l / 60.0)).unwrap_or_default());
            if let Err(e) = bl.save(&block_path) {
                eprintln!("paper: could not save blocklist ({e})");
            }
        }
        left.is_none()
    };
    let started = Instant::now();
    let mut beat = Instant::now();
    let mut errors = 0u32;
    // Race check jobs: trades whose late buy/sell re-quotes are not done yet.
    let mut late: Vec<LateTrade> = Vec::new();

    loop {
        // ---- feed wake-up: wait for a feed swap OR the next node poll ----
        // Swap records from the feed (see feedwake.rs), handled before the
        // polled ones in this round.
        let mut feed_logs: Vec<Value> = Vec::new();
        // Pushed logs from the hot-pool WebSocket (wshot.rs), this round.
        let mut ws_logs: Vec<Value> = Vec::new();
        let mut poll_due = true;
        let ws_ok = ws_sh.as_ref().is_some_and(|w| w.healthy(hcfg.stale));
        if let Some(w) = &ws_sh {
            if ws_ok != ws_healthy {
                eprintln!(
                    "paper: hot-pool WebSocket {}",
                    if ws_ok { "HEALTHY (subscribed, messages arriving)" } else { "NOT healthy (not subscribed or quiet): normal node polling" }
                );
                if let Some(f) = f_ws.as_mut() {
                    write(f, json!({"ev": if ws_ok { "healthy" } else { "stale" }, "t": w.now_ms(), "wall_ms": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0), "ws": w.json()}))?;
                }
                ws_healthy = ws_ok;
            }
        }
        // A healthy WebSocket may slow polling (SNIPER_RHC_POLL_MS_WHEN_WS;
        // default: no, normal pace). Never faster than the pace given.
        let ws_pace = |p: Duration| match hcfg.poll_when_ws {
            Some(x) if ws_ok => p.max(x),
            _ => p,
        };
        if let (Some(sh), Some(rx)) = (&wake, &wake_rx) {
            let healthy = sh.healthy(wcfg.stale);
            if healthy != wake_healthy {
                let ev = if healthy { "healthy" } else { "stale" };
                eprintln!("paper: feed wake-up {}", if healthy { "HEALTHY: node polling slowed to backup pace" } else { "STALE (no feed frames or engine not answering): back to normal node polling" });
                if let Some(f) = f_wake.as_mut() {
                    write(f, json!({"ev": ev, "t": sh.now_ms(), "wall_ms": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0), "worker": sh.json()}))?;
                }
                wake_healthy = healthy;
            }
            let pace = ws_pace(match wcfg.poll_when_feed {
                Some(p) if healthy => p,
                _ => poll_now(&cfg, SystemTime::now()),
            });
            let due_at = last_poll.map_or(Instant::now(), |t| t + pace);
            let mut got: Vec<crate::feedwake::FeedSwap> = Vec::new();
            if log_rx.is_none() {
                match &ws_rx {
                    // Sleep until the poll is due, unless a feed swap arrives first.
                    None => {
                        if let Ok(fs) = rx.recv_timeout(due_at.saturating_duration_since(Instant::now())) {
                            got.push(fs);
                        }
                    }
                    // Both push sources: wait in short slices for either.
                    Some(wrx) => loop {
                        let left = due_at.saturating_duration_since(Instant::now());
                        if let Ok(fs) = rx.recv_timeout(left.min(Duration::from_millis(20))) {
                            got.push(fs);
                            break;
                        }
                        ws_logs.extend(wrx.try_iter());
                        if !ws_logs.is_empty() || Instant::now() >= due_at {
                            break;
                        }
                    },
                }
            }
            got.extend(rx.try_iter());
            for fs in &got {
                feed_head = Some(feed_head.map_or(fs.block, |h| h.max(fs.block)));
                if let Some(w) = &fs.signer {
                    if feed_signers.insert(fs.tx.clone(), w.clone()).is_none() {
                        feed_signer_order.push_back(fs.tx.clone());
                        if feed_signer_order.len() > 20_000 {
                            if let Some(old) = feed_signer_order.pop_front() {
                                feed_signers.remove(&old);
                            }
                        }
                    }
                }
                feed_logs.extend(crate::feedwake::synth_logs(fs));
            }
            poll_due = Instant::now() >= due_at;
        } else if let (Some(wrx), true) = (&ws_rx, log_rx.is_none()) {
            // Hot-pool WebSocket only: sleep until the poll is due, unless a
            // pushed log arrives first.
            let due_at = last_poll.map_or(Instant::now(), |t| t + ws_pace(poll_now(&cfg, SystemTime::now())));
            if let Ok(v) = wrx.recv_timeout(due_at.saturating_duration_since(Instant::now())) {
                ws_logs.push(v);
            }
            poll_due = Instant::now() >= due_at;
        } else if log_rx.is_none() {
            // Push mode waits on the stream (below); poll mode sleeps between asks.
            std::thread::sleep(poll_now(&cfg, SystemTime::now()));
        }
        if let Some(wrx) = &ws_rx {
            ws_logs.extend(wrx.try_iter());
            if let Some(b) = ws_logs.iter().map(|l| hex_u64(l.get("blockNumber"))).max() {
                ws_head = Some(ws_head.map_or(b, |h| h.max(b)));
            }
        }
        if cfg.duration.is_some_and(|d| started.elapsed() >= d) {
            break;
        }
        if eth_at.elapsed() > Duration::from_secs(300) {
            if let Some(e) = eth_usd(&quoter) {
                eth = e;
            }
            eth_at = Instant::now();
        }
        // ---- old V4 pools the helper found ----
        if let Some((_, rx)) = &lookup {
            for (id, key) in rx.try_iter() {
                let Some(k) = key else {
                    v4_asked.remove(&id); // not found: may be asked again later
                    continue;
                };
                let p = v4_pool(&k);
                if p.is_some() {
                    v4keys.insert(k);
                }
                pools.insert(id.clone(), p);
                // Its detectors so far guessed the price direction: start clean.
                det.forget(&id);
                det.forget(&format!("{id}{MIRROR}"));
            }
        }
        // ---- new logs (pushed or polled) ----
        let mut logs: Vec<Value> = Vec::new();
        // Delay logging: how long the log request took (poll mode only).
        let mut fetch_ms = 0.0f64;
        if let Some(rx) = &log_rx {
            // Wait briefly for the next log, then take everything queued.
            if let Ok(v) = rx.recv_timeout(cfg.poll.min(Duration::from_millis(50))) {
                logs.push(v);
                logs.extend(rx.try_iter());
            }
            if let Some(b) = logs.iter().map(|l| hex_u64(l.get("blockNumber"))).max() {
                last_block = Some(last_block.map_or(b, |x| x.max(b)));
            }
        } else if poll_due {
            last_poll = Some(Instant::now());
            let head = match rpc.call("eth_blockNumber", json!([])) {
                Ok(v) => Some(hex_u64(Some(&v))),
                Err(e) => {
                    errors += 1;
                    if errors % 20 == 1 {
                        eprintln!("paper: node error ({e})");
                    }
                    // Pushed swaps in hand are still handled; otherwise as before.
                    if feed_logs.is_empty() && ws_logs.is_empty() {
                        continue;
                    }
                    None
                }
            };
            let head_ok = head.is_some();
            let head = head.unwrap_or(0);
            let from = match last_block {
                None => head,
                Some(l) if head <= l => head + 1,
                Some(l) => (l + 1).max(head.saturating_sub(50)),
            };
            if head_ok && from <= head {
                let params = json!([{"fromBlock": format!("0x{from:x}"), "toBlock": format!("0x{head:x}"), "topics": [topic_list]}]);
                let t_fetch = Instant::now();
                let got = rpc.call("eth_getLogs", params);
                fetch_ms = t_fetch.elapsed().as_secs_f64() * 1000.0;
                match got {
                    Ok(v) => {
                        last_block = Some(head);
                        logs = v.as_array().cloned().unwrap_or_default();
                        // Free estimate: what the hot set's subscription would push.
                        if hot_on && hcfg.estimate {
                            est.count(&logs, &hot, &ws_topics);
                        }
                        // Where a WebSocket fill-in would start.
                        if let Some(w) = &ws_sh {
                            w.head_hint.store(head, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    Err(e) => {
                        errors += 1;
                        if errors % 20 == 1 {
                            eprintln!("paper: node error ({e})");
                        }
                    }
                }
            }
        }
        // Logs in hand: the clock for "work" starts here; the newest block
        // the node reported is what "behind" is measured against.
        let t_logs = Instant::now();
        let head_seen = last_block;
        // Feed wake-up: when the polled logs arrived, on its shared clock.
        let poll_ms = if merging { ms_of(t_logs) } else { 0 };
        // Each rush with where it came from: (source, ms it was first seen).
        let mut rushes: Vec<(RushSig, (crate::feedwake::Src, u64))> = Vec::new();
        // Rushes on V4 pools whose key we don't know: counted, never traded.
        let mut unknown_rushes: Vec<RushSig> = Vec::new();
        {
            let mut logs = logs;
            logs.sort_by_key(|l| (hex_u64(l.get("blockNumber")), hex_u64(l.get("logIndex"))));
            // Feed swaps first (they arrived first), in chain order.
            feed_logs.sort_by_key(|l| (hex_u64(l.get("blockNumber")), hex_u64(l.get("transactionIndex")), hex_u64(l.get("logIndex"))));
            // Then WebSocket pushes (real node logs), in chain order.
            ws_logs.sort_by_key(|l| (hex_u64(l.get("blockNumber")), hex_u64(l.get("logIndex"))));
            for log in feed_logs.iter().chain(ws_logs.iter()).chain(logs.iter()) {
                // A log the node takes back (short re-org) is not a real swap.
                if log["removed"].as_bool() == Some(true) {
                    continue;
                }
                let Some(kind) = log_kind(log, &topics) else { continue };
                // Feed wake-up: which source this record is from, and when seen.
                let (src, seen_ms) = match log["_src"].as_str() {
                    Some("feed") => (crate::feedwake::Src::Feed, log["_seen_ms"].as_u64().unwrap_or(poll_ms)),
                    Some("ws") => (crate::feedwake::Src::Ws, log["_seen_ms"].as_u64().unwrap_or(poll_ms)),
                    _ => (crate::feedwake::Src::Poll, poll_ms),
                };
                let txh = log["transactionHash"].as_str().unwrap_or("").to_ascii_lowercase();
                let addr = log["address"].as_str().map(str::to_ascii_lowercase).unwrap_or_default();
                let w = words(log["data"].as_str().unwrap_or(""));
                let block = hex_u64(log.get("blockNumber"));
                // Rug guard: remember every pool's birth (V2/V3/V4).
                if matches!(kind, LogKind::Created | LogKind::V4Init) {
                    if let Some((p, born)) = crate::rugguard::decode_created(log, V3_FACTORY) {
                        ages.insert(&p, born);
                    }
                }
                let pool = match kind {
                    LogKind::Created => continue,
                    LogKind::V4Init => {
                        // A new V4 pool: remember its key (only pairs we could trade).
                        if let Some((id, key)) = venue::decode_v4_init(log) {
                            let p = v4_pool(&key);
                            if p.is_some() {
                                v4keys.insert(key);
                            }
                            pools.insert(id, p);
                        }
                        continue;
                    }
                    LogKind::V2Sync => {
                        // Feed wake-up: the other source already counted this swap.
                        if merging && merge.seen_by_other(src, &txh, &addr) {
                            continue;
                        }
                        // V2 reserves (each Swap comes right after its Sync).
                        if !matches!(pools.get(&addr), Some(None)) {
                            if let Some(r) = venue::v2_reserves(log["data"].as_str().unwrap_or("")) {
                                v2_res.insert(addr, r);
                            }
                        }
                        continue;
                    }
                    LogKind::V4Swap => match log["topics"][1].as_str() {
                        Some(id) => id.to_ascii_lowercase(),
                        None => continue,
                    },
                    LogKind::V3Swap | LogKind::V2Swap => addr,
                };
                // Feed wake-up: count each swap once (tx + pool), whichever
                // source showed it first; note swaps that arrive out of order.
                let admit = if merging {
                    let txi = hex_u64(log.get("transactionIndex"));
                    merge.admit(src, &txh, &pool, (block, txi), seen_ms, watched.contains(&pool))
                } else {
                    crate::feedwake::Admit::Fresh
                };
                if admit == crate::feedwake::Admit::Dup {
                    continue;
                }
                if !pools.contains_key(&pool) {
                    match kind {
                        LogKind::V3Swap | LogKind::V2Swap => {
                            // Failed lookups are retried (at most every 30 s
                            // per pool), never remembered as "not a pool".
                            if info_retry.get(&pool).is_some_and(|t: &Instant| t.elapsed() < Duration::from_secs(30)) {
                                continue;
                            }
                            let got = if kind == LogKind::V3Swap { pool_info_checked(&cfg.http, &agent, &pool) } else { v2_pool_info_checked(&cfg.http, &agent, &pool) };
                            match got {
                                Ok(info) => {
                                    info_retry.remove(&pool);
                                    pools.insert(pool.clone(), info);
                                }
                                Err(e) => {
                                    n_info_fail += 1;
                                    if n_info_fail <= 20 || n_info_fail.is_multiple_of(100) {
                                        eprintln!("paper: pool lookup failed for {pool} ({e}); will retry [{n_info_fail} so far]");
                                    }
                                    info_retry.insert(pool.clone(), Instant::now());
                                    continue;
                                }
                            }
                        }
                        LogKind::V4Swap => {
                            if let Some(k) = v4keys.get(&pool).cloned() {
                                pools.insert(pool.clone(), v4_pool(&k));
                            } else if let Some((tx, _)) = &lookup {
                                // Ask the helper; until it answers the pool is unknown.
                                // Not found: it may be asked again (next hour, budget allowing).
                                if v4_asked.insert(pool.clone()) {
                                    let h = log["transactionHash"].as_str().unwrap_or("").to_string();
                                    let _ = tx.send((pool.clone(), h));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                let Some(entry) = pools.get(&pool) else {
                    // V4 pool with no key: we can't tell which coin is the
                    // token, so watch the price BOTH ways up (pool and its
                    // mirror). A rush either way is counted as "unknown v4 pool".
                    let Some(p) = w.get(2).and_then(|sp| token_price(&crate::fourmeme::word_dec(sp), true)) else { continue };
                    let buyer = venue::swap_buyer_v4(log);
                    for (k, px) in [(pool.clone(), p), (format!("{pool}{MIRROR}"), 1.0 / p)] {
                        if let Some(r) = det.on_swap(&k, block, &buyer, px, &cfg.rules) {
                            unknown_rushes.push(r);
                        }
                    }
                    continue;
                };
                let Some(info) = entry else { continue };
                // Hot set: this tradable pool just traded.
                if hot_on {
                    hot_act.note_swap(&pool, started.elapsed().as_millis() as u64);
                    hot_rate.note(&pool, started.elapsed().as_millis() as u64);
                }
                let price = match kind {
                    LogKind::V2Swap => v2_res.get(&pool).and_then(|(r0, r1)| venue::v2_price(*r0, *r1, info.token_is0)),
                    _ => w.get(2).and_then(|sp| token_price(&crate::fourmeme::word_dec(sp), info.token_is0)),
                };
                let Some(price) = price else { continue };
                // Sell history: did someone sell the token (base paid out)?
                let sold = match kind {
                    LogKind::V4Swap => venue::is_sell_v4(&w, info.token_is0),
                    LogKind::V2Swap => venue::is_sell_v2(&w, info.token_is0),
                    _ => is_sell_swap(&w, info.token_is0),
                };
                if sold {
                    sells.record(&pool);
                }
                let buyer = if kind == LogKind::V4Swap { venue::swap_buyer_v4(log) } else { swap_buyer(log) };
                let rush = if admit == crate::feedwake::Admit::Late {
                    // Out of order (the other source already showed newer
                    // swaps here): its buyer counts, the price stays.
                    det.on_late_swap(&pool, block, &buyer, price, !sold, &cfg.rules)
                } else {
                    det.on_swap(&pool, block, &buyer, price, &cfg.rules)
                };
                if wake.is_some() {
                    // Watch list: pools that traded recently.
                    active.insert(pool.clone(), Instant::now());
                    if !watched.contains(&pool) {
                        watch_dirty = true;
                    }
                }
                if let Some(r) = rush {
                    if merging {
                        merge.note_rush(src, &txh, &pool, block, seen_ms);
                    }
                    if hot_on {
                        hot_act.note_rush(&pool, started.elapsed().as_millis() as u64);
                        hot_dirty = true;
                    }
                    rushes.push((r, (src, seen_ms)));
                }
            }
        }

        // ---- feed wake-up: watch list and lead-time lines ----
        if let Some(sh) = &wake {
            if watch_dirty || watch_at.elapsed() >= Duration::from_secs(60) {
                active.retain(|_, t| t.elapsed() <= wcfg.active);
                let list: Vec<crate::feedwake::WatchPool> = active.keys().filter_map(|k| pools.get(k).cloned().flatten().map(|p| watch_pool(k, &p))).collect();
                watched = list.iter().map(|p| p.key.clone()).collect();
                sh.set_watch(crate::feedwake::WatchIndex::build(list));
                watch_dirty = false;
                watch_at = Instant::now();
            }
            if let Some(f) = f_wake.as_mut() {
                for ev in merge.events.drain(..) {
                    write(f, ev)?;
                }
                if wake_stats_at.elapsed() >= Duration::from_secs(600) {
                    write(f, json!({"ev": "stats", "t": sh.now_ms(), "merge": merge.json(), "worker": sh.json()}))?;
                    wake_stats_at = Instant::now();
                }
            }
        }

        // ---- hot-pool WebSocket: hot set (every 5 s, or at once after a rush) ----
        if hot_on && (hot_dirty || hot_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(5))) {
            let now_ms = started.elapsed().as_millis() as u64;
            hot_act.prune(now_ms, hot_rules.window_ms);
            hot_rate.prune(now_ms);
            let lb = last_block.unwrap_or(0);
            let cands: Vec<crate::wshot::Cand> = hot_act
                .iter()
                .filter_map(|(k, (swap, rush))| {
                    let info = pools.get(k)?.as_ref()?;
                    Some(crate::wshot::Cand {
                        key: k.clone(),
                        v4: matches!(info.venue, Venue::V4 { .. }),
                        last_swap_ms: *swap,
                        last_rush_ms: *rush,
                        age_s: ages.age_secs(k, lb, BLOCK_SECS).or_else(|| births.get(k).map(|b| lb.saturating_sub(b) as f64 * BLOCK_SECS)),
                        blocked: blocklist.contains(&info.token),
                        unsafe_hook: matches!(&info.venue, Venue::V4 { key } if venue::hook_changes_amounts(&key.hooks)),
                        swaps_per_min: hot_rate.per_min(k, now_ms),
                    })
                })
                .collect();
            hot = crate::wshot::select_hot(&cands, &hot_rules, now_ms);
            if let Some(w) = &ws_sh {
                // Paused by the off switch: subscribe to nothing (the estimate
                // still runs on `hot`, the list we WOULD subscribe).
                w.set_wanted(if ws_paused { crate::wshot::HotSet::default() } else { hot.clone() });
                merge.ws_subscribed = w.live().keys();
            }
            hot_at = Some(Instant::now());
            hot_dirty = false;
        }
        if let Some(f) = f_ws.as_mut() {
            // Rush leads go here when the feed wake-up file is not open.
            if f_wake.is_none() {
                for ev in merge.events.drain(..) {
                    write(f, ev)?;
                }
            }
            if ws_stats_at.elapsed() >= Duration::from_secs(600) {
                write(f, wshot_line(&est, est_recent, &hot, &hcfg))?;
                if let Some(w) = &ws_sh {
                    write(f, json!({"ev": "stats", "t": w.now_ms(), "ws": w.json(), "merge": merge.json()}))?;
                }
                ws_stats_at = Instant::now();
            }
        }

        // ---- V4 pool keys: re-read the shared history file every 10 min
        // (deploy/analysis-jobs.sh refreshes it hourly), so pools created
        // since this process started stop being "unknown v4 pool". ----
        if keys_reload.elapsed() >= Duration::from_secs(600) {
            keys_reload = Instant::now();
            if let Some(Ok(k)) = shared_keys.as_ref().map(|p| venue::V4Keys::load(p)) {
                let n = v4keys.merge(k);
                if n > 0 {
                    eprintln!("paper: {n} new V4 pool keys from the history read");
                }
            }
        }

        // ---- race check: run any late re-quotes that are now due ----
        if let Some(lb) = last_block {
            let mut i = 0;
            while i < late.len() {
                let line = step_late(&mut late[i], lb, &quoter, eth);
                let t = &late[i];
                // Copy the late buy result onto the open position it belongs to.
                if let Some(p) = positions.iter_mut().find(|p| p.pool == t.pool && p.open_block == t.open_block && p.late_tokens.is_none()) {
                    if let LateQuote::Done(toks, _) = t.buy {
                        p.late_tokens = Some(toks);
                    }
                }
                if let Some(line) = line {
                    eprintln!("paper: RACE {} late net {}", t.info.token, line["late_net_usd"].as_f64().map_or("failed".to_string(), |n| format!("${n:+.2}")));
                    write(&mut f_trades, line)?;
                    late.remove(i);
                } else {
                    i += 1;
                }
            }
        }

        // ---- exit lab: feed each lab its chart, write it out when done ----
        let mut li = 0;
        while li < labs.len() {
            let l = &mut labs[li];
            let held = l.opened.elapsed();
            let finished = match det.last_price(&l.pool) {
                Some(px) => l.on_price(px, held),
                None => false,
            } || held > crate::exitlab::Lab::max_hold() + Duration::from_secs(5);
            if finished {
                let l = labs.remove(li);
                write(&mut f_lab, l.row())?;
            } else {
                li += 1;
            }
        }

        // ---- take-profit study: watch closed trades' charts a while longer ----
        let mut ai = 0;
        while ai < after.len() {
            let a = &mut after[ai];
            if let Some(px) = det.last_price(&a.pool) {
                let g = px / a.entry_price - 1.0;
                a.peak = a.peak.max(g);
                a.trough = a.trough.min(g);
            }
            if Instant::now() >= a.until {
                let a = after.remove(ai);
                write(&mut f_after, json!({"pool": a.pool, "open_block": a.open_block, "reason": a.reason, "group": if a.young { "young" } else { "main" },
                                           "exit_pct": 100.0 * a.exit_gain, "peak_after_pct": 100.0 * a.peak, "trough_after_pct": 100.0 * a.trough}))?;
            } else {
                ai += 1;
            }
        }

        // ---- manage the open positions ----
        let mut pi = 0;
        while pi < positions.len() {
            let p = positions[pi].clone();
            let mut closed = false;
            // Follow-through study (measure only): at ~15 s, did buyers keep
            // coming? If sellers kept up, price what selling right then gives.
            if p.early.is_none() && p.opened.elapsed() >= EARLY_CHECK {
                let (b, s) = det.flow(&p.pool, p.open_block + 1);
                let net = if s >= b {
                    quoter.quote(&p.info.venue, &p.info.token, &p.info.base_addr, p.tokens).ok().map(|(out, g)| {
                        let gp = quoter.gas_price().unwrap_or(U256::ZERO);
                        pnl_usd(p.base_in, out, p.info.base, p.usd_per_base, p.gas_in + g + 2 * GAS_OVERHEAD, gp, eth).1
                    })
                } else {
                    None
                };
                positions[pi].early = Some(json!({"buys": b, "sells": s, "net_if_exit": net}));
            }
            let p = positions[pi].clone();
            let price = det.last_price(&p.pool).unwrap_or(p.entry_price);
            let gain = price / p.entry_price - 1.0;
            positions[pi].peak = positions[pi].peak.max(gain);
            positions[pi].trough = positions[pi].trough.min(gain);
            let vt = p.info.venue_name();
            // Trailing-stop venues: no fixed take-profit, longer max time.
            let trail = match vt {
                "v3" => cfg.trail_v3,
                "v4" => cfg.trail_v4,
                _ => None,
            };
            let (tp_now, hold_now) = if trail.is_some() { (f64::INFINITY, cfg.trail_hold) } else { (cfg.tp, cfg.hold) };
            let trailed = trail_hit(trail, positions[pi].peak, gain);
            // The chart only decides WHEN to ask; the real sale quote decides.
            let new_shadow = SHADOW_STOPS.iter().enumerate().any(|(i, lv)| gain <= -lv && p.shadow[i].is_none());
            if worth_quoting(gain, p.opened.elapsed(), tp_now, cfg.sl, hold_now) || new_shadow || trailed {
                match quoter.quote(&p.info.venue, &p.info.token, &p.info.base_addr, p.tokens) {
                    Ok((out, gas_out)) => {
                        let gp = quoter.gas_price().unwrap_or(U256::ZERO);
                        let gas_units = p.gas_in + gas_out + 2 * GAS_OVERHEAD;
                        let (gross, net) = pnl_usd(p.base_in, out, p.info.base, p.usd_per_base, gas_units, gp, eth);
                        // Stop-loss study: record the real result at each tighter stop crossed.
                        for (i, lv) in SHADOW_STOPS.iter().enumerate() {
                            if gain <= -lv && positions[pi].shadow[i].is_none() {
                                positions[pi].shadow[i] = Some(net);
                            }
                        }
                        let p = positions[pi].clone();
                        // Trailing stop: sell at the real quote once the chart trails off.
                        let reason = if trailed { Some("trail") } else { exit_on_quote(net / p.usd_in, p.opened.elapsed(), tp_now, cfg.sl, hold_now) };
                        let Some(reason) = reason else {
                            pi += 1;
                            continue; // the real sale isn't at a target yet: keep holding
                        };
                        if p.young_age.is_some() {
                            // Young test trade: its own tallies, never the main ones.
                            y_trades += 1;
                            y_wins += (net > 0.0) as u64;
                            y_total += net;
                        } else {
                            n_trades += 1;
                            if net > 0.0 {
                                n_wins += 1;
                            }
                            total += net;
                            let t = tally.entry(vt).or_default();
                            t.trades += 1;
                            t.wins += (net > 0.0) as u64;
                            t.pnl += net;
                        }
                        // Coin cooling-off history: every closed trade, young or main.
                        coin_hist.entry(p.info.token.to_ascii_lowercase()).or_default().push((unix_now(), net));
                        if reason == "stop_loss" && p.young_age.is_none() {
                            let k = p.info.token.to_ascii_lowercase();
                            last_sl.insert(k.clone(), unix_now());
                            // Stop-streak rule: too many stop-losses on this coin lately.
                            if cfg.streak_stops > 0 {
                                let ts = stop_times.entry(k).or_default();
                                ts.push(unix_now());
                                ts.retain(|t| unix_now().saturating_sub(*t) < cfg.streak_window.as_secs());
                                if ts.len() >= cfg.streak_stops {
                                    let why = format!("stop streak: {} stop-losses in {:.0} min", ts.len(), cfg.streak_window.as_secs_f64() / 60.0);
                                    if blocklist.add_temp(&p.info.token, &why, next_utc_midnight_ms(unix_now())) {
                                        eprintln!("paper: BLOCKED {} ({why}) until UTC midnight", p.info.token);
                                        if let Err(e) = blocklist.save(&block_path) {
                                            eprintln!("paper: could not save blocklist ({e})");
                                        }
                                    }
                                }
                            }
                        }
                        let mut row = json!({"pool": p.pool, "token": p.info.token, "base": p.info.base, "venue": vt, "open_block": p.open_block, "close_block": last_block,
                                   "held_s": p.opened.elapsed().as_secs_f64(), "reason": reason, "pool_move_pct": 100.0 * gain,
                                   "peak_pct": 100.0 * p.peak.max(gain), "trough_pct": 100.0 * p.trough.min(gain),
                                   "pre_flow": {"buys": p.pre_flow.0, "sells": p.pre_flow.1}, "early": p.early,
                                   "shadow_sl": SHADOW_STOPS.iter().zip(&p.shadow).map(|(lv, v)| (format!("{:.0}", lv * 100.0), json!(v))).collect::<serde_json::Map<_, _>>(),
                                   "usd_in": p.usd_in, "gross_usd": gross, "gas_usd": gross - net, "net_usd": net,
                                   "base_in": p.base_in.to_string(), "base_out": out.to_string(), "tokens": p.tokens.to_string(),
                                   "wall_ms": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)});
                        tag_group(&mut row, p.young_age);
                        write(&mut f_trades, row)?;
                        after.push(AfterWatch { pool: p.pool.clone(), open_block: p.open_block, entry_price: p.entry_price, reason: reason.to_string(),
                                                exit_gain: gain, until: Instant::now() + cfg.hold, peak: gain, trough: gain, young: p.young_age.is_some() });
                        // Size study: sell the same trade at every other size, right now.
                        let mut ladder = Vec::new();
                        for (usd, b_in, toks) in &p.ladder {
                            if let Ok((o, g)) = quoter.quote(&p.info.venue, &p.info.token, &p.info.base_addr, *toks) {
                                let (_, n) = pnl_usd(*b_in, o, p.info.base, p.usd_per_base, p.gas_in + g + 2 * GAS_OVERHEAD, gp, eth);
                                ladder.push(json!({"usd": usd, "net": n}));
                            }
                        }
                        let mut lad = json!({"ladder_for": p.pool, "venue": vt, "open_block": p.open_block, "auto_usd": p.auto_usd, "ladder": ladder});
                        tag_group(&mut lad, p.young_age);
                        write(&mut f_trades, lad)?;
                        if p.young_age.is_some() {
                            eprintln!(
                                "paper: SELL {} [{vt}] YOUNG TEST ({reason}, {:.1}s) net ${net:+.2} | young total ${y_total:+.2} over {y_trades} trades",
                                p.info.token,
                                p.opened.elapsed().as_secs_f64()
                            );
                        } else {
                            eprintln!(
                                "paper: SELL {} [{vt}] ({reason}, {:.1}s) net ${net:+.2} | total ${total:+.2} over {n_trades} trades",
                                p.info.token,
                                p.opened.elapsed().as_secs_f64()
                            );
                        }
                        // Live mode: sell the real position that mirrors this
                        // one (young test trades are never mirrored).
                        if let Some(lt) = live.as_mut().filter(|_| live_mirrors(p.young_age.is_some())) {
                            if lt.open_on(&p.pool).is_some() {
                                if let Err(e) = lt.sell(&p.pool, reason, reason == "stop_loss", Some(net), eth) {
                                    eprintln!("LIVE: sell of {} failed ({e}); will retry as an emergency sell", p.info.token);
                                    if crate::livetrade::coins_vanished(&e) {
                                        block(&mut blocklist, &p.info.token, "live: coins vanished from the wallet");
                                        creators.block(&rpc, &ages, &p.pool, &format!("live: coins vanished on {}", p.info.token));
                                    }
                                }
                            }
                        }
                        // Race check: re-quote this same sell a few blocks from now.
                        schedule_late_exit(&mut late, &p, last_block, cfg.late_blocks, Some(out));
                        closed = true;
                    }
                    Err(e) => {
                        // Can't price the exit: keep trying; record it.
                        if p.opened.elapsed() > cfg.hold * 3 {
                            let mut row = json!({"pool": p.pool, "token": p.info.token, "venue": vt, "reason": "exit_quote_failed", "error": e, "usd_in": p.usd_in, "net_usd": -p.usd_in});
                            tag_group(&mut row, p.young_age);
                            write(&mut f_trades, row)?;
                            // Size study: every size is lost in full too.
                            let ladder: Vec<Value> = p.ladder.iter().map(|(usd, _, _)| json!({"usd": usd, "net": -usd})).collect();
                            let mut lad = json!({"ladder_for": p.pool, "venue": vt, "open_block": p.open_block, "auto_usd": p.auto_usd, "ladder": ladder});
                            tag_group(&mut lad, p.young_age);
                            write(&mut f_trades, lad)?;
                            if p.young_age.is_some() {
                                y_trades += 1;
                                y_total -= p.usd_in;
                            } else {
                                total -= p.usd_in;
                                n_trades += 1;
                                let t = tally.entry(vt).or_default();
                                t.trades += 1;
                                t.pnl -= p.usd_in;
                            }
                            // Never touch this token again (survives restarts).
                            block(&mut blocklist, &p.info.token, "exit_quote_failed");
                            creators.block(&rpc, &ages, &p.pool, &format!("rug: exit failed on {}", p.info.token));
                            // Race check: still try the late sell (no optimistic price to compare).
                            schedule_late_exit(&mut late, &p, last_block, cfg.late_blocks, None);
                            closed = true;
                            eprintln!("paper: EXIT FAILED {} [{vt}]{} (counted as total loss)", p.info.token, if p.young_age.is_some() { " YOUNG TEST" } else { "" });
                            if let Some(lt) = live.as_mut().filter(|_| live_mirrors(p.young_age.is_some())) {
                                if lt.open_on(&p.pool).is_some() {
                                    if let Err(e) = lt.sell(&p.pool, "exit quote failed", true, Some(-p.usd_in), eth) {
                                        eprintln!("LIVE: emergency sell of {} failed ({e})", p.info.token);
                                        if crate::livetrade::coins_vanished(&e) {
                                            block(&mut blocklist, &p.info.token, "live: coins vanished from the wallet");
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if closed {
                positions.remove(pi);
            } else {
                pi += 1;
            }
        }

        // ---- rushes on V4 pools we have no key for: count and skip ----
        for r in unknown_rushes {
            n_rush += 1;
            n_filtered += 1;
            tally.entry("v4").or_default().rushes += 1;
            let id = base_pool_id(&r.pool);
            write(&mut f_sig, json!({"pool": id, "token": null, "block": r.block, "taken": false, "venue": "v4", "why": "unknown v4 pool (no Initialize event seen; pool older than our run)"}))?;
        }

        // ---- new rushes ----
        // Young test group: status counters as they were before a rush went
        // to the young test, put back afterwards so the status line's main
        // counts stay exactly as without the test.
        let mut restore: Option<(u64, u64, u64)> = None;
        for (r, (src, seen_ms)) in rushes {
            if let Some(c) = restore.take() {
                (n_filtered, n_unsafe, n_skipped) = c;
            }
            n_rush += 1;
            let Some(info) = pools.get(&r.pool).cloned().flatten() else { continue };
            // Skip-first-rush: count earlier rushes BEFORE remembering this one.
            let prior = {
                let h = rush_hist.entry(r.pool.to_ascii_lowercase()).or_default();
                let n = prior_rushes(h, r.block, HOUR_BLOCKS);
                note_rush(h, r.block, HOUR_BLOCKS);
                n
            };
            let vt = info.venue_name();
            tally.entry(vt).or_default().rushes += 1;
            // Young test group (off = both stay unset, nothing changes):
            //   young_age  Some(age) once this rush is a young test rush: its
            //              lines are then tagged "group":"young"
            //   main_done  the main result was already written ("busy") and
            //              we only go on to see if it is a young test rush;
            //              main lines are not written again
            let young_age: std::cell::Cell<Option<f64>> = std::cell::Cell::new(None);
            let main_done = std::cell::Cell::new(false);
            // A skipped rush: one line in signals.jsonl with the reason.
            let skip = |f: &mut BufWriter<std::fs::File>, why: String| {
                if young_age.get().is_none() && main_done.get() {
                    return Ok(());
                }
                let mut line = json!({"pool": r.pool, "token": info.token, "block": r.block, "taken": false, "venue": vt, "why": why});
                if merging {
                    line["src"] = json!(src.name());
                }
                tag_group(&mut line, young_age.get());
                write(f, line)
            };
            // V4 hook that can change swap amounts: our maths would be wrong.
            if let Venue::V4 { key } = &info.venue {
                if venue::hook_changes_amounts(&key.hooks) {
                    n_filtered += 1;
                    skip(&mut f_sig, format!("unsafe hook ({}: can change swap amounts)", key.hooks))?;
                    continue;
                }
            }
            // Busy: all (main) slots full, or we already hold this token.
            // Young test positions never take or block a main slot.
            let open: Vec<(&str, f64)> = positions.iter().filter(|p| p.young_age.is_none()).map(|p| (p.info.token.as_str(), p.usd_in)).collect();
            if !has_room(&open, &info.token, None, cfg.max_positions, cfg.max_total_usd) {
                n_skipped += 1;
                skip(&mut f_sig, "busy".into())?;
                if !cfg.young.on {
                    continue;
                }
                // Young test on: main is done with this rush, but it may
                // still be a young test rush (decided by its pool age below).
                main_done.set(true);
                restore.get_or_insert((n_filtered, n_unsafe, n_skipped));
            }
            // Cheap filters first (no node calls).
            if blocklist.contains(&info.token) {
                n_filtered += 1;
                skip(&mut f_sig, "blocked token".into())?;
                continue;
            }
            // Rug guard: brand-new pools are where every run-5 rug happened.
            let min_age = cfg.min_age_for(&info.venue);
            let mut age = ages.age_secs(&r.pool, r.block, BLOCK_SECS);
            if age.is_none() && min_age > 0.0 {
                // Not seen being created: use (or look up) its real birth.
                let born = match births.get(&r.pool) {
                    Some(b) => Some(b),
                    None => match crate::rugguard::birth_lookup(&rpc, &r.pool, r.block) {
                        Ok(b) => {
                            births.add(&r.pool, b);
                            Some(b)
                        }
                        Err(e) => {
                            eprintln!("paper: birth lookup failed for {} ({e})", r.pool);
                            None
                        }
                    },
                };
                match born {
                    Some(b) => age = Some(r.block.saturating_sub(b) as f64 * BLOCK_SECS),
                    None => {
                        // Can't prove it is old enough: safe side is skip.
                        n_filtered += 1;
                        skip(&mut f_sig, "pool age unknown (lookup failed)".into())?;
                        continue;
                    }
                }
            }
            if crate::rugguard::too_young(age, min_age) {
                if !main_done.get() {
                    n_filtered += 1;
                    skip(&mut f_sig, format!("pool too young ({:.0}s old, need {:.0}s)", age.unwrap_or(0.0), min_age))?;
                }
                // Young test group: the main result above stays "pool too
                // young"; from here on this rush is a young test rush and
                // goes through every other filter on its own lines.
                if !goes_young(age, min_age, &cfg.young) {
                    continue;
                }
                restore.get_or_insert((n_filtered, n_unsafe, n_skipped));
                young_age.set(age);
                let main_open: Vec<(&str, f64)> = positions.iter().filter(|p| p.young_age.is_none()).map(|p| (p.info.token.as_str(), p.usd_in)).collect();
                let young_open: Vec<(&str, f64)> = positions.iter().filter(|p| p.young_age.is_some()).map(|p| (p.info.token.as_str(), p.usd_in)).collect();
                if !young_has_room(&main_open, &young_open, &info.token, None, &cfg.young) {
                    skip(&mut f_sig, "busy".into())?;
                    continue;
                }
            } else if main_done.get() {
                // Main was busy and this is not a young pool: nothing more to do.
                continue;
            }
            // From here on, `young` = this is a young test rush.
            let young = young_age.get().is_some();
            // Skip-first-rush: a lone rush on a coin that was quiet for the
            // past hour tended to fizzle; trade only once it is active.
            if prior < cfg.min_prior_rushes {
                n_filtered += 1;
                skip(&mut f_sig, format!("first rush ({prior} in the hour before, need {})", cfg.min_prior_rushes))?;
                // Speed: run the trap check now (cached 6 h) so a second rush
                // on this coin can buy without waiting for it. A real bad
                // result blocks the token right away.
                if cfg.taxcheck {
                    let holder = venue::token_holder(&info.venue, &r.pool);
                    if let Ok(v) = taxcheck.check(&rpc, &info.token, &holder) {
                        if !matches!(v, crate::taxcheck::Verdict::Ok) {
                            block_check(&mut blocklist, &info.token, &format!("trap check (early): {v:?}"), young_age.get(), min_age);
                        }
                    }
                }
                continue;
            }
            // Rug guard: this pool's creator rugged us before.
            if let Some(c) = creators.blocked(&rpc, &ages, &r.pool) {
                n_filtered += 1;
                skip(&mut f_sig, format!("blocked creator ({c})"))?;
                continue;
            }
            // Coin cutoff: stop chasing a coin that has been losing for us.
            if cfg.cut_loss_usd > 0.0 && coin_hist.get(&info.token.to_ascii_lowercase()).is_some_and(|h| coin_cooling(h, unix_now(), cfg.cut_window, cfg.cut_loss_usd)) {
                n_filtered += 1;
                skip(&mut f_sig, format!("coin cooling off (lost over ${:.0} in {:.0}h)", cfg.cut_loss_usd, cfg.cut_window.as_secs_f64() / 3600.0))?;
                continue;
            }
            // Stop-loss cooldown (V3 only, main trades only): don't re-buy a
            // coin that just stopped us out; on choppy coins that re-entry
            // was paying the chop over and over.
            let cool = match info.venue {
                Venue::V3 { .. } => cfg.sl_cool_v3,
                Venue::V4 { .. } => cfg.sl_cool_v4,
                _ => Duration::ZERO,
            };
            if young_age.get().is_none() && sl_cooling(&info.venue, last_sl.get(&info.token.to_ascii_lowercase()).copied(), unix_now(), cool) {
                n_filtered += 1;
                skip(&mut f_sig, format!("stop-loss cooldown ({:.0} min after a stop-loss)", cool.as_secs_f64() / 60.0))?;
                continue;
            }
            // Repeat-buy limit (main trades, all venues).
            if young_age.get().is_none()
                && cfg.buys_max > 0
                && recent_count(buy_times.get(&info.token.to_ascii_lowercase()).map(|v| v.as_slice()).unwrap_or(&[]), unix_now(), cfg.buys_window) >= cfg.buys_max
            {
                n_filtered += 1;
                skip(&mut f_sig, format!("repeat-buy limit ({} buys in {:.0} min)", cfg.buys_max, cfg.buys_window.as_secs_f64() / 60.0))?;
                continue;
            }
            if !sells.enough(&r.pool, cfg.min_sells) {
                n_filtered += 1;
                skip(&mut f_sig, format!("no sell history ({} of {} sells seen)", sells.count(&r.pool), cfg.min_sells))?;
                continue;
            }
            if already_jumped(r.start_price, r.price, cfg.max_rise_pct) {
                n_filtered += 1;
                let up = rise_pct(r.start_price, r.price).map_or("?".to_string(), |x| format!("{x:.1}%"));
                skip(&mut f_sig, format!("already jumped (up {up}, max {}%)", cfg.max_rise_pct))?;
                continue;
            }
            // Buyers known only by transaction (V4): count the signing wallets.
            let hashes: Vec<String> = r.buyers.iter().filter(|b| venue::is_tx_hash(b)).cloned().collect();
            if !hashes.is_empty() {
                // Signers the feed already recovered need no node lookup
                // (empty without feed wake-up: every hash is looked up).
                let known: HashMap<String, String> = hashes.iter().filter_map(|h| feed_signers.get(h).map(|w| (h.clone(), w.clone()))).collect();
                let ask: Vec<String> = hashes.iter().filter(|h| !known.contains_key(*h)).cloned().collect();
                let looked = if ask.is_empty() { Ok(HashMap::new()) } else { tx_signers(&cfg.http, &agent, &ask) };
                let verdict = looked.map(|mut m| {
                    m.extend(known);
                    venue::distinct_buyers(&r.buyers, &m)
                });
                match verdict {
                    Ok(n) if n >= cfg.rules.buys => {}
                    Ok(n) => {
                        n_filtered += 1;
                        skip(&mut f_sig, format!("few real buyers ({n} wallets behind {} buys, need {})", r.buyers.len(), cfg.rules.buys))?;
                        continue;
                    }
                    Err(e) => {
                        n_filtered += 1;
                        skip(&mut f_sig, format!("few real buyers (could not look up: {e})"))?;
                        continue;
                    }
                }
            }
            // Safety first: never buy a token that is taxed, blocked or unchecked.
            // The trap check moves tokens to/from whoever holds them (V4: PoolManager).
            let holder = venue::token_holder(&info.venue, &r.pool);
            if cfg.taxcheck {
                let verdict = taxcheck.check(&rpc, &info.token, &holder);
                if !matches!(verdict, Ok(crate::taxcheck::Verdict::Ok)) {
                    n_unsafe += 1;
                    // A real finding (taxed/blocked) is permanent; a node error is not.
                    if let Ok(v) = &verdict {
                        // Creator blocked only for a permanent (old-pool) finding.
                        if block_check(&mut blocklist, &info.token, &format!("trap check: {v:?}"), young_age.get(), min_age) {
                            creators.block(&rpc, &ages, &r.pool, &format!("trap check on {}: {v:?}", info.token));
                        }
                    }
                    skip(&mut f_sig, format!("unsafe: {verdict:?}"))?;
                    continue;
                }
            }
            // Balance-wiper scam check (burnscan.rs): an outside wallet has
            // burned a holder's coins of this token recently -> rigged coin.
            // A scan that can't complete is a skip too (unchecked = unsafe).
            if cfg.burnscan.covers(info.venue_name()) {
                let head = head_seen.unwrap_or(r.block).max(r.block);
                match burnscan.check(&rpc, &info.token, head) {
                    Ok(None) => {}
                    Ok(Some(why)) => {
                        n_unsafe += 1;
                        block(&mut blocklist, &info.token, &format!("rigged coin: {why}"));
                        creators.block(&rpc, &ages, &r.pool, &format!("rigged coin {}: {why}", info.token));
                        skip(&mut f_sig, format!("rigged coin ({why})"))?;
                        continue;
                    }
                    Err(e) => {
                        n_unsafe += 1;
                        skip(&mut f_sig, format!("rigged coin check failed ({e})"))?;
                        continue;
                    }
                }
            }
            let usd_per_base = if info.base == "USDG" { 1.0 } else { eth };
            let raw = |usd: f64| U256::from(((usd / usd_per_base) * 10f64.powi(base_decimals(info.base))) as u128);
            // Size study: price this trade at every size, plus an instant
            // round trip at each (what fees + our own impact cost us).
            // All sizes are priced in parallel (speed step 1).
            let t_ladder = Instant::now();
            let sizes_raw: Vec<(f64, U256)> = cfg.sizes.iter().map(|u| (*u, raw(*u))).collect();
            let rungs = price_ladder(&quoter, &info.venue, &info.base_addr, &info.token, &sizes_raw);
            let ladder_ms = t_ladder.elapsed().as_secs_f64() * 1000.0;
            let ladder: Vec<(f64, U256, U256)> = rungs.iter().map(|(u, b, t, _, _)| (*u, *b, *t)).collect();
            let round_trips: Vec<(f64, f64)> = rungs.iter().filter_map(|(u, _, _, _, rt)| rt.map(|x| (*u, x))).collect();
            let auto_usd = pick_auto(&round_trips, cfg.auto_max_rt);
            // The trade's real size: auto size, capped at MAX_USD (young
            // test: capped at SNIPER_YOUNG_USD instead).
            let (cap_usd, fallback_usd) = if young { (cfg.young.usd, cfg.young.usd) } else { (cfg.max_usd, cfg.usd) };
            let Some(usd_in) = decide_size(auto_usd, &cfg.sizes, cap_usd, fallback_usd) else {
                if round_trips.is_empty() {
                    // Nothing could be priced at all: a quote problem, not depth.
                    skip(&mut f_sig, "quote failed: size study got no round-trip quotes".into())?;
                } else {
                    n_filtered += 1;
                    skip(&mut f_sig, format!("too thin (no size within {}% round trip)", cfg.auto_max_rt * 100.0))?;
                }
                continue;
            };
            // Total money at risk across open positions stays under the cap
            // (main and young test each against their own cap).
            let main_open: Vec<(&str, f64)> = positions.iter().filter(|p| p.young_age.is_none()).map(|p| (p.info.token.as_str(), p.usd_in)).collect();
            let young_open: Vec<(&str, f64)> = positions.iter().filter(|p| p.young_age.is_some()).map(|p| (p.info.token.as_str(), p.usd_in)).collect();
            let (open_usd, cap): (f64, f64) = if young {
                (young_open.iter().map(|(_, u)| u).sum(), cfg.young.max_total_usd())
            } else {
                (main_open.iter().map(|(_, u)| u).sum(), cfg.max_total_usd)
            };
            let room = if young {
                young_has_room(&main_open, &young_open, &info.token, Some(usd_in), &cfg.young)
            } else {
                has_room(&main_open, &info.token, Some(usd_in), cfg.max_positions, cfg.max_total_usd)
            };
            if !room {
                n_skipped += 1;
                skip(&mut f_sig, format!("busy (${open_usd:.0} open, cap ${cap:.0})"))?;
                continue;
            }
            let base_in = raw(usd_in);
            // The chosen size was already priced in the ladder: reuse that
            // quote instead of asking again (one less node round trip).
            let reused = rungs.iter().find(|(u, b, _, _, _)| (*u - usd_in).abs() < 1e-9 && *b == base_in).map(|(_, _, t, g, _)| Ok((*t, *g)));
            let final_quote = reused.unwrap_or_else(|| quoter.quote(&info.venue, &info.base_addr, &info.token, base_in));
            match final_quote {
                Ok((tokens, gas_in)) if !tokens.is_zero() => {
                    // Real-size trap check: OUR exact token amount out of the
                    // pool and ALL of it back in, before we take the trade.
                    let t_check = Instant::now();
                    if cfg.taxcheck {
                        let verdict = crate::taxcheck::test_amount(&rpc, &info.token, &holder, tokens);
                        if !matches!(verdict, Ok(crate::taxcheck::Verdict::Ok)) {
                            n_unsafe += 1;
                            if let Ok(v) = &verdict {
                                if block_check(&mut blocklist, &info.token, &format!("real-size check: {v:?}"), young_age.get(), min_age) {
                                    creators.block(&rpc, &ages, &r.pool, &format!("real-size check on {}: {v:?}", info.token));
                                }
                            }
                            skip(&mut f_sig, format!("unsafe: real size: {verdict:?}"))?;
                            continue;
                        }
                    }
                    let check_ms = t_check.elapsed().as_secs_f64() * 1000.0;
                    // Buy is ready now: this is the moment a live order goes out.
                    let behind = head_seen.unwrap_or(r.block).saturating_sub(r.block);
                    let mut delay = delay_json(behind, fetch_ms, t_logs.elapsed().as_secs_f64() * 1000.0, ladder_ms, check_ms);
                    if merging {
                        // "Behind" for a pushed rush: the newest block that
                        // source (or polling) has shown past the rush block.
                        let src_head = match src {
                            crate::feedwake::Src::Feed => feed_head,
                            crate::feedwake::Src::Ws => ws_head.max(head_seen),
                            crate::feedwake::Src::Poll => head_seen,
                        };
                        tag_delay(&mut delay, src, ms_of(t_logs).saturating_sub(seen_ms) as f64, ms_of(Instant::now()).saturating_sub(seen_ms) as f64, src_head.unwrap_or(r.block).saturating_sub(r.block));
                    }
                    eprintln!(
                        "paper: BUY  {} ${usd_in} [{vt}]{} ({}/{} rush at block {})",
                        info.token,
                        young_age.get().map_or(String::new(), |a| format!(" YOUNG TEST (pool {:.0} min old)", a / 60.0)),
                        info.base,
                        r.pool,
                        r.block
                    );
                    // Race check: price this exact buy again a few blocks from
                    // the newest block we have seen (when we really decided).
                    let decided = last_block.unwrap_or(r.block).max(r.block);
                    late.push(LateTrade {
                        pool: r.pool.clone(),
                        info: info.clone(),
                        open_block: r.block,
                        base_in,
                        usd_per_base,
                        opt_tokens: tokens,
                        buy_due: late_due(decided, cfg.late_blocks),
                        buy: LateQuote::Pending,
                        exit: None,
                        young_age: young_age.get(),
                    });
                    // Live mode: mirror this buy with real money if allowed.
                    // Young test trades are NEVER mirrored (paper only).
                    if let Some(lt) = live.as_mut().filter(|_| live_mirrors(young)) {
                        // Stale-signal guard: never send a buy decided too far
                        // behind the chain (PR #249 lesson). Paper still trades it.
                        lt.roll_day();
                        match lt.refuse(&info).or_else(|| lt.refuse_stale(&delay)) {
                            None => {
                                // Speed log: rush block + when its logs were in hand.
                                lt.signal = Some((r.block, t_logs));
                                if let Err(e) = lt.buy(&r.pool, &info, usd_per_base, tokens, usd_in) {
                                    eprintln!("LIVE: buy {} not done ({e})", info.token);
                                    // A buy that reverted on chain says something is off with
                                    // THIS coin: don't try it again today. (Three reverts in a
                                    // row still halt live, but now only across different coins.)
                                    if e.contains("reverted") && blocklist.add_temp(&info.token, "live: buy reverted on chain", next_utc_midnight_ms(unix_now())) {
                                        eprintln!("LIVE: {} blocked for today after a reverted buy", info.token);
                                    }
                                }
                            }
                            Some(why) => write(&mut f_sig, json!({"pool": r.pool, "token": info.token, "live_skip": why}))?,
                        }
                    }
                    // Rug guard measurements (no rule yet, scored later against
                    // outcomes). Done AFTER the buy so they never slow it down.
                    let rug_meta = rug_measure(&rpc, &mut creators, &ages, &mut safety_cache, &r.pool, &info, r.block);
                    let mut line = json!({"pool": r.pool, "token": info.token, "block": r.block, "taken": true, "venue": vt, "usd_in": usd_in, "rug": rug_meta, "delay": delay});
                    if merging {
                        line["src"] = json!(src.name());
                    }
                    tag_group(&mut line, young_age.get());
                    write(&mut f_sig, line)?;
                    // Repeat-buy limit: remember when each coin was bought (main trades).
                    if young_age.get().is_none() {
                        let ts = buy_times.entry(info.token.to_ascii_lowercase()).or_default();
                        ts.push(unix_now());
                        ts.retain(|t| unix_now().saturating_sub(*t) < cfg.buys_window.as_secs().max(1));
                    }
                    positions.push(Position {
                        pool: r.pool.clone(),
                        info,
                        opened: Instant::now(),
                        open_block: r.block,
                        base_in,
                        tokens,
                        entry_price: det.last_price(&r.pool).unwrap_or(r.price),
                        gas_in,
                        usd_per_base,
                        usd_in,
                        ladder,
                        auto_usd,
                        late_tokens: None,
                        shadow: vec![None; SHADOW_STOPS.len()],
                        pre_flow: det.flow(&r.pool, r.block.saturating_sub(PRE_FLOW_BLOCKS)),
                        early: None,
                        young_age: young_age.get(),
                        peak: 0.0,
                        trough: 0.0,
                    });
                    // Exit lab: play several exit plans on this trade's chart (measure only).
                    if let Some(np) = positions.last() {
                        labs.push(crate::exitlab::Lab::new(&np.pool, np.open_block, np.info.venue_name(), np.young_age.is_some(), np.entry_price));
                    }
                }
                other => {
                    skip(&mut f_sig, format!("quote failed: {other:?}"))?;
                }
            }
        }

        if let Some(c) = restore.take() {
            (n_filtered, n_unsafe, n_skipped) = c;
        }

        if beat.elapsed() >= Duration::from_secs(60) {
            let h = started.elapsed().as_secs_f64() / 3600.0;
            let per_venue: Vec<String> = tally.iter().map(|(v, t)| format!("{v} r{} t{} ${:+.2}", t.rushes, t.trades, t.pnl)).collect();
            eprintln!(
                "paper: {}m | rushes {n_rush} (skipped while busy {n_skipped}, unsafe {n_unsafe}, filtered {n_filtered}) | trades {n_trades} | wins {:.0}% | total ${total:+.2} (${:+.2}/h) | {} | open: {} | node requests {} (~{:.0}k/day)",
                started.elapsed().as_secs() / 60,
                if n_trades > 0 { 100.0 * n_wins as f64 / n_trades as f64 } else { 0.0 },
                if h > 0.0 { total / h } else { 0.0 },
                if per_venue.is_empty() { "no rushes yet".to_string() } else { per_venue.join(", ") },
                {
                    let main: Vec<&str> = positions.iter().filter(|p| p.young_age.is_none()).map(|p| p.info.token.as_str()).collect();
                    if main.is_empty() { "none".to_string() } else { main.join(",") }
                },
                crate::sellcheck::NODE_CALLS.load(std::sync::atomic::Ordering::Relaxed),
                if h > 0.0 { crate::sellcheck::NODE_CALLS.load(std::sync::atomic::Ordering::Relaxed) as f64 / h * 24.0 / 1000.0 } else { 0.0 }
            );
            if cfg.young.on {
                let open_y: Vec<&str> = positions.iter().filter(|p| p.young_age.is_some()).map(|p| p.info.token.as_str()).collect();
                eprintln!(
                    "paper: young test (paper only, not in the totals above): trades {y_trades} | wins {:.0}% | ${y_total:+.2} | open: {}",
                    if y_trades > 0 { 100.0 * y_wins as f64 / y_trades as f64 } else { 0.0 },
                    if open_y.is_empty() { "none".to_string() } else { open_y.join(",") }
                );
            }
            if let Some(sh) = &wake {
                let m = &merge.stats;
                eprintln!(
                    "paper: {} | {} | polled swaps on watched pools {} (feed had {} first) | tap dropped {}",
                    sh.summary(),
                    if wake_healthy { "healthy" } else { "STALE" },
                    m.polled_watched,
                    m.polled_feed_first,
                    fwd.as_ref().or(tap_stats.as_ref()).map_or(0, |f| f.tap_dropped.load(std::sync::atomic::Ordering::Relaxed))
                );
            }
            if hot_on {
                let k = |x: Option<f64>| x.map_or("?".to_string(), |v| if v >= 10_000.0 { format!("{:.0}k", v / 1000.0) } else { format!("{v:.0}") });
                if hcfg.estimate {
                    est_recent = est.recent_per_day();
                    // Budget brake: at most every 10 min, shrink / regrow the
                    // hot list so the WebSocket bill stays inside the budget.
                    if ws_brake_at.elapsed() >= crate::wshot::WS_BRAKE_EVERY {
                        ws_brake_at = Instant::now();
                        let new_scale = crate::wshot::budget_scale(est_recent, hcfg.budget_day, ws_scale);
                        // Hard off switch: brake already at its floor and still over.
                        let at_floor = crate::wshot::scaled_max(hcfg.max_pools, ws_scale) <= crate::wshot::WS_MIN_HOT
                            && crate::wshot::scaled_max(hcfg.max_v4, ws_scale) <= crate::wshot::WS_MIN_HOT;
                        let off = crate::wshot::ws_off(est_recent, hcfg.budget_day, at_floor, ws_paused);
                        if off != ws_paused && ws_sh.is_some() {
                            ws_paused = off;
                            hot_dirty = true;
                            eprintln!(
                                "paper: ws OFF SWITCH: {} (estimate ~{:.0}/day vs budget {:.0}/day)",
                                if off { "WebSocket paused, polling does everything" } else { "WebSocket back on" },
                                est_recent.unwrap_or(0.0),
                                hcfg.budget_day
                            );
                        }
                        if (new_scale - ws_scale).abs() > 1e-9 {
                            ws_scale = new_scale;
                            hot_rules.max_pools = crate::wshot::scaled_max(hcfg.max_pools, ws_scale);
                            hot_rules.max_v4 = crate::wshot::scaled_max(hcfg.max_v4, ws_scale);
                            hot_dirty = true;
                            eprintln!(
                                "paper: ws budget brake: estimate ~{:.0}/day vs budget {:.0}/day -> hot list now up to {} pools + {} V4 ids",
                                est_recent.unwrap_or(0.0),
                                hcfg.budget_day,
                                hot_rules.max_pools,
                                hot_rules.max_v4
                            );
                        }
                    }
                    eprintln!(
                        "paper: ws estimate (free): hot set {} pools + {} V4 ids would push ~{} messages/day (last 10 min ~{}/day; {} matching logs so far) | spare budget {}/day",
                        hot.addrs.len(),
                        hot.v4.len(),
                        k(est.per_day()),
                        k(est_recent),
                        est.matched,
                        k(Some(hcfg.budget_day))
                    );
                }
                if let Some(w) = &ws_sh {
                    let g = |a: &std::sync::atomic::AtomicU64| a.load(std::sync::atomic::Ordering::Relaxed);
                    let live = w.live();
                    let m = &merge.stats;
                    eprintln!(
                        "paper: ws hot: {} | live {} pools + {} V4 ids (wanted {} + {}) | messages {} (~{}/day) | renewals {} (refused {}), connections {}, went quiet {} | fill-ins {} ({} logs, {} failed) | swaps ws first {}, poll first {}",
                        if ws_healthy { "healthy" } else { "NOT healthy (normal polling)" },
                        live.addrs.len(),
                        live.v4.len(),
                        hot.addrs.len(),
                        hot.v4.len(),
                        g(&w.c.messages),
                        k(w.messages_per_day()),
                        g(&w.c.renewals),
                        g(&w.c.renew_errors),
                        g(&w.c.sessions),
                        g(&w.c.stale_drops),
                        g(&w.c.fills),
                        g(&w.c.fill_logs),
                        g(&w.c.fill_errors),
                        m.polled_ws_first,
                        m.ws_after_poll
                    );
                }
            }
            if quoter.engine_on() {
                eprintln!("paper: {}{}", quoter.stats.summary(), fwd.as_ref().map(|f| format!(" | {}", f.summary())).unwrap_or_default());
                // Counts for the report, every 10 minutes.
                if engine_meta_at.elapsed() >= Duration::from_secs(600) {
                    write(&mut f_meta, json!({"event": "engine", "wall_ms": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
                                              "quotes": quoter.stats.json(), "feed": fwd.as_ref().map(|f| f.json())}))?;
                    engine_meta_at = Instant::now();
                }
            }
            if let Some(lt) = live.as_mut() {
                // A live position whose paper twin is gone (its sell failed):
                // keep trying an emergency sell every heartbeat.
                // (only a main position can be its twin: young ones are never mirrored)
                let orphans: Vec<(String, String)> = lt.opens.iter().filter(|lp| !positions.iter().any(|p| p.young_age.is_none() && p.pool == lp.pool)).map(|lp| (lp.pool.clone(), lp.token.clone())).collect();
                for (pool, token) in orphans {
                    match lt.sell(&pool, "retry after failed sell", true, None, eth) {
                        Ok(n) => eprintln!("LIVE: retried sell done, real ${n:+.2}"),
                        Err(e) => {
                            eprintln!("LIVE: retried sell failed again ({e})");
                            if crate::livetrade::coins_vanished(&e) {
                                block(&mut blocklist, &token, "live: coins vanished from the wallet");
                                creators.block(&rpc, &ages, &pool, &format!("live: coins vanished on {token}"));
                            }
                        }
                    }
                }
                if let Some(m) = lt.rebalance(eth) {
                    eprintln!("{m}");
                }
                lt.roll_day();
                eprintln!("{}", lt.status());
            }
            if let Err(e) = v4keys.save_if_dirty(&keys_path) {
                eprintln!("paper: could not save V4 pool keys ({e})");
            }
            beat = Instant::now();
        }
    }
    let _ = v4keys.save_if_dirty(&keys_path);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    if quoter.engine_on() {
        write(&mut f_meta, json!({"event": "engine", "quotes": quoter.stats.json(), "feed": fwd.as_ref().map(|f| f.json())}))?;
    }
    if let (Some(sh), Some(f)) = (&wake, f_wake.as_mut()) {
        for ev in merge.events.drain(..) {
            write(f, ev)?;
        }
        write(f, json!({"ev": "stats", "t": sh.now_ms(), "merge": merge.json(), "worker": sh.json(), "final": true}))?;
    }
    if let Some(f) = f_ws.as_mut() {
        if f_wake.is_none() {
            for ev in merge.events.drain(..) {
                write(f, ev)?;
            }
        }
        let recent = est.recent_per_day();
        write(f, wshot_line(&est, recent, &hot, &hcfg))?;
        if let Some(w) = &ws_sh {
            write(f, json!({"ev": "stats", "t": w.now_ms(), "ws": w.json(), "merge": merge.json(), "final": true}))?;
        }
    }
    write(&mut f_meta, json!({"event": "stop", "trades": n_trades, "total_usd": total}))?;
    Ok(())
}

/// The free estimate's line for wshot.jsonl.
fn wshot_line(est: &crate::wshot::Estimator, recent: Option<f64>, hot: &crate::wshot::HotSet, hcfg: &crate::wshot::WsHotCfg) -> Value {
    json!({"ev": "estimate", "on": hcfg.estimate, "pools": hot.addrs.len(), "v4": hot.v4.len(), "matched": est.matched, "secs": est.started.elapsed().as_secs(),
           "per_day": est.per_day().map(f64::round), "recent_per_day": recent.map(f64::round), "budget_day": hcfg.budget_day})
}

/// Feed wake-up: the watch-list entry for one of the trader's pools.
pub fn watch_pool(key: &str, p: &Pool) -> crate::feedwake::WatchPool {
    let kind = match p.venue {
        Venue::V3 { .. } => crate::feedwake::Kind::V3,
        Venue::V2 { .. } => crate::feedwake::Kind::V2,
        Venue::V4 { .. } => crate::feedwake::Kind::V4,
    };
    crate::feedwake::WatchPool { key: key.to_ascii_lowercase(), kind, token: p.token.to_ascii_lowercase(), token_is0: p.token_is0 }
}

/// Feed wake-up: tag a buy's delay record with the rush's source.
///   src            "feed" or "poll" (which source completed the rush)
///   since_seen_ms  first sighting of the rush's last swap -> buy ready
/// For a FEED rush "wait" is the time from the feed frame arriving to the
/// swap being in our hands (engine confirm + queue), there is no node fetch,
/// and "behind" counts blocks the feed was past the rush block; total =
/// wait + work, comparable with a polled rush's total.
pub fn tag_delay(delay: &mut Value, src: crate::feedwake::Src, wait_ms: f64, since_seen_ms: f64, feed_behind: u64) {
    delay["src"] = json!(src.name());
    delay["since_seen_ms"] = json!(since_seen_ms.round());
    // Pushed sources (feed, hot-pool WebSocket): no node fetch of our own.
    if src != crate::feedwake::Src::Poll {
        let work = delay["work_ms"].as_f64().unwrap_or(0.0);
        delay["behind_blocks"] = json!(feed_behind);
        delay["wait_ms"] = json!(wait_ms.round());
        delay["fetch_ms"] = json!(0.0);
        delay["total_ms"] = json!((wait_ms + work).round());
    }
}

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

pub fn report(dir: &std::path::Path) -> String {
    let all_lines: Vec<Value> = fs::read_to_string(dir.join("paper_trades.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let sig_lines: Vec<Value> = fs::read_to_string(dir.join("signals.jsonl")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    // Young-pool test group lines are kept OUT of every main number below
    // (the main part reads as if the test never ran) and get their own section.
    let (young_all, all): (Vec<Value>, Vec<Value>) = all_lines.into_iter().partition(is_young_line);
    let (young_sig, sig): (Vec<Value>, Vec<Value>) = sig_lines.into_iter().partition(is_young_line);
    // Trade lines vs size-study lines ("ladder_for").
    let rows: Vec<Value> = all.iter().filter(|r| r.get("reason").is_some()).cloned().collect();
    let ladders: Vec<&Value> = all.iter().filter(|r| r.get("ladder_for").is_some()).collect();
    let meta: Vec<Value> = fs::read_to_string(dir.join("meta.jsonl")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let start = meta.iter().find(|m| m["event"] == "start");
    let start_ms = start.and_then(|m| m["wall_ms"].as_u64()).unwrap_or(0);
    let last_ms = rows.iter().filter_map(|r| r["wall_ms"].as_u64()).max().unwrap_or(start_ms);
    let hours = (last_ms.saturating_sub(start_ms)) as f64 / 3.6e6;
    let nets: Vec<f64> = rows.iter().filter_map(|r| r["net_usd"].as_f64()).collect();
    let n = nets.len();
    let total: f64 = nets.iter().sum();
    let wins = nets.iter().filter(|x| **x > 0.0).count();
    let gas: f64 = rows.iter().filter_map(|r| r["gas_usd"].as_f64()).sum();
    let worst = nets.iter().cloned().fold(f64::INFINITY, f64::min);
    let best = nets.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let mut reasons: HashMap<String, usize> = HashMap::new();
    for r in &rows {
        *reasons.entry(r["reason"].as_str().unwrap_or("?").to_string()).or_default() += 1;
    }
    let taken = sig.iter().filter(|s| s["taken"] == json!(true)).count();
    // Skips by the safety filters, per reason (SKIP_REASONS order). The trap
    // check ("unsafe") is reported on its own; "unsafe hook" is a filter.
    let skips = count_skips(&sig);
    let unsafe_n = skips[UNSAFE_IDX];
    let filtered: usize = skips.iter().sum::<usize>() - unsafe_n;
    // Header: new runs size each trade automatically; old runs used one size.
    let size_txt = match start.and_then(|m| m["max_usd"].as_f64()) {
        Some(max) => format!("auto size, max ${max}"),
        None => format!("${} per trade", start.and_then(|m| m["usd"].as_f64()).unwrap_or(0.0)),
    };
    // Each trade's own size (lines from older runs may not have one).
    let sizes_in: Vec<f64> = rows.iter().filter_map(|r| r["usd_in"].as_f64()).collect();
    let skip_txt = format!(
        "skips: {} | average trade size ${:.2}\n",
        SKIP_REASONS.iter().zip(skips.iter()).map(|(name, n)| format!("{name} {n}")).collect::<Vec<_>>().join(" | "),
        if sizes_in.is_empty() { 0.0 } else { sizes_in.iter().sum::<f64>() / sizes_in.len() as f64 }
    );
    // Size study: total per fixed size, plus what the auto-sizer would have made.
    let mut by_size: std::collections::BTreeMap<u64, (f64, usize)> = Default::default();
    let (mut auto_total, mut auto_n) = (0.0f64, 0usize);
    for l in &ladders {
        let auto = l["auto_usd"].as_f64().unwrap_or(0.0);
        for e in l["ladder"].as_array().cloned().unwrap_or_default() {
            let (usd, net) = (e["usd"].as_f64().unwrap_or(0.0), e["net"].as_f64().unwrap_or(0.0));
            let slot = by_size.entry(usd as u64).or_default();
            slot.0 += net;
            slot.1 += 1;
            if auto > 0.0 && (usd - auto).abs() < 0.01 {
                auto_total += net;
                auto_n += 1;
            }
        }
    }
    let mut sizes_txt = String::new();
    if !ladders.is_empty() {
        sizes_txt += "size study (same trades priced at each size):\n";
        for (usd, (t, n)) in &by_size {
            sizes_txt += &format!("  ${usd:>4}: ${t:+.2} over {n} trades (${:+.2}/h)\n", if hours > 0.0 { t / hours } else { 0.0 });
        }
        sizes_txt += &format!("  AUTO (largest size with <=1.5% round-trip cost): ${auto_total:+.2} over {auto_n} trades (${:+.2}/h)\n", if hours > 0.0 { auto_total / hours } else { 0.0 });
    }
    let race_txt = race_section(&all, start.and_then(|m| m["late_blocks"].as_u64()), hours) + &delay_section(&sig) + &crate::engine::report_section(dir, &meta) + &crate::feedwake::report_section(dir, &sig) + &crate::wshot::report_section(dir, &sig);
    let venue_txt = venue_section(&all, &sig, start) + &hour_section(&rows) + &stop_study_section(&rows) + &flow_study_section(&rows);
    let mean = if n > 0 { total / n as f64 } else { 0.0 };
    let sd = if n > 1 { (nets.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt() } else { 0.0 };
    let half = 1.96 * sd / (n.max(1) as f64).sqrt();
    format!(
        "PAPER TRADER ({:.1} h, {})\n\
         rushes seen {} | trades {} | skipped (busy or no quote) {} | blocked as unsafe {}\n\
         TOTAL ${:+.2}  =  ${:+.2} per hour  |  per trade ${:+.2} (rough 95% range ${:+.2} .. ${:+.2})\n\
         wins {:.0}% | best ${:+.2} | worst ${:+.2} | gas paid ${:.2}\n\
         exits: {:?}\n{}{}{}{}{}",
        hours,
        size_txt,
        sig.len(),
        n,
        sig.len().saturating_sub(taken + unsafe_n + filtered),
        unsafe_n,
        total,
        if hours > 0.0 { total / hours } else { 0.0 },
        mean,
        mean - half,
        mean + half,
        if n > 0 { 100.0 * wins as f64 / n as f64 } else { 0.0 },
        if n > 0 { best } else { 0.0 },
        if n > 0 { worst } else { 0.0 },
        gas,
        reasons,
        venue_txt,
        sizes_txt,
        race_txt,
        skip_txt,
        young_section(&young_all, &young_sig, meta.iter().any(|m| m["event"] == "young_test"))
    )
}

/// A young test trade that was a rug: the sale could not be priced at all
/// (exit failed), the sale quote came back as nothing, or it lost half or more.
pub fn is_rug(r: &Value) -> bool {
    let net = r["net_usd"].as_f64().unwrap_or(0.0);
    let usd_in = r["usd_in"].as_f64().unwrap_or(0.0);
    r["reason"] == "exit_quote_failed" || r["base_out"] == "0" || (usd_in > 0.0 && net <= -0.5 * usd_in)
}

/// Age band of a young test trade (pool age at the rush).
pub fn age_band(age_s: Option<f64>) -> &'static str {
    match age_s {
        None => "age ?",
        Some(a) if a < 900.0 => "<15 min",
        Some(a) if a < 1800.0 => "15-30 min",
        Some(a) if a < 3600.0 => "30-60 min",
        Some(_) => "60 min+",
    }
}

/// Report section: the young-pool test group (paper only). Trades, wins,
/// dollars, rugs and dollars without rugs, in all and split by pool age band
/// and by venue. Empty if the test never ran in this folder.
pub fn young_section(all: &[Value], sig: &[Value], was_on: bool) -> String {
    let rows: Vec<&Value> = all.iter().filter(|r| r.get("reason").is_some()).collect();
    if rows.is_empty() && sig.is_empty() && !was_on {
        return String::new();
    }
    // One summary line for a group of trades.
    let line = |g: &[&Value]| -> String {
        let n = g.len();
        let wins = g.iter().filter(|r| r["net_usd"].as_f64().unwrap_or(0.0) > 0.0).count();
        let tot = g.iter().filter_map(|r| r["net_usd"].as_f64()).fold(0.0, |a, b| a + b);
        let rugs: Vec<&&Value> = g.iter().filter(|r| is_rug(r)).collect();
        let clean = g.iter().filter(|r| !is_rug(r)).filter_map(|r| r["net_usd"].as_f64()).fold(0.0, |a, b| a + b);
        format!(
            "{n} trades | wins {:.0}% | ${tot:+.2} | rugs {} | ${clean:+.2} without rugs",
            if n > 0 { 100.0 * wins as f64 / n as f64 } else { 0.0 },
            rugs.len()
        )
    };
    let taken = sig.iter().filter(|s| s["taken"] == json!(true)).count();
    let mut out = format!(
        "YOUNG POOL TEST GROUP (paper only, NOT in any number above; never traded live)\n  young-pool rushes {} | bought {} | skipped by the other filters {}\n  all: {}\n",
        sig.len(),
        taken,
        sig.len() - taken,
        line(&rows)
    );
    out += "  by pool age:\n";
    for band in ["<15 min", "15-30 min", "30-60 min", "60 min+", "age ?"] {
        let g: Vec<&Value> = rows.iter().copied().filter(|r| age_band(r["pool_age_s"].as_f64()) == band).collect();
        if !g.is_empty() {
            out += &format!("    {band:<9}: {}\n", line(&g));
        }
    }
    let mut venues: Vec<String> = rows.iter().map(|r| line_venue(r)).collect();
    venues.sort_by_key(|n| VenueKind::ALL.iter().position(|k| k.name() == n).unwrap_or(99));
    venues.dedup();
    if !venues.is_empty() {
        out += "  by venue:\n";
        for v in venues {
            let g: Vec<&Value> = rows.iter().copied().filter(|r| line_venue(r) == v).collect();
            out += &format!("    {v:<9}: {}\n", line(&g));
        }
    }
    let skips = count_skips(sig);
    let named: Vec<String> = SKIP_REASONS.iter().zip(skips.iter()).filter(|(_, n)| **n > 0).map(|(name, n)| format!("{name} {n}")).collect();
    let busy = sig.iter().filter(|s| s["why"].as_str().is_some_and(|w| w.starts_with("busy"))).count();
    out += &format!("  young skips: busy {busy}{}{}\n", if named.is_empty() { "" } else { " | " }, named.join(" | "));
    out
}

/// Report section: results by time of day in Toronto (UTC-5), 4-hour
/// blocks, from each trade's close time. The 3-day chain replay lost money
/// 8 AM-4 PM and made it at night; this checks that on paper.
pub fn hour_section(rows: &[Value]) -> String {
    let mut b: BTreeMap<u64, (u64, u64, f64)> = BTreeMap::new();
    for r in rows {
        let (Some(ms), Some(net)) = (r["wall_ms"].as_u64(), r["net_usd"].as_f64()) else { continue };
        let h = ((ms / 1000 + 86_400 - 5 * 3600) % 86_400) / 3600 / 4 * 4;
        let e = b.entry(h).or_default();
        e.0 += 1;
        e.1 += (net > 0.0) as u64;
        e.2 += net;
    }
    if b.is_empty() {
        return String::new();
    }
    let mut out = String::from("by time of day (Toronto):\n");
    for (h, (n, w, t)) in b {
        out += &format!("  {h:02}:00-{:02}:00: {n} trades | wins {:.0}% | ${t:+.2}\n", h + 4, 100.0 * w as f64 / n as f64);
    }
    out
}

/// Report section: the stop-loss study. For each tighter stop, the run's
/// total if every trade that crossed it had been sold right then (at the
/// real quote recorded at that moment), the rest unchanged.
pub fn stop_study_section(rows: &[Value]) -> String {
    let with: Vec<&Value> = rows.iter().filter(|r| r["shadow_sl"].is_object()).collect();
    if with.is_empty() {
        return String::new();
    }
    let actual: f64 = with.iter().filter_map(|r| r["net_usd"].as_f64()).sum();
    let mut out = format!("stop-loss study ({} trades; actual stop {}): actual ${actual:+.2}\n", with.len(), "10%");
    for lv in SHADOW_STOPS {
        let k = format!("{:.0}", lv * 100.0);
        let mut tot = 0.0;
        let mut hit = 0;
        for r in &with {
            match r["shadow_sl"][&k].as_f64() {
                Some(v) => {
                    tot += v;
                    hit += 1;
                }
                None => tot += r["net_usd"].as_f64().unwrap_or(0.0),
            }
        }
        out += &format!("  if stop at -{k}%: ${tot:+.2} ({hit} trades would have sold early)\n");
    }
    out
}

/// A named test on the sells/buys ratio before entry.
type FlowGroup = (&'static str, fn(f64) -> bool);

/// Report section: follow-through study. (1) Trades grouped by the
/// buy/sell balance in the minute before entry. (2) The run's total if we
/// had sold at ~15 s whenever sellers had kept up with buyers since entry.
pub fn flow_study_section(rows: &[Value]) -> String {
    let with: Vec<&Value> = rows.iter().filter(|r| r["pre_flow"].is_object()).collect();
    if with.is_empty() {
        return String::new();
    }
    let mut out = String::from("follow-through study (buys vs sells):\n");
    let groups: [FlowGroup; 3] = [
        ("before entry: buyers > 2x sellers", |r| r < 0.5),
        ("before entry: buyers 1-2x sellers", |r| (0.5..1.0).contains(&r)),
        ("before entry: sellers >= buyers  ", |r| r >= 1.0),
    ];
    for (name, f) in groups {
        let g: Vec<&&Value> = with
            .iter()
            .filter(|r| {
                let b = r["pre_flow"]["buys"].as_f64().unwrap_or(0.0).max(1.0);
                f(r["pre_flow"]["sells"].as_f64().unwrap_or(0.0) / b)
            })
            .collect();
        if !g.is_empty() {
            let tot: f64 = g.iter().filter_map(|r| r["net_usd"].as_f64()).sum();
            let w = g.iter().filter(|r| r["net_usd"].as_f64().unwrap_or(0.0) > 0.0).count();
            out += &format!("  {name}: {} trades | wins {:.0}% | ${tot:+.2}\n", g.len(), 100.0 * w as f64 / g.len() as f64);
        }
    }
    let actual: f64 = with.iter().filter_map(|r| r["net_usd"].as_f64()).sum();
    let mut early_tot = 0.0;
    let mut n_early = 0;
    for r in &with {
        match r["early"]["net_if_exit"].as_f64() {
            Some(v) => {
                early_tot += v;
                n_early += 1;
            }
            None => early_tot += r["net_usd"].as_f64().unwrap_or(0.0),
        }
    }
    out += &format!("  exit at 15s when sellers kept up: ${early_tot:+.2} vs actual ${actual:+.2} ({n_early} trades would have sold early)\n");
    out
}

/// Which venue a file line belongs to. Lines from runs before venues
/// existed have none: those runs watched only V3.
fn line_venue(v: &Value) -> String {
    v["venue"].as_str().unwrap_or("v3").to_string()
}

/// Report section: results per venue, so the owner sees which exchange type
/// makes money. Rushes = signal lines (taken or skipped), trades = closed
/// trades, wins = trades with net > 0, P&L = sum of net, late = the race
/// check's total for that venue's trades (landing a few blocks late).
/// Venues listed: those the run was started with, plus any seen in the files.
pub fn venue_section(all: &[Value], sig: &[Value], start: Option<&Value>) -> String {
    let mut names: Vec<String> = start
        .and_then(|m| m["venues"].as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    for v in sig.iter().map(line_venue).chain(all.iter().filter(|r| r.get("reason").is_some() || r.get("late_for").is_some()).map(line_venue)) {
        if !names.contains(&v) {
            names.push(v);
        }
    }
    if names.is_empty() {
        return String::new();
    }
    // Same order as the venue list (v3, v4, v2), unknown names last.
    let order = |n: &String| VenueKind::ALL.iter().position(|k| k.name() == n).unwrap_or(99);
    names.sort_by_key(order);
    let mut out = String::from("by venue:\n");
    for name in &names {
        let rushes = sig.iter().filter(|s| line_venue(s) == *name).count();
        let taken = sig.iter().filter(|s| line_venue(s) == *name && s["taken"] == json!(true)).count();
        let nets: Vec<f64> = all.iter().filter(|r| r.get("reason").is_some() && line_venue(r) == *name).filter_map(|r| r["net_usd"].as_f64()).collect();
        let wins = nets.iter().filter(|x| **x > 0.0).count();
        let late: f64 = all.iter().filter(|r| r.get("late_for").is_some() && line_venue(r) == *name).filter_map(|r| r["late_net_usd"].as_f64()).fold(0.0, |a, b| a + b);
        out += &format!(
            "  {name}: rushes {rushes} | taken {taken} | trades {} | wins {:.0}% | P&L ${:+.2} | late P&L ${late:+.2}\n",
            nets.len(),
            if nets.is_empty() { 0.0 } else { 100.0 * wins as f64 / nets.len() as f64 },
            // fold from +0.0: an empty f64 sum is -0.0, which prints "$-0.00"
            nets.iter().fold(0.0, |a, b| a + b)
        );
    }
    out
}

/// Count skipped rushes per safety reason (same order as SKIP_REASONS),
/// matching the start of each signal line's "why".
pub fn count_skips(sig: &[Value]) -> [usize; SKIP_REASONS.len()] {
    let mut out = [0usize; SKIP_REASONS.len()];
    for s in sig {
        if let Some(w) = s["why"].as_str() {
            if let Some(i) = SKIP_REASONS.iter().position(|r| w.starts_with(r)) {
                out[i] += 1;
            }
        }
    }
    out
}

/// Report section for the race check: the same trades, but priced as if our
/// buy and sell each landed a few blocks after we decided. Reads only the
/// "late_for" lines. Empty if the run had no race check lines.
fn race_section(all: &[Value], late_blocks: Option<u64>, hours: f64) -> String {
    let late: Vec<&Value> = all.iter().filter(|r| r.get("late_for").is_some()).collect();
    if late.is_empty() {
        return String::new();
    }
    // Finished race checks have a number; failed ones have null.
    let nets: Vec<f64> = late.iter().filter_map(|r| r["late_net_usd"].as_f64()).collect();
    let failed = late.len() - nets.len();
    let total: f64 = nets.iter().sum();
    let wins = nets.iter().filter(|x| **x > 0.0).count();
    let col = |k: &str| late.iter().filter_map(|r| r[k].as_f64()).collect::<Vec<f64>>();
    let show = |m: Option<f64>| m.map_or("n/a".to_string(), |x| format!("{x:+.2}%"));
    format!(
        "RACE CHECK (we land {} blocks late)\n         count {} | late total ${:+.2} (${:+.2}/h) | late wins {:.0}%\n         median entry slip {} | median exit slip {} | late quotes failed {}\n",
        late_blocks.map_or("?".to_string(), |b| b.to_string()),
        nets.len(),
        total,
        if hours > 0.0 { total / hours } else { 0.0 },
        if nets.is_empty() { 0.0 } else { 100.0 * wins as f64 / nets.len() as f64 },
        show(median(&col("entry_slip_pct"))),
        show(median(&col("exit_slip_pct"))),
        failed
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules { buys: 3, window_blocks: 10, rise_pct: 2.0 }
    }

    #[test]
    fn hours_split_in_toronto_time() {
        // 13:00 UTC = 08:00 Toronto; 03:00 UTC = 22:00 Toronto (previous day)
        let rows = vec![json!({"wall_ms": 13 * 3_600_000u64, "net_usd": -1.0}), json!({"wall_ms": 3 * 3_600_000u64, "net_usd": 2.0})];
        let t = hour_section(&rows);
        assert!(t.contains("08:00-12:00: 1 trades | wins 0% | $-1.00"), "{t}");
        assert!(t.contains("20:00-24:00: 1 trades | wins 100% | $+2.00"), "{t}");
    }

    #[test]
    fn exits_and_quotes() {
        let s = Duration::from_secs;
        // only quote near a target, past a studied stop, or at the time limit
        assert!(!worth_quoting(0.01, s(1), 0.05, 0.10, s(60)));
        assert!(worth_quoting(0.031, s(1), 0.05, 0.10, s(60)));
        assert!(worth_quoting(-0.031, s(1), 0.05, 0.10, s(60)));
        assert!(worth_quoting(0.0, s(61), 0.05, 0.10, s(60)));
        // the real sale decides: chart +6% but real net +2% = keep holding
        assert_eq!(parse_trail(Some("5,3")), Some((0.05, 0.03)));
        assert_eq!(parse_trail(Some("x")), None);
        assert_eq!(parse_trail(None), None);
        assert!(trail_hit(Some((0.05, 0.03)), 0.12, 0.08));
        assert!(!trail_hit(Some((0.05, 0.03)), 0.04, 0.0)); // never armed
        assert!(!trail_hit(Some((0.05, 0.03)), 0.12, 0.10)); // still near the high
        assert!(!trail_hit(None, 0.12, 0.0));
        assert!(!worth_quoting(0.30, s(5), f64::INFINITY, 0.05, s(120))); // no fixed TP
        assert_eq!(exit_on_quote(0.02, s(5), 0.05, 0.10, s(60)), None);
        assert_eq!(exit_on_quote(0.051, s(5), 0.05, 0.10, s(60)), Some("take_profit"));
        assert_eq!(exit_on_quote(-0.11, s(5), 0.05, 0.10, s(60)), Some("stop_loss"));
    }

    #[test]
    fn coin_cutoff_counts_only_recent_losses() {
        let now = 1_000_000u64;
        let h = |hours_ago: u64, net: f64| (now - hours_ago * 3600, net);
        let w = Duration::from_secs(6 * 3600);
        assert!(coin_cooling(&[h(1, -6.0), h(2, -6.0), h(3, -5.0)], now, w, 15.0)); // -$17 in 6 h
        assert!(!coin_cooling(&[h(1, -6.0), h(2, -6.0), h(7, -5.0)], now, w, 15.0)); // old loss expired
        assert!(!coin_cooling(&[h(1, -10.0), h(2, -10.0), h(3, 8.0)], now, w, 15.0)); // wins count too
    }

    #[test]
    fn per_coin_protection_helpers() {
        let w = Duration::from_secs(1800);
        // Only times inside the window count.
        assert_eq!(recent_count(&[1000, 2000, 2900], 2700, w), 3);
        assert_eq!(recent_count(&[1000, 2000, 2900], 3500, w), 2); // 1000 is 2500 s old
        assert_eq!(recent_count(&[], 3000, w), 0);
        // A stop-streak block lasts until the next UTC midnight.
        assert_eq!(next_utc_midnight_ms(86_400 * 5 + 10), 86_400 * 6 * 1000);
        assert_eq!(next_utc_midnight_ms(86_400 * 5), 86_400 * 6 * 1000);
    }

    #[test]
    fn stop_loss_cooldown_per_venue() {
        let v3 = Venue::V3 { fee: 3000 };
        let v2 = Venue::V2 { pair: "0x22".into(), token0: "0xaa".into() };
        let ten = Duration::from_secs(600);
        // V3: cooled for 10 min after the stop-loss, free after.
        assert!(sl_cooling(&v3, Some(1_000), 1_000, ten));
        assert!(sl_cooling(&v3, Some(1_000), 1_599, ten));
        assert!(!sl_cooling(&v3, Some(1_000), 1_600, ten));
        // No stop-loss on record, or the cooldown is off: never cooled.
        assert!(!sl_cooling(&v3, None, 1_000, ten));
        assert!(!sl_cooling(&v3, Some(1_000), 1_001, Duration::ZERO));
        // V2 is never cooled.
        assert!(!sl_cooling(&v2, Some(1_000), 1_001, ten));
    }

    #[test]
    fn coin_history_read_from_all_runs() {
        let root = std::env::temp_dir().join(format!("sniper-coinhist-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("run7")).unwrap();
        fs::create_dir_all(root.join("run8")).unwrap();
        let ms = unix_now() * 1000;
        let old = ms - 7 * 3600 * 1000;
        fs::write(
            root.join("run7/paper_trades.jsonl"),
            [
                json!({"token": "0xAA", "reason": "stop_loss", "net_usd": -9.0, "wall_ms": ms}).to_string(),
                json!({"token": "0xaa", "reason": "stop_loss", "net_usd": -9.0, "wall_ms": ms}).to_string(),
                json!({"token": "0xbb", "reason": "time", "net_usd": -9.0, "wall_ms": old}).to_string(), // too old
                json!({"ladder_for": "0xpool"}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let h = load_coin_history(&root.join("run8"), Duration::from_secs(6 * 3600));
        assert_eq!(h.get("0xaa").map(Vec::len), Some(2));
        assert!(!h.contains_key("0xbb"));
        assert!(coin_cooling(&h["0xaa"], unix_now(), Duration::from_secs(6 * 3600), 15.0));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn order_flow_counts() {
        let mut d = Detector::default();
        let r = Rules { buys: 99, window_blocks: 10, rise_pct: 2.0 };
        for (b, p) in [(1, 1.0), (2, 1.1), (3, 1.0), (4, 1.2), (5, 1.3), (6, 1.3)] {
            d.on_swap("0xp", b, "w", p, &r);
        }
        assert_eq!(d.flow("0xp", 0), (3, 1)); // up 2,4,5 / down 3 / unchanged 6 ignored
        assert_eq!(d.flow("0xp", 4), (2, 0));
        assert_eq!(d.flow("0xnone", 0), (0, 0));
    }

    #[test]
    fn flow_study_report() {
        let rows = vec![
            json!({"net_usd": 3.0, "pre_flow": {"buys": 10, "sells": 2}, "early": {"buys": 5, "sells": 1, "net_if_exit": null}}),
            json!({"net_usd": -7.0, "pre_flow": {"buys": 5, "sells": 6}, "early": {"buys": 1, "sells": 3, "net_if_exit": -2.0}}),
        ];
        let t = flow_study_section(&rows);
        assert!(t.contains("buyers > 2x sellers: 1 trades | wins 100% | $+3.00"), "{t}");
        assert!(t.contains("sellers >= buyers  : 1 trades | wins 0% | $-7.00"), "{t}");
        assert!(t.contains("exit at 15s when sellers kept up: $+1.00 vs actual $-4.00 (1 trades"), "{t}");
    }

    #[test]
    fn stop_study_report() {
        let rows = vec![
            json!({"net_usd": -7.0, "shadow_sl": {"3": -2.0, "5": -3.5, "7": -5.0}}),
            json!({"net_usd": 3.0, "shadow_sl": {"3": -1.5, "5": null, "7": null}}),
            json!({"net_usd": 2.0, "shadow_sl": {"3": null, "5": null, "7": null}}),
        ];
        let t = stop_study_section(&rows);
        assert!(t.contains("actual $-2.00"), "{t}");
        assert!(t.contains("if stop at -3%: $-1.50 (2 trades"), "{t}");
        assert!(t.contains("if stop at -5%: $+1.50 (1 trades"), "{t}");
    }

    #[test]
    fn position_slots_and_money_cap() {
        let open = [("0xa", 50.0), ("0xb", 50.0)];
        assert!(has_room(&open, "0xc", Some(50.0), 3, 150.0));
        assert!(!has_room(&open, "0xA", None, 3, 150.0)); // same token, any case
        assert!(!has_room(&open, "0xc", Some(60.0), 3, 150.0)); // over the money cap
        assert!(!has_room(&[("0xa", 10.0), ("0xb", 10.0), ("0xd", 10.0)], "0xc", None, 3, 150.0)); // slots full
        assert!(has_room(&[], "0xc", Some(50.0), 1, 50.0));
        assert!(!has_room(&[("0xa", 50.0)], "0xc", None, 1, 150.0)); // max 1 = old behaviour
    }

    #[test]
    fn quoter_selector_is_uniswaps() {
        // QuoterV2.quoteExactInputSingle(QuoteExactInputSingleParams): 0xc6a5026a (published)
        assert!(data_quote(WETH, USDG, 500, U256::from(1u64)).starts_with("0xc6a5026a"));
    }

    #[test]
    fn quote_calldata_layout() {
        let d = data_quote(WETH, USDG, 500, U256::from(1000u64));
        // 4-byte selector + 5 words
        assert_eq!(d.len(), 2 + 8 + 64 * 5);
        assert!(d.contains(&word_addr(WETH)));
        assert!(d.contains(&format!("{:064x}", 500)));
        assert!(d.contains(&format!("{:064x}", 1000)));
    }

    #[test]
    fn three_buyers_with_a_rise_make_a_rush_once() {
        let mut d = Detector::default();
        let r = rules();
        assert!(d.on_swap("p", 1, "a", 100.0, &r).is_none());
        // window covers blocks 3..=12 at block 12
        assert!(d.on_swap("p", 10, "b", 101.0, &r).is_none());
        assert!(d.on_swap("p", 11, "c", 102.0, &r).is_none());
        let s = d.on_swap("p", 12, "d", 103.0, &r).unwrap();
        assert_eq!(s.block, 12);
        // cooldown: no repeat right away
        assert!(d.on_swap("p", 13, "e", 104.0, &r).is_none());
    }

    #[test]
    fn a_late_buyer_completes_a_rush_without_moving_the_price() {
        // Feed showed b and d (newest price 103); polling later shows c,
        // a buy in block 11 the feed missed: it completes the rush.
        let mut d = Detector::default();
        let r = rules();
        assert!(d.on_swap("p", 1, "a", 100.0, &r).is_none());
        assert!(d.on_swap("p", 10, "b", 101.0, &r).is_none());
        assert!(d.on_swap("p", 12, "d", 103.0, &r).is_none(), "only 2 buyers so far");
        let s = d.on_late_swap("p", 11, "c", 102.0, true, &r).expect("3rd buyer arrives late");
        assert_eq!(s.block, 12, "tested at the newest block");
        assert_eq!(s.price, 103.0, "price stays the newest one");
        assert_eq!(s.buyers, vec!["b", "c", "d"]);
        assert_eq!(d.last_price("p"), Some(103.0));
        // a late SELL adds no buyer, and an unknown pool does nothing
        let mut d2 = Detector::default();
        d2.on_swap("q", 1, "a", 100.0, &r);
        d2.on_swap("q", 10, "b", 101.0, &r);
        d2.on_swap("q", 12, "d", 103.0, &r);
        assert!(d2.on_late_swap("q", 11, "c", 99.0, false, &r).is_none());
        assert_eq!(d2.flow("q", 0), (2, 1));
        assert!(d2.on_late_swap("nope", 1, "x", 1.0, true, &r).is_none());
    }

    #[test]
    fn feed_delay_tag() {
        let mut d = delay_json(3, 30.0, 110.0, 50.0, 20.0);
        tag_delay(&mut d, crate::feedwake::Src::Feed, 8.0, 125.0, 0);
        assert_eq!(d["src"], "feed");
        assert_eq!(d["total_ms"], 118.0, "frame -> in hand 8 ms + our work 110 ms");
        assert_eq!(d["fetch_ms"], 0.0);
        assert_eq!(d["behind_blocks"], 0);
        let mut p = delay_json(3, 30.0, 110.0, 50.0, 20.0);
        let before = p["total_ms"].clone();
        tag_delay(&mut p, crate::feedwake::Src::Poll, 0.0, 115.0, 9);
        assert_eq!(p["src"], "poll");
        assert_eq!(p["total_ms"], before, "a polled rush keeps its numbers");
        assert_eq!(p["since_seen_ms"], 115.0);
    }

    #[test]
    fn one_wallet_splitting_buys_is_not_a_rush() {
        let mut d = Detector::default();
        let r = rules();
        d.on_swap("p", 1, "x", 100.0, &r);
        for (i, p) in [101.0, 102.0, 103.0, 104.0].iter().enumerate() {
            assert!(d.on_swap("p", 10 + i as u64, "same", *p, &r).is_none());
        }
    }

    #[test]
    fn buyers_without_a_real_rise_are_not_a_rush() {
        let mut d = Detector::default();
        let r = rules();
        d.on_swap("p", 1, "x", 100.0, &r);
        for (i, p) in [100.1, 100.2, 100.3, 100.4].iter().enumerate() {
            assert!(d.on_swap("p", 10 + i as u64, &format!("t{i}"), *p, &r).is_none());
        }
    }

    #[test]
    fn rush_remembers_price_before_first_buy() {
        let mut d = Detector::default();
        let r = rules();
        d.on_swap("p", 1, "x", 100.0, &r);
        d.on_swap("p", 10, "a", 101.0, &r);
        d.on_swap("p", 11, "b", 102.0, &r);
        let s = d.on_swap("p", 12, "c", 110.0, &r).unwrap();
        // Price before the first rush buy (block 10) was 100.
        assert_eq!(s.start_price, 100.0);
        assert!(already_jumped(s.start_price, s.price, 8.0)); // up 10%
        assert!(!already_jumped(s.start_price, s.price, 12.0));
    }

    #[test]
    fn many_transactions_from_one_wallet_are_one_buyer() {
        // Real logs: three different transactions, same recipient wallet.
        let log = |tx: &str| json!({"transactionHash": tx, "topics": ["0xsig", format!("0x{:0>64}", "r0u7e2"), format!("0x{:0>64}", "beef")]});
        let buyers: Vec<String> = ["0x1", "0x2", "0x3"].iter().map(|t| swap_buyer(&log(t))).collect();
        assert!(buyers.iter().all(|b| b == "0x000000000000000000000000000000000000beef"));
        let mut d = Detector::default();
        let r = rules();
        d.on_swap("p", 1, "x", 100.0, &r);
        for (i, b) in buyers.iter().enumerate() {
            assert!(d.on_swap("p", 10 + i as u64, b, 101.0 + i as f64, &r).is_none());
        }
    }

    #[test]
    fn buyer_falls_back_to_tx_hash_without_recipient() {
        assert_eq!(swap_buyer(&json!({"transactionHash": "0xabc", "topics": ["0xsig"]})), "0xabc");
        assert_eq!(swap_buyer(&json!({"transactionHash": "0xabc"})), "0xabc");
    }

    #[test]
    fn sell_is_base_paid_out_of_the_pool() {
        let neg = "f".repeat(60) + "fc18"; // -1000 as int256
        let pos = format!("{:064x}", 1000);
        // token is token0, base is token1: base word negative = sell
        assert!(is_sell_swap(&[pos.as_str(), neg.as_str()], true));
        assert!(!is_sell_swap(&[neg.as_str(), pos.as_str()], true)); // a buy
        // token is token1, base is token0
        assert!(is_sell_swap(&[neg.as_str(), pos.as_str()], false));
        assert!(!is_sell_swap(&[pos.as_str(), neg.as_str()], false));
        // malformed data is never a sell
        assert!(!is_sell_swap(&[], true));
        assert!(!is_sell_swap(&["ff"], false));
    }

    #[test]
    fn sell_history_counts_per_pool() {
        let mut h = SellHistory::default();
        assert!(!h.enough("p", 3));
        assert!(h.enough("p", 0));
        for _ in 0..3 {
            h.record("p");
        }
        h.record("q");
        assert_eq!(h.count("p"), 3);
        assert!(h.enough("p", 3));
        assert!(!h.enough("q", 3));
        assert_eq!(h.count("none"), 0);
    }

    #[test]
    fn rise_filter() {
        assert!((rise_pct(100.0, 108.0).unwrap() - 8.0).abs() < 1e-9);
        assert_eq!(rise_pct(0.0, 5.0), None);
        assert!(!already_jumped(100.0, 107.9, 8.0));
        assert!(already_jumped(100.0, 108.1, 8.0));
        assert!(already_jumped(0.0, 108.0, 8.0)); // can't measure = skip
    }

    #[test]
    fn size_is_auto_capped_and_floored() {
        let ladder = [25.0, 50.0, 100.0];
        assert_eq!(decide_size(100.0, &ladder, 50.0, 50.0), Some(50.0)); // capped
        assert_eq!(decide_size(25.0, &ladder, 50.0, 50.0), Some(25.0));
        assert_eq!(decide_size(0.0, &ladder, 50.0, 50.0), None); // too thin
        assert_eq!(decide_size(10.0, &ladder, 50.0, 50.0), Some(25.0)); // floor
        assert_eq!(decide_size(100.0, &ladder, 10.0, 50.0), Some(10.0)); // cap beats floor
        // Empty size list: fallback, still capped.
        assert_eq!(decide_size(0.0, &[], 50.0, 30.0), Some(30.0));
        assert_eq!(decide_size(0.0, &[], 50.0, 80.0), Some(50.0));
        assert_eq!(decide_size(0.0, &[], 50.0, 0.0), None);
    }

    #[test]
    fn young_trap_check_blocks_expire() {
        let mut b = Blocklist::default();
        assert!(b.add_temp("0xA", "trap check: Taxed", 1_000));
        assert!(b.contains_at("0xa", 999));
        assert!(!b.contains_at("0xa", 1_000), "expired");
        // A later permanent finding (a rug) replaces the temporary one.
        assert!(b.add("0xa", "exit_quote_failed"));
        assert!(b.contains_at("0xa", u64::MAX));
        // ...and a temporary one never weakens a permanent one.
        assert!(!b.add_temp("0xa", "trap check", 5));
        assert_eq!(b.tokens["0xa"], "exit_quote_failed");
        // Longer temporary block extends; shorter does not.
        assert!(b.add_temp("0xb", "x", 100));
        assert!(!b.add_temp("0xb", "y", 50));
        assert!(b.add_temp("0xb", "z", 200));
        assert!(b.contains_at("0xb", 150));
        assert_eq!(temp_until("trap check"), None);
        assert_eq!(temp_until("temp:42:trap check: Taxed"), Some(42));
    }

    #[test]
    fn blocklist_saves_and_loads() {
        let dir = std::env::temp_dir().join(format!("sniper-block-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(Blocklist::FILE);
        // Missing file = empty list.
        let mut b = Blocklist::load(&path).unwrap();
        assert!(b.tokens.is_empty());
        assert!(b.add("0xABC", "exit_quote_failed"));
        assert!(!b.add("0xabc", "again")); // already there, first reason kept
        assert!(b.contains("0xAbC"));
        b.save(&path).unwrap();
        let back = Blocklist::load(&path).unwrap();
        assert_eq!(back, b);
        assert_eq!(back.tokens["0xabc"], "exit_quote_failed");
        // A damaged file stops the trader instead of forgetting tokens.
        fs::write(&path, "{not json").unwrap();
        assert!(Blocklist::load(&path).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_counts_skips_and_real_sizes() {
        let dir = std::env::temp_dir().join(format!("sniper-paper-skips-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("meta.jsonl"), json!({"event": "start", "wall_ms": 0, "usd": 50.0, "max_usd": 50.0}).to_string()).unwrap();
        let trades = [
            json!({"net_usd": 1.0, "gas_usd": 0.01, "reason": "time", "wall_ms": 3_600_000, "usd_in": 50.0}).to_string(),
            // a failed exit loses its OWN size, not a constant
            json!({"reason": "exit_quote_failed", "usd_in": 25.0, "net_usd": -25.0}).to_string(),
        ];
        fs::write(dir.join("paper_trades.jsonl"), trades.join("\n")).unwrap();
        let why = |w: &str| json!({"taken": false, "why": w}).to_string();
        let sig = [
            json!({"taken": true}).to_string(),
            json!({"taken": true}).to_string(),
            why("busy"),
            why("blocked token"),
            why("no sell history (1 of 3 sells seen)"),
            why("no sell history (2 of 3 sells seen)"),
            why("already jumped (up 9.0%, max 8%)"),
            why("too thin (no size within 1.5% round trip)"),
            why("unsafe: Ok(Blocked(\"x\"))"),
            why("unsafe: real size: Ok(Taxed)"),
            // new venue filters: must NOT be counted as trap-check "unsafe"
            why("unsafe hook (0x..88: can change swap amounts)"),
            why("unknown v4 pool (no Initialize event seen; pool older than our run)"),
            why("few real buyers (2 wallets behind 3 buys, need 3)"),
            why("pool age unknown (lookup failed)"),
        ];
        fs::write(dir.join("signals.jsonl"), sig.join("\n")).unwrap();
        let r = report(&dir);
        assert!(r.starts_with("PAPER TRADER (1.0 h, auto size, max $50)"), "{r}");
        assert!(r.contains("TOTAL $-24.00"), "{r}");
        // only "busy" is left in the old busy/no-quote bucket
        assert!(r.contains("skipped (busy or no quote) 1 | blocked as unsafe 2"), "{r}");
        assert!(
            r.contains("skips: blocked token 1 | pool too young 0 | pool age unknown 1 | first rush 0 | blocked creator 0 | coin cooling off 0 | stop-loss cooldown 0 | repeat-buy limit 0 | unsafe hook 1 | unknown v4 pool 1 | no sell history 2 | already jumped 1 | few real buyers 1 | too thin 1 | rigged coin 0 | unsafe 2 | average trade size $37.50"),
            "{r}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_size_takes_largest_cheap_round_trip() {
        let rt = [(25.0, 0.006), (50.0, 0.008), (100.0, 0.012), (200.0, 0.02), (500.0, 0.05)];
        assert_eq!(pick_auto(&rt, 0.015), 100.0);
        assert_eq!(pick_auto(&rt, 0.001), 0.0);
    }

    #[test]
    fn exits_in_priority_order() {
        let s = Duration::from_secs;
        assert_eq!(exit_reason(0.06, s(1), 0.05, 0.05, s(10)), Some("take_profit"));
        assert_eq!(exit_reason(-0.06, s(1), 0.05, 0.05, s(10)), Some("stop_loss"));
        assert_eq!(exit_reason(0.01, s(11), 0.05, 0.05, s(10)), Some("time"));
        assert_eq!(exit_reason(0.01, s(1), 0.05, 0.05, s(10)), None);
    }

    #[test]
    fn pnl_counts_gas_and_decimals() {
        // 50 USDG in, 52 USDG out, 300k gas at 0.01 gwei, ETH $2500
        let (gross, net) = pnl_usd(U256::from(50_000_000u64), U256::from(52_000_000u64), "USDG", 1.0, 300_000, U256::from(10_000_000u64), 2500.0);
        assert!((gross - 2.0).abs() < 1e-9);
        assert!((gross - net - 0.0075).abs() < 1e-9);
    }

    struct FakeQuoter;
    impl Quoter for FakeQuoter {
        fn quote(&self, venue: &Venue, token_in: &str, _out: &str, amount_in: U256) -> Result<(U256, u64), String> {
            // 1 WETH = 2500 USDG on the 500 tier, worse elsewhere
            let Venue::V3 { fee } = venue else { return Err("not v3".into()) };
            let fee = *fee;
            if token_in == WETH {
                let px = if fee == 500 { 2500u64 } else { 2400 };
                return Ok((amount_in / U256::from(10u64).pow(U256::from(12)) * U256::from(px), 100_000));
            }
            Err("no pool".into())
        }
        fn gas_price(&self) -> Result<U256, String> {
            Ok(U256::from(1u64))
        }
    }

    #[test]
    fn eth_price_uses_the_best_tier() {
        assert_eq!(eth_usd(&FakeQuoter), Some(2500.0));
    }

    #[test]
    fn report_sums_trades() {
        let dir = std::env::temp_dir().join(format!("sniper-paper-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("meta.jsonl"), json!({"event": "start", "wall_ms": 0, "usd": 50.0}).to_string()).unwrap();
        let t = |net: f64, ms: u64| json!({"net_usd": net, "gas_usd": 0.01, "reason": "time", "wall_ms": ms}).to_string();
        fs::write(dir.join("paper_trades.jsonl"), [t(1.0, 1_800_000), t(-0.5, 3_600_000)].join("\n")).unwrap();
        fs::write(dir.join("signals.jsonl"), [json!({"taken": true}).to_string(), json!({"taken": true}).to_string(), json!({"taken": false}).to_string()].join("\n")).unwrap();
        let r = report(&dir);
        assert!(r.contains("trades 2"), "{r}");
        assert!(r.contains("TOTAL $+0.50"), "{r}");
        assert!(r.contains("$+0.50 per hour"), "{r}");
        assert!(r.contains("skipped (busy or no quote) 1"), "{r}");
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn late_job_is_due_only_once_the_chain_gets_there() {
        let due = late_due(100, 2);
        assert_eq!(due, 102);
        assert!(!is_due(due, None));
        assert!(!is_due(due, Some(101)));
        assert!(is_due(due, Some(102)));
        assert!(is_due(due, Some(150)));
        assert!(!gave_up(due, 102 + LATE_GIVE_UP_BLOCKS - 1));
        assert!(gave_up(due, 102 + LATE_GIVE_UP_BLOCKS));
    }

    #[test]
    fn slip_is_positive_when_late_is_worse() {
        assert!((slip_pct(100.0, 98.0).unwrap() - 2.0).abs() < 1e-9);
        assert!((slip_pct(100.0, 101.0).unwrap() + 1.0).abs() < 1e-9);
        assert_eq!(slip_pct(0.0, 5.0), None);
    }

    #[test]
    fn median_odd_even_empty() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&[]), None);
    }

    /// Fake market for race check tests: buys give `buy_tokens` per call,
    /// sells give `sell_out`; either can be set to fail.
    struct RaceQuoter {
        buy_tokens: std::cell::Cell<Option<u64>>,
        sell_out: std::cell::Cell<Option<u64>>,
    }
    impl Quoter for RaceQuoter {
        fn quote(&self, _venue: &Venue, token_in: &str, _out: &str, _amount_in: U256) -> Result<(U256, u64), String> {
            let v = if token_in == USDG { self.buy_tokens.get() } else { self.sell_out.get() };
            v.map(|x| (U256::from(x), 100_000)).ok_or_else(|| "no pool".to_string())
        }
        fn gas_price(&self) -> Result<U256, String> {
            Ok(U256::ZERO)
        }
    }

    fn late_trade() -> LateTrade {
        LateTrade {
            pool: "p".into(),
            info: Pool { token: "0xtok".into(), base: "USDG", base_addr: USDG.into(), token_is0: true, fee: 3000, venue: Venue::V4 { key: v4_test_key() } },
            open_block: 100,
            base_in: U256::from(50_000_000u64), // $50 of USDG
            usd_per_base: 1.0,
            opt_tokens: U256::from(1000u64),
            buy_due: 102,
            buy: LateQuote::Pending,
            exit: None,
            young_age: None,
        }
    }

    #[test]
    fn late_trade_waits_then_prices_buy_and_sell() {
        let q = RaceQuoter { buy_tokens: Some(980).into(), sell_out: Some(51_000_000).into() };
        let mut t = late_trade();
        // Before the due block nothing happens.
        assert!(step_late(&mut t, 101, &q, 2500.0).is_none());
        assert_eq!(t.buy, LateQuote::Pending);
        // Due: late buy runs, but the sell isn't decided yet.
        assert!(step_late(&mut t, 102, &q, 2500.0).is_none());
        assert_eq!(t.buy, LateQuote::Done(U256::from(980u64), 100_000));
        // Sell decided at 110 (optimistic: 1000 tokens -> $52), due at 112.
        t.exit = Some(LateExit { due: 112, opt_out: Some(U256::from(52_000_000u64)) });
        assert!(step_late(&mut t, 111, &q, 2500.0).is_none());
        let line = step_late(&mut t, 112, &q, 2500.0).unwrap();
        assert_eq!(line["late_for"], "p");
        assert_eq!(line["open_block"], 100);
        assert_eq!(line["venue"], "v4");
        // $51 back for $50 in, gas free in this fake.
        assert!((line["late_net_usd"].as_f64().unwrap() - 1.0).abs() < 1e-9);
        // 980 vs 1000 tokens = 2% worse entry.
        assert!((line["entry_slip_pct"].as_f64().unwrap() - 2.0).abs() < 1e-9);
        // per token: optimistic 52000 vs late 51e6/980 = 52040.8 => slightly better (negative slip)
        let ex = line["exit_slip_pct"].as_f64().unwrap();
        assert!((ex - 100.0 * (1.0 - (51e6 / 980.0) / 52_000.0)).abs() < 1e-9, "{ex}");
    }

    #[test]
    fn late_buy_that_keeps_failing_is_recorded() {
        let q = RaceQuoter { buy_tokens: None.into(), sell_out: Some(1).into() };
        let mut t = late_trade();
        t.exit = Some(LateExit { due: 103, opt_out: None });
        // Retries quietly until the give-up point...
        assert!(step_late(&mut t, 103, &q, 2500.0).is_none());
        // ...then reports a failed late buy.
        let line = step_late(&mut t, 102 + LATE_GIVE_UP_BLOCKS, &q, 2500.0).unwrap();
        assert_eq!(line["late_failed"], "buy");
        assert!(line["late_net_usd"].is_null());
    }

    #[test]
    fn late_sell_that_keeps_failing_is_recorded() {
        let q = RaceQuoter { buy_tokens: Some(1000).into(), sell_out: None.into() };
        let mut t = late_trade();
        t.exit = Some(LateExit { due: 110, opt_out: Some(U256::from(1u64)) });
        assert!(step_late(&mut t, 110, &q, 2500.0).is_none());
        let line = step_late(&mut t, 110 + LATE_GIVE_UP_BLOCKS, &q, 2500.0).unwrap();
        assert_eq!(line["late_failed"], "exit");
        // Recovers if the node comes back before giving up.
        let mut t2 = late_trade();
        t2.exit = Some(LateExit { due: 110, opt_out: None });
        assert!(step_late(&mut t2, 110, &q, 2500.0).is_none());
        q.sell_out.set(Some(50_000_000));
        let ok = step_late(&mut t2, 111, &q, 2500.0).unwrap();
        assert!(ok["late_net_usd"].as_f64().is_some());
        assert!(ok["exit_slip_pct"].is_null());
    }

    #[test]
    fn report_appends_race_check() {
        let dir = std::env::temp_dir().join(format!("sniper-paper-race-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("meta.jsonl"), json!({"event": "start", "wall_ms": 0, "usd": 50.0, "late_blocks": 2}).to_string()).unwrap();
        let t = |net: f64, ms: u64| json!({"net_usd": net, "gas_usd": 0.01, "reason": "time", "wall_ms": ms}).to_string();
        let l = |net: f64, es: f64, xs: f64| json!({"late_for": "p", "open_block": 1, "late_net_usd": net, "entry_slip_pct": es, "exit_slip_pct": xs}).to_string();
        let lines = [
            t(1.0, 1_800_000),
            json!({"ladder_for": "p", "open_block": 1, "auto_usd": 0.0, "ladder": []}).to_string(),
            l(0.5, 1.0, 2.0),
            t(-0.5, 3_600_000),
            l(-1.5, 3.0, 4.0),
            l(2.0, 2.0, 0.0),
            json!({"late_for": "p", "open_block": 9, "late_net_usd": null, "late_failed": "exit"}).to_string(),
        ];
        fs::write(dir.join("paper_trades.jsonl"), lines.join("\n")).unwrap();
        fs::write(dir.join("signals.jsonl"), "").unwrap();
        let r = report(&dir);
        // Existing lines unchanged (late lines are not counted as trades).
        assert!(r.contains("trades 2"), "{r}");
        assert!(r.contains("TOTAL $+0.50"), "{r}");
        assert!(r.contains("RACE CHECK (we land 2 blocks late)"), "{r}");
        assert!(r.contains("count 3 | late total $+1.00 ($+1.00/h) | late wins 67%"), "{r}");
        assert!(r.contains("median entry slip +2.00% | median exit slip +2.00% | late quotes failed 1"), "{r}");
        let _ = fs::remove_dir_all(&dir);
    }

    fn v4_test_key() -> V4Key {
        V4Key { currency0: venue::NATIVE_ETH.into(), currency1: "0x00000000000000000000000000000000000000aa".into(), fee: 3000, tick_spacing: 60, hooks: venue::NATIVE_ETH.into() }
    }

    #[test]
    fn rush_lists_its_different_buyers() {
        let mut d = Detector::default();
        let r = rules();
        d.on_swap("p", 1, "x", 100.0, &r);
        d.on_swap("p", 10, "b", 101.0, &r);
        d.on_swap("p", 11, "a", 102.0, &r);
        d.on_swap("p", 11, "a", 102.5, &r);
        let s = d.on_swap("p", 12, "c", 103.0, &r).unwrap();
        assert_eq!(s.buyers, vec!["a", "b", "c"]);
        // forget() wipes a pool's history (used when a V4 key arrives late).
        d.forget("p");
        assert_eq!(d.last_price("p"), None);
    }

    #[test]
    fn mirror_keys_map_back_to_the_pool() {
        assert_eq!(base_pool_id(&format!("0xabc{MIRROR}")), "0xabc");
        assert_eq!(base_pool_id("0xabc"), "0xabc");
    }

    #[test]
    fn v4_pools_from_keys() {
        // Native ETH / token: base ETH at 0x0, token is currency1.
        let p = v4_pool(&v4_test_key()).unwrap();
        assert_eq!((p.base, p.base_addr.as_str(), p.token_is0), ("ETH", venue::NATIVE_ETH, false));
        assert_eq!(p.token, "0x00000000000000000000000000000000000000aa");
        assert_eq!(p.venue_name(), "v4");
        // token / USDG: token is currency0 when its address is lower.
        let k = V4Key { currency0: "0x0000000000000000000000000000000000000001".into(), currency1: USDG.into(), ..v4_test_key() };
        let p = v4_pool(&k).unwrap();
        assert_eq!((p.base, p.token_is0, p.base_addr.as_str()), ("USDG", true, USDG));
        // WETH / USDG: no token to snipe.
        let k = V4Key { currency0: WETH.into(), currency1: USDG.into(), ..v4_test_key() };
        assert!(v4_pool(&k).is_none());
        // Dynamic fee: display fee 0, key keeps the marker for the quoter.
        let k = V4Key { fee: 0x80_0000, ..v4_test_key() };
        let p = v4_pool(&k).unwrap();
        assert_eq!(p.fee, 0);
        assert!(matches!(p.venue, Venue::V4 { ref key } if key.fee == 0x80_0000));
    }

    #[test]
    fn v2_pairs_only_from_our_factory() {
        let tok = "0x00000000000000000000000000000000000000aa";
        let p = v2_pool_from("0xPAIR", tok, WETH, venue::V2_FACTORY).unwrap();
        assert_eq!((p.base, p.token_is0, p.fee), ("WETH", true, 3000));
        assert_eq!(p.venue, Venue::V2 { pair: "0xpair".into(), token0: tok.into() });
        // A fork's pair (e.g. PancakeSwap V2: different fee) is refused.
        assert!(v2_pool_from("0xpair", tok, WETH, "0x02a84c1b3bbd7401a5f7fa98a384ebc70bb5749e").is_none());
        // No base coin, or both base coins: refused.
        assert!(v2_pool_from("0xpair", tok, "0x00000000000000000000000000000000000000bb", venue::V2_FACTORY).is_none());
        assert!(v2_pool_from("0xpair", WETH, USDG, venue::V2_FACTORY).is_none());
    }

    #[test]
    fn topics_follow_the_venue_list() {
        let all = topics_for(&[VenueKind::V3, VenueKind::V4, VenueKind::V2]);
        assert_eq!(all.len(), 7); // swaps, syncs, V4 Initialize, V3/V2 pool creations
        let only_v3 = topics_for(&[VenueKind::V3]);
        assert_eq!(only_v3, vec![(sig_v3_swap(), LogKind::V3Swap), (crate::rugguard::SIG_V3_POOL_CREATED.to_string(), LogKind::Created)]);
        let log = |t: String, addr: &str| json!({"address": addr, "topics": [t]});
        assert_eq!(log_kind(&log(sig_v4_swap(), V4_POOL_MANAGER), &all), Some(LogKind::V4Swap));
        // V4 events from anything but the real PoolManager are ignored.
        assert_eq!(log_kind(&log(sig_v4_swap(), "0x1111111111111111111111111111111111111111"), &all), None);
        assert_eq!(log_kind(&log(venue::sig_v2_sync(), "0xpair"), &all), Some(LogKind::V2Sync));
        // A venue that is switched off is not classified at all.
        assert_eq!(log_kind(&log(venue::sig_v2_swap(), "0xpair"), &only_v3), None);
    }

    /// Fake quoter that only answers for one venue kind (checks dispatch).
    struct OnlyVenue(VenueKind);
    impl Quoter for OnlyVenue {
        fn quote(&self, venue: &Venue, _in: &str, _out: &str, amount_in: U256) -> Result<(U256, u64), String> {
            if venue.kind() == self.0 {
                Ok((amount_in, 1))
            } else {
                Err(format!("wrong venue {:?}", venue.kind()))
            }
        }
        fn gas_price(&self) -> Result<U256, String> {
            Ok(U256::ZERO)
        }
    }

    #[test]
    fn race_check_quotes_on_the_trades_own_venue() {
        let mut t = late_trade(); // a V4 trade
        t.exit = Some(LateExit { due: 102, opt_out: None });
        assert!(step_late(&mut t, 102, &OnlyVenue(VenueKind::V3), 2500.0).is_none()); // V3 quoter can't price it
        let line = step_late(&mut t, 102, &OnlyVenue(VenueKind::V4), 2500.0).unwrap();
        assert!(line["late_net_usd"].as_f64().is_some(), "{line}");
    }

    #[test]
    fn report_splits_results_by_venue() {
        let dir = std::env::temp_dir().join(format!("sniper-paper-venue-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("meta.jsonl"), json!({"event": "start", "wall_ms": 0, "usd": 50.0, "venues": ["v3", "v4", "v2"]}).to_string()).unwrap();
        let trades = [
            // old line without a venue = V3
            json!({"net_usd": 1.0, "reason": "time", "wall_ms": 3_600_000}).to_string(),
            json!({"net_usd": 2.0, "reason": "take_profit", "venue": "v4"}).to_string(),
            json!({"net_usd": -1.5, "reason": "stop_loss", "venue": "v4"}).to_string(),
            json!({"late_for": "p", "venue": "v4", "late_net_usd": -0.25}).to_string(),
            json!({"ladder_for": "p", "venue": "v4", "auto_usd": 0.0, "ladder": []}).to_string(),
        ];
        fs::write(dir.join("paper_trades.jsonl"), trades.join("\n")).unwrap();
        let sig = [
            json!({"taken": true}).to_string(),
            json!({"taken": true, "venue": "v4"}).to_string(),
            json!({"taken": true, "venue": "v4"}).to_string(),
            json!({"taken": false, "venue": "v4", "why": "unknown v4 pool (x)"}).to_string(),
            json!({"taken": false, "venue": "v2", "why": "too thin (x)"}).to_string(),
        ];
        fs::write(dir.join("signals.jsonl"), sig.join("\n")).unwrap();
        let r = report(&dir);
        assert!(r.contains("by venue:\n"), "{r}");
        assert!(r.contains("  v3: rushes 1 | taken 1 | trades 1 | wins 100% | P&L $+1.00 | late P&L $+0.00\n"), "{r}");
        assert!(r.contains("  v4: rushes 3 | taken 2 | trades 2 | wins 50% | P&L $+0.50 | late P&L $-0.25\n"), "{r}");
        assert!(r.contains("  v2: rushes 1 | taken 0 | trades 0 | wins 0% | P&L $+0.00 | late P&L $+0.00\n"), "{r}");
        // Totals unchanged by the split.
        assert!(r.contains("TOTAL $+1.50"), "{r}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pool_lookup_failures_are_not_remembered_as_not_a_pool() {
        // run 10 bug: a busy node made every hot V3 pool look "not tradeable"
        let ok = json!([{"id": 1, "result": "0xabc"}, {"id": 2, "error": {"code": 3, "message": "execution reverted"}}]);
        assert_eq!(batch_get(&ok, 1), Ok("0xabc".to_string()));
        assert_eq!(batch_get(&ok, 2), Ok("0x".to_string())); // a revert is a real "no"
        assert!(batch_get(&ok, 9).is_err()); // missing answer = retry
        let busy = json!([{"id": 1, "error": {"code": -32005, "message": "rate limit exceeded"}}]);
        assert!(batch_get(&busy, 1).is_err()); // rate limit = retry, not "no"
        // real answers that aren't a pool -> definite None
        assert!(v3_pool_from("0x", "0x", "0x", "0x").is_none());
        let w = |a: &str| format!("0x{:0>64}", a);
        // not the Uniswap V3 factory -> definite None
        assert!(v3_pool_from(&w("11"), &w("22"), &w("bb8"), &w("33")).is_none());
    }


    #[test]
    fn skip_first_rush_counts_only_the_hour_before() {
        let mut h = VecDeque::new();
        assert_eq!(prior_rushes(&h, 1_000_000, HOUR_BLOCKS), 0); // first rush: skipped
        note_rush(&mut h, 1_000_000, HOUR_BLOCKS);
        // same block doesn't count itself; a later rush within the hour sees 1
        assert_eq!(prior_rushes(&h, 1_000_000, HOUR_BLOCKS), 0);
        assert_eq!(prior_rushes(&h, 1_000_100, HOUR_BLOCKS), 1);
        // more than an hour later: back to 0
        assert_eq!(prior_rushes(&h, 1_000_000 + HOUR_BLOCKS + 1, HOUR_BLOCKS), 0);
        // old entries are dropped after 2 hours
        note_rush(&mut h, 1_000_000 + 3 * HOUR_BLOCKS, HOUR_BLOCKS);
        assert_eq!(h.len(), 1);
    }


    // ---- speed step 1 ----

    /// Pool that pays back 98% on a round trip; a "slow" token fails to sell.
    struct LadderQuoter;
    impl Quoter for LadderQuoter {
        fn quote(&self, _v: &Venue, token_in: &str, _out: &str, amount_in: U256) -> Result<(U256, u64), String> {
            std::thread::sleep(Duration::from_millis(50));
            match token_in {
                "base" => Ok((amount_in * U256::from(2u64), 90_000)),
                "tok" => Ok((amount_in * U256::from(49u64) / U256::from(100u64), 0)),
                _ => Err("no sell".into()),
            }
        }
        fn gas_price(&self) -> Result<U256, String> {
            Ok(U256::from(1u64))
        }
    }

    #[test]
    fn ladder_is_priced_in_parallel_and_keeps_order() {
        let v = Venue::V3 { fee: 3000 };
        let sizes: Vec<(f64, U256)> = [25.0, 50.0, 100.0].iter().map(|u| (*u, U256::from(*u as u64 * 1000))).collect();
        let t = Instant::now();
        let r = price_ladder(&LadderQuoter, &v, "base", "tok", &sizes);
        // 3 sizes x 2 quotes x 50 ms would be 300 ms one after another.
        assert!(t.elapsed() < Duration::from_millis(250), "took {:?}", t.elapsed());
        assert_eq!(r.iter().map(|x| x.0).collect::<Vec<_>>(), vec![25.0, 50.0, 100.0]);
        assert_eq!(r[1].2, U256::from(100_000u64));
        assert_eq!(r[1].3, 90_000);
        assert!((r[0].4.unwrap() - 0.02).abs() < 1e-9);
    }

    #[test]
    fn ladder_keeps_a_size_whose_sell_back_failed() {
        let v = Venue::V3 { fee: 3000 };
        let r = price_ladder(&LadderQuoter, &v, "base", "nosell", &[(25.0, U256::from(1000u64))]);
        assert_eq!(r.len(), 1);
        assert!(r[0].4.is_none());
        assert!(price_ladder(&LadderQuoter, &v, "bad", "tok", &[(25.0, U256::from(1u64))]).is_empty());
    }

    #[test]
    fn night_polls_faster() {
        let mut c = Config::from_env();
        c.poll = Duration::from_millis(1000);
        c.poll_night = Some(Duration::from_millis(400));
        c.night = Some((20, 8));
        // 03:00 UTC = 22:00 Toronto (night); 17:00 UTC = 12:00 Toronto (day).
        let at = |h: u64| UNIX_EPOCH + Duration::from_secs(h * 3600);
        assert_eq!(poll_now(&c, at(3)), Duration::from_millis(400));
        assert_eq!(poll_now(&c, at(17)), Duration::from_millis(1000));
        c.poll_night = None;
        assert_eq!(poll_now(&c, at(3)), Duration::from_millis(1000));
    }

    #[test]
    fn delay_adds_wait_fetch_and_work() {
        let d = delay_json(4, 120.0, 300.0, 200.0, 80.0);
        assert_eq!(d["wait_ms"], 420.0);
        assert_eq!(d["total_ms"], 840.0);
        assert_eq!(d["behind_blocks"], 4);
    }

    #[test]
    fn delay_report_percentiles() {
        assert_eq!(pct(&[], 50.0), None);
        assert_eq!(pct(&[3.0, 1.0, 2.0], 50.0), Some(2.0));
        assert_eq!(pct(&[3.0, 1.0, 2.0], 100.0), Some(3.0));
        let sig: Vec<Value> = [500.0, 700.0, 900.0].iter().map(|t| json!({"taken": true, "delay": delay_json(1, 0.0, *t, 0.0, 0.0)})).collect();
        let txt = delay_section(&sig);
        assert!(txt.contains("3 buys"), "{txt}");
        assert!(txt.contains("p50   805"), "{txt}");
        assert_eq!(delay_section(&[json!({"taken": false})]), "");
    }


    // ---- young-pool test group ----

    fn young_on() -> YoungCfg {
        YoungCfg { on: true, min_age_s: 0.0, max_positions: 2, usd: 50.0 }
    }

    #[test]
    fn v4_can_have_its_own_age_rule() {
        let mut c = Config::from_env();
        c.min_pool_age_s = 3600.0;
        c.min_pool_age_v4_s = None;
        let v3 = Venue::V3 { fee: 3000 };
        let v4 = Venue::V4 { key: crate::venue::V4Key { currency0: "0x0".into(), currency1: "0x1".into(), fee: 3000, tick_spacing: 60, hooks: "0x0".into() } };
        assert_eq!(c.min_age_for(&v3), 3600.0);
        assert_eq!(c.min_age_for(&v4), 3600.0, "unset: same rule");
        c.min_pool_age_v4_s = Some(900.0);
        assert_eq!(c.min_age_for(&v4), 900.0);
        assert_eq!(c.min_age_for(&v3), 3600.0, "V3 keeps the main rule");
        // A 20-min V4 pool is main-group now; a 10-min one is still young.
        assert!(!crate::rugguard::too_young(Some(1200.0), c.min_age_for(&v4)));
        assert!(crate::rugguard::too_young(Some(600.0), c.min_age_for(&v4)));
    }

    #[test]
    fn young_routing_only_for_pools_skipped_as_too_young() {
        let y = young_on();
        // Off: nothing ever goes young (the trader behaves as before).
        assert!(!goes_young(Some(100.0), 3600.0, &YoungCfg::off()));
        // On: a pool younger than the main rule goes young...
        assert!(goes_young(Some(100.0), 3600.0, &y));
        assert!(goes_young(Some(0.0), 3600.0, &y));
        // ...an old-enough pool stays main, an unknown age is never young.
        assert!(!goes_young(Some(3600.0), 3600.0, &y));
        assert!(!goes_young(Some(9000.0), 3600.0, &y));
        assert!(!goes_young(None, 3600.0, &y));
        // The test's own minimum age.
        let y5 = YoungCfg { min_age_s: 300.0, ..young_on() };
        assert!(!goes_young(Some(299.0), 3600.0, &y5));
        assert!(goes_young(Some(300.0), 3600.0, &y5));
        // Main age rule off: nothing is "too young", so nothing goes young.
        assert!(!goes_young(Some(10.0), 0.0, &y));
    }

    #[test]
    fn young_slots_are_separate_from_main() {
        let y = young_on();
        // Main full (3 positions, $150): young still has room.
        let main = [("0xa", 50.0), ("0xb", 50.0), ("0xc", 50.0)];
        assert!(!has_room(&main, "0xd", None, 3, 150.0));
        assert!(young_has_room(&main, &[], "0xd", Some(50.0), &y));
        // Young full (2 slots): no more young, but main is not affected
        // (main only ever looks at main positions).
        let young = [("0xe", 50.0), ("0xf", 50.0)];
        assert!(!young_has_room(&[], &young, "0xd", None, &y));
        assert!(has_room(&[], "0xd", Some(50.0), 3, 150.0));
        // Young money cap = slots x size.
        assert!(!young_has_room(&[], &[("0xe", 50.0)], "0xd", Some(60.0), &y));
        assert!(young_has_room(&[], &[("0xe", 50.0)], "0xd", Some(50.0), &y));
        // Never a coin a main position (or another young one) already holds.
        assert!(!young_has_room(&[("0xD", 50.0)], &[], "0xd", None, &y));
        assert!(!young_has_room(&[], &[("0xd", 50.0)], "0xd", None, &y));
    }

    #[test]
    fn young_trades_are_never_mirrored_live() {
        assert!(live_mirrors(false));
        assert!(!live_mirrors(true));
    }

    #[test]
    fn young_lines_are_tagged_main_lines_untouched() {
        let mut main = json!({"pool": "p", "taken": true});
        tag_group(&mut main, None);
        assert_eq!(main, json!({"pool": "p", "taken": true}));
        let mut y = json!({"pool": "p", "taken": true});
        tag_group(&mut y, Some(612.4));
        assert_eq!(y["group"], "young");
        assert_eq!(y["pool_age_s"], json!(612.0));
        assert!(is_young_line(&y) && !is_young_line(&main));
        // The race check line of a young trade is tagged too.
        let q = RaceQuoter { buy_tokens: Some(980).into(), sell_out: Some(51_000_000).into() };
        let mut t = LateTrade { young_age: Some(100.0), ..late_trade() };
        t.exit = Some(LateExit { due: 105, opt_out: Some(U256::from(51_000_000u64)) });
        let line = step_late(&mut t, 110, &q, 3000.0).expect("done");
        assert_eq!(line["group"], "young");
        let mut m = late_trade();
        m.exit = Some(LateExit { due: 105, opt_out: Some(U256::from(51_000_000u64)) });
        assert!(step_late(&mut m, 110, &q, 3000.0).expect("done").get("group").is_none());
    }

    #[test]
    fn rugs_and_age_bands() {
        assert!(is_rug(&json!({"reason": "exit_quote_failed", "usd_in": 50.0, "net_usd": -50.0})));
        assert!(is_rug(&json!({"reason": "time", "usd_in": 50.0, "net_usd": -1.0, "base_out": "0"})));
        assert!(is_rug(&json!({"reason": "stop_loss", "usd_in": 50.0, "net_usd": -25.0})));
        assert!(!is_rug(&json!({"reason": "stop_loss", "usd_in": 50.0, "net_usd": -24.9, "base_out": "25"})));
        assert_eq!(age_band(Some(10.0)), "<15 min");
        assert_eq!(age_band(Some(900.0)), "15-30 min");
        assert_eq!(age_band(Some(3599.0)), "30-60 min");
        assert_eq!(age_band(Some(5000.0)), "60 min+");
        assert_eq!(age_band(None), "age ?");
    }

    #[test]
    fn report_keeps_young_out_of_main_numbers() {
        let base = std::env::temp_dir().join(format!("sniper-young-report-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (plain, with) = (base.join("plain"), base.join("with"));
        // The main lines of a run (trade, size study, race check, signals).
        let meta = json!({"event": "start", "wall_ms": 0, "max_usd": 50.0, "venues": ["v3", "v4", "v2"], "late_blocks": 2}).to_string();
        let main_trades = vec![
            json!({"pool": "p1", "venue": "v3", "reason": "take_profit", "usd_in": 50.0, "net_usd": 2.0, "gas_usd": 0.01, "wall_ms": 3_600_000u64, "shadow_sl": {"3": 1.0}, "pre_flow": {"buys": 3, "sells": 1}}).to_string(),
            json!({"ladder_for": "p1", "venue": "v3", "auto_usd": 50.0, "ladder": [{"usd": 50.0, "net": 2.0}]}).to_string(),
            json!({"late_for": "p1", "venue": "v3", "late_net_usd": 1.5}).to_string(),
        ];
        let main_sig = vec![
            json!({"pool": "p1", "block": 1, "taken": true, "venue": "v3", "usd_in": 50.0, "delay": {"total_ms": 300.0, "wait_ms": 100.0, "fetch_ms": 50.0, "work_ms": 150.0}}).to_string(),
            json!({"pool": "p2", "block": 2, "taken": false, "venue": "v2", "why": "pool too young (100s old, need 3600s)"}).to_string(),
            json!({"pool": "p3", "block": 3, "taken": false, "venue": "v4", "why": "pool too young (2000s old, need 3600s)"}).to_string(),
        ];
        // The young test's own lines (same rushes as the "pool too young" ones).
        let young_trades = vec![
            json!({"pool": "p2", "venue": "v2", "reason": "take_profit", "usd_in": 50.0, "net_usd": 3.0, "gas_usd": 0.01, "wall_ms": 7_200_000u64, "group": "young", "pool_age_s": 100.0, "shadow_sl": {}, "pre_flow": {"buys": 3, "sells": 0}}).to_string(),
            json!({"ladder_for": "p2", "venue": "v2", "auto_usd": 50.0, "ladder": [{"usd": 50.0, "net": 3.0}], "group": "young", "pool_age_s": 100.0}).to_string(),
            json!({"late_for": "p2", "venue": "v2", "late_net_usd": -9.0, "group": "young", "pool_age_s": 100.0}).to_string(),
            json!({"pool": "p4", "venue": "v4", "reason": "exit_quote_failed", "usd_in": 40.0, "net_usd": -40.0, "group": "young", "pool_age_s": 2000.0}).to_string(),
        ];
        let young_sig = vec![
            json!({"pool": "p2", "block": 2, "taken": true, "venue": "v2", "usd_in": 50.0, "group": "young", "pool_age_s": 100.0, "delay": {"total_ms": 9000.0}}).to_string(),
            json!({"pool": "p4", "block": 4, "taken": true, "venue": "v4", "usd_in": 40.0, "group": "young", "pool_age_s": 2000.0}).to_string(),
            json!({"pool": "p3", "block": 3, "taken": false, "venue": "v4", "why": "no sell history (1 of 3 sells seen)", "group": "young", "pool_age_s": 2000.0}).to_string(),
        ];
        let write_run = |d: &Path, trades: Vec<String>, sig: Vec<String>, meta: Vec<String>| {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join("meta.jsonl"), meta.join("\n")).unwrap();
            fs::write(d.join("paper_trades.jsonl"), trades.join("\n")).unwrap();
            fs::write(d.join("signals.jsonl"), sig.join("\n")).unwrap();
        };
        write_run(&plain, main_trades.clone(), main_sig.clone(), vec![meta.clone()]);
        // Young lines mixed in between the main ones, as a real run writes them.
        let mix = |a: &[String], b: &[String]| a.iter().zip(b.iter()).flat_map(|(x, y)| [x.clone(), y.clone()]).chain(b.iter().skip(a.len()).cloned()).collect::<Vec<_>>();
        let young_meta = json!({"event": "young_test", "min_age_s": 0.0, "max_positions": 2, "usd": 50.0}).to_string();
        write_run(&with, mix(&main_trades, &young_trades), mix(&main_sig, &young_sig), vec![meta, young_meta]);
        let (a, b) = (report(&plain), report(&with));
        // Every main number is the same: the main part of the report is
        // exactly the report of a run without the test.
        assert!(!a.contains("YOUNG POOL TEST GROUP"), "{a}");
        let (main_part, young_part) = b.split_once("YOUNG POOL TEST GROUP").expect("young section");
        assert_eq!(main_part, a, "main part changed:\n{b}");
        assert!(a.contains("trades 1") && a.contains("TOTAL $+2.00"), "{a}");
        // The young section: 2 trades, 1 win, +3 - 40 = -37, 1 rug, +3 without it.
        assert!(young_part.contains("young-pool rushes 3 | bought 2 | skipped by the other filters 1"), "{young_part}");
        assert!(young_part.contains("all: 2 trades | wins 50% | $-37.00 | rugs 1 | $+3.00 without rugs"), "{young_part}");
        assert!(young_part.contains("<15 min  : 1 trades | wins 100% | $+3.00 | rugs 0"), "{young_part}");
        assert!(young_part.contains("30-60 min: 1 trades | wins 0% | $-40.00 | rugs 1 | $+0.00 without rugs"), "{young_part}");
        assert!(young_part.contains("v4       : 1 trades"), "{young_part}");
        assert!(young_part.contains("v2       : 1 trades"), "{young_part}");
        assert!(young_part.contains("no sell history 1"), "{young_part}");
        let _ = fs::remove_dir_all(&base);
    }
}
