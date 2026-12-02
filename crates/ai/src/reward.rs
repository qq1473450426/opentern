//! The reward: log equity change minus drawdown, cost, churn and liquidation
//! penalties, so the scale does not depend on the account's size.

#[derive(Clone, Debug)]
pub struct RewardConfig {
    pub scale: f32,
    pub drawdown_penalty: f32,
    pub cost_penalty: f32,
    pub trade_penalty: f32,
    pub liquidation_penalty: f32,
}

impl Default for RewardConfig {
    fn default() -> Self {
        RewardConfig {
            scale: 100.0,
            drawdown_penalty: 0.5,
            cost_penalty: 20.0,
            trade_penalty: 0.01,
            liquidation_penalty: 10.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StepOutcome {
    pub traded: bool,
    pub liquidated: bool,
    pub costs: f64,
}

/// Reward for one decision interval. prev_equity/equity are before/after the
/// step, drawdown is the account's current drawdown (0..1).
pub fn reward(prev_equity: f64, equity: f64, drawdown: f32, outcome: StepOutcome, cfg: &RewardConfig) -> f32 {
    let ratio = (equity.max(1e-6) / prev_equity.max(1e-6)) as f32;
    let mut r = ratio.ln() * cfg.scale;
    r -= cfg.drawdown_penalty * drawdown.clamp(0.0, 1.0);
    r -= cfg.cost_penalty * (outcome.costs / equity.max(1e-6)) as f32;
    if outcome.traded {
        r -= cfg.trade_penalty;
    }
    if outcome.liquidated {
        r -= cfg.liquidation_penalty;
    }
    r.clamp(-20.0, 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profit_is_positive_and_costs_reduce_it() {
        let cfg = RewardConfig::default();
        let up = reward(100.0, 101.0, 0.0, StepOutcome::default(), &cfg);
        let down = reward(100.0, 99.0, 0.0, StepOutcome::default(), &cfg);
        assert!(up > 0.0 && down < 0.0);
        let taxed = reward(
            100.0,
            101.0,
            0.0,
            StepOutcome {
                traded: true,
                liquidated: false,
                costs: 0.5,
            },
            &cfg,
        );
        assert!(taxed < up);
    }

    #[test]
    fn liquidation_is_heavily_penalised() {
        let cfg = RewardConfig::default();
        let r = reward(
            100.0,
            90.0,
            0.5,
            StepOutcome {
                traded: true,
                liquidated: true,
                costs: 0.2,
            },
            &cfg,
        );
        assert!(r < -5.0);
    }
}
