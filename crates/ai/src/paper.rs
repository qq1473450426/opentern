//! An independent paper account: $100, fees, slippage, funding, leverage,
//! margin and protective exits. It never shares state with the app's Paper
//! trading panel.

use serde::{Deserialize, Serialize};

use crate::action::{CloseReason, Side};
use crate::risk::Approved;
use crate::state::AccountView;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaperConfig {
    pub initial_balance: f64,
    pub fee_rate: f64,
    pub slippage: f64,
    pub funding_rate: f64,
    pub maintenance_margin: f64,
}

impl Default for PaperConfig {
    fn default() -> Self {
        PaperConfig {
            initial_balance: 100.0,
            fee_rate: 0.0005,
            slippage: 0.0002,
            funding_rate: 0.0001,
            maintenance_margin: 0.005,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Position {
    pub side: Side,
    pub qty: f64,
    pub entry: f64,
    pub leverage: f64,
    pub margin: f64,
    pub stop: f64,
    pub take_profit: f64,
    pub opened_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trade {
    pub side: Side,
    pub qty: f64,
    pub entry: f64,
    pub exit: f64,
    pub pnl: f64,
    pub fees: f64,
    pub reason: CloseReason,
    pub opened_at: i64,
    pub closed_at: i64,
}

pub struct PaperAccount {
    pub cfg: PaperConfig,
    pub balance: f64,
    pub realized: f64,
    pub fees_paid: f64,
    pub funding_paid: f64,
    pub position: Option<Position>,
    pub peak: f64,
    pub drawdown: f32,
    pub trades: Vec<Trade>,
    pub wins: u32,
    pub losses: u32,
    pub consecutive_losses: u32,
    pub last_result: f32,
}

impl PaperAccount {
    pub fn new(cfg: PaperConfig) -> PaperAccount {
        PaperAccount {
            balance: cfg.initial_balance,
            realized: 0.0,
            fees_paid: 0.0,
            funding_paid: 0.0,
            position: None,
            peak: cfg.initial_balance,
            drawdown: 0.0,
            trades: Vec::new(),
            wins: 0,
            losses: 0,
            consecutive_losses: 0,
            last_result: 0.0,
            cfg,
        }
    }

    pub fn equity(&self, price: f64) -> f64 {
        self.balance + self.unrealized(price)
    }

    pub fn unrealized(&self, price: f64) -> f64 {
        self.position
            .as_ref()
            .map_or(0.0, |p| p.side.dir() * (price - p.entry) * p.qty)
    }

    pub fn liquidation_price(&self) -> Option<f64> {
        let p = self.position.as_ref()?;
        let buffer = 1.0 / p.leverage - self.cfg.maintenance_margin;
        Some(match p.side {
            Side::Long => p.entry * (1.0 - buffer).max(0.0),
            Side::Short => p.entry * (1.0 + buffer),
        })
    }

    /// Update the peak/drawdown and the unrealized mark at a closed bar.
    pub fn mark(&mut self, price: f64) {
        let eq = self.equity(price);
        if eq > self.peak {
            self.peak = eq;
        }
        self.drawdown = (((self.peak - eq) / self.peak.max(1e-9)).clamp(0.0, 1.0)) as f32;
    }

    /// Protective exits for a bar's high/low before the next decision. Stops
    /// and take-profits fill at their price (with slippage); a gap through the
    /// liquidation price closes at the liquidation price.
    pub fn protective_exit(&mut self, high: f64, low: f64, ts: i64) -> Option<CloseReason> {
        let p = self.position.as_ref()?;
        let liq = self.liquidation_price()?;
        let (side, stop, tp) = (p.side, p.stop, p.take_profit);
        let hit = match side {
            Side::Long => {
                if low <= liq {
                    Some((liq, CloseReason::Liquidation))
                } else if low <= stop {
                    Some((stop, CloseReason::Stop))
                } else if high >= tp {
                    Some((tp, CloseReason::TakeProfit))
                } else {
                    None
                }
            }
            Side::Short => {
                if high >= liq {
                    Some((liq, CloseReason::Liquidation))
                } else if high >= stop {
                    Some((stop, CloseReason::Stop))
                } else if low <= tp {
                    Some((tp, CloseReason::TakeProfit))
                } else {
                    None
                }
            }
        };
        if let Some((fill, why)) = hit {
            self.close(fill, ts, why);
            Some(why)
        } else {
            None
        }
    }

    /// Run an approved intent at the current price. No intent (or an
    /// opposite one) closes before opening. True when the position changed.
    pub fn apply(&mut self, intent: Option<Approved>, price: f64, ts: i64) -> bool {
        let Some(want) = intent else {
            if self.position.is_some() {
                self.close(price, ts, CloseReason::Manual);
                return true;
            }
            return false;
        };
        let mut changed = false;
        if let Some(p) = &self.position {
            if p.side == want.side {
                return false;
            }
            self.close(price, ts, CloseReason::Reverse);
            changed = true;
        }
        self.open(want, price, ts);
        changed || self.position.is_some()
    }

    fn open(&mut self, a: Approved, price: f64, ts: i64) {
        if price <= 0.0 {
            return;
        }
        let margin = (self.balance * a.margin_ratio as f64).min(self.balance);
        if margin <= 1.0 {
            return;
        }
        let entry = match a.side {
            Side::Long => price * (1.0 + self.cfg.slippage),
            Side::Short => price * (1.0 - self.cfg.slippage),
        };
        let qty = margin * a.leverage as f64 / entry;
        let fee = qty * entry * self.cfg.fee_rate;
        self.balance -= fee;
        self.fees_paid += fee;
        let stop = match a.side {
            Side::Long => entry * (1.0 - a.stop_pct as f64),
            Side::Short => entry * (1.0 + a.stop_pct as f64),
        };
        let tp = match a.side {
            Side::Long => entry * (1.0 + a.take_profit_pct as f64),
            Side::Short => entry * (1.0 - a.take_profit_pct as f64),
        };
        self.position = Some(Position {
            side: a.side,
            qty,
            entry,
            leverage: a.leverage as f64,
            margin,
            stop,
            take_profit: tp,
            opened_at: ts,
        });
    }

    pub fn close(&mut self, price: f64, ts: i64, reason: CloseReason) {
        let Some(p) = self.position.take() else {
            return;
        };
        let exit = match p.side {
            Side::Long => price * (1.0 - self.cfg.slippage),
            Side::Short => price * (1.0 + self.cfg.slippage),
        };
        let pnl = p.side.dir() * (exit - p.entry) * p.qty;
        let fee = p.qty * exit * self.cfg.fee_rate;
        self.balance += pnl - fee;
        self.realized += pnl;
        self.fees_paid += fee;
        if pnl > 0.0 {
            self.wins += 1;
            self.consecutive_losses = 0;
            self.last_result = 1.0;
        } else {
            self.losses += 1;
            self.consecutive_losses += 1;
            self.last_result = -1.0;
        }
        self.trades.push(Trade {
            side: p.side,
            qty: p.qty,
            entry: p.entry,
            exit,
            pnl,
            fees: fee,
            reason,
            opened_at: p.opened_at,
            closed_at: ts,
        });
    }

    /// One funding payment for the position (charged to longs, paid to shorts).
    pub fn accrue_funding(&mut self, price: f64) {
        let Some(p) = &self.position else {
            return;
        };
        let cash = p.qty * price * self.cfg.funding_rate * p.side.dir();
        self.balance -= cash;
        self.funding_paid += cash;
    }

    pub fn account_view(&self, price: f64) -> AccountView {
        let pos = self.position.as_ref();
        let eq = self.equity(price);
        AccountView {
            balance: self.balance as f32,
            equity: eq as f32,
            initial: self.cfg.initial_balance as f32,
            unrealized: self.unrealized(price) as f32,
            realized: self.realized as f32,
            drawdown: self.drawdown,
            position_dir: pos.map_or(0.0, |p| p.side.dir() as f32),
            position_notional: pos.map_or(0.0, |p| (p.qty * price) as f32),
            margin_used: pos.map_or(0.0, |p| p.margin as f32),
            leverage: pos.map_or(0.0, |p| p.leverage as f32),
            entry: pos.map_or(0.0, |p| p.entry as f32),
            price: price as f32,
            liquidation: self.liquidation_price().unwrap_or(0.0) as f32,
            consecutive_losses: self.consecutive_losses,
            available_hp: 0.0,
            initial_hp: 0.0,
            mp: 0.0,
            mp_max: 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::risk::Approved;

    fn approved(side: Side) -> Approved {
        Approved {
            side,
            margin_ratio: 0.1,
            leverage: 5.0,
            stop_pct: 0.01,
            take_profit_pct: 0.02,
        }
    }

    #[test]
    fn a_long_profits_and_pays_its_costs() {
        let mut a = PaperAccount::new(PaperConfig::default());
        a.apply(Some(approved(Side::Long)), 100.0, 1);
        let eq_after_open = a.equity(100.0);
        assert!(eq_after_open < 100.0, "the opening fee is paid");
        a.apply(None, 105.0, 2);
        assert!(a.balance > 100.0);
        assert_eq!(a.trades.len(), 1);
        assert!(a.trades[0].pnl > 0.0);
        assert!(a.fees_paid > 0.0);
    }

    #[test]
    fn a_short_profits_when_price_falls() {
        let mut a = PaperAccount::new(PaperConfig::default());
        a.apply(Some(approved(Side::Short)), 100.0, 1);
        a.apply(None, 95.0, 2);
        assert!(a.realized > 0.0);
    }

    #[test]
    fn a_stop_closes_the_position() {
        let mut a = PaperAccount::new(PaperConfig::default());
        a.apply(Some(approved(Side::Long)), 100.0, 1);
        let why = a.protective_exit(101.0, 98.0, 2);
        assert_eq!(why, Some(CloseReason::Stop));
        assert!(a.position.is_none());
        assert!(a.balance < 100.0);
    }

    #[test]
    fn a_take_profit_closes_in_profit() {
        let mut a = PaperAccount::new(PaperConfig::default());
        a.apply(Some(approved(Side::Long)), 100.0, 1);
        assert_eq!(a.protective_exit(120.0, 99.5, 2), Some(CloseReason::TakeProfit));
        assert!(a.realized > 0.0);
    }

    #[test]
    fn a_gap_through_liquidation_is_a_liquidation() {
        let mut a = PaperAccount::new(PaperConfig::default());
        a.apply(Some(approved(Side::Long)), 100.0, 1);
        let liq = a.liquidation_price().unwrap();
        assert_eq!(a.protective_exit(liq, liq * 0.5, 2), Some(CloseReason::Liquidation));
        assert!(a.balance < 100.0);
    }

    #[test]
    fn the_view_carries_the_position_and_drawdown() {
        let mut a = PaperAccount::new(PaperConfig::default());
        a.apply(Some(approved(Side::Short)), 100.0, 1);
        a.mark(110.0);
        let v = a.account_view(110.0);
        assert_eq!(v.position_dir, -1.0);
        assert!(v.drawdown > 0.0);
        assert!(v.equity < v.initial);
    }
}
