//! The console's own indicator setup.
//!
//! The chart's studies are not used for decisions: the console resamples the
//! chart's bars to the console's timeframe and computes the selected indicators
//! itself. Every indicator has a note, saved with the setup and shown in the
//! decision trace; the model learns from the numeric values (SAC cannot read
//! free text, so a note is guidance, not a feature).

use opentern_ai::snapshot::{ChartSnapshot, IndicatorSnapshot, PlotSnapshot};
use opentern_core::{Bar, Timeframe};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Sma,
    Ema,
    Rsi,
    Atr,
    Macd,
    Bollinger,
    Stochastic,
    RelVolume,
    Roc,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Sma,
        Kind::Ema,
        Kind::Rsi,
        Kind::Atr,
        Kind::Macd,
        Kind::Bollinger,
        Kind::Stochastic,
        Kind::RelVolume,
        Kind::Roc,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Kind::Sma => "sma",
            Kind::Ema => "ema",
            Kind::Rsi => "rsi",
            Kind::Atr => "atr",
            Kind::Macd => "macd",
            Kind::Bollinger => "bollinger",
            Kind::Stochastic => "stochastic",
            Kind::RelVolume => "rel_volume",
            Kind::Roc => "roc",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Sma => "SMA (20)",
            Kind::Ema => "EMA (20)",
            Kind::Rsi => "RSI (14)",
            Kind::Atr => "ATR (14)",
            Kind::Macd => "MACD (12, 26, 9)",
            Kind::Bollinger => "Bollinger (20, 2)",
            Kind::Stochastic => "Stochastic (14, 3)",
            Kind::RelVolume => "Relative volume",
            Kind::Roc => "Rate of change (10)",
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            Kind::Sma => "Slow trend; price above it is bullish.",
            Kind::Ema => "Faster trend; the slope shows direction.",
            Kind::Rsi => "Momentum and overbought/oversold pressure.",
            Kind::Atr => "Volatility; sizes stops and the risk check.",
            Kind::Macd => "Trend change; histogram is momentum.",
            Kind::Bollinger => "Range and squeeze around the mean.",
            Kind::Stochastic => "Turning points in the range.",
            Kind::RelVolume => "Participation; confirms or fades a move.",
            Kind::Roc => "How fast price changed over 10 bars.",
        }
    }

    pub fn plots(self) -> usize {
        match self {
            Kind::Macd => 3,
            Kind::Bollinger | Kind::Stochastic => 3,
            _ => 1,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Choice {
    pub kind: Kind,
    pub on: bool,
    pub note: String,
}

impl Choice {
    pub fn new(kind: Kind, on: bool) -> Choice {
        Choice {
            kind,
            on,
            note: kind.note().to_string(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Setup {
    /// None = follow the chart's timeframe.
    pub timeframe: Option<Timeframe>,
    pub choices: Vec<Choice>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            timeframe: None,
            choices: Kind::ALL
                .iter()
                .map(|k| Choice::new(*k, matches!(k, Kind::Ema | Kind::Rsi | Kind::Atr | Kind::Macd)))
                .collect(),
        }
    }
}

impl Setup {
    pub fn enabled(&self) -> impl Iterator<Item = &Choice> {
        self.choices.iter().filter(|c| c.on)
    }

    /// The timeframe the console reads, given the chart's.
    pub fn timeframe_for(&self, chart: Timeframe) -> Timeframe {
        self.timeframe.unwrap_or(chart)
    }

    pub fn choice_mut(&mut self, kind: Kind) -> Option<&mut Choice> {
        self.choices.iter_mut().find(|c| c.kind == kind)
    }
}

/// Build the console snapshot from raw chart bars. Errors explain why no
/// decision can be made (e.g. the console asks for a lower timeframe than the
/// chart holds).
pub fn snapshot(
    chart_symbol: &str,
    chart_tf: Timeframe,
    chart_bars: &[Bar],
    complete: bool,
    setup: &Setup,
) -> Result<ChartSnapshot, String> {
    let tf = setup.timeframe_for(chart_tf);
    let bars: Vec<Bar> = if tf == chart_tf {
        chart_bars.to_vec()
    } else {
        if tf.millis() < chart_tf.millis() {
            return Err(format!(
                "chart is {}, console needs {}: set the chart to {} or slower",
                chart_tf.label(),
                tf.label(),
                tf.label()
            ));
        }
        opentern_data::resample::resample(chart_bars, tf, &jiff::tz::TimeZone::UTC)
    };
    let Some(last) = bars.last() else {
        return Err("no bars yet".into());
    };
    let mut indicators = Vec::new();
    let mut slots = 0usize;
    for choice in setup.enabled() {
        if slots >= 16 {
            break;
        }
        let plots = compute(choice.kind, &bars);
        if plots.is_empty() {
            continue;
        }
        let mut snap_plots = Vec::new();
        for (name, values) in plots {
            if slots >= 16 {
                break;
            }
            let recent: Vec<f32> = values.iter().rev().take(80).rev().map(|v| *v as f32).collect();
            snap_plots.push(PlotSnapshot {
                name: name.to_string(),
                values: recent,
            });
            slots += 1;
        }
        if snap_plots.is_empty() {
            continue;
        }
        indicators.push(IndicatorSnapshot {
            study_id: choice.kind.id().len() as u64,
            name: choice.kind.name().to_string(),
            plots: snap_plots,
        });
    }
    Ok(ChartSnapshot {
        chart_id: 1,
        symbol: chart_symbol.to_string(),
        timeframe: tf.label(),
        timestamp: last.time,
        bar_closed: complete,
        bars: bars
            .iter()
            .rev()
            .take(80)
            .rev()
            .map(|b| {
                [
                    b.open as f32,
                    b.high as f32,
                    b.low as f32,
                    b.close as f32,
                    b.volume as f32,
                ]
            })
            .collect(),
        indicators,
    })
}

fn compute(kind: Kind, bars: &[Bar]) -> Vec<(&'static str, Vec<f64>)> {
    let close: Vec<f64> = bars.iter().map(|b| b.close).collect();
    match kind {
        Kind::Sma => vec![("SMA", sma(&close, 20))],
        Kind::Ema => vec![("EMA", ema(&close, 20))],
        Kind::Rsi => vec![("RSI", rsi(&close, 14))],
        Kind::Atr => vec![("ATR", atr(bars, 14))],
        Kind::Macd => {
            let fast = ema(&close, 12);
            let slow = ema(&close, 26);
            let macd: Vec<f64> = fast.iter().zip(&slow).map(|(a, b)| a - b).collect();
            let signal = ema(&macd, 9);
            let hist: Vec<f64> = macd.iter().zip(&signal).map(|(a, b)| a - b).collect();
            vec![("MACD", macd), ("Signal", signal), ("Histogram", hist)]
        }
        Kind::Bollinger => {
            let mid = sma(&close, 20);
            let dev: Vec<f64> = (0..close.len())
                .map(|i| {
                    if i + 1 < 20 || mid[i].is_nan() {
                        f64::NAN
                    } else {
                        let w = &close[i + 1 - 20..=i];
                        let mean = mid[i];
                        let var = w.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / 20.0;
                        var.sqrt()
                    }
                })
                .collect();
            let upper: Vec<f64> = mid.iter().zip(&dev).map(|(m, d)| m + 2.0 * d).collect();
            let lower: Vec<f64> = mid.iter().zip(&dev).map(|(m, d)| m - 2.0 * d).collect();
            let width: Vec<f64> = upper
                .iter()
                .zip(&lower)
                .zip(&mid)
                .map(|((u, l), m)| (u - l) / m.abs().max(1e-9))
                .collect();
            let pctb: Vec<f64> = close
                .iter()
                .zip(&upper)
                .zip(&lower)
                .map(|((c, u), l)| (c - l) / (u - l).max(1e-9))
                .collect();
            vec![("Middle", mid), ("Width", width), ("%B", pctb)]
        }
        Kind::Stochastic => {
            let k = stochastic(bars, 14);
            let d = sma(&k, 3);
            vec![("%K", k), ("%D", d)]
        }
        Kind::RelVolume => {
            let vol: Vec<f64> = bars.iter().map(|b| b.volume).collect();
            let avg = sma(&vol, 20);
            let rel: Vec<f64> = vol.iter().zip(&avg).map(|(v, a)| v / a.max(1e-9)).collect();
            vec![("Relative volume", rel)]
        }
        Kind::Roc => {
            let n = 10;
            let roc: Vec<f64> = close
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    if i < n {
                        f64::NAN
                    } else {
                        (c / close[i - n].max(1e-9) - 1.0) * 100.0
                    }
                })
                .collect();
            vec![("ROC", roc)]
        }
    }
}

fn sma(v: &[f64], n: usize) -> Vec<f64> {
    let mut out = vec![f64::NAN; v.len()];
    let mut sum = 0.0;
    for i in 0..v.len() {
        sum += v[i];
        if i >= n {
            sum -= v[i - n];
        }
        if i + 1 >= n {
            out[i] = sum / n as f64;
        }
    }
    out
}

fn ema(v: &[f64], n: usize) -> Vec<f64> {
    let mut out = vec![f64::NAN; v.len()];
    if v.len() < n {
        return out;
    }
    let k = 2.0 / (n as f64 + 1.0);
    let mut prev = v[..n].iter().sum::<f64>() / n as f64;
    out[n - 1] = prev;
    for i in n..v.len() {
        prev = v[i] * k + prev * (1.0 - k);
        out[i] = prev;
    }
    out
}

fn rsi(close: &[f64], n: usize) -> Vec<f64> {
    let mut out = vec![f64::NAN; close.len()];
    if close.len() <= n {
        return out;
    }
    let (mut gain, mut loss) = (0.0, 0.0);
    for i in 1..=n {
        let d = close[i] - close[i - 1];
        if d > 0.0 { gain += d } else { loss -= d }
    }
    let (mut ag, mut al) = (gain / n as f64, loss / n as f64);
    out[n] = if al == 0.0 {
        100.0
    } else {
        100.0 - 100.0 / (1.0 + ag / al)
    };
    for i in n + 1..close.len() {
        let d = close[i] - close[i - 1];
        let g = d.max(0.0);
        let l = (-d).max(0.0);
        ag = (ag * (n as f64 - 1.0) + g) / n as f64;
        al = (al * (n as f64 - 1.0) + l) / n as f64;
        out[i] = if al == 0.0 {
            100.0
        } else {
            100.0 - 100.0 / (1.0 + ag / al)
        };
    }
    out
}

fn atr(bars: &[Bar], n: usize) -> Vec<f64> {
    let mut out = vec![f64::NAN; bars.len()];
    if bars.len() <= n {
        return out;
    }
    let mut prev = bars[0].close;
    let mut tr = Vec::with_capacity(bars.len());
    for b in bars {
        tr.push((b.high - b.low).max((b.high - prev).abs()).max((b.low - prev).abs()));
        prev = b.close;
    }
    let mut a = tr[..n].iter().sum::<f64>() / n as f64;
    out[n - 1] = a;
    for i in n..tr.len() {
        a = (a * (n as f64 - 1.0) + tr[i]) / n as f64;
        out[i] = a;
    }
    out
}

fn stochastic(bars: &[Bar], n: usize) -> Vec<f64> {
    let mut out = vec![f64::NAN; bars.len()];
    for i in n - 1..bars.len() {
        let hi = bars[i + 1 - n..=i].iter().map(|b| b.high).fold(f64::MIN, f64::max);
        let lo = bars[i + 1 - n..=i].iter().map(|b| b.low).fold(f64::MAX, f64::min);
        out[i] = (bars[i].close - lo) / (hi - lo).max(1e-9) * 100.0;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bars(n: usize) -> Vec<Bar> {
        (0..n)
            .map(|i| {
                let p = 100.0 + (i as f64 * 0.7).sin() * 5.0 + i as f64 * 0.1;
                Bar {
                    time: i as i64 * 60_000,
                    open: p,
                    high: p + 1.0,
                    low: p - 1.0,
                    close: p + 0.2,
                    volume: 100.0 + i as f64,
                }
            })
            .collect()
    }

    #[test]
    fn the_snapshot_uses_the_console_setup_not_the_chart() {
        let setup = Setup {
            timeframe: Some(Timeframe::new(5, opentern_core::Unit::Minute)),
            choices: Kind::ALL.iter().map(|k| Choice::new(*k, true)).collect(),
        };
        let snap = snapshot(
            "BTCUSDT",
            Timeframe::new(1, opentern_core::Unit::Minute),
            &bars(120),
            true,
            &setup,
        )
        .unwrap();
        assert_eq!(snap.symbol, "BTCUSDT");
        assert!(snap.indicators.iter().any(|i| i.name == "RSI (14)"));
        assert!(snap.indicators.iter().all(|i| i.plots.len() <= 3));
        // At most 16 indicator slots feed the state.
        assert!(snap.indicators.iter().map(|i| i.plots.len()).sum::<usize>() <= 16);
    }

    #[test]
    fn asking_for_a_lower_timeframe_explains_the_problem() {
        let setup = Setup {
            timeframe: Some(Timeframe::new(1, opentern_core::Unit::Minute)),
            choices: vec![Choice::new(Kind::Rsi, true)],
        };
        let err = snapshot(
            "X",
            Timeframe::new(5, opentern_core::Unit::Minute),
            &bars(60),
            true,
            &setup,
        )
        .unwrap_err();
        assert!(err.contains("set the chart"));
    }

    #[test]
    fn indicator_values_have_the_expected_shape() {
        let b = bars(100);
        let close: Vec<f64> = b.iter().map(|x| x.close).collect();
        let r = rsi(&close, 14);
        assert!(r[13].is_nan() && r[14].is_finite());
        assert!(r[14] >= 0.0 && r[14] <= 100.0);
        let e = ema(&close, 20);
        assert!(e[18].is_nan() && e[19].is_finite());
        let a = atr(&b, 14);
        assert!(a[13].is_finite() && a[13] >= 0.0);
    }
}
