//! The AI Trader: a local SAC agent reading the chart's studies.
//!
//! The collector turns the chart's recent bars and study outputs into a
//! fixed-size state (see opentern_ai::state); the agent samples an action; the
//! hard risk guard bounds it; the independent paper account executes it; the
//! result becomes reward and a replay transition. Training happens a batch at a
//! time after a decision, never inside the chart's frame.

use std::collections::VecDeque;
use std::path::PathBuf;

use opentern_ai::action::{Action, CloseReason, Side};
use opentern_ai::config::Config;
use opentern_ai::learning::Learner;
use opentern_ai::paper::{PaperAccount, PaperConfig};
use opentern_ai::reward::{RewardConfig, StepOutcome, reward};
use opentern_ai::risk::{RiskAccount, RiskGuard, RiskLimits};
use opentern_ai::sac::Transition;
use opentern_ai::snapshot::{ChartSnapshot, IndicatorSnapshot, PlotSnapshot};
use opentern_ai::state::{BehaviorView, MAX_CHARTS, StateBuilder};
use serde::{Deserialize, Serialize};

mod panel;

const KEY: &str = "ai_trader";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Tab {
    #[default]
    Overview,
    Decision,
    Charts,
    Trades,
    Learning,
    Settings,
}

impl Tab {
    pub const ALL: [Tab; 6] = [
        Tab::Overview,
        Tab::Decision,
        Tab::Charts,
        Tab::Trades,
        Tab::Learning,
        Tab::Settings,
    ];
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SavedState {
    version: u32,
    cfg: Config,
    limits: RiskLimits,
    paper: PaperConfig,
    bindings: Vec<bool>,
    auto_learn: bool,
    tab: Tab,
}

impl Default for SavedState {
    fn default() -> Self {
        SavedState {
            version: 1,
            cfg: Config::default(),
            limits: RiskLimits::default(),
            paper: PaperConfig::default(),
            bindings: {
                let mut b = vec![false; MAX_CHARTS];
                b[0] = true;
                b
            },
            auto_learn: true,
            tab: Tab::Overview,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DecisionView {
    pub time: i64,
    pub side: Option<Side>,
    pub action: [f32; 5],
    pub margin: f32,
    pub leverage: f32,
    pub stop: f32,
    pub take_profit: f32,
    pub equity: f32,
    pub reward: f32,
}

pub struct AiTrader {
    pub cfg: Config,
    pub limits: RiskLimits,
    pub paper_cfg: PaperConfig,
    pub reward_cfg: RewardConfig,
    pub learner: Learner,
    pub paper: PaperAccount,
    pub running: bool,
    pub auto_learn: bool,
    pub tab: Tab,
    pub bindings: Vec<bool>,
    pub decisions: VecDeque<DecisionView>,
    pub last_decision: Option<DecisionView>,
    pub last_bar: i64,
    /// The newest bar time seen across the charts; frames that beat it are
    /// skipped before the (cloning) snapshot collection.
    pub last_seen: i64,
    pub status: String,
    pub dirty: bool,
    pub model_path: PathBuf,
    pub last_stats: Option<opentern_ai::sac::UpdateStats>,
    pub equity_curve: Vec<f32>,
}

impl AiTrader {
    pub fn load(store: &opentern_core::Store) -> AiTrader {
        let saved = store
            .value(KEY)
            .and_then(|s| serde_json::from_str::<SavedState>(&s).ok())
            .unwrap_or_default();
        let model_path = store.dir().join("ai").join("model.bin");
        let mut learner = Learner::new(saved.cfg.clone());
        if model_path.exists() {
            learner.load(&model_path);
        }
        let mut bindings = saved.bindings;
        bindings.resize(MAX_CHARTS, false);
        let paper = PaperAccount::new(saved.paper.clone());
        AiTrader {
            cfg: saved.cfg,
            limits: saved.limits,
            paper_cfg: saved.paper,
            reward_cfg: RewardConfig::default(),
            learner,
            paper,
            running: false,
            auto_learn: saved.auto_learn,
            tab: saved.tab,
            bindings,
            decisions: VecDeque::new(),
            last_decision: None,
            last_bar: 0,
            last_seen: 0,
            status: String::new(),
            dirty: false,
            model_path,
            last_stats: None,
            equity_curve: Vec::new(),
        }
    }

    pub fn save(&self, store: &mut opentern_core::Store) {
        let saved = SavedState {
            version: 1,
            cfg: self.cfg.clone(),
            limits: self.limits.clone(),
            paper: self.paper_cfg.clone(),
            bindings: self.bindings.clone(),
            auto_learn: self.auto_learn,
            tab: self.tab,
        };
        match serde_json::to_string(&saved) {
            Ok(json) => {
                if let Err(e) = store.set_value(KEY, &json) {
                    crate::diag::crumb(format!("couldn't save the AI Trader settings: {e}"));
                }
            }
            Err(e) => crate::diag::crumb(format!("couldn't encode the AI Trader settings: {e}")),
        }
        self.save_model();
    }

    pub fn save_model(&self) {
        if let Err(e) = self.learner.save(&self.model_path) {
            crate::diag::crumb(format!("couldn't save the AI model: {e}"));
        }
    }

    pub fn reset_account(&mut self) {
        self.paper = PaperAccount::new(self.paper_cfg.clone());
        self.decisions.clear();
        self.last_decision = None;
        self.equity_curve.clear();
        self.last_bar = 0;
        self.last_seen = 0;
        self.status = crate::i18n::tr("Account reset").to_string();
        self.dirty = true;
    }

    fn behavior(&self) -> BehaviorView {
        let last = self.last_decision.as_ref();
        BehaviorView {
            previous_direction: last.map_or(0.0, |d| d.action[0]),
            previous_position: last.map_or(0.0, |d| d.action[1]),
            previous_leverage: last.map_or(0.0, |d| d.action[2]),
            previous_stop: last.map_or(0.0, |d| d.action[3]),
            previous_take_profit: last.map_or(0.0, |d| d.action[4]),
            last_trade_result: self.paper.last_result,
            holding_bars: if self.paper.position.is_some() { 1.0 } else { 0.0 },
            trade_frequency: (self.paper.trades.len() as f32 / 100.0).clamp(0.0, 1.0),
            last_stop_distance: last.map_or(0.0, |d| d.stop),
            last_take_profit_distance: last.map_or(0.0, |d| d.take_profit),
        }
    }

    /// One closed-bar decision. Charts are the snapshots of every chart, in
    /// slot order; bindings pick which ones feed the agent.
    pub fn step(&mut self, charts: &[ChartSnapshot]) {
        if !self.running {
            return;
        }
        let selected: Vec<ChartSnapshot> = charts
            .iter()
            .enumerate()
            .filter(|(i, _)| self.bindings.get(*i).copied().unwrap_or(false))
            .map(|(_, c)| c.clone())
            .collect();
        if selected.is_empty() {
            self.status = crate::i18n::tr("Choose at least one chart").to_string();
            return;
        }
        let primary = &selected[0];
        if primary.timestamp == 0 || primary.timestamp == self.last_bar {
            return;
        }
        self.last_bar = primary.timestamp;
        let Some(bar) = primary.bars.last().copied() else {
            return;
        };
        let price = bar[3] as f64;
        let before_fees = self.paper.fees_paid + self.paper.funding_paid;
        let before_eq = self.paper.equity(price);
        let mut traded = false;
        let mut liquidated = false;
        if self.paper.position.is_some()
            && let Some(reason) = self
                .paper
                .protective_exit(bar[1] as f64, bar[2] as f64, primary.timestamp)
        {
            traded = true;
            liquidated = reason == CloseReason::Liquidation;
        }
        self.paper.accrue_funding(price);
        self.paper.mark(price);
        let account = self.paper.account_view(price);
        let state = StateBuilder::build(&selected, &account, &self.behavior());
        let (action_vec, sampled) = if self.auto_learn {
            let s = self.learner.agent.sample(&state);
            (s.action, true)
        } else {
            (self.learner.act(&state), false)
        };
        let action = Action::from_slice(&action_vec);
        let mapped = action.map(&self.limits.action);
        let liq_dist = self
            .paper
            .liquidation_price()
            .map(|l| ((price - l).abs() / price.max(1e-9)) as f32)
            .unwrap_or(1.0 / mapped.leverage.max(1.0));
        let risk_account = RiskAccount {
            equity: self.paper.equity(price),
            drawdown: self.paper.drawdown,
            liquidation_distance_pct: liq_dist,
        };
        let approved = match RiskGuard::approve(&mapped, &self.limits, &risk_account) {
            Ok(a) => a,
            Err(why) => {
                self.status = format!("{:?}", why);
                None
            }
        };
        if self.paper.apply(approved, price, primary.timestamp) {
            traded = true;
        }
        self.paper.mark(price);
        let after_eq = self.paper.equity(price);
        let after = self.paper.account_view(price);
        let next_state = StateBuilder::build(&selected, &after, &self.behavior());
        let costs = (self.paper.fees_paid + self.paper.funding_paid - before_fees).max(0.0);
        let reward = reward(
            before_eq,
            after_eq,
            self.paper.drawdown,
            StepOutcome {
                traded,
                liquidated,
                costs,
            },
            &self.reward_cfg,
        );
        self.learner.observe(Transition {
            state,
            action: action_vec.clone(),
            reward,
            next_state,
            done: false,
        });
        if self.auto_learn
            && self.learner.ready()
            && let Some(stats) = self.learner.train_once()
        {
            self.last_stats = Some(stats);
        }
        let view = DecisionView {
            time: primary.timestamp,
            side: approved.map(|a| a.side),
            action: [
                action.direction,
                action.position,
                action.leverage,
                action.stop,
                action.take_profit,
            ],
            margin: approved.map_or(0.0, |a| a.margin_ratio),
            leverage: approved.map_or(0.0, |a| a.leverage),
            stop: approved.map_or(0.0, |a| a.stop_pct),
            take_profit: approved.map_or(0.0, |a| a.take_profit_pct),
            equity: after_eq as f32,
            reward,
        };
        self.decisions.push_back(view.clone());
        while self.decisions.len() > 200 {
            self.decisions.pop_front();
        }
        self.equity_curve.push(after_eq as f32);
        if self.equity_curve.len() > 1000 {
            self.equity_curve.remove(0);
        }
        self.status = if sampled {
            crate::i18n::tr("Learning").to_string()
        } else {
            String::new()
        };
        self.last_decision = Some(view);
        if self.learner.updates > 0 && self.learner.updates.is_multiple_of(100) {
            self.save_model();
        }
        let _ = liquidated;
    }
}

/// What the app hands the agent for one chart: recent bars and each visible
/// study's plots, oldest first.
pub fn snapshot(chart: &crate::chart::Chart) -> ChartSnapshot {
    let bars: Vec<[f32; 5]> = chart
        .bars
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
        .collect();
    let mut indicators = Vec::new();
    for s in &chart.studies {
        if !s.visible {
            continue;
        }
        let meta = s.meta();
        let mut plots = Vec::new();
        for (i, spec) in meta.plots.iter().enumerate() {
            let Some(values) = s.inst.out.plots.get(i) else {
                continue;
            };
            let recent: Vec<f32> = values.iter().rev().take(64).rev().map(|v| *v as f32).collect();
            plots.push(PlotSnapshot {
                name: spec.title.to_string(),
                values: recent,
            });
        }
        if !plots.is_empty() {
            indicators.push(IndicatorSnapshot {
                study_id: s.uid,
                name: meta.short.to_string(),
                plots,
            });
        }
    }
    ChartSnapshot {
        chart_id: chart.id,
        symbol: chart.symbol.id.clone(),
        timeframe: chart.tf.label(),
        timestamp: chart.bars.last().map_or(0, |b| b.time),
        bar_closed: chart.complete,
        bars,
        indicators,
    }
}

impl crate::app::App {
    /// Called once a frame by the app: collects the charts' snapshots and lets
    /// the agent make one decision per new closed bar.
    pub(crate) fn poll_ai(&mut self) {
        if !self.ai.running {
            return;
        }
        let n = self.slots.len().max(1);
        // A frame without a new bar on any chart costs one timestamp read, not
        // a copy of every chart's bars and study plots.
        let mut newest = 0i64;
        for i in 0..n {
            self.with_slot(i, |app| {
                if let Some(b) = app.chart.bars.last() {
                    newest = newest.max(b.time);
                }
            });
        }
        if newest <= self.ai.last_seen {
            return;
        }
        self.ai.last_seen = newest;
        let mut snaps = Vec::new();
        for i in 0..n {
            self.with_slot(i, |app| snaps.push(snapshot(&app.chart)));
        }
        self.ai.step(&snaps);
        if self.ai.dirty {
            let ai = &self.ai;
            ai.save(&mut self.store);
            self.ai.dirty = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentern_core::{Bar, Symbol, Timeframe};

    fn chart_with_bars() -> crate::chart::Chart {
        let sym = Symbol::bare("BTCUSDT");
        let mut c = crate::chart::Chart::new(1, sym, Timeframe::parse("5m").unwrap());
        c.bars = (0..50)
            .map(|i| Bar {
                time: i as i64 * 300_000,
                open: 100.0 + i as f64,
                high: 101.0 + i as f64,
                low: 99.0 + i as f64,
                close: 100.5 + i as f64,
                volume: 10.0,
            })
            .collect();
        c.complete = true;
        c
    }

    #[test]
    fn a_chart_becomes_bars_and_indicator_plots() {
        let mut c = chart_with_bars();
        if let Some(rsi) = opentern_series::builtins::by_id("rsi") {
            c.add_study(rsi, &rsi.default_inputs(), crate::chart::StudyLook::defaults(rsi), None);
        }
        let s = snapshot(&c);
        assert_eq!(s.bars.len(), 50);
        assert_eq!(s.symbol, "BTCUSDT");
        assert!(s.indicators.iter().any(|i| i.name == "RSI"));
        assert!(s.indicators[0].plots[0].values.len() <= 64);
    }

    #[test]
    fn a_decision_trades_and_fills_the_replay_buffer() {
        let mut ai = AiTrader {
            cfg: Config {
                hidden: 16,
                batch_size: 8,
                buffer_capacity: 32,
                ..Config::default()
            },
            limits: RiskLimits::default(),
            paper_cfg: PaperConfig::default(),
            reward_cfg: RewardConfig::default(),
            learner: Learner::new(Config {
                hidden: 16,
                batch_size: 8,
                buffer_capacity: 32,
                ..Config::default()
            }),
            paper: PaperAccount::new(PaperConfig::default()),
            running: true,
            auto_learn: true,
            tab: Tab::Overview,
            bindings: {
                let mut b = vec![false; MAX_CHARTS];
                b[0] = true;
                b
            },
            decisions: VecDeque::new(),
            last_decision: None,
            last_bar: 0,
            last_seen: 0,
            status: String::new(),
            dirty: false,
            model_path: std::env::temp_dir().join("opentern-ai-app-test.bin"),
            last_stats: None,
            equity_curve: Vec::new(),
        };
        let c = chart_with_bars();
        let s = snapshot(&c);
        ai.step(std::slice::from_ref(&s));
        assert!(ai.paper.trades.len() + usize::from(ai.paper.position.is_some()) <= 2);
        assert!(!ai.learner.replay.is_empty());
        // The same bar never decides twice; a new one does.
        let n = ai.learner.replay.len();
        ai.step(std::slice::from_ref(&s));
        assert_eq!(ai.learner.replay.len(), n);
        let mut c2 = c;
        let last = c2.bars.last_mut().unwrap();
        last.time += 300_000;
        let s2 = snapshot(&c2);
        ai.step(std::slice::from_ref(&s2));
        assert_eq!(ai.learner.replay.len(), n + 1);
    }

    #[test]
    fn the_panel_draws() {
        let mut d = crate::drive::Driver::new("ai-panel");
        d.app.layout.widget = Some(crate::shell::Widget::AiTrader);
        d.frame(vec![]);
        d.app.ai.running = true;
        d.frame(vec![]);
        d.app.ai.tab = Tab::Learning;
        d.frame(vec![]);
        d.app.ai.tab = Tab::Settings;
        d.frame(vec![]);
        assert_eq!(d.app.panics, 0);
    }
}
