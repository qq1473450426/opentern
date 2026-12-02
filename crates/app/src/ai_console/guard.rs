//! The trade gate: resource checks before the risk guard.
//!
//! Opening needs both life (HP > 0) and an opening slot (MP > 0). An existing
//! position may still be closed or stopped even when both are empty: exits are
//! always allowed (the paper account's protective exits run before this gate).

use opentern_ai::action::MappedAction;
use opentern_ai::risk::{Approved, RiskAccount, RiskGuard, RiskLimits};

use super::resource::Resources;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    NoLife,
    NoEnergy,
    Drawdown,
    Risk,
    NotANumber,
}

impl Rejection {
    pub fn text(self) -> &'static str {
        match self {
            Rejection::NoLife => "HP is empty; opening is locked",
            Rejection::NoEnergy => "MP is empty; opening is locked",
            Rejection::Drawdown => "maximum drawdown reached",
            Rejection::Risk => "the risk guard refused the size",
            Rejection::NotANumber => "the model produced NaN; opening is stopped",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateOutcome {
    pub approved: Option<Approved>,
    /// Resources are empty but a position is open: this may only close.
    pub close_only: bool,
}

#[derive(Default)]
pub struct Gate {
    pub limits: RiskLimits,
}

impl Gate {
    pub fn check(
        &self,
        resources: &Resources,
        equity: f64,
        drawdown: f32,
        position_side: Option<opentern_ai::action::Side>,
        mapped: &MappedAction,
    ) -> Result<GateOutcome, Rejection> {
        if mapped.side.is_none() {
            return Ok(GateOutcome {
                approved: None,
                close_only: false,
            });
        }
        if !mapped.margin_ratio.is_finite() || !mapped.leverage.is_finite() {
            return Err(Rejection::NotANumber);
        }
        let can_open = resources.can_open(equity);
        let has_position = position_side.is_some();
        if !can_open && !has_position {
            return Err(if resources.available_hp(equity) <= 0.0 {
                Rejection::NoLife
            } else {
                Rejection::NoEnergy
            });
        }
        if has_position && !can_open {
            // Closing or reversing with no resources: only the close part is
            // allowed, and it costs no MP.
            return Ok(GateOutcome {
                approved: None,
                close_only: true,
            });
        }
        let liquidation = position_side.map_or(1.0 / mapped.leverage.max(1.0), |_| 0.0);
        let account = RiskAccount {
            equity,
            drawdown,
            liquidation_distance_pct: if liquidation > 0.0 {
                liquidation
            } else {
                1.0 / mapped.leverage.max(1.0)
            },
        };
        match RiskGuard::approve(mapped, &self.limits, &account) {
            Ok(a) => Ok(GateOutcome {
                approved: a,
                close_only: false,
            }),
            Err(opentern_ai::risk::Reject::Drawdown) => Err(Rejection::Drawdown),
            Err(_) => Err(Rejection::Risk),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentern_ai::action::{Action, ActionLimits};
    use opentern_ai::risk::RiskLimits;

    fn resources() -> Resources {
        let mut r = Resources::new(super::super::resource::ResourceConfig::default());
        r.mp = 1.0;
        r
    }

    fn mapped() -> MappedAction {
        Action {
            direction: 0.9,
            position: -0.5,
            leverage: 0.1,
            stop: 0.1,
            take_profit: 0.1,
        }
        .map(&ActionLimits::default())
    }

    #[test]
    fn hp_and_mp_both_block_a_new_position() {
        let mut r = resources();
        r.mp = 0.0;
        let g = Gate::default();
        assert_eq!(g.check(&r, 1000.0, 0.0, None, &mapped()), Err(Rejection::NoEnergy));
        let mut r = resources();
        r.cfg.freeze_cap = 0.0;
        r.frozen_hp = 1000.0;
        assert_eq!(g.check(&r, 1000.0, 0.0, None, &mapped()), Err(Rejection::NoLife));
    }

    #[test]
    fn an_open_position_may_still_close_when_empty() {
        let mut r = resources();
        r.mp = 0.0;
        r.frozen_hp = 1000.0;
        let outcome = Gate::default()
            .check(&r, 1000.0, 0.0, Some(opentern_ai::action::Side::Long), &mapped())
            .unwrap();
        assert!(outcome.close_only);
        assert!(outcome.approved.is_none());
    }

    #[test]
    fn a_nan_action_is_refused() {
        let r = resources();
        let bad = MappedAction {
            side: Some(opentern_ai::action::Side::Long),
            margin_ratio: f32::NAN,
            leverage: 5.0,
            stop_pct: 0.01,
            take_profit_pct: 0.02,
        };
        assert_eq!(
            Gate::default().check(&r, 1000.0, 0.0, None, &bad),
            Err(Rejection::NotANumber)
        );
    }

    #[test]
    fn drawdown_blocks_a_new_position() {
        let r = resources();
        let mut g = Gate {
            limits: RiskLimits::default(),
        };
        g.limits.max_drawdown = 0.2;
        assert_eq!(g.check(&r, 1000.0, 0.5, None, &mapped()), Err(Rejection::Drawdown));
    }
}
