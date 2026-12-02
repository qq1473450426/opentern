//! HP/MP: the two resources the AI trader works with.
//!
//! HP is the part of the account equity that is not frozen for an exchange;
//! MP is the number of opening slots left. Both are separate ledgers: a loss
//! lowers HP (the equity), never MP, and an opening lowers MP only once it
//! fills. Freezing HP for MP does not move money: it only locks a budget.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResourceConfig {
    /// The account's starting life, in USDT.
    pub initial_hp: f64,
    /// HP that may be frozen in exchanges, in USDT.
    pub freeze_cap: f64,
    /// HP needed per MP when exchanging (10 means 10 HP = 1 MP).
    pub exchange_ratio: f64,
    /// The most MP the bar can hold.
    pub mp_max: f64,
    /// MP one filled opening costs.
    pub mp_cost: f64,
    /// HP that must stay available after freezing more.
    pub hp_min_reserve: f64,
    /// Exchange on its own when MP falls below this (0 = never).
    pub auto_exchange_below: f64,
}

impl Default for ResourceConfig {
    fn default() -> Self {
        ResourceConfig {
            initial_hp: 1000.0,
            freeze_cap: 500.0,
            exchange_ratio: 10.0,
            mp_max: 100.0,
            mp_cost: 1.0,
            hp_min_reserve: 50.0,
            auto_exchange_below: 20.0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exchange {
    pub hp_frozen: f64,
    pub mp_gained: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExchangeError {
    NotPositive,
    OverCap,
    NotEnoughHp,
    BelowReserve,
    MpFull,
}

/// The console's resource ledger. The account itself lives in the paper
/// account; this only remembers what is frozen and how many openings are left.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Resources {
    pub cfg: ResourceConfig,
    pub frozen_hp: f64,
    pub mp: f64,
}

impl Resources {
    pub fn new(cfg: ResourceConfig) -> Resources {
        let mp = cfg.mp_max;
        Resources {
            cfg,
            frozen_hp: 0.0,
            mp,
        }
    }

    pub fn available_hp(&self, equity: f64) -> f64 {
        (equity - self.frozen_hp).max(0.0)
    }

    /// Can an opening be considered at all? HP and MP must both be above zero.
    pub fn can_open(&self, equity: f64) -> bool {
        self.available_hp(equity) > 0.0 && self.mp >= self.cfg.mp_cost
    }

    /// Spend the opening slot. Call only after the order filled.
    pub fn consume_open(&mut self) -> bool {
        if self.mp + 1e-9 < self.cfg.mp_cost {
            return false;
        }
        self.mp = (self.mp - self.cfg.mp_cost).max(0.0);
        true
    }

    /// Freeze HP for MP at the configured ratio, after every limit check.
    pub fn exchange(&mut self, hp: f64, equity: f64) -> Result<Exchange, ExchangeError> {
        if hp <= 0.0 || !hp.is_finite() {
            return Err(ExchangeError::NotPositive);
        }
        if self.cfg.freeze_cap > 0.0 && self.frozen_hp + hp > self.cfg.freeze_cap + 1e-9 {
            return Err(ExchangeError::OverCap);
        }
        if hp > self.available_hp(equity) + 1e-9 {
            return Err(ExchangeError::NotEnoughHp);
        }
        if self.available_hp(equity) - hp + 1e-9 < self.cfg.hp_min_reserve {
            return Err(ExchangeError::BelowReserve);
        }
        let gained = (hp / self.cfg.exchange_ratio.max(1e-9)).floor();
        if self.mp + gained > self.cfg.mp_max + 1e-9 {
            return Err(ExchangeError::MpFull);
        }
        self.frozen_hp += hp;
        self.mp += gained;
        Ok(Exchange {
            hp_frozen: hp,
            mp_gained: gained,
        })
    }

    /// The HP needed for one more MP at the current ratio (for the UI preview).
    pub fn mp_price(&self) -> f64 {
        self.cfg.exchange_ratio.max(1e-9)
    }

    pub fn reset(&mut self) {
        self.frozen_hp = 0.0;
        self.mp = self.cfg.mp_max;
    }

    /// The exchange the automatic mode would make, if any. It only checks:
    /// the caller performs the exchange, so one ledger never changes twice.
    pub fn auto_exchange_amount(&self, equity: f64) -> Option<f64> {
        let target = self.cfg.auto_exchange_below;
        if target <= 0.0 || self.mp >= target {
            return None;
        }
        let need = (self.cfg.mp_max - self.mp).max(0.0).ceil();
        let hp = (need * self.cfg.exchange_ratio)
            .min((self.cfg.freeze_cap - self.frozen_hp).max(0.0))
            .min((self.available_hp(equity) - self.cfg.hp_min_reserve).max(0.0));
        let gained = (hp / self.cfg.exchange_ratio.max(1e-9)).floor();
        if hp > 0.0 && gained > 0.0 && self.mp + gained <= self.cfg.mp_max + 1e-9 {
            Some(hp)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resources() -> Resources {
        Resources::new(ResourceConfig {
            initial_hp: 1000.0,
            freeze_cap: 500.0,
            ..Default::default()
        })
    }

    #[test]
    fn hp_is_equity_minus_frozen_and_mp_is_separate() {
        let mut r = resources();
        r.mp = 50.0;
        assert_eq!(r.available_hp(1000.0), 1000.0);
        let e = r.exchange(200.0, 1000.0).unwrap();
        assert_eq!(e.mp_gained, 20.0);
        assert_eq!(r.frozen_hp, 200.0);
        assert_eq!(r.available_hp(1000.0), 800.0);
        // A loss changes HP (through equity), not MP.
        assert_eq!(r.available_hp(900.0), 700.0);
        assert_eq!(r.mp, 70.0);
    }

    #[test]
    fn opening_spends_one_mp_only_when_it_fills() {
        let mut r = resources();
        assert!(r.consume_open());
        assert_eq!(r.mp, 99.0);
        r.mp = 0.0;
        assert!(!r.can_open(1000.0));
        assert!(!r.consume_open());
    }

    #[test]
    fn exchanges_refuse_bad_budgets() {
        let mut r = resources();
        r.mp = 0.0;
        assert_eq!(r.exchange(0.0, 1000.0), Err(ExchangeError::NotPositive));
        assert_eq!(r.exchange(600.0, 1000.0), Err(ExchangeError::OverCap));
        assert_eq!(r.exchange(1000.0, 500.0), Err(ExchangeError::OverCap));
        // Everything but 40 would leave less than the 50 reserve.
        r.cfg.freeze_cap = 1000.0;
        assert_eq!(r.exchange(960.0, 1000.0), Err(ExchangeError::BelowReserve));
        // The cap is 500, so freezing more than 500 must fail even if equity is huge.
        r.cfg.freeze_cap = 500.0;
        assert_eq!(r.exchange(501.0, 10_000.0), Err(ExchangeError::OverCap));
        // More HP than the account holds cannot be frozen even under the cap.
        r.cfg.freeze_cap = 10_000.0;
        assert_eq!(r.exchange(500.0, 300.0), Err(ExchangeError::NotEnoughHp));
    }

    #[test]
    fn mp_cannot_go_past_its_max() {
        let mut r = Resources::new(ResourceConfig {
            mp_max: 2.0,
            exchange_ratio: 1.0,
            ..Default::default()
        });
        r.mp = 0.0;
        assert_eq!(r.exchange(5.0, 1000.0), Err(ExchangeError::MpFull));
        let e = r.exchange(2.0, 1000.0).unwrap();
        assert_eq!(e.mp_gained, 2.0);
        assert_eq!(r.mp, 2.0);
    }

    #[test]
    fn hp_exhausted_blocks_open_not_close() {
        let mut r = resources();
        r.frozen_hp = 1000.0;
        assert!(!r.can_open(1000.0), "all equity frozen: no opening");
        // The close permission is not a resource method: the console lets a
        // protective exit run even when can_open is false.
        assert!(r.available_hp(1000.0) <= 0.0);
    }
}
