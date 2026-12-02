//! The fixed-size state vector: market, indicator, account and behaviour
//! groups, so the network shape never changes when charts or indicators do.

use crate::snapshot::ChartSnapshot;

pub const MAX_CHARTS: usize = 8;
pub const MARKET_FEATURES: usize = 12;
pub const INDICATOR_FEATURES: usize = 16;
pub const ACCOUNT_FEATURES: usize = 14;
pub const BEHAVIOR_FEATURES: usize = 10;
pub const STATE_DIM: usize = MAX_CHARTS * (MARKET_FEATURES + INDICATOR_FEATURES) + ACCOUNT_FEATURES + BEHAVIOR_FEATURES;

/// The part of the account the policy must know about.
#[derive(Clone, Debug, Default)]
pub struct AccountView {
    pub balance: f32,
    pub equity: f32,
    pub initial: f32,
    pub unrealized: f32,
    pub realized: f32,
    pub drawdown: f32,
    /// -1 short, 0 flat, 1 long.
    pub position_dir: f32,
    pub position_notional: f32,
    pub margin_used: f32,
    pub leverage: f32,
    pub entry: f32,
    pub price: f32,
    pub liquidation: f32,
    pub consecutive_losses: u32,
    /// The console's trading life: equity in USDT not frozen for an exchange.
    pub available_hp: f32,
    pub initial_hp: f32,
    /// Remaining opening slots (MP) and their cap.
    pub mp: f32,
    pub mp_max: f32,
}

#[derive(Clone, Debug, Default)]
pub struct BehaviorView {
    pub previous_direction: f32,
    pub previous_position: f32,
    pub previous_leverage: f32,
    pub previous_stop: f32,
    pub previous_take_profit: f32,
    pub last_trade_result: f32,
    pub holding_bars: f32,
    /// Trades in the last 100 decisions, as a fraction.
    pub trade_frequency: f32,
    pub last_stop_distance: f32,
    pub last_take_profit_distance: f32,
}

fn ret(bars: &[[f32; 5]], back: usize) -> f32 {
    let n = bars.len();
    if n <= back {
        return 0.0;
    }
    let a = bars[n - 1 - back][3];
    let b = bars[n - 1][3];
    if !a.is_finite() || !b.is_finite() || a.abs() < 1e-12 {
        0.0
    } else {
        (b / a - 1.0).clamp(-1.0, 1.0)
    }
}

/// Twelve scale-stable features from the recent bars (zero when there are none).
pub fn market_features(bars: &[[f32; 5]]) -> [f32; MARKET_FEATURES] {
    let mut f = [0.0f32; MARKET_FEATURES];
    let n = bars.len();
    if n == 0 {
        return f;
    }
    let last = bars[n - 1];
    let (o, h, l, c, v) = (last[0], last[1], last[2], last[3], last[4]);
    let eps = 1e-9;
    f[0] = ret(bars, 1);
    f[1] = ret(bars, 3);
    f[2] = ret(bars, 5);
    f[3] = ret(bars, 10);
    f[4] = ((h - l) / c.max(eps)).clamp(0.0, 1.0);
    f[5] = ((c - o) / c.max(eps)).clamp(-1.0, 1.0);
    f[6] = ((h - c.max(o)) / c.max(eps)).clamp(0.0, 1.0);
    f[7] = ((c.min(o) - l) / c.max(eps)).clamp(0.0, 1.0);
    let look = n.min(20);
    let vols: f32 = (n - look..n).map(|i| bars[i][4]).sum::<f32>() / look as f32;
    f[8] = if vols > eps {
        (v / vols - 1.0).clamp(-1.0, 3.0)
    } else {
        0.0
    };
    // ATR(14) as a fraction of the close.
    let mut tr = 0.0;
    let m = n.min(15);
    for i in 1..m {
        let b = bars[n - 1 - i];
        let pc = bars[n - i].get(3).copied().unwrap_or(b[3]);
        tr += (b[1] - b[2]).max((b[1] - pc).abs()).max((b[2] - pc).abs());
    }
    f[9] = if m > 1 { (tr / (m - 1) as f32) / c.max(eps) } else { 0.0 };
    let h20 = (n.saturating_sub(20)..n)
        .map(|i| bars[i][1])
        .fold(f32::NEG_INFINITY, f32::max);
    let l20 = (n.saturating_sub(20)..n)
        .map(|i| bars[i][2])
        .fold(f32::INFINITY, f32::min);
    f[10] = ((h20 - c) / c.max(eps)).clamp(0.0, 1.0);
    f[11] = if h20 > l20 {
        ((c - l20) / (h20 - l20)).clamp(0.0, 1.0) * 2.0 - 1.0
    } else {
        0.0
    };
    f
}

/// Sixteen indicator features: the z-score of each plot's latest value against
/// its own recent history, so RSI and an EMA are on the same scale.
pub fn indicator_features(snap: &ChartSnapshot) -> [f32; INDICATOR_FEATURES] {
    let mut f = [0.0f32; INDICATOR_FEATURES];
    let mut at = 0;
    for ind in &snap.indicators {
        for plot in &ind.plots {
            if at >= INDICATOR_FEATURES {
                return f;
            }
            let vals: Vec<f32> = plot.values.iter().copied().filter(|v| v.is_finite()).collect();
            let Some(&last) = vals.last() else {
                at += 1;
                continue;
            };
            let n = vals.len() as f32;
            let mean = vals.iter().sum::<f32>() / n;
            let var = vals.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / n;
            let std = var.sqrt();
            f[at] = if std > 1e-9 {
                ((last - mean) / std).clamp(-3.0, 3.0)
            } else {
                0.0
            };
            at += 1;
        }
    }
    f
}

fn safe(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

pub struct StateBuilder;

impl StateBuilder {
    /// Fills exactly STATE_DIM numbers. Charts beyond the first MAX_CHARTS and
    /// plots beyond the fixed slots are dropped; missing slots are zero.
    pub fn build(snapshots: &[ChartSnapshot], account: &AccountView, behavior: &BehaviorView) -> Vec<f32> {
        let mut out = Vec::with_capacity(STATE_DIM);
        for chart in 0..MAX_CHARTS {
            match snapshots.get(chart) {
                Some(s) => {
                    out.extend(market_features(&s.bars).iter().map(|v| safe(*v)));
                    out.extend(indicator_features(s).iter().map(|v| safe(*v)));
                }
                None => out.extend(std::iter::repeat_n(0.0, MARKET_FEATURES + INDICATOR_FEATURES)),
            }
        }
        let eq = account.equity.max(1e-6);
        let init = account.initial.max(1e-6);
        out.push((account.equity / init).clamp(0.0, 10.0) - 1.0);
        out.push((account.balance / init).clamp(0.0, 10.0) - 1.0);
        out.push((account.unrealized / eq).clamp(-2.0, 2.0));
        out.push((account.realized / init).clamp(-2.0, 2.0));
        out.push(account.drawdown.clamp(0.0, 1.0));
        out.push(account.position_dir.clamp(-1.0, 1.0));
        out.push((account.position_notional / eq).clamp(0.0, 5.0));
        out.push((account.margin_used / eq).clamp(0.0, 1.0));
        out.push((account.leverage / 20.0).clamp(0.0, 1.0));
        if account.entry.abs() > 1e-9 {
            out.push(((account.price - account.entry) / account.entry).clamp(-1.0, 1.0));
        } else {
            out.push(0.0);
        }
        out.push(if account.liquidation > 1e-9 {
            ((account.price - account.liquidation) / account.price).clamp(-1.0, 1.0)
        } else {
            0.0
        });
        out.push((account.consecutive_losses.min(20) as f32 / 20.0).clamp(0.0, 1.0));
        out.push((account.available_hp / init).clamp(0.0, 2.0));
        out.push(if account.mp_max > 1e-6 {
            (account.mp / account.mp_max).clamp(0.0, 1.0)
        } else {
            0.0
        });
        for v in [
            behavior.previous_direction,
            behavior.previous_position,
            behavior.previous_leverage,
            behavior.previous_stop,
            behavior.previous_take_profit,
            behavior.last_trade_result,
            (behavior.holding_bars / 100.0).clamp(0.0, 1.0),
            behavior.trade_frequency.clamp(0.0, 1.0),
            behavior.last_stop_distance.clamp(0.0, 1.0),
            behavior.last_take_profit_distance.clamp(0.0, 1.0),
        ] {
            out.push(safe(v));
        }
        debug_assert_eq!(out.len(), STATE_DIM);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> ChartSnapshot {
        let mut bars = Vec::new();
        for i in 0..30 {
            let c = 100.0 + i as f32;
            bars.push([c - 0.5, c + 1.0, c - 1.0, c, 10.0 + i as f32]);
        }
        ChartSnapshot {
            bars,
            ..Default::default()
        }
    }

    #[test]
    fn the_state_has_a_fixed_finite_shape() {
        let s = StateBuilder::build(&[snap()], &AccountView::default(), &BehaviorView::default());
        assert_eq!(s.len(), STATE_DIM);
        assert!(s.iter().all(|v| v.is_finite() && v.abs() <= 10.0));
        // No charts: still the same shape, all market/indicator slots zero.
        let empty = StateBuilder::build(&[], &AccountView::default(), &BehaviorView::default());
        assert_eq!(empty.len(), STATE_DIM);
        assert!(
            empty[..MAX_CHARTS * (MARKET_FEATURES + INDICATOR_FEATURES)]
                .iter()
                .all(|v| *v == 0.0)
        );
    }

    #[test]
    fn returns_and_indicators_are_normalised() {
        let f = market_features(&snap().bars);
        assert!(f[0] > 0.0 && f[0] < 0.1);
        assert!(f[9].is_finite() && f[9] >= 0.0);
        let mut s = snap();
        s.indicators.push(crate::snapshot::IndicatorSnapshot {
            study_id: 1,
            name: "RSI".into(),
            plots: vec![crate::snapshot::PlotSnapshot {
                name: "RSI".into(),
                values: (0..50).map(|i| 30.0 + (i % 20) as f32).collect(),
            }],
        });
        let i = indicator_features(&s);
        assert!(i[0].abs() <= 3.0);
        assert!(i[1..].iter().all(|v| *v == 0.0));
    }
}
