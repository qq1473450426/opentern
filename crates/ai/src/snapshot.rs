//! What one chart hands the collector: recent bars and the studies on it.
//!
//! The app fills these from its charts; nothing here knows about egui or the
//! series runtime, so the state builder can be tested on made-up data.

/// One plot's recent values, oldest first, with NaN for missing bars.
#[derive(Clone, Debug, Default)]
pub struct PlotSnapshot {
    pub name: String,
    pub values: Vec<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct IndicatorSnapshot {
    pub study_id: u64,
    pub name: String,
    pub plots: Vec<PlotSnapshot>,
}

#[derive(Clone, Debug, Default)]
pub struct ChartSnapshot {
    pub chart_id: u64,
    pub symbol: String,
    pub timeframe: String,
    pub timestamp: i64,
    pub bar_closed: bool,
    /// [open, high, low, close, volume], oldest first, recent bars only.
    pub bars: Vec<[f32; 5]>,
    pub indicators: Vec<IndicatorSnapshot>,
}
