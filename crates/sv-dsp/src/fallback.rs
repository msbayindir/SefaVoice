//! Deadline guard of the isolated `Yüksek` engine (T025; ADR-005 appendix A criterion 5).
//! Owner: T008/T025.
//!
//! Pure per-block logic (no clock, no allocation): told once per 10 ms block whether the
//! worker's result was there in time, it decides whether the engine may be heard and whether
//! it is worth feeding at all.
//!
//! ```text
//!            warm-up hits in a row                 too many late blocks
//! Warming ───────────────────────────▶ Engaged ───────────────────────────▶ Cooling
//!    ▲  └──── not ready within WARM_LIMIT ─────────────────────────────────▶ │ (not fed)
//!    └───────────────────────────── cooldown over ───────────────────────────┘
//! ```
//! Hysteresis: falling needs [`BUCKET_LIMIT`] (20 late blocks in a row, or a sustained rate
//! above 1 in 11); coming back needs the cooldown (5 s, doubling to 60 s while it keeps
//! failing) and then [`RECOVER_HITS`] blocks in a row on time. While cooling the engine is not
//! fed, so an overloaded computer is not loaded further.

/// Blocks on time in a row before the engine is heard the first time (0.5 s). Also lets the
/// model's running normalisation settle, and is longer than every delay line of the stage.
pub const WARMUP_HITS: u32 = 50;
/// Blocks on time in a row before coming back after a fallback (1 s).
pub const RECOVER_HITS: u32 = 100;
/// Longest warm-up (3 s): an engine that is not steadily on time by then has failed the
/// deadline (otherwise a slow computer would stay on `Hafif` without being told).
pub const WARM_LIMIT: u32 = 300;
/// Leaky bucket: cost of a late block; every block on time takes 1 off.
pub const MISS_COST: u32 = 10;
/// Leaky bucket level at which the stage falls back. One stall of the worker of ≈ 100 ms
/// (the late blocks, then the ones after the hole) stays below it.
pub const BUCKET_LIMIT: u32 = 200;
/// First cooldown (blocks; 5 s).
pub const COOLDOWN_MIN: u32 = 500;
/// Longest cooldown (blocks; 60 s).
pub const COOLDOWN_MAX: u32 = 6_000;
/// Blocks without a fallback after which the cooldown starts from the minimum again (60 s).
pub const STABLE_BLOCKS: u32 = 6_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Warming { hits: u32, age: u32 },
    Engaged { bucket: u32, age: u32 },
    Cooling { left: u32 },
}

/// See the module docs.
#[derive(Debug, Clone)]
pub struct DeadlineGuard {
    state: State,
    cooldown: u32,
    fallen: bool,
}

impl Default for DeadlineGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl DeadlineGuard {
    /// Fresh guard: warming up, never fallen.
    pub const fn new() -> Self {
        Self {
            state: State::Warming { hits: 0, age: 0 },
            cooldown: COOLDOWN_MIN,
            fallen: false,
        }
    }

    /// The engine should be given this block.
    pub const fn feeds(&self) -> bool {
        !matches!(self.state, State::Cooling { .. })
    }

    /// The engine may be heard.
    pub const fn engaged(&self) -> bool {
        matches!(self.state, State::Engaged { .. })
    }

    /// Fell back and has not come back yet.
    pub const fn fallen(&self) -> bool {
        self.fallen
    }

    /// Accounts one block. `on_time` is ignored while cooling (the engine is not fed).
    pub fn observe(&mut self, on_time: bool) {
        self.state = match self.state {
            State::Warming { hits, age } => {
                let need = if self.fallen {
                    RECOVER_HITS
                } else {
                    WARMUP_HITS
                };
                let hits = if on_time { hits + 1 } else { 0 };
                if hits >= need {
                    self.fallen = false;
                    State::Engaged { bucket: 0, age: 0 }
                } else if age + 1 >= WARM_LIMIT {
                    self.fall()
                } else {
                    State::Warming { hits, age: age + 1 }
                }
            }
            State::Engaged { bucket, age } => {
                let bucket = if on_time {
                    bucket.saturating_sub(1)
                } else {
                    bucket + MISS_COST
                };
                if bucket >= BUCKET_LIMIT {
                    self.fall()
                } else {
                    let age = age.saturating_add(1);
                    if age == STABLE_BLOCKS {
                        self.cooldown = COOLDOWN_MIN;
                    }
                    State::Engaged { bucket, age }
                }
            }
            State::Cooling { left } => {
                if left <= 1 {
                    State::Warming { hits: 0, age: 0 }
                } else {
                    State::Cooling { left: left - 1 }
                }
            }
        };
    }

    fn fall(&mut self) -> State {
        self.fallen = true;
        let left = self.cooldown;
        self.cooldown = self.cooldown.saturating_mul(2).min(COOLDOWN_MAX);
        State::Cooling { left }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn feed(g: &mut DeadlineGuard, hit: bool, n: u32) {
        for _ in 0..n {
            g.observe(hit);
        }
    }

    fn engaged() -> DeadlineGuard {
        let mut g = DeadlineGuard::new();
        feed(&mut g, true, WARMUP_HITS);
        assert!(g.engaged());
        g
    }

    #[test]
    fn warm_up_needs_hits_in_a_row() {
        let mut g = DeadlineGuard::new();
        feed(&mut g, true, WARMUP_HITS - 1);
        assert!(!g.engaged() && !g.fallen() && g.feeds());
        g.observe(false);
        feed(&mut g, true, WARMUP_HITS - 1);
        assert!(!g.engaged());
        g.observe(true);
        assert!(g.engaged() && !g.fallen());
    }

    #[test]
    fn single_and_rare_misses_do_not_fall() {
        let mut g = engaged();
        for _ in 0..500 {
            g.observe(false);
            feed(&mut g, true, 10);
            assert!(g.engaged());
        }
        // A burst just under the limit.
        feed(&mut g, false, 19);
        assert!(g.engaged());
        g.observe(false);
        assert!(!g.engaged() && g.fallen() && !g.feeds());
    }

    #[test]
    fn sustained_high_miss_rate_falls() {
        let mut g = engaged();
        for _ in 0..200 {
            g.observe(false);
            feed(&mut g, true, 4);
        }
        assert!(g.fallen());
    }

    #[test]
    fn recovery_waits_for_cooldown_then_for_steady_hits_and_backs_off() {
        let mut g = engaged();
        feed(&mut g, false, 20);
        feed(&mut g, true, COOLDOWN_MIN - 1);
        assert!(!g.feeds(), "still cooling");
        g.observe(true);
        assert!(g.feeds() && g.fallen() && !g.engaged());
        feed(&mut g, true, RECOVER_HITS - 1);
        assert!(!g.engaged() && g.fallen());
        g.observe(true);
        assert!(g.engaged() && !g.fallen());
        // Falls again soon: twice the cooldown, bounded.
        for want in [1_000, 2_000, 4_000, 6_000, 6_000] {
            feed(&mut g, false, 20);
            assert_eq!(g.state, State::Cooling { left: want });
            feed(&mut g, true, want + RECOVER_HITS);
            assert!(g.engaged());
        }
        // Stable for a minute: starts from the minimum again.
        feed(&mut g, true, STABLE_BLOCKS);
        feed(&mut g, false, 20);
        assert_eq!(g.state, State::Cooling { left: COOLDOWN_MIN });
    }

    #[test]
    fn never_on_time_is_reported_as_a_fallback() {
        let mut g = DeadlineGuard::new();
        feed(&mut g, false, WARM_LIMIT - 1);
        assert!(!g.fallen());
        g.observe(false);
        assert!(g.fallen() && !g.feeds());
    }
}
