//! A chart: one symbol and interval, its bars, the studies on it, its
//! panes and how it's scrolled and zoomed. Drawing and input live in
//! `paint.rs` and `ui.rs`; this file owns the data and its life cycle.

pub mod draw;
pub mod drawing_ui;
use crate::i18n::{msg, nt};
mod paint;
pub mod profile;
pub mod replay;
pub mod scale;
mod scripted;
pub mod style;
pub mod transform;
pub mod ui;

use jiff::tz::TimeZone;
use opentern_core::{Bar, Symbol, Timeframe};
use opentern_data::{Event, Status};
use opentern_pine::{PineStudy, Sources, parse_study_source};
use opentern_series::study::{InputKind, Inputs, Instance, Meta, Placement, Value, sessions};
use serde::{Deserialize, Serialize};
pub use style::{ChartStyle, StudyLook};

/// Bars of empty space kept right of the last bar by default.
pub const RIGHT_MARGIN: f64 = 6.0;
/// How long prices may go without moving, while the market is open, before
/// the chart (`Chart::stale_for`) and the watchlist say so.
pub const STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// 00:00 UTC of a date, where daily bars are stamped.
pub fn utc_midnight(d: jiff::civil::Date) -> i64 {
    d.to_zoned(TimeZone::UTC)
        .map(|z| z.timestamp().as_millisecond())
        .unwrap_or(0)
}

/// The symbol's market is open now and was `STALE_AFTER` ago, so the
/// night's quiet doesn't count in the minute before the open's first trade.
pub fn steadily_open(symbol: &Symbol, now_ms: i64) -> bool {
    use opentern_core::calendar;
    let market = calendar::Market::of(symbol);
    let since = now_ms - STALE_AFTER.as_millis() as i64;
    market == calendar::Market::Crypto
        || (calendar::state(market, now_ms) == calendar::State::Open
            && calendar::state(market, since) == calendar::State::Open)
}

/// Pre-market amber, after-hours blue (as TradingView's sun and moon).
pub fn extended_color(t: &crate::theme::Theme, e: opentern_core::calendar::Extended) -> egui::Color32 {
    match e {
        opentern_core::calendar::Extended::Pre => t.warn,
        opentern_core::calendar::Extended::Post => egui::Color32::from_rgb(0x4C, 0x8D, 0xF6),
    }
}

/// A fresh id for a data session (charts and compared symbols), unique
/// for the life of the process, so late events from a closed one are
/// never mistaken for another's.
pub fn new_session_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(100);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// TradingView's colours for compared symbols, in order.
pub const COMPARE_COLORS: [u32; 8] = [
    0xFF9800, 0x9C27B0, 0x00BCD4, 0xE91E63, 0x4CAF50, 0x795548, 0x3F51B5, 0xFFEB3B,
];

/// Where a compared symbol goes, as in TradingView's compare dialog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompareMode {
    /// On the main scale, which switches to percent.
    #[default]
    Percent,
    /// Over the chart, with its own price scale beside the main one.
    Scale,
    /// In its own pane below, as candles with their own scale.
    Pane,
}

impl CompareMode {
    pub fn label(self) -> &'static str {
        match self {
            CompareMode::Percent => nt!("Same % scale"),
            CompareMode::Scale => nt!("New price scale"),
            CompareMode::Pane => nt!("New pane"),
        }
    }
}

/// Another symbol drawn on the chart: as a percent comparison (the price
/// scale switches to percent, as on TradingView's "Compare"), with its own
/// price scale, or in its own pane.
pub struct Compare {
    pub symbol: Symbol,
    pub session: u64,
    pub bars: Vec<Bar>,
    pub status: Status,
    pub color: opentern_series::Rgba,
    pub mode: CompareMode,
    /// The pane it lives in (`CompareMode::Pane`), else 0.
    pub pane: u64,
    /// Its own scale's range (`CompareMode::Scale`).
    pub scale: PaneScale,
    /// Its own scale is logarithmic / labelled in percent.
    pub log: bool,
    pub pct: bool,
    pub visible: bool,
}

impl Compare {
    /// The close at or before `t` (an as-of join on time).
    pub fn close_at(&self, t: i64) -> Option<f64> {
        let i = match self.bars.binary_search_by_key(&t, |b| b.time) {
            Ok(i) => i,
            Err(0) => return None,
            Err(i) => i - 1,
        };
        Some(self.bars[i].close)
    }

    /// The bar at or before `t`.
    pub fn bar_at(&self, t: i64) -> Option<&Bar> {
        let i = match self.bars.binary_search_by_key(&t, |b| b.time) {
            Ok(i) => i,
            Err(0) => return None,
            Err(i) => i - 1,
        };
        self.bars.get(i)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedCompare {
    pub symbol: Symbol,
    pub color: opentern_series::Rgba,
    /// Before modes: true meant its own scale.
    #[serde(default)]
    pub overlay: bool,
    #[serde(default)]
    pub mode: Option<CompareMode>,
    #[serde(default)]
    pub pane: u64,
    #[serde(default)]
    pub log: bool,
    #[serde(default)]
    pub pct: bool,
    #[serde(default = "yes")]
    pub visible: bool,
}

pub struct StudyView {
    pub uid: u64,
    pub inst: Instance,
    pub look: StudyLook,
    pub visible: bool,
    pub pane: u64,
    /// Bumped when the study must run again (bars, inputs, a source).
    pub(crate) generation: u64,
    /// Waiting for a worker to run its whole history.
    pub(crate) stale: bool,
    /// The generation a worker is running (one run at a time).
    pub(crate) job: Option<u64>,
    /// How many worker runs of this study are in flight. A newer run waits
    /// until the last one has come back, so results can't keep superseding
    /// each other.
    pub(crate) inflight: u8,
    /// The last worker run panicked: the study stays as it was until its
    /// inputs change, instead of being replayed in a frame and panicking again.
    pub(crate) failed: bool,
}

impl StudyView {
    pub fn meta(&self) -> &'static Meta {
        self.inst.meta
    }

    /// Visible, and set to show on this kind of interval (the Visibility tab).
    pub fn shown(&self, tf: Timeframe) -> bool {
        self.visible && self.look.intervals[style::unit_index(tf.unit)]
    }

    /// "RSI 14 close 14": the legend title.
    pub fn title(&self, with_inputs: bool) -> String {
        let s = self.inst.inputs.summary(self.meta());
        if with_inputs && !s.is_empty() {
            format!("{} {s}", self.meta().short)
        } else {
            self.meta().short.to_string()
        }
    }

    /// The same, with a source that reads another indicator's plot naming
    /// that study and plot (needs the chart they're on).
    pub fn title_in(&self, with_inputs: bool, chart: &Chart) -> String {
        let show = |_: &str, text: &str| -> Option<String> {
            let (uid, plot) = parse_study_source(text)?;
            let s = chart.studies.iter().find(|s| s.uid == uid)?;
            Some(format!("{} {}", s.meta().short, s.meta().plots.get(plot)?.title))
        };
        let s = self.inst.inputs.summary_with(self.meta(), show);
        if with_inputs && !s.is_empty() {
            format!("{} {s}", self.meta().short)
        } else {
            self.meta().short.to_string()
        }
    }
}

/// Price-scale state of one pane.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaneScale {
    pub auto: bool,
    pub lo: f64,
    pub hi: f64,
}

impl Default for PaneScale {
    fn default() -> Self {
        PaneScale {
            auto: true,
            lo: 0.0,
            hi: 1.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pane {
    pub id: u64,
    pub weight: f32,
    #[serde(default)]
    pub scale: PaneScale,
}

/// Horizontal position and zoom.
#[derive(Clone, Copy, Debug)]
pub struct View {
    /// Pixels per bar.
    pub bar_w: f32,
    /// The (fractional) bar index at the right edge of the plot.
    pub right: f64,
}

impl Default for View {
    fn default() -> Self {
        View {
            bar_w: 8.0,
            right: RIGHT_MARGIN,
        }
    }
}

pub struct Chart {
    pub id: u64,
    pub symbol: Symbol,
    pub tf: Timeframe,
    pub bars: Vec<Bar>,
    sessions: Vec<bool>,
    pub status: Status,
    /// When the newest bar last changed (or a new one began): the legend
    /// warns when a live chart's prices stop moving while its market is
    /// open (`stale_for`).
    moved: Option<std::time::Instant>,
    newest: Option<Bar>,
    pub complete: bool,
    pub studies: Vec<StudyView>,
    pub panes: Vec<Pane>,
    pub style: ChartStyle,
    pub view: View,
    pub log: bool,
    pub percent: bool,
    next_uid: u64,
    asked_more: bool,
    /// A date range to fit once bars arrive (the range bar's 1D…All):
    /// days back, 0 for year to date, -1 for everything.
    pub fit_days: Option<i64>,
    /// The drawings on this symbol (saved per symbol, not per layout).
    pub drawings: Vec<draw::Drawing>,
    /// Bumped when drawings change, so they get saved.
    pub drawings_changed: u64,
    undo: Vec<Vec<draw::Drawing>>,
    redo: Vec<Vec<draw::Drawing>>,
    /// Bumped on every change worth saving.
    pub changed: u64,
    /// Bumped whenever the bars change (scripts re-run on it).
    pub data_version: u64,
    /// Script studies from a saved layout, for the app to start (they need
    /// their script hosts before they can be added).
    pub pending_scripts: Vec<SavedStudy>,
    /// A script's latest error, by study, shown in its legend row.
    pub study_errors: std::collections::HashMap<u64, String>,
    /// Other indicators' plots for `input.source`, filled before a study
    /// that reads one runs (the same map the study's `Env` holds).
    pub sources: Sources,
    /// Run script studies' whole histories on worker threads instead of in
    /// the frame. The app turns this on; tests (headless) run them inline so
    /// they can check the outputs right after a call.
    pub(crate) async_studies: bool,
    /// How many times a source plot was copied into the shared map (tests use
    /// it to check that a frame publishes each plot once, not once per reader).
    #[cfg(test)]
    pub(crate) publish_calls: std::sync::atomic::AtomicU32,
    /// The symbol's timezone (sessions) and the display timezone.
    pub sym_tz: TimeZone,
    pub tz: TimeZone,
    /// A strategy's fills and trades, drawn over the candles.
    pub marks: Option<std::sync::Arc<TradeMarks>>,
    /// The paper account's position and working orders on this symbol.
    pub paper: Vec<PaperLine>,
    /// Dividends and splits (stocks), and whether prices are adjusted for
    /// dividends (TradingView's ADJ). `raw` keeps the unadjusted bars.
    pub corporate: Option<opentern_data::yahoo::Corporate>,
    pub adj: bool,
    /// Pre- and after-hours bars (US stocks, intraday), as TradingView's EXT.
    pub ext: bool,
    /// The symbol's pre-market or after-hours price (US stocks and funds),
    /// shown beside the regular one; it never moves the bars.
    pub extended: Option<opentern_data::yahoo::Ext>,
    /// A perpetual's funding rate (fraction per period) and next payment
    /// (ms), for the legend; asked once a minute (`App::poll_funding`).
    pub funding: Option<(String, f64, i64)>,
    pub funding_asked: Option<(String, std::time::Instant)>,
    raw: Vec<Bar>,
    /// The box size (Renko, Kagi, Point & figure) the bars were built with.
    pub brick: f64,
    /// The chart type's transform key the bars were built with.
    built_for: String,
    /// Other symbols compared or overlaid.
    pub compares: Vec<Compare>,
    /// Bar replay, while it's on (see `replay.rs`).
    pub replay: Option<replay::Replay>,
}

#[derive(Clone, Debug)]
pub struct PaperLine {
    pub price: f64,
    pub label: String,
    pub buy: bool,
    /// The position (solid) rather than an order (dashed).
    pub position: bool,
    /// The working order this line is (drag it to move the order).
    pub order: Option<u64>,
}

/// What a strategy shows on the chart, as on TradingView.
#[derive(Clone, Debug, Default)]
pub struct TradeMarks {
    pub fills: Vec<MarkFill>,
    /// Entry → exit of each closed trade: (entry bar, price, exit bar, price, won).
    pub links: Vec<(usize, f64, usize, f64, bool)>,
    /// The open position's average price and side (long = true).
    pub position: Option<(f64, bool)>,
}

#[derive(Clone, Debug)]
pub struct MarkFill {
    pub bar: usize,
    pub price: f64,
    pub buy: bool,
    /// "Long +1", "Close entry(s) order Long -1", …
    pub label: String,
}

/// What's saved of a chart: in the layout, and (studies only) in
/// indicator templates.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedStudy {
    pub id: String,
    pub inputs: Inputs,
    pub look: StudyLook,
    #[serde(default = "yes")]
    pub visible: bool,
    pub pane: u64,
    /// The study's id on the chart. Saved so `input.source` can go on
    /// naming another indicator's plot after a restart; 0 in layouts from
    /// before this field (a fresh id is picked).
    #[serde(default)]
    pub uid: u64,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChartState {
    pub version: u32,
    pub symbol: Symbol,
    pub tf: Timeframe,
    #[serde(default)]
    pub style: ChartStyle,
    #[serde(default)]
    pub studies: Vec<SavedStudy>,
    #[serde(default)]
    pub panes: Vec<Pane>,
    #[serde(default)]
    pub log: bool,
    #[serde(default)]
    pub adj: bool,
    #[serde(default)]
    pub ext: bool,
    #[serde(default)]
    pub compares: Vec<SavedCompare>,
    #[serde(default)]
    pub percent: bool,
}

/// An indicator template: the studies and how the panes were split.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StudyTemplate {
    pub version: u32,
    pub studies: Vec<SavedStudy>,
    pub panes: Vec<Pane>,
}

/// What "Save as default" keeps for an indicator.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StudyDefault {
    pub inputs: Inputs,
    pub look: StudyLook,
}

impl Chart {
    pub fn new(id: u64, symbol: Symbol, tf: Timeframe) -> Chart {
        let sym_tz = TimeZone::get(&symbol.timezone).unwrap_or(TimeZone::UTC);
        let mut c = Chart {
            id,
            tz: sym_tz.clone(),
            sym_tz,
            marks: None,
            paper: Vec::new(),
            corporate: None,
            extended: None,
            funding: None,
            funding_asked: None,
            adj: false,
            ext: false,
            raw: Vec::new(),
            brick: 0.0,
            built_for: String::new(),
            compares: Vec::new(),
            replay: None,
            symbol,
            tf,
            bars: Vec::new(),
            sessions: Vec::new(),
            status: Status::Loading,
            moved: None,
            newest: None,
            complete: false,
            studies: Vec::new(),
            panes: vec![Pane {
                id: 0,
                weight: 3.0,
                scale: PaneScale::default(),
            }],
            style: ChartStyle::default(),
            view: View::default(),
            log: false,
            percent: false,
            next_uid: 1,
            asked_more: false,
            fit_days: None,
            drawings: Vec::new(),
            drawings_changed: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            changed: 0,
            data_version: 0,
            pending_scripts: Vec::new(),
            study_errors: Default::default(),
            sources: Sources::default(),
            async_studies: false,
            #[cfg(test)]
            publish_calls: std::sync::atomic::AtomicU32::new(0),
        };
        c.apply_timezone();
        c
    }

    pub fn from_state(id: u64, s: ChartState) -> Chart {
        let mut c = Chart::new(id, s.symbol, s.tf);
        c.style = s.style;
        c.log = s.log;
        c.adj = s.adj;
        c.ext = s.ext;
        c.percent = s.percent;
        c.compares = s
            .compares
            .into_iter()
            .map(|x| {
                let mode = x.mode.unwrap_or(if x.overlay {
                    CompareMode::Scale
                } else {
                    CompareMode::Percent
                });
                Compare {
                    symbol: x.symbol,
                    session: 0,
                    bars: Vec::new(),
                    status: Status::Loading,
                    color: x.color,
                    mode,
                    pane: if mode == CompareMode::Pane { x.pane } else { 0 },
                    scale: PaneScale::default(),
                    log: x.log,
                    pct: x.pct,
                    visible: x.visible,
                }
            })
            .collect();
        if !s.panes.is_empty() && s.panes[0].id == 0 {
            c.panes = s.panes;
        }
        for k in 0..c.compares.len() {
            let p = c.compares[k].pane;
            if c.compares[k].mode == CompareMode::Pane && (p == 0 || !c.panes.iter().any(|x| x.id == p)) {
                let id = c.panes.iter().map(|x| x.id).max().unwrap_or(0) + 1;
                c.panes.push(Pane {
                    id,
                    weight: 1.0,
                    scale: PaneScale::default(),
                });
                c.compares[k].pane = id;
            }
        }
        for st in s.studies {
            c.add_saved(&st);
        }
        // Drop panes nothing uses (a study that no longer exists); scripts
        // still to start keep theirs.
        let used: Vec<u64> = c
            .studies
            .iter()
            .map(|s| s.pane)
            .chain(c.pending_scripts.iter().map(|s| s.pane))
            .chain(c.compares.iter().map(|x| x.pane))
            .collect();
        c.panes.retain(|p| p.id == 0 || used.contains(&p.id));
        c.next_uid = c
            .studies
            .iter()
            .map(|s| s.uid)
            .chain(c.panes.iter().map(|p| p.id))
            .chain(c.compares.iter().map(|x| x.pane))
            .max()
            .unwrap_or(0)
            + 1;
        c.apply_timezone();
        c
    }

    pub fn state(&self) -> ChartState {
        ChartState {
            version: 1,
            symbol: self.symbol.clone(),
            tf: self.tf,
            style: self.style.clone(),
            studies: self.saved_studies(),
            panes: self.panes.clone(),
            log: self.log,
            adj: self.adj,
            ext: self.ext,
            percent: self.percent,
            compares: self
                .compares
                .iter()
                .map(|c| SavedCompare {
                    symbol: c.symbol.clone(),
                    color: c.color,
                    overlay: c.mode != CompareMode::Percent,
                    mode: Some(c.mode),
                    pane: c.pane,
                    log: c.log,
                    pct: c.pct,
                    visible: c.visible,
                })
                .collect(),
        }
    }

    pub fn owns_compare(&self, session: u64) -> bool {
        self.compares.iter().any(|c| c.session == session)
    }

    /// Data for a compared symbol.
    pub fn apply_compare(&mut self, e: Event) {
        let id = match &e {
            Event::Bars { chart, .. } | Event::Tick { chart, .. } | Event::Status { chart, .. } => *chart,
            _ => return,
        };
        let Some(c) = self.compares.iter_mut().find(|c| c.session == id) else {
            return;
        };
        match e {
            Event::Bars { bars, .. } => c.bars = bars,
            Event::Tick { bar, .. } => match c.bars.last_mut() {
                Some(last) if last.time == bar.time => *last = bar,
                Some(last) if last.time > bar.time => {}
                _ => c.bars.push(bar),
            },
            Event::Status { status, .. } => c.status = status,
            _ => {}
        }
    }

    /// Adds a symbol to compare (the app opens its data). Comparing puts
    /// the price scale in percent, as TradingView does.
    pub fn add_compare(&mut self, symbol: Symbol, mode: CompareMode) -> usize {
        let used: Vec<_> = self.compares.iter().map(|c| c.color).collect();
        let color = COMPARE_COLORS
            .iter()
            .map(|c| opentern_series::Rgba::hex(*c))
            .find(|c| !used.contains(c))
            .unwrap_or(opentern_series::Rgba::hex(COMPARE_COLORS[self.compares.len() % 8]));
        self.compares.push(Compare {
            symbol,
            session: 0,
            bars: Vec::new(),
            status: Status::Loading,
            color,
            mode: CompareMode::Percent,
            pane: 0,
            scale: PaneScale::default(),
            log: false,
            pct: false,
            visible: true,
        });
        let i = self.compares.len() - 1;
        self.set_compare_mode(i, mode);
        self.touch();
        i
    }

    /// Moves a compared symbol to the main % scale, its own scale or its
    /// own pane.
    pub fn set_compare_mode(&mut self, i: usize, mode: CompareMode) {
        let Some(c) = self.compares.get(i) else { return };
        let (old, old_pane) = (c.mode, c.pane);
        if old_pane != 0 && mode != CompareMode::Pane {
            self.panes.retain(|p| p.id != old_pane);
            self.compares[i].pane = 0;
        }
        if mode == CompareMode::Pane && old_pane == 0 {
            let id = self.new_uid();
            self.panes.push(Pane {
                id,
                weight: 1.0,
                scale: PaneScale::default(),
            });
            self.compares[i].pane = id;
        }
        self.compares[i].mode = mode;
        self.compares[i].scale = PaneScale::default();
        if mode == CompareMode::Percent {
            self.percent = true;
            self.log = false;
        } else if old == CompareMode::Percent && !self.compares.iter().any(|c| c.mode == CompareMode::Percent) {
            self.percent = false;
        }
        self.touch();
    }

    /// Removes a compared symbol; returns its data session to close.
    pub fn remove_compare(&mut self, i: usize) -> Option<u64> {
        if i >= self.compares.len() {
            return None;
        }
        let c = self.compares.remove(i);
        if c.pane != 0 {
            self.panes.retain(|p| p.id != c.pane);
        }
        if c.mode == CompareMode::Percent && !self.compares.iter().any(|c| c.mode == CompareMode::Percent) {
            self.percent = false;
        }
        self.touch();
        Some(c.session)
    }

    pub fn saved_studies(&self) -> Vec<SavedStudy> {
        self.studies
            .iter()
            .map(|s| SavedStudy {
                id: s.meta().id.to_string(),
                inputs: s.inst.inputs.clone(),
                look: s.look.clone(),
                visible: s.visible,
                pane: s.pane,
                uid: s.uid,
            })
            .collect()
    }

    pub fn apply_timezone(&mut self) {
        use style::TimeZoneChoice::*;
        self.tz = match &self.style.timezone {
            Exchange => self.sym_tz.clone(),
            Utc => TimeZone::UTC,
            Local => TimeZone::system(),
            // A zone this computer's database lacks falls back to UTC.
            Zone(z) => TimeZone::get(z).unwrap_or(TimeZone::UTC),
        };
    }

    pub fn touch(&mut self) {
        self.changed += 1;
    }

    /// Switches symbol and/or interval: the data starts over, the studies
    /// stay.
    pub fn reset_series(&mut self, symbol: Symbol, tf: Timeframe) {
        self.sym_tz = TimeZone::get(&symbol.timezone).unwrap_or(TimeZone::UTC);
        self.symbol = symbol;
        self.tf = tf;
        self.bars.clear();
        self.raw.clear();
        self.corporate = None;
        self.sessions.clear();
        self.status = Status::Loading;
        self.moved = None;
        self.newest = None;
        self.complete = false;
        self.asked_more = false;
        self.replay = None;
        for c in &mut self.compares {
            c.bars.clear();
            c.status = Status::Loading;
        }
        self.view = View {
            bar_w: self.view.bar_w,
            right: RIGHT_MARGIN,
        };
        for p in &mut self.panes {
            p.scale.auto = true;
        }
        self.apply_timezone();
        self.recompute_all();
        self.touch();
    }

    fn new_uid(&mut self) -> u64 {
        self.next_uid += 1;
        self.next_uid - 1
    }

    /// Adds a study with given inputs and look. Pane studies get a new pane
    /// below the others unless `pane` names an existing one.
    pub fn add_study(&mut self, meta: &'static Meta, inputs: &Inputs, look: StudyLook, pane: Option<u64>) -> u64 {
        let pane = match meta.placement {
            Placement::Overlay | Placement::Bottom => 0,
            Placement::Pane => match pane.filter(|p| *p != 0 && self.panes.iter().any(|x| x.id == *p)) {
                Some(p) => p,
                None => {
                    let id = self.new_uid();
                    self.panes.push(Pane {
                        id,
                        weight: 1.0,
                        scale: PaneScale::default(),
                    });
                    id
                }
            },
        };
        let uid = self.new_uid();
        self.studies.push(StudyView {
            uid,
            inst: Instance::new(meta, inputs),
            look: look.fitted(meta),
            visible: true,
            pane,
            generation: 0,
            stale: false,
            job: None,
            inflight: 0,
            failed: false,
        });
        self.break_source_cycles();
        self.recompute_study(self.studies.len() - 1);
        self.refresh_dependents(uid);
        self.touch();
        uid
    }

    /// Adds a study whose instance is already built (scripts), in `pane`
    /// (or a new pane for pane studies).
    pub fn add_instance(&mut self, inst: Instance, look: StudyLook, pane: Option<u64>, visible: bool) -> u64 {
        let meta = inst.meta;
        let pane = match meta.placement {
            Placement::Overlay | Placement::Bottom => 0,
            Placement::Pane => match pane.filter(|p| *p != 0) {
                Some(p) if self.panes.iter().any(|x| x.id == p) => p,
                Some(p) => {
                    self.panes.push(Pane {
                        id: p,
                        weight: 1.0,
                        scale: PaneScale::default(),
                    });
                    self.next_uid = self.next_uid.max(p + 1);
                    p
                }
                None => {
                    let id = self.new_uid();
                    self.panes.push(Pane {
                        id,
                        weight: 1.0,
                        scale: PaneScale::default(),
                    });
                    id
                }
            },
        };
        let uid = self.new_uid();
        self.studies.push(StudyView {
            uid,
            look: look.fitted(meta),
            inst,
            visible,
            pane,
            generation: 0,
            stale: false,
            job: None,
            inflight: 0,
            failed: false,
        });
        self.break_source_cycles();
        self.recompute_study(self.studies.len() - 1);
        self.refresh_dependents(uid);
        self.touch();
        uid
    }

    /// Swaps a study's instance (a script whose outputs changed shape),
    /// keeping its place and as much of its look as still fits.
    pub fn replace_instance(&mut self, uid: u64, inst: Instance) {
        let Some(i) = self.studies.iter().position(|s| s.uid == uid) else {
            return;
        };
        let s = &mut self.studies[i];
        s.look = s.look.fitted(inst.meta);
        s.inst = inst;
        self.studies[i].generation += 1;
        self.recompute_study(i);
        self.refresh_dependents(uid);
    }

    pub fn bars_arc(&self) -> std::sync::Arc<Vec<Bar>> {
        std::sync::Arc::new(self.bars.clone())
    }

    fn add_saved(&mut self, s: &SavedStudy) {
        if ["py:", "pine:", "luau:", "js:", "ts:"]
            .iter()
            .any(|p| s.id.starts_with(p))
        {
            self.pending_scripts.push(s.clone());
            return;
        }
        let Some(meta) = opentern_series::builtins::by_id(&s.id) else {
            return;
        };
        let pane = if meta.placement == Placement::Pane {
            if !self.panes.iter().any(|p| p.id == s.pane) {
                self.panes.push(Pane {
                    id: s.pane.max(1),
                    weight: 1.0,
                    scale: PaneScale::default(),
                });
            }
            Some(s.pane)
        } else {
            None
        };
        self.next_uid = self.next_uid.max(s.pane + 1);
        let uid = self.add_study(meta, &s.inputs, s.look.clone(), pane);
        let uid = self.claim_uid(uid, s.uid);
        if let Some(v) = self.studies.iter_mut().find(|v| v.uid == uid) {
            v.visible = s.visible;
        }
    }

    /// Replaces all studies with a template's.
    pub fn apply_study_template(&mut self, t: &StudyTemplate) {
        self.studies.clear();
        self.panes.retain(|p| p.id == 0);
        for p in &t.panes {
            if p.id != 0 {
                self.panes.push(p.clone());
            } else if let Some(main) = self.panes.first_mut() {
                main.weight = p.weight;
            }
        }
        for s in &t.studies {
            self.add_saved(s);
        }
        let used: Vec<u64> = self
            .studies
            .iter()
            .map(|s| s.pane)
            .chain(self.compares.iter().map(|c| c.pane))
            .collect();
        self.panes.retain(|p| p.id == 0 || used.contains(&p.id));
        self.touch();
    }

    pub fn remove_study(&mut self, uid: u64) {
        let Some(i) = self.studies.iter().position(|s| s.uid == uid) else {
            return;
        };
        let pane = self.studies.remove(i).pane;
        if pane != 0 && !self.studies.iter().any(|s| s.pane == pane) {
            self.panes.retain(|p| p.id != pane);
        }
        self.refresh_dependents(uid);
        self.touch();
    }

    pub fn study_mut(&mut self, uid: u64) -> Option<&mut StudyView> {
        self.studies.iter_mut().find(|s| s.uid == uid)
    }

    /// The uid a saved study keeps when it doesn't clash with one already
    /// on the chart: `input.source` keys name studies by uid, so they must
    /// survive a restart.
    pub(crate) fn claim_uid(&mut self, fresh: u64, want: u64) -> u64 {
        if want == 0 || want == fresh || self.uid_used(want) {
            return fresh;
        }
        if let Some(s) = self.studies.iter_mut().find(|s| s.uid == fresh) {
            s.uid = want;
        }
        self.next_uid = self.next_uid.max(want + 1);
        // Links elsewhere on the chart may already name this uid: they can
        // run now that the study has it (and they are what could close a loop).
        self.refresh_dependents(want);
        self.break_source_cycles();
        want
    }

    fn uid_used(&self, uid: u64) -> bool {
        self.studies.iter().any(|s| s.uid == uid)
            || self.panes.iter().any(|p| p.id == uid)
            || self.compares.iter().any(|c| c.pane == uid)
    }

    /// The `input.source` values a study reads from other indicators.
    fn study_sources(&self, i: usize) -> Vec<String> {
        let Some(s) = self.studies.get(i) else {
            return Vec::new();
        };
        s.meta()
            .inputs
            .iter()
            .filter(|spec| matches!(spec.kind, InputKind::Source))
            .filter_map(|spec| match s.inst.inputs.values.get(spec.id)? {
                Value::Text(t) if parse_study_source(t).is_some() => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    /// The uids of the studies this one's input.source values read.
    fn source_uids(&self, i: usize) -> Vec<u64> {
        self.study_sources(i)
            .iter()
            .filter_map(|key| parse_study_source(key).map(|(uid, _)| uid))
            .collect()
    }

    /// Whether study `from` reads study `target`, directly or through others
    /// (an input.source chain).
    pub(crate) fn reaches(&self, from: u64, target: u64) -> bool {
        self.reaches_in(from, target, &mut std::collections::HashSet::new())
    }

    fn reaches_in(&self, from: u64, target: u64, seen: &mut std::collections::HashSet<u64>) -> bool {
        if from == target {
            return true;
        }
        if !seen.insert(from) {
            return false;
        }
        let Some(i) = self.studies.iter().position(|s| s.uid == from) else {
            return false;
        };
        self.source_uids(i)
            .into_iter()
            .any(|v| self.reaches_in(v, target, seen))
    }

    /// Breaks input.source loops. Two indicators that read each other can never
    /// settle (each waits for the other to run), and a saved layout or a
    /// restored script can carry a loop from before the source picker stopped
    /// offering one. The input that closes the loop goes back to a bar field.
    fn break_source_cycles(&mut self) {
        let mut changed = false;
        loop {
            let mut fixed = false;
            'studies: for i in 0..self.studies.len() {
                let me = self.studies[i].uid;
                for v in self.source_uids(i) {
                    if !(v == me || self.reaches(v, me)) {
                        continue;
                    }
                    let Some(inputs) = self.reset_source_inputs(i, v) else {
                        continue;
                    };
                    crate::diag::crumb(format!(
                        "an input.source loop on chart {}: study {me} no longer reads {v}",
                        self.id
                    ));
                    // Rebuild the instance from the fixed inputs; the loop
                    // scans again in case another link still closes a cycle.
                    self.studies[i].inst = self.studies[i].inst.with_inputs(&inputs);
                    self.studies[i].generation += 1;
                    changed = true;
                    fixed = true;
                    break 'studies;
                }
            }
            if !fixed {
                break;
            }
        }
        if changed {
            self.recompute_all();
            self.touch();
        }
    }

    /// Points the input.source values on study `i` that read `uid` at a bar
    /// field, so the link cannot close a loop. The fixed inputs, or None.
    fn reset_source_inputs(&self, i: usize, uid: u64) -> Option<Inputs> {
        let s = self.studies.get(i)?;
        let mut inputs = s.inst.inputs.clone();
        let mut changed = false;
        for spec in s
            .meta()
            .inputs
            .iter()
            .filter(|spec| matches!(spec.kind, InputKind::Source))
        {
            let Some(Value::Text(t)) = inputs.values.get(spec.id) else {
                continue;
            };
            if parse_study_source(t).is_some_and(|(u, _)| u == uid) {
                inputs.set(spec.id, Value::Text("close".to_string()));
                changed = true;
            }
        }
        changed.then_some(inputs)
    }

    /// Forgets worker runs in flight: a chart whose data session (id) changed
    /// cannot receive their results, so they must not keep the studies waiting.
    pub(crate) fn forget_pending_jobs(&mut self) {
        for s in &mut self.studies {
            if s.job.is_some() || s.inflight > 0 {
                // Their results belong to the old data session: make them
                // unusable rather than let them land after the new data.
                s.generation += 1;
            }
            s.job = None;
            s.inflight = 0;
        }
    }

    /// Studies in dependency order: one that reads another's plots comes after
    /// it. input.source loops are broken, so this always terminates.
    fn study_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = Vec::with_capacity(self.studies.len());
        let mut left: Vec<usize> = (0..self.studies.len()).collect();
        while !left.is_empty() {
            let before = left.len();
            let (ready, waiting): (Vec<usize>, Vec<usize>) = left.into_iter().partition(|i| {
                self.source_uids(*i).iter().all(|u| {
                    order.iter().any(|j| self.studies[*j].uid == *u) || !self.studies.iter().any(|s| s.uid == *u)
                })
            });
            order.extend(ready);
            left = waiting;
            if left.len() == before {
                // Should not happen (loops are broken): take them as they are.
                order.append(&mut left);
                break;
            }
        }
        order
    }

    /// Fills `sources` with the plots a study is about to read.
    fn publish_sources(&self, i: usize) {
        for key in self.study_sources(i) {
            self.publish_source_key(&key);
        }
    }

    /// Copies one source plot into the shared map. The copy is what a worker
    /// can safely read: the producer's output keeps changing in place on the
    /// UI thread, so it cannot be shared as it stands. Readers of the same key
    /// in one frame reuse the Arc (see update_studies).
    fn publish_source_key(&self, key: &str) {
        let (uid, plot) = parse_study_source(key).unwrap_or((0, 0));
        let vals = self
            .studies
            .iter()
            .find(|s| s.uid == uid)
            .and_then(|s| s.inst.out.plots.get(plot))
            .cloned()
            .unwrap_or_default();
        self.sources
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_string(), std::sync::Arc::new(vals));
        #[cfg(test)]
        self.publish_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Publishes the sources of study `i`, skipping keys already published in
    /// this frame (`done`). The value is the source's current output, so a
    /// consumer ordered after its source sees this bar's value.
    fn publish_sources_once(&self, i: usize, done: &mut std::collections::HashSet<String>) {
        for key in self.study_sources(i) {
            if done.insert(key.clone()) {
                self.publish_source_key(&key);
            }
        }
    }

    /// Recomputes the studies whose `input.source` reads study `uid`'s
    /// plots (its values changed, or it came or went).
    fn refresh_dependents(&mut self, uid: u64) {
        let dependents: Vec<usize> = (0..self.studies.len())
            .filter(|i| {
                self.study_sources(*i)
                    .iter()
                    .any(|key| parse_study_source(key).is_some_and(|(u, _)| u == uid))
            })
            .collect();
        for i in dependents {
            self.recompute_study(i);
        }
    }

    fn update_study(&mut self, i: usize) {
        // A worker is running it over the bars (stepping the old instance
        // would mix old and new history), or the last run panicked.
        if self.studies[i].stale || self.studies[i].job.is_some() || self.studies[i].failed {
            return;
        }
        // Sources are published by update_studies, once per plot and frame.
        let (bars, sess, tf) = (&self.bars, &self.sessions, self.tf);
        self.studies[i].inst.update(bars, sess, tf);
        // A request met feed bars it never saw the start of (the run was made
        // before the feed loaded): from_feed returned na and flagged the run,
        // and leaving that na forever would leave the line empty. Run the
        // study again over its history - on a worker when async.
        let needs_replay = self.studies[i]
            .inst
            .latest_state()
            .and_then(|st| st.downcast_ref::<PineStudy>())
            .is_some_and(|p| p.needs_replay());
        if needs_replay {
            self.recompute_study(i);
        }
    }

    /// Hands a study's whole-history run to a worker when it's a script and
    /// the app asked for that. True when the caller must not compute it here.
    fn defer_study(&mut self, i: usize) -> bool {
        // New inputs are a reason to try a script again after a panic.
        self.studies[i].failed = false;
        if !self.async_studies || !self.studies[i].inst.from_factory() {
            self.studies[i].stale = false;
            return false;
        }
        self.studies[i].generation += 1;
        self.studies[i].stale = true;
        true
    }

    fn recompute_study(&mut self, i: usize) {
        if self.defer_study(i) {
            return;
        }
        self.publish_sources(i);
        let (bars, sess, tf) = (&self.bars, &self.sessions, self.tf);
        self.studies[i].inst.recompute(bars, sess, tf);
    }

    /// The next study to send to a worker: one that's waiting, and whose
    /// sources (`input.source`) have already run.
    pub(crate) fn next_study_job(&mut self) -> Option<crate::study_jobs::Job> {
        if !self.async_studies || self.bars.is_empty() {
            return None;
        }
        for i in 0..self.studies.len() {
            if !self.studies[i].stale || self.studies[i].inflight > 0 || self.studies[i].failed || self.stale_source(i)
            {
                continue;
            }
            let Some(factory) = self.studies[i].inst.factory() else {
                // Not a script after all: run it here rather than leave it
                // waiting (a built-in whose factory was dropped).
                self.studies[i].stale = false;
                self.recompute_study(i);
                continue;
            };
            self.publish_sources(i);
            let s = &mut self.studies[i];
            let generation = s.generation;
            s.job = Some(generation);
            s.inflight = s.inflight.saturating_add(1);
            return Some(crate::study_jobs::Job {
                chart: self.id,
                uid: s.uid,
                generation,
                meta: s.meta(),
                inputs: s.inst.inputs.clone(),
                factory,
                bars: self.bars.clone(),
                sessions: self.sessions.clone(),
                tf: self.tf,
            });
        }
        None
    }

    /// Whether a study this one reads is still running.
    fn stale_source(&self, i: usize) -> bool {
        self.study_sources(i).iter().any(|key| {
            parse_study_source(key).is_some_and(|(uid, _)| {
                self.studies
                    .iter()
                    .any(|s| s.uid == uid && (s.stale || s.job.is_some()))
            })
        })
    }

    /// Puts a worker's finished run in place. False when it's for an older
    /// generation (new bars arrived meanwhile) or the study is gone.
    pub(crate) fn install_study_job(&mut self, done: crate::study_jobs::Done) -> bool {
        let Some(i) = self.studies.iter().position(|s| s.uid == done.uid) else {
            return false;
        };
        if self.studies[i].job != Some(done.generation) {
            // A run from before the chart forgot its pending jobs (its data
            // session changed, so this chart id no longer owns the result).
            return false;
        }
        self.studies[i].job = None;
        self.studies[i].inflight = self.studies[i].inflight.saturating_sub(1);
        // A newer generation (new bars, new inputs) makes the result useless;
        // the study waits for the next run instead.
        if self.studies[i].generation != done.generation {
            self.studies[i].stale = true;
            return false;
        }
        self.studies[i].stale = false;
        let Some(inst) = done.inst else {
            // The script panicked on the worker (logged there). Keep the last
            // picture and stop stepping it: replaying it in a frame would
            // panic again, once per frame.
            self.studies[i].failed = true;
            self.study_errors
                .insert(done.uid, "the indicator failed while running".to_string());
            return true;
        };
        self.studies[i].failed = false;
        self.study_errors.remove(&done.uid);
        self.studies[i].inst = inst;
        self.publish_sources(i);
        self.refresh_dependents(done.uid);
        true
    }

    /// New bars for the whole chart: every study runs again from the first
    /// bar (scripts on a worker).
    fn studies_changed(&mut self) {
        for s in &mut self.studies {
            s.generation += 1;
            // A run in flight stays tracked: its result must come back and
            // free the slot (it is dropped as stale), not be forgotten here.
            s.stale = self.async_studies && s.inst.from_factory() && !s.failed;
        }
    }

    /// New inputs for a study: it recomputes from the first bar.
    pub fn set_inputs(&mut self, uid: u64, inputs: &Inputs) {
        let Some(i) = self.studies.iter().position(|s| s.uid == uid) else {
            return;
        };
        // Keeps how the study is built (a script's factory, or outputs
        // that come from a Python process).
        let was = self.studies[i].inst.levels();
        // A link that would close a loop is not taken: the two studies would
        // wait for each other and never run. (The dialog already stops the
        // user from picking one; this covers saved layouts and scripts.)
        let mut inputs = inputs.clone();
        let mut looped = false;
        for spec in self.studies[i]
            .meta()
            .inputs
            .iter()
            .filter(|spec| matches!(spec.kind, InputKind::Source))
        {
            let Some(Value::Text(t)) = inputs.values.get(spec.id) else {
                continue;
            };
            let Some((v, _)) = parse_study_source(t) else {
                continue;
            };
            if v == uid || self.reaches(v, uid) {
                inputs.set(spec.id, Value::Text("close".to_string()));
                looped = true;
            }
        }
        if looped {
            crate::diag::crumb(format!(
                "an input.source loop on chart {}: study {uid} keeps a bar field",
                self.id
            ));
        }
        self.studies[i].inst = self.studies[i].inst.with_inputs(&inputs);
        self.studies[i].generation += 1;
        self.recompute_study(i);
        self.refresh_dependents(uid);
        self.break_source_cycles();
        {
            let s = &mut self.studies[i];
            // Levels follow the inputs they're made of, unless they've
            // been set by hand in the Style tab.
            for ((h, was), now) in s.look.hlines.iter_mut().zip(was).zip(s.inst.levels()) {
                if h.value == was.0 && now.0.is_finite() {
                    h.value = now.0;
                }
                if let (Some(a), Some(b)) = (was.1, now.1)
                    && h.color.0 == a
                {
                    h.color.0 = b;
                }
            }
        }
        self.touch();
    }

    /// Re-steps every study on the current bars, publishing the other
    /// indicators' plots `input.source` reads first (data or a feed
    /// changed, without recomputing the whole history).
    pub(crate) fn update_studies(&mut self) {
        // A study that reads another one's plots steps after it, so it sees
        // this bar's values, not the previous one's. Each source plot is
        // copied into the shared map once per frame however many studies read
        // it: the data is shared through the map's Arc, not cloned per reader.
        let mut published: std::collections::HashSet<String> = std::collections::HashSet::new();
        for i in self.study_order() {
            self.publish_sources_once(i, &mut published);
            self.update_study(i);
        }
    }

    fn recompute_all(&mut self) {
        // Sources first, so a consumer recomputes against this series' values.
        for i in self.study_order() {
            self.recompute_study(i);
        }
    }

    pub fn last_index(&self) -> f64 {
        self.bars.len() as f64 - 1.0
    }

    /// Whether the view shows the latest bar (and should keep following it).
    pub fn following(&self) -> bool {
        self.view.right >= self.last_index()
    }

    /// The newest price on the chart, unless it's replaying the past.
    /// How long ago the newest bar last changed (None before any data).
    pub fn moved_ago(&self) -> Option<std::time::Duration> {
        self.moved.map(|m| m.elapsed())
    }

    pub fn last_price(&self) -> Option<f64> {
        (!self.replaying()).then(|| self.raw.last().map(|b| b.close)).flatten()
    }

    /// A quote that arrived after the chart's last update: moved into the
    /// forming bar, so the chart and the watchlist show the same price.
    /// Ignored once that bar's period is over (the quote may belong to the
    /// next one).
    pub fn take_quote(&mut self, price: f64, now_ms: i64) {
        let Some(&last) = self.raw.last() else { return };
        let span = self.tf.millis().unwrap_or(31 * 86_400_000);
        if self.replaying() || !price.is_finite() || price <= 0.0 || last.close == price || now_ms >= last.time + span {
            return;
        }
        let bar = Bar {
            close: price,
            high: last.high.max(price),
            low: last.low.min(price),
            ..last
        };
        self.apply(Event::Tick { chart: self.id, bar });
    }

    /// How long a live chart's prices have gone without moving while its
    /// market is open, once that's long enough to mention (5 minutes).
    /// Quiet symbols can go that long without a trade, so it's said as a
    /// fact, not an error.
    pub fn stale_for(&self, now_ms: i64) -> Option<std::time::Duration> {
        let quiet = self.moved?.elapsed();
        (self.status == Status::Live
            && !self.replaying()
            && quiet >= STALE_AFTER
            && steadily_open(&self.symbol, now_ms))
        .then_some(quiet)
    }

    /// This symbol's funding rate and next payment, when it's a perpetual.
    pub fn funding_now(&self) -> Option<(f64, i64)> {
        self.funding
            .as_ref()
            .filter(|(id, ..)| *id == self.symbol.id)
            .map(|(_, r, t)| (*r, *t))
    }

    /// Prices Yahoo is known to lack, said under the legend: BSE listings
    /// whose daily history is a single bar (most of them, Nov 2026), and
    /// an Indian special session (Muhurat trading) its bars skip, for a
    /// month after it, when this chart has no bars from it.
    pub fn data_gap(&self, now_ms: i64) -> Option<String> {
        use opentern_core::calendar::{self, Market};
        // Not waiting for `Live`: Yahoo's charts say Loading until the
        // first poll, 30 s after the history is already showing.
        if self.raw.is_empty() {
            return None;
        }
        let exchange = self.symbol.exchange();
        if !matches!(exchange, "NSE" | "BSE") || self.symbol.kind != opentern_core::AssetKind::Stock {
            return None;
        }
        if exchange == "BSE" && !self.tf.is_intraday() && self.raw.len() <= 2 {
            return Some(msg!(
                "Yahoo has no daily history for this BSE listing. NSE:{} has it.",
                self.symbol.ticker()
            ));
        }
        if !(self.tf.is_intraday() || self.tf.unit == opentern_core::Unit::Day) {
            return None;
        }
        let first = self.raw.first()?.time;
        let (day, open, close) = calendar::special_sessions(Market::India)
            .into_iter()
            .rfind(|(_, open, _)| *open <= now_ms)
            .filter(|(_, open, _)| now_ms - open < 30 * 86_400_000 && *open >= first)?;
        let midnight = crate::chart::utc_midnight(day);
        let has = if self.tf.is_intraday() {
            self.raw.iter().any(|b| b.time >= open && b.time < close)
        } else {
            self.raw.iter().any(|b| b.time == midnight)
        };
        if has {
            return None;
        }
        let name = calendar::special(Market::India, day).map_or(nt!("A special session"), |s| s.2);
        Some(msg!(
            "Yahoo's prices skip {name} on {}: it isn't on this chart.",
            day.strftime("%-d %b %Y")
        ))
    }

    /// Applies a data event meant for this chart.
    pub fn apply(&mut self, e: Event) {
        let newest = match &e {
            Event::Bars { bars, .. } => bars.last(),
            Event::Tick { bar, .. } => Some(bar),
            _ => None,
        };
        if let Some(b) = newest
            && self
                .newest
                .is_none_or(|n| b.time > n.time || (b.time == n.time && *b != n))
        {
            self.newest = Some(*b);
            self.moved = Some(std::time::Instant::now());
        }
        if self.replay_absorb(&e) {
            return;
        }
        if matches!(e, Event::Bars { .. } | Event::Tick { .. }) {
            self.data_version += 1;
        }
        match e {
            Event::Bars { bars, complete, .. } => self.replace_bars(bars, complete),
            Event::Tick { bar, .. } => self.tick(bar),
            Event::Status { status, .. } => self.status = status,
            Event::Lot { min_qty, .. } => {
                self.symbol.min_qty = min_qty;
                self.touch();
            }
            Event::Corporate { corporate, .. } => {
                self.corporate = Some(corporate);
                if self.adj {
                    self.rebuild();
                }
            }
            _ => {}
        }
    }

    fn replace_bars(&mut self, bars: Vec<Bar>, complete: bool) {
        let was_empty = self.bars.is_empty();
        // Older history arrived at the front: keep the view where it was.
        let shift = match (self.bars.first(), bars.first()) {
            (Some(old), Some(_)) => bars.iter().position(|b| b.time == old.time).unwrap_or(0) as f64,
            _ => 0.0,
        };
        let following = self.following();
        self.raw = bars;
        self.bars = self.display();
        self.complete = complete;
        self.asked_more = false;
        self.sessions = sessions(&self.bars, self.tf, &self.sym_tz);
        self.studies_changed();
        self.recompute_all();
        if was_empty || following {
            self.view.right = self.last_index() + RIGHT_MARGIN;
        } else {
            self.view.right += shift;
        }
    }

    fn tick(&mut self, bar: Bar) {
        let following = self.following();
        // The newest bars are never scaled (no dividend comes after them).
        match self.raw.last_mut() {
            Some(last) if last.time == bar.time => *last = bar,
            Some(last) if last.time > bar.time => return,
            _ => self.raw.push(bar),
        }
        let bar = match self.style.transform(&[]) {
            style::Transform::None => bar,
            style::Transform::HeikinAshi => {
                let n = self.bars.len();
                let prev = match self.bars.last() {
                    Some(l) if l.time == bar.time => n.checked_sub(2).map(|i| self.bars[i]),
                    l => l.copied(),
                };
                transform::ha_bar(prev.as_ref(), &bar)
            }
            // Bricks, lines and columns: built again from all the bars.
            _ => {
                self.rebuild();
                if following {
                    self.view.right = self.last_index() + RIGHT_MARGIN;
                }
                return;
            }
        };
        match self.bars.last_mut() {
            Some(last) if last.time == bar.time => *last = bar,
            Some(last) if last.time > bar.time => return,
            _ => {
                self.bars.push(bar);
                let new_session = match self.bars.len() {
                    1 => true,
                    n => {
                        let day = |t: i64| {
                            jiff::Timestamp::from_millisecond(t)
                                .map(|x| x.to_zoned(self.sym_tz.clone()).date())
                                .ok()
                        };
                        !self.tf.is_intraday() || day(self.bars[n - 2].time) != day(bar.time)
                    }
                };
                self.sessions.push(new_session);
                if following {
                    self.view.right += 1.0;
                }
            }
        }
        self.update_studies();
    }

    /// The bars to show: raw (or adjusted for dividends), then changed by
    /// the chart type (Heikin Ashi, Renko, …).
    fn display(&mut self) -> Vec<Bar> {
        let base = self.adjusted();
        self.built_for = self.style.transform_key();
        let tr = self.style.transform(&base);
        self.brick = match tr {
            style::Transform::Renko(b) | style::Transform::Kagi(b) | style::Transform::PointFigure(b, _) => b,
            _ => 0.0,
        };
        match tr {
            style::Transform::None => base,
            style::Transform::HeikinAshi => transform::heikin_ashi(&base),
            style::Transform::Renko(b) => transform::renko(&base, b),
            style::Transform::LineBreak(n) => transform::line_break(&base, n),
            style::Transform::Kagi(b) => transform::kagi(&base, b),
            style::Transform::PointFigure(b, r) => transform::point_figure(&base, b, r),
        }
    }

    /// Builds the shown bars again from the raw ones (chart type or ADJ
    /// changed) and recomputes the studies.
    pub fn rebuild(&mut self) {
        let following = self.following();
        self.bars = self.display();
        self.sessions = sessions(&self.bars, self.tf, &self.sym_tz);
        self.studies_changed();
        self.recompute_all();
        self.data_version += 1;
        if following {
            self.view.right = self.last_index() + RIGHT_MARGIN;
        }
    }

    /// Rebuilds when the chart type's transform changed (after a style edit).
    pub fn style_changed(&mut self) {
        if self.style.transform_key() != self.built_for {
            self.rebuild();
        }
    }

    /// The bars to show: raw, or adjusted for dividends.
    fn adjusted(&self) -> Vec<Bar> {
        match (&self.corporate, self.adj) {
            (Some(c), true) if !c.dividends.is_empty() => {
                opentern_data::yahoo::dividend_adjust(&self.raw, &c.dividends, &self.sym_tz)
            }
            _ => self.raw.clone(),
        }
    }

    /// Whether EXT applies here: a US stock or fund, intraday.
    pub fn can_ext(&self) -> bool {
        self.tf.is_intraday()
            && opentern_core::calendar::Market::of(&self.symbol) == opentern_core::calendar::Market::Us
    }

    /// Whether pre- and after-hours bars are shown (and shaded).
    pub fn shows_ext(&self) -> bool {
        self.ext && self.can_ext()
    }

    /// The pre-market or after-hours price while those hours are on (an
    /// old one from earlier hours is dropped).
    pub fn extended_now(&self) -> Option<opentern_data::yahoo::Ext> {
        let e = self.extended?;
        (e.fresh(jiff::Timestamp::now().as_millisecond()) && !self.replaying()).then_some(e)
    }

    /// Turns dividend adjustment on or off.
    pub fn set_adj(&mut self, on: bool) {
        if self.adj == on {
            return;
        }
        self.adj = on;
        self.rebuild();
        self.touch();
    }

    /// True once per approach to the start of loaded history.
    pub fn wants_more(&mut self, first_visible: f64) -> bool {
        if self.complete || self.asked_more || self.bars.is_empty() || self.replaying() {
            return false;
        }
        if first_visible < 50.0 {
            self.asked_more = true;
            return true;
        }
        false
    }

    /// Decimals for prices on this chart.
    pub fn precision(&self) -> usize {
        self.style
            .precision
            .map(|p| p as usize)
            .unwrap_or_else(|| self.symbol.precision())
    }

    /// Fits `fit_days` of history to `width` pixels, once there are bars.
    pub fn fit_range(&mut self, width: f32) {
        let (Some(days), Some(last)) = (self.fit_days, self.bars.last()) else {
            return;
        };
        let from = match days {
            -1 => i64::MIN,
            0 => {
                let z = jiff::Timestamp::now().to_zoned(TimeZone::UTC);
                jiff::civil::date(z.year(), 1, 1)
                    .to_zoned(TimeZone::UTC)
                    .map(|d| d.timestamp().as_millisecond())
                    .unwrap_or(i64::MIN)
            }
            d => last.time - d * 86_400_000,
        };
        let count = self.bars.iter().filter(|b| b.time >= from).count().max(10) as f32;
        self.view.bar_w = (width / (count + RIGHT_MARGIN as f32)).clamp(0.4, 80.0);
        self.view.right = self.last_index() + RIGHT_MARGIN;
        for p in &mut self.panes {
            p.scale.auto = true;
        }
        self.fit_days = None;
    }

    pub fn next_drawing_id(&self) -> u64 {
        self.drawings.iter().map(|d| d.id).max().unwrap_or(0) + 1
    }

    /// Remembers the drawings as they are, before a change (for undo).
    pub fn push_undo(&mut self) {
        self.undo.push(self.drawings.clone());
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.drawings, prev));
        self.drawings_changed += 1;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.drawings, next));
        self.drawings_changed += 1;
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Swaps in another symbol's drawings (history doesn't carry over).
    pub fn set_drawings(&mut self, list: Vec<draw::Drawing>) {
        self.drawings = list;
        self.undo.clear();
        self.redo.clear();
    }

    /// Scrolls to the latest bar and puts every scale back on auto.
    pub fn reset_view(&mut self) {
        self.view.right = self.last_index() + RIGHT_MARGIN;
        self.view.bar_w = 8.0;
        for p in &mut self.panes {
            p.scale.auto = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentern_series::builtins::by_id;

    fn bars(n: usize, start: i64) -> Vec<Bar> {
        (0..n)
            .map(|i| {
                let x = (start + i as i64) as f64;
                let c = 100.0 + (x * 0.1).sin() * 5.0;
                Bar {
                    time: (start + i as i64) * 3_600_000,
                    open: c - 0.5,
                    high: c + 1.0,
                    low: c - 1.0,
                    close: c,
                    volume: 10.0,
                }
            })
            .collect()
    }

    fn chart() -> Chart {
        let sym = opentern_core::starter_watchlist().remove(0);
        Chart::new(1, sym, Timeframe::parse("1h").unwrap())
    }

    /// Two indicators linked the TradingView way: the consumer's
    /// input.source names the other study's plot, and the chart publishes
    /// that plot's values before the consumer runs.
    #[test]
    fn an_input_source_reads_another_studys_plot() {
        let mut c = chart();
        let b = bars(60, 0);
        c.apply(Event::Bars {
            chart: 1,
            bars: b.clone(),
            complete: true,
        });
        // Scripts compiled for the chart share its sources map (the app's
        // `pine_env` does the same).
        let env = opentern_pine::Env {
            sources: c.sources.clone(),
            ..Default::default()
        };
        let src = opentern_pine::compile(
            "//@version=6\nindicator(\"src\")\nplot(close * 2, \"Sig\")",
            "src.pine",
            env.clone(),
        )
        .unwrap();
        let src_uid = c.add_instance(
            Instance::with_factory(src.meta(), &Inputs::default(), src.factory()),
            StudyLook::defaults(src.meta()),
            None,
            true,
        );
        let con = opentern_pine::compile(
            "//@version=6\nindicator(\"con\")\ns = input.source(close, \"S\")\nplot(s + s[1])",
            "con.pine",
            env,
        )
        .unwrap();
        let mut inputs = Inputs::default();
        inputs.set("s", Value::Text(opentern_pine::study_source_key(src_uid, 0)));
        let con_uid = c.add_instance(
            Instance::with_factory(con.meta(), &inputs, con.factory()),
            StudyLook::defaults(con.meta()),
            None,
            true,
        );
        let source = c.studies.iter().find(|s| s.uid == src_uid).unwrap();
        let consumer = c.studies.iter().find(|s| s.uid == con_uid).unwrap();
        assert_eq!(source.inst.out.plots[0][10], b[10].close * 2.0);
        let want = b[10].close * 2.0 + b[9].close * 2.0;
        assert!(
            (consumer.inst.out.plots[0][10] - want).abs() < 1e-9,
            "{}",
            consumer.inst.out.plots[0][10]
        );
        let published = c.sources.read().unwrap();
        let series = published.get(&opentern_pine::study_source_key(src_uid, 0)).unwrap();
        assert_eq!(series.len(), b.len());
    }

    /// A script's whole-history run goes to a worker: the chart keeps its old
    /// outputs until the run lands, a run for older bars is dropped, and the
    /// same study runs only once at a time.
    #[test]
    fn a_script_runs_on_a_worker_and_lands_while_still_current() {
        let mut c = chart();
        c.async_studies = true;
        let b = bars(60, 0);
        c.apply(Event::Bars {
            chart: 1,
            bars: b.clone(),
            complete: true,
        });
        let script = opentern_pine::compile(
            "//@version=6\nindicator(\"w\")\nplot(close * 2, \"x2\")",
            "w.pine",
            opentern_pine::Env::default(),
        )
        .unwrap();
        let uid = c.add_instance(
            Instance::with_factory(script.meta(), &Inputs::default(), script.factory()),
            StudyLook::defaults(script.meta()),
            None,
            true,
        );
        let i = c.studies.iter().position(|s| s.uid == uid).unwrap();
        assert!(c.studies[i].stale, "a script waits for a worker");
        let job = c.next_study_job().expect("a job for the script");
        assert_eq!((job.chart, job.uid), (c.id, uid));
        assert!(c.next_study_job().is_none(), "one run at a time");
        let done = crate::study_jobs::Done {
            chart: job.chart,
            uid: job.uid,
            generation: job.generation,
            inst: crate::study_jobs::run(&job),
        };
        assert!(c.install_study_job(done), "the run lands");
        assert!(!c.studies[i].stale);
        let out = &c.studies[i].inst.out.plots[0];
        assert_eq!(out.len(), c.bars.len());
        assert!((out[10] - b[10].close * 2.0).abs() < 1e-9);

        // New bars while a run is in flight: the old result is dropped, and
        // no second run starts until it has come back (one at a time).
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(61, 0),
            complete: true,
        });
        let job = c.next_study_job().expect("a run over the new bars");
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(62, 0),
            complete: true,
        });
        assert!(c.next_study_job().is_none(), "the run over 61 bars is still in flight");
        let done = crate::study_jobs::Done {
            chart: job.chart,
            uid: job.uid,
            generation: job.generation,
            inst: crate::study_jobs::run(&job),
        };
        assert!(!c.install_study_job(done), "an older run's result is dropped");
        assert!(c.studies[i].stale);
        assert!(c.next_study_job().is_some(), "and the study runs again");
    }

    /// A worker run that panicked must not be replayed in the frame: the study
    /// keeps its last picture until its inputs change.
    #[test]
    fn a_panicked_run_stops_the_study_until_inputs_change() {
        let mut c = chart();
        c.async_studies = true;
        let b = bars(20, 0);
        c.apply(Event::Bars {
            chart: 1,
            bars: b.clone(),
            complete: true,
        });
        let script = opentern_pine::compile(
            "//@version=6\nindicator(\"p\")\nplot(close)",
            "p.pine",
            opentern_pine::Env::default(),
        )
        .unwrap();
        let uid = c.add_instance(
            Instance::with_factory(script.meta(), &Inputs::default(), script.factory()),
            StudyLook::defaults(script.meta()),
            None,
            true,
        );
        let i = c.studies.iter().position(|s| s.uid == uid).unwrap();
        let job = c.next_study_job().expect("a job");
        let done = crate::study_jobs::Done {
            chart: job.chart,
            uid: job.uid,
            generation: job.generation,
            inst: None,
        };
        assert!(c.install_study_job(done));
        assert!(c.studies[i].failed);
        assert!(c.study_errors.contains_key(&uid));
        // A tick skips it instead of replaying the whole history inline.
        c.apply(Event::Tick {
            chart: 1,
            bar: Bar {
                close: b[19].close + 1.0,
                high: b[19].high + 1.0,
                ..b[19]
            },
        });
        assert_eq!(c.studies[i].inst.out.plots[0].len(), 0);
        // New inputs are a reason to try again.
        c.set_inputs(uid, &Inputs::default());
        assert!(!c.studies[i].failed);
        assert!(c.studies[i].stale);
    }

    /// A request that met a feed it had never seen flagged itself: the study
    /// must run again with the feed instead of leaving the line na forever.
    #[test]
    fn a_run_that_met_a_feed_is_run_again_with_it() {
        let mut c = chart();
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(60, 0),
            complete: true,
        });
        let feeds = opentern_pine::Feeds::default();
        let env = opentern_pine::Env {
            feeds: feeds.clone(),
            ..Default::default()
        };
        let script = opentern_pine::compile(
            "//@version=6\nindicator(\"f\")\nplot(request.security(\"ETHUSDT\", \"5\", close))",
            "f.pine",
            env,
        )
        .unwrap();
        let uid = c.add_instance(
            Instance::with_factory(script.meta(), &Inputs::default(), script.factory()),
            StudyLook::defaults(script.meta()),
            None,
            true,
        );
        let i = c.studies.iter().position(|s| s.uid == uid).unwrap();
        let tf = Timeframe::parse("5").unwrap();
        let feed: Vec<Bar> = (0..900)
            .map(|k| {
                let t = k as i64 * 300_000;
                Bar {
                    time: t,
                    open: 100.0,
                    high: 101.0,
                    low: 99.0,
                    close: 100.0 + (k % 7) as f64,
                    volume: 1.0,
                }
            })
            .collect();
        feeds
            .write()
            .unwrap()
            .insert(opentern_pine::feed_key("ETHUSDT", tf), std::sync::Arc::new(feed));
        c.update_studies();
        let finite = c.studies[i].inst.out.plots[0].iter().filter(|v| v.is_finite()).count();
        assert!(finite > 10, "the study ran again with the feed ({finite} values)");
    }

    /// Two indicators that read each other can never settle: a link that would
    /// close the loop goes back to a bar field.
    #[test]
    fn input_source_loops_are_broken() {
        let mut c = chart();
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(30, 0),
            complete: true,
        });
        let a = opentern_pine::compile(
            "//@version=6\nindicator(\"A\")\ns = input.source(close, \"S\")\nplot(s)",
            "A.pine",
            opentern_pine::Env::default(),
        )
        .unwrap();
        let b = opentern_pine::compile(
            "//@version=6\nindicator(\"B\")\ns = input.source(close, \"S\")\nplot(s)",
            "B.pine",
            opentern_pine::Env::default(),
        )
        .unwrap();
        let ua = c.add_instance(
            Instance::with_factory(a.meta(), &Inputs::default(), a.factory()),
            StudyLook::defaults(a.meta()),
            None,
            true,
        );
        let ub = c.add_instance(
            Instance::with_factory(b.meta(), &Inputs::default(), b.factory()),
            StudyLook::defaults(b.meta()),
            None,
            true,
        );
        let mut ia = Inputs::default();
        ia.set("s", Value::Text(opentern_pine::study_source_key(ub, 0)));
        c.set_inputs(ua, &ia);
        assert!(c.reaches(ua, ub), "A reads B");
        let mut ib = Inputs::default();
        ib.set("s", Value::Text(opentern_pine::study_source_key(ua, 0)));
        c.set_inputs(ub, &ib);
        let ibi = c.studies.iter().position(|s| s.uid == ub).unwrap();
        assert!(c.study_sources(ibi).is_empty(), "the closing link was reset");
        assert!(!c.reaches(ub, ua));
        assert!(c.reaches(ua, ub));
    }

    /// A chart whose data session changes cannot receive runs already in
    /// flight: it forgets them (and their results) and queues again.
    #[test]
    fn forgetting_pending_runs_lets_the_study_queue_again() {
        let mut c = chart();
        c.async_studies = true;
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(20, 0),
            complete: true,
        });
        let script = opentern_pine::compile(
            "//@version=6\nindicator(\"x\")\nplot(close)",
            "x.pine",
            opentern_pine::Env::default(),
        )
        .unwrap();
        let uid = c.add_instance(
            Instance::with_factory(script.meta(), &Inputs::default(), script.factory()),
            StudyLook::defaults(script.meta()),
            None,
            true,
        );
        let job = c.next_study_job().expect("a job");
        c.forget_pending_jobs();
        assert!(c.next_study_job().is_some(), "the study queues for the new session");
        let done = crate::study_jobs::Done {
            chart: job.chart,
            uid: job.uid,
            generation: job.generation,
            inst: crate::study_jobs::run(&job),
        };
        assert!(!c.install_study_job(done), "a run for the old session is ignored");
        let _ = uid;
    }

    /// Two studies reading the same source plot copy it into the shared map
    /// once in a frame, not once per reader (they share the same Arc).
    #[test]
    fn a_frame_publishes_each_source_plot_once() {
        use std::sync::atomic::Ordering;
        let mut c = chart();
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(20, 0),
            complete: true,
        });
        let env = opentern_pine::Env {
            sources: c.sources.clone(),
            ..Default::default()
        };
        let src = opentern_pine::compile(
            "//@version=6\nindicator(\"src\")\nplot(close * 2, \"Sig\")",
            "src.pine",
            env.clone(),
        )
        .unwrap();
        let src_uid = c.add_instance(
            Instance::with_factory(src.meta(), &Inputs::default(), src.factory()),
            StudyLook::defaults(src.meta()),
            None,
            true,
        );
        let con = opentern_pine::compile(
            "//@version=6\nindicator(\"con\")\ns = input.source(close, \"S\")\nplot(s)",
            "con.pine",
            env,
        )
        .unwrap();
        let mut inputs = Inputs::default();
        inputs.set("s", Value::Text(opentern_pine::study_source_key(src_uid, 0)));
        let mut consumers = Vec::new();
        for _ in 0..2 {
            consumers.push(c.add_instance(
                Instance::with_factory(con.meta(), &inputs, con.factory()),
                StudyLook::defaults(con.meta()),
                None,
                true,
            ));
        }
        c.publish_calls.store(0, Ordering::Relaxed);
        c.update_studies();
        assert_eq!(
            c.publish_calls.load(Ordering::Relaxed),
            1,
            "each source plot is copied once a frame"
        );
        let source = c.studies.iter().find(|s| s.uid == src_uid).unwrap();
        let want = *source.inst.out.plots[0].last().unwrap();
        for uid in consumers {
            let s = c.studies.iter().find(|s| s.uid == uid).unwrap();
            assert!((s.inst.out.plots[0].last().unwrap() - want).abs() < 1e-9);
        }
    }
    /// A study that reads another one steps after it, so it sees this bar.
    #[test]
    fn studies_step_in_dependency_order() {
        let mut c = chart();
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(20, 0),
            complete: true,
        });
        let rsi = by_id("rsi").unwrap();
        let rsi_uid = c.add_study(rsi, &rsi.default_inputs(), StudyLook::defaults(rsi), None);
        let script = opentern_pine::compile(
            "//@version=6\nindicator(\"c\")\ns = input.source(close, \"S\")\nplot(s)",
            "c.pine",
            opentern_pine::Env::default(),
        )
        .unwrap();
        let mut inputs = Inputs::default();
        inputs.set("s", Value::Text(opentern_pine::study_source_key(rsi_uid, 0)));
        let con_uid = c.add_instance(
            Instance::with_factory(script.meta(), &inputs, script.factory()),
            StudyLook::defaults(script.meta()),
            None,
            true,
        );
        let order = c.study_order();
        let pos = |u: u64| order.iter().position(|i| c.studies[*i].uid == u).unwrap();
        assert!(pos(rsi_uid) < pos(con_uid));
    }
    /// A link by study uid must survive a layout save and load.
    #[test]
    fn a_saved_layout_keeps_study_uids() {
        let mut c = chart();
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(10, 0),
            complete: true,
        });
        let meta = by_id("rsi").unwrap();
        let uid = c.add_study(meta, &meta.default_inputs(), StudyLook::defaults(meta), None);
        let back = Chart::from_state(1, c.state());
        assert!(back.studies.iter().any(|s| s.uid == uid), "uids are saved");
    }

    #[test]
    fn a_live_chart_whose_prices_stop_moving_says_so() {
        let mut c = chart();
        assert!(c.symbol.id.starts_with("BINANCE:"), "crypto: always open");
        let now = jiff::Timestamp::now().as_millisecond();
        let b = bars(3, 0);
        c.apply(Event::Bars {
            chart: 1,
            bars: b.clone(),
            complete: false,
        });
        c.apply(Event::Status {
            chart: 1,
            status: Status::Live,
        });
        assert_eq!(c.stale_for(now), None, "just arrived");
        let long_ago = std::time::Instant::now() - STALE_AFTER - std::time::Duration::from_secs(60);
        c.moved = Some(long_ago);
        assert!(c.stale_for(now).is_some_and(|d| d >= STALE_AFTER));
        // The same bar again is no news.
        c.apply(Event::Tick { chart: 1, bar: b[2] });
        assert!(c.stale_for(now).is_some());
        // A changed price is.
        c.apply(Event::Tick {
            chart: 1,
            bar: Bar {
                close: b[2].close + 1.0,
                ..b[2]
            },
        });
        assert_eq!(c.stale_for(now), None);
        // Offline says so itself.
        c.moved = Some(long_ago);
        c.apply(Event::Status {
            chart: 1,
            status: Status::Offline("x".into()),
        });
        assert_eq!(c.stale_for(now), None);
    }

    #[test]
    fn known_gaps_in_yahoos_indian_prices_are_said() {
        use opentern_core::{AssetKind, Symbol};
        let ms = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_millisecond();
        let day = |d: &str| ms(&format!("{d}T00:00:00Z"));
        let bar = |t: i64| Bar {
            time: t,
            open: 1.0,
            high: 1.0,
            low: 1.0,
            close: 1.0,
            volume: 1.0,
        };
        let open = |id: &str, tf: &str, bars: Vec<Bar>| {
            let sym = Symbol {
                kind: AssetKind::Stock,
                timezone: "Asia/Kolkata".into(),
                ..Symbol::bare(id)
            };
            let mut c = Chart::new(1, sym, Timeframe::parse(tf).unwrap());
            c.apply(Event::Bars {
                chart: 1,
                bars,
                complete: true,
            });
            c.apply(Event::Status {
                chart: 1,
                status: Status::Live,
            });
            c
        };
        let now = ms("2026-11-12T06:00:00Z");
        // BSE daily history that's one bar.
        let c = open("BSE:INFY", "1D", vec![bar(day("2026-11-12"))]);
        assert!(c.data_gap(now).unwrap().contains("NSE:INFY"));
        // Muhurat trading on Sunday 8 Nov 2026, missing between Friday and Monday.
        let days = vec![bar(day("2026-11-06")), bar(day("2026-11-09")), bar(day("2026-11-10"))];
        let c = open("NSE:INFY", "1D", days.clone());
        assert!(c.data_gap(now).unwrap().contains("8 Nov 2026"), "{:?}", c.data_gap(now));
        let mut with = days.clone();
        with.insert(1, bar(day("2026-11-08")));
        assert_eq!(open("NSE:INFY", "1D", with).data_gap(now), None, "built from the quote");
        // Over a month later, or a chart that starts after it: nothing to say.
        assert_eq!(c.data_gap(ms("2026-12-20T06:00:00Z")), None);
        assert_eq!(open("NSE:INFY", "1D", days[1..].to_vec()).data_gap(now), None);
        // Intraday: no bar within the session's window.
        let c = open(
            "NSE:INFY",
            "15m",
            vec![bar(ms("2026-11-06T09:00:00Z")), bar(ms("2026-11-09T04:00:00Z"))],
        );
        assert!(c.data_gap(now).is_some());
        let c = open(
            "NSE:INFY",
            "15m",
            vec![bar(ms("2026-11-06T09:00:00Z")), bar(ms("2026-11-08T09:00:00Z"))],
        );
        assert_eq!(c.data_gap(now), None);
        // US stocks and weekly charts: never.
        assert_eq!(open("NSE:INFY", "1W", days).data_gap(now), None);
    }

    #[test]
    fn a_closed_market_is_never_stale() {
        let sym = opentern_core::Symbol::bare("NASDAQ:AAPL");
        let mut c = Chart::new(1, sym.clone(), Timeframe::parse("1h").unwrap());
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(3, 0),
            complete: false,
        });
        c.apply(Event::Status {
            chart: 1,
            status: Status::Live,
        });
        c.moved = Some(std::time::Instant::now() - STALE_AFTER * 3);
        // Saturday 14 Nov 2026, noon in New York; and Monday 16 Nov at 09:32,
        // two minutes after the open (the night's quiet doesn't count).
        let sat = "2026-11-14T17:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        let open = "2026-11-16T14:32:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        let later = "2026-11-16T15:30:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond();
        assert_eq!(c.stale_for(sat), None);
        assert_eq!(c.stale_for(open), None);
        assert!(c.stale_for(later).is_some());
        assert!(!steadily_open(&sym, sat));
    }

    fn add(c: &mut Chart, id: &str) -> u64 {
        let m = by_id(id).unwrap();
        c.add_study(m, &m.default_inputs(), StudyLook::defaults(m), None)
    }

    #[test]
    fn pane_studies_get_their_own_pane_and_it_goes_with_them() {
        let mut c = chart();
        add(&mut c, "sma");
        let rsi = add(&mut c, "rsi");
        add(&mut c, "macd");
        assert_eq!(c.panes.len(), 3);
        c.remove_study(rsi);
        assert_eq!(c.panes.len(), 2);
        assert!(
            c.studies
                .iter()
                .all(|s| s.pane == 0 || c.panes.iter().any(|p| p.id == s.pane))
        );
    }

    #[test]
    fn state_round_trips_through_json() {
        let mut c = chart();
        add(&mut c, "bb");
        let rsi = add(&mut c, "rsi");
        c.study_mut(rsi).unwrap().look.plots[0].width = 3;
        c.style.up_body = opentern_series::Rgba::hex(0x123456);
        let json = serde_json::to_string(&c.state()).unwrap();
        let back = Chart::from_state(2, serde_json::from_str(&json).unwrap());
        assert_eq!(back.studies.len(), 2);
        assert_eq!(back.panes.len(), 2);
        assert_eq!(back.style.up_body, c.style.up_body);
        let r = back.studies.iter().find(|s| s.meta().id == "rsi").unwrap();
        assert_eq!(r.look.plots[0].width, 3);
        // A layout naming a study that doesn't exist still loads.
        let json = json.replace("\"rsi\"", "\"no-such-study\"");
        let back = Chart::from_state(3, serde_json::from_str(&json).unwrap());
        assert_eq!(back.studies.len(), 1);
        assert_eq!(back.panes.len(), 1);
    }

    #[test]
    fn live_ticks_match_a_full_recompute() {
        let all = bars(400, 0);
        let mut live = chart();
        add(&mut live, "rsi");
        add(&mut live, "macd");
        live.apply(Event::Bars {
            chart: 1,
            bars: all[..300].to_vec(),
            complete: true,
        });
        for b in &all[300..] {
            let mut forming = *b;
            forming.close = forming.open;
            live.apply(Event::Tick { chart: 1, bar: forming });
            live.apply(Event::Tick { chart: 1, bar: *b });
        }
        let mut full = chart();
        add(&mut full, "rsi");
        add(&mut full, "macd");
        full.apply(Event::Bars {
            chart: 1,
            bars: all.clone(),
            complete: true,
        });
        assert_eq!(live.bars, full.bars);
        for (a, b) in live.studies.iter().zip(&full.studies) {
            for (pa, pb) in a.inst.out.plots.iter().zip(&b.inst.out.plots) {
                for (x, y) in pa.iter().zip(pb) {
                    assert!((x.is_nan() && y.is_nan()) || (x - y).abs() < 1e-9);
                }
            }
        }
    }

    #[test]
    fn older_history_keeps_the_view_in_place() {
        let mut c = chart();
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(100, 100),
            complete: false,
        });
        // Scroll back, away from the latest bar.
        c.view.right = 40.0;
        let shown_time = c.bars[40].time;
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(200, 0),
            complete: true,
        });
        assert_eq!(c.bars[c.view.right as usize].time, shown_time);
        assert!(c.complete);
    }

    #[test]
    fn following_view_moves_with_new_bars() {
        let mut c = chart();
        c.apply(Event::Bars {
            chart: 1,
            bars: bars(50, 0),
            complete: true,
        });
        let r = c.view.right;
        c.apply(Event::Tick {
            chart: 1,
            bar: bars(1, 50)[0],
        });
        assert_eq!(c.view.right, r + 1.0);
    }

    #[test]
    fn indicator_template_replaces_studies() {
        let mut c = chart();
        add(&mut c, "volume");
        add(&mut c, "rsi");
        let tpl = StudyTemplate {
            version: 1,
            studies: c.saved_studies(),
            panes: c.panes.clone(),
        };
        let mut other = chart();
        add(&mut other, "macd");
        add(&mut other, "stoch");
        other.apply_study_template(&tpl);
        let ids: Vec<_> = other.studies.iter().map(|s| s.meta().id).collect();
        assert_eq!(ids, ["volume", "rsi"]);
        assert_eq!(other.panes.len(), 2);
    }
}
