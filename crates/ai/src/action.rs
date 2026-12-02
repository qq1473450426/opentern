//! The five continuous outputs, mapped to a trade intent.

pub const ACTION_DIM: usize = 5;

/// Raw actor output (each already tanh-squashed to [-1, 1]).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Action {
    /// Negative sells, positive buys; near zero is a hold.
    pub direction: f32,
    /// -1 .. 1 maps to 0 .. 100% of equity as margin.
    pub position: f32,
    /// -1 .. 1 maps to min .. max leverage.
    pub leverage: f32,
    pub stop: f32,
    pub take_profit: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Long,
    Short,
}

impl Side {
    pub fn dir(self) -> f64 {
        match self {
            Side::Long => 1.0,
            Side::Short => -1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloseReason {
    Manual,
    Stop,
    TakeProfit,
    Liquidation,
    Reverse,
}

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionLimits {
    pub min_leverage: f32,
    pub max_leverage: f32,
    pub direction_threshold: f32,
    pub min_stop_pct: f32,
    pub max_stop_pct: f32,
    pub min_take_profit_pct: f32,
    pub max_take_profit_pct: f32,
}

impl Default for ActionLimits {
    fn default() -> Self {
        ActionLimits {
            min_leverage: 1.0,
            max_leverage: 20.0,
            direction_threshold: 0.35,
            min_stop_pct: 0.002,
            max_stop_pct: 0.05,
            min_take_profit_pct: 0.004,
            max_take_profit_pct: 0.10,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MappedAction {
    pub side: Option<Side>,
    pub margin_ratio: f32,
    pub leverage: f32,
    pub stop_pct: f32,
    pub take_profit_pct: f32,
}

impl Action {
    pub fn from_slice(v: &[f32]) -> Action {
        let get = |i: usize| v.get(i).copied().unwrap_or(0.0).clamp(-1.0, 1.0);
        Action {
            direction: get(0),
            position: get(1),
            leverage: get(2),
            stop: get(3),
            take_profit: get(4),
        }
    }

    pub fn to_vec(&self) -> Vec<f32> {
        vec![
            self.direction,
            self.position,
            self.leverage,
            self.stop,
            self.take_profit,
        ]
    }

    /// The network output to a sized, leveraged intent.
    pub fn map(&self, limits: &ActionLimits) -> MappedAction {
        let unit = |v: f32| ((v.clamp(-1.0, 1.0) + 1.0) / 2.0).clamp(0.0, 1.0);
        let side = if self.direction > limits.direction_threshold {
            Some(Side::Long)
        } else if self.direction < -limits.direction_threshold {
            Some(Side::Short)
        } else {
            None
        };
        let span = |lo: f32, hi: f32, x: f32| lo + (hi - lo) * x;
        MappedAction {
            side,
            margin_ratio: unit(self.position),
            leverage: span(limits.min_leverage, limits.max_leverage, unit(self.leverage)),
            stop_pct: span(limits.min_stop_pct, limits.max_stop_pct, unit(self.stop)),
            take_profit_pct: span(
                limits.min_take_profit_pct,
                limits.max_take_profit_pct,
                unit(self.take_profit),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_has_a_hold_band() {
        let l = ActionLimits::default();
        let hold = Action {
            direction: 0.1,
            position: 1.0,
            ..Default::default()
        }
        .map(&l);
        assert_eq!(hold.side, None);
        let long = Action {
            direction: 0.82,
            ..Default::default()
        }
        .map(&l);
        assert_eq!(long.side, Some(Side::Long));
        let short = Action {
            direction: -0.5,
            ..Default::default()
        }
        .map(&l);
        assert_eq!(short.side, Some(Side::Short));
    }

    #[test]
    fn the_continuous_outputs_stay_within_the_limits() {
        let l = ActionLimits::default();
        let a = Action {
            direction: 1.0,
            position: 0.0,
            leverage: -1.0,
            stop: 1.0,
            take_profit: -1.0,
        };
        let m = a.map(&l);
        assert!((m.margin_ratio - 0.5).abs() < 1e-6);
        assert!((m.leverage - 1.0).abs() < 1e-6);
        assert!((m.stop_pct - l.max_stop_pct).abs() < 1e-6);
        assert!((m.take_profit_pct - l.min_take_profit_pct).abs() < 1e-6);
    }
}
