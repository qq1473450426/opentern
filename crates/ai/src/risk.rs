//! The hard risk guard: it never asks the network, it only bounds what it may do.

use serde::{Deserialize, Serialize};

use crate::action::{ActionLimits, CloseReason, MappedAction, Side};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RiskLimits {
    pub action: ActionLimits,
    pub max_margin_ratio: f32,
    pub max_drawdown: f32,
    /// Fraction of equity a stop-out may cost.
    pub max_risk_per_trade: f32,
    /// The stop must sit inside the liquidation price by this much (fraction).
    pub liquidation_buffer: f32,
    pub max_leverage: f32,
}

impl Default for RiskLimits {
    fn default() -> Self {
        RiskLimits {
            action: ActionLimits::default(),
            max_margin_ratio: 0.5,
            max_drawdown: 0.30,
            max_risk_per_trade: 0.02,
            liquidation_buffer: 0.1,
            max_leverage: 20.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RiskAccount {
    pub equity: f64,
    pub drawdown: f32,
    pub liquidation_distance_pct: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    Drawdown,
    NoEquity,
    TooRisky,
    StopPastLiquidation,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Approved {
    pub side: Side,
    pub margin_ratio: f32,
    pub leverage: f32,
    pub stop_pct: f32,
    pub take_profit_pct: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RiskGuard;

impl RiskGuard {
    /// Clamps a mapped action, or refuses it. A Hold is a valid answer.
    pub fn approve(
        mapped: &MappedAction,
        limits: &RiskLimits,
        account: &RiskAccount,
    ) -> Result<Option<Approved>, Reject> {
        let Some(side) = mapped.side else {
            return Ok(None);
        };
        if account.equity <= 1.0 {
            return Err(Reject::NoEquity);
        }
        if account.drawdown > limits.max_drawdown {
            return Err(Reject::Drawdown);
        }
        let leverage = mapped.leverage.clamp(
            limits.action.min_leverage,
            limits.action.max_leverage.min(limits.max_leverage),
        );
        let mut margin = mapped.margin_ratio.clamp(0.0, limits.max_margin_ratio);
        // Cost if the stop is hit: margin * leverage * stop.
        let risk_per_unit = leverage * mapped.stop_pct;
        if risk_per_unit > 1e-9 && margin * risk_per_unit > limits.max_risk_per_trade {
            margin = limits.max_risk_per_trade / risk_per_unit;
        }
        if margin <= 0.0 || !margin.is_finite() {
            return Err(Reject::TooRisky);
        }
        // The stop has to fill before the liquidation distance.
        let liq = if account.liquidation_distance_pct > 1e-6 {
            account.liquidation_distance_pct
        } else {
            1.0 / leverage
        };
        if mapped.stop_pct >= liq * (1.0 - limits.liquidation_buffer) {
            return Err(Reject::StopPastLiquidation);
        }
        Ok(Some(Approved {
            side,
            margin_ratio: margin,
            leverage,
            stop_pct: mapped
                .stop_pct
                .clamp(limits.action.min_stop_pct, limits.action.max_stop_pct),
            take_profit_pct: mapped
                .take_profit_pct
                .clamp(limits.action.min_take_profit_pct, limits.action.max_take_profit_pct),
        }))
    }
}

impl From<CloseReason> for &'static str {
    fn from(r: CloseReason) -> &'static str {
        match r {
            CloseReason::Manual => "manual",
            CloseReason::Stop => "stop",
            CloseReason::TakeProfit => "take profit",
            CloseReason::Liquidation => "liquidation",
            CloseReason::Reverse => "reverse",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::Action;

    fn mapped(action: Action) -> MappedAction {
        action.map(&ActionLimits::default())
    }

    #[test]
    fn leverage_and_margin_are_clamped() {
        let risk = RiskLimits::default();
        let account = RiskAccount {
            equity: 100.0,
            drawdown: 0.0,
            liquidation_distance_pct: 0.05,
        };
        let a = Action {
            direction: 1.0,
            position: 1.0,
            leverage: 1.0,
            stop: -1.0,
            take_profit: 0.0,
        };
        let ok = RiskGuard::approve(&mapped(a), &risk, &account).unwrap().unwrap();
        assert!(ok.leverage <= risk.action.max_leverage);
        assert!(ok.margin_ratio <= risk.max_margin_ratio);
    }

    #[test]
    fn drawdown_refuses_new_risk() {
        let risk = RiskLimits::default();
        let account = RiskAccount {
            equity: 100.0,
            drawdown: 0.9,
            liquidation_distance_pct: 0.1,
        };
        let a = Action {
            direction: 1.0,
            ..Default::default()
        };
        assert_eq!(RiskGuard::approve(&mapped(a), &risk, &account), Err(Reject::Drawdown));
    }

    #[test]
    fn a_stop_inside_liquidation_is_refused() {
        let risk = RiskLimits {
            liquidation_buffer: 0.0,
            ..Default::default()
        };
        let account = RiskAccount {
            equity: 100.0,
            drawdown: 0.0,
            liquidation_distance_pct: 0.01,
        };
        let a = Action {
            direction: 1.0,
            stop: 1.0,
            ..Default::default()
        };
        assert_eq!(
            RiskGuard::approve(&mapped(a), &risk, &account),
            Err(Reject::StopPastLiquidation)
        );
    }
}
