// ============================================================================
// exitlab.rs: "exit lab", several exit plans side by side. Measure only.
//
// Plain English:
//   For every paper buy we follow the coin's price chart from the entry and
//   play out several exit plans at the same time, on the same moves:
//     tp5  = take profit +5%, stop -5%, max 60 s   (the current plan)
//     tp8 / tp10 / tp15 / tp20 = higher take-profits, same stop and time
//     tp10_h120 / tp15_h120 = higher take-profit with 120 s to get there
//     trail = once up 5%, sell when the price falls 3% from its high
//             (stop -5%, max 120 s)
//     trail5_5 / trail8_4 / trail10_5 = wider trails (arm %, back %),
//             max 120 s (180 s for 10/5), added Dec 6
//   Each plan's result (fraction gained, from the chart) goes to
//   exit_lab.jsonl when every plan has finished. Comparing the plans on the
//   same trades shows which exit earns most, without risking anything.
//   Chart moves are not sale quotes (fees, price impact), so read the
//   DIFFERENCES between plans, not the absolute numbers.
// ============================================================================
use std::time::{Duration, Instant};

/// One exit plan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub name: &'static str,
    pub tp: f64,
    pub sl: f64,
    pub hold: Duration,
    /// Trailing stop: (arm at this gain, exit when this far below the high).
    pub trail: Option<(f64, f64)>,
}

const fn p(name: &'static str, tp: f64, hold_s: u64, trail: Option<(f64, f64)>) -> Plan {
    Plan { name, tp, sl: 0.05, hold: Duration::from_secs(hold_s), trail }
}

/// The plans every trade is played against.
pub const PLANS: [Plan; 11] = [
    p("tp5", 0.05, 60, None),
    p("tp8", 0.08, 60, None),
    p("tp10", 0.10, 60, None),
    p("tp15", 0.15, 60, None),
    p("tp20", 0.20, 60, None),
    p("tp10_h120", 0.10, 120, None),
    p("tp15_h120", 0.15, 120, None),
    p("trail", 10.0, 120, Some((0.05, 0.03))),
    // Wider trails (Dec 6: fixed +20% beat trail 5/3 on V4 in one half).
    p("trail5_5", 10.0, 120, Some((0.05, 0.05))),
    p("trail8_4", 10.0, 120, Some((0.08, 0.04))),
    p("trail10_5", 10.0, 180, Some((0.10, 0.05))),
];

/// One trade followed by every plan.
#[derive(Clone, Debug)]
pub struct Lab {
    pub pool: String,
    pub open_block: u64,
    pub venue: String,
    pub young: bool,
    pub entry_price: f64,
    pub opened: Instant,
    /// Per plan: result once finished, and the high seen so far.
    pub done: Vec<Option<f64>>,
    pub high: Vec<f64>,
}

impl Lab {
    pub fn new(pool: &str, open_block: u64, venue: &str, young: bool, entry_price: f64) -> Lab {
        Lab { pool: pool.to_string(), open_block, venue: venue.to_string(), young, entry_price, opened: Instant::now(), done: vec![None; PLANS.len()], high: vec![0.0; PLANS.len()] }
    }

    /// Feed one price seen `held` after entry. Returns true once every plan
    /// has finished.
    pub fn on_price(&mut self, price: f64, held: Duration) -> bool {
        let g = price / self.entry_price - 1.0;
        for (i, pl) in PLANS.iter().enumerate() {
            if self.done[i].is_some() {
                continue;
            }
            self.high[i] = self.high[i].max(g);
            // Stop (losses gap past it: keep the real move), trailing stop
            // or time: all sell at the current move.
            let trail_hit = pl.trail.is_some_and(|(arm, back)| self.high[i] >= arm && g <= self.high[i] - back);
            let out = if g >= pl.tp {
                Some(pl.tp)
            } else if g <= -pl.sl || trail_hit || held >= pl.hold {
                Some(g)
            } else {
                None
            };
            self.done[i] = out;
        }
        self.done.iter().all(|d| d.is_some())
    }

    /// Longest plan time: after this, unfinished plans end at the last move.
    pub fn max_hold() -> Duration {
        PLANS.iter().map(|p| p.hold).max().unwrap_or(Duration::from_secs(60))
    }

    /// Row for exit_lab.jsonl (percent per plan).
    pub fn row(&self) -> serde_json::Value {
        let mut m = serde_json::Map::new();
        for (i, pl) in PLANS.iter().enumerate() {
            m.insert(pl.name.to_string(), serde_json::json!(100.0 * self.done[i].unwrap_or(0.0)));
        }
        serde_json::json!({"pool": self.pool, "open_block": self.open_block, "venue": self.venue,
                           "group": if self.young { "young" } else { "main" }, "plans_pct": m})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: u64) -> Duration {
        Duration::from_secs(x)
    }

    #[test]
    fn plans_play_out_on_the_same_moves() {
        let mut l = Lab::new("0xp", 1, "v4", false, 1.0);
        // Up 6% at 5 s: tp5 sells at +5%, the others keep going.
        assert!(!l.on_price(1.06, s(5)));
        assert_eq!(l.done[0], Some(0.05));
        assert!(l.done[1].is_none());
        // Up 12% at 10 s: tp8 and tp10 (both holds) sell.
        l.on_price(1.12, s(10));
        assert_eq!(l.done[1], Some(0.08));
        assert_eq!(l.done[2], Some(0.10));
        assert_eq!(l.done[5], Some(0.10));
        // Back to +8% at 20 s: trail armed at +5%, high 12%, 4% off the high -> sells at +8%.
        l.on_price(1.08, s(20));
        assert!((l.done[7].unwrap() - 0.08).abs() < 1e-9);
        // 60 s: tp15 / tp20 (60 s plans) end at the move then.
        l.on_price(1.07, s(60));
        assert!((l.done[3].unwrap() - 0.07).abs() < 1e-9);
        assert!((l.done[4].unwrap() - 0.07).abs() < 1e-9);
        // Crash at 70 s: tp15_h120 stops out at the real move.
        assert!(l.on_price(0.90, s(70)));
        assert!((l.done[6].unwrap() + 0.10).abs() < 1e-9);
        assert_eq!(l.row()["plans_pct"]["tp5"], 5.0);
    }
}
