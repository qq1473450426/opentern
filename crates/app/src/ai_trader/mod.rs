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
use opentern_ai::sac::{Agent, Transition};

use opentern_ai::snapshot::{ChartSnapshot, IndicatorSnapshot, PlotSnapshot};
use opentern_ai::state::{BehaviorView, MAX_CHARTS, StateBuilder};
use serde::{Deserialize, Serialize};
use trainer::Trainer;

mod panel;
mod trainer;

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
    /// Bumped when a validated candidate replaces the live model.
    #[serde(default = "one")]
    model_version: u32,
}

fn one() -> u32 {
    1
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
            model_version: 1,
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
    /// Validated model version (1 = the first model).
    pub model_version: u32,
    /// The candidate trainer, started on the first training round.
    pub trainer: Option<Trainer>,
    /// A batch is with the trainer; wait for its report.
    pub training: bool,
    /// The held-out transitions last sent with a training batch.
    pending_validation: Vec<Transition>,
    /// Every tenth transition is held out here for validation.
    validation: VecDeque<Transition>,
    seen_transitions: u64,
    rejections: u32,
    pub live_loss: f32,
    pub candidate_loss: f32,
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
            model_version: saved.model_version.max(1),
            trainer: None,
            training: false,
            pending_validation: Vec::new(),
            validation: VecDeque::new(),
            seen_transitions: 0,
            rejections: 0,
            live_loss: f32::NAN,
            candidate_loss: f32::NAN,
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
            model_version: self.model_version,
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

    /// Queue one background update when there is a batch and a validation
    /// set. Never blocks the frame: the trainer reports back later.
    fn request_training(&mut self) {
        if !self.auto_learn || self.training {
            return;
        }
        if self.learner.replay.len() < self.cfg.batch_size || self.validation.len() < 8 {
            return;
        }
        let batch = self.learner.replay.sample(self.cfg.batch_size);
        let validation: Vec<Transition> = self.validation.iter().rev().take(32).rev().cloned().collect();
        self.pending_validation = validation.clone();
        if self.trainer.is_none() {
            let cfg = self.cfg.clone();
            let live = self.learner.agent.to_bytes();
            self.trainer = Some(Trainer::spawn(&cfg, &live));
        }
        if let Some(trainer) = self.trainer.as_mut()
            && trainer.train(batch, validation)
        {
            self.training = true;
        }
    }

    /// Collect a finished candidate update and decide whether it replaces the
    /// live model. Called every frame; the model update itself is not a frame
    /// cost.
    pub fn poll_training(&mut self) {
        let report = {
            let Some(trainer) = self.trainer.as_mut() else {
                return;
            };
            let Some(report) = trainer.poll() else {
                return;
            };
            report
        };
        self.training = false;
        self.candidate_loss = report.candidate_loss;
        self.live_loss = self.learner.agent.td_loss(&self.pending_validation);
        self.last_stats = Some(report.stats);
        let better = report.candidate_loss.is_finite()
            && self.live_loss.is_finite()
            && report.candidate_loss < self.live_loss * 0.98;
        if better {
            if let Some(agent) = Agent::from_bytes(self.cfg.clone(), &report.weights) {
                self.learner.agent = agent;
                self.model_version += 1;
                self.rejections = 0;
                self.dirty = true;
                self.save_model();
                self.status = crate::i18n::trf!("Model {} accepted", self.model_version);
            }
        } else {
            self.rejections += 1;
            // A candidate that keeps losing never drifts too far from the model
            // that actually trades.
            if self.rejections >= 20 {
                let live = self.learner.agent.to_bytes();
                if let Some(trainer) = self.trainer.as_mut() {
                    trainer.adopt(live);
                }
                self.rejections = 0;
            }
        }
    }

    /// Write every training experience as JSON lines under the workspace's ai
    /// folder. The app never uploads it.
    pub fn export_experience(&self) -> std::io::Result<usize> {
        let dir = self.model_path.parent().unwrap_or_else(|| std::path::Path::new("."));
        std::fs::create_dir_all(dir)?;
        let path = dir.join("experience.jsonl");
        let mut out = String::new();
        let mut n = 0;
        for t in self.learner.replay.iter() {
            out.push_str(&format!(
                "{{\"state\":{},\"action\":{},\"reward\":{},\"next_state\":{},\"done\":{}}}\n",
                json_vec(&t.state),
                json_vec(&t.action),
                t.reward,
                json_vec(&t.next_state),
                t.done
            ));
            n += 1;
        }
        std::fs::write(path, out)?;
        Ok(n)
    }

    pub fn clear_replay(&mut self) {
        self.learner.replay.clear();
        self.validation.clear();
        self.pending_validation.clear();
        self.seen_transitions = 0;
        self.rejections = 0;
        self.status = crate::i18n::tr("Replay cleared").to_string();
    }

    pub fn reset_account(&mut self) {
        self.paper = PaperAccount::new(self.paper_cfg.clone());
        self.decisions.clear();
        self.last_decision = None;
        self.equity_curve.clear();
        self.last_bar = 0;
        self.last_seen = 0;
        self.validation.clear();
        self.pending_validation.clear();
        self.seen_transitions = 0;
        self.rejections = 0;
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
        let transition = Transition {
            state,
            action: action_vec.clone(),
            reward,
            next_state,
            done: false,
        };
        // Every tenth experience is held out of training, for the validation
        // that decides whether a candidate may replace the live model.
        self.seen_transitions += 1;
        if self.seen_transitions.is_multiple_of(10) {
            self.validation.push_back(transition);
            while self.validation.len() > 256 {
                self.validation.pop_front();
            }
        } else {
            self.learner.observe(transition);
        }
        self.request_training();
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

fn json_vec(v: &[f32]) -> String {
    let body: Vec<String> = v.iter().map(|x| format!("{x}")).collect();
    format!("[{}]", body.join(","))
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
        self.ai.poll_training();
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
            model_version: 1,
            trainer: None,
            training: false,
            pending_validation: Vec::new(),
            validation: VecDeque::new(),
            seen_transitions: 0,
            rejections: 0,
            live_loss: f32::NAN,
            candidate_loss: f32::NAN,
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
    fn a_training_round_reports_back_without_blocking() {
        let cfg = Config {
            hidden: 16,
            batch_size: 8,
            buffer_capacity: 64,
            ..Config::default()
        };
        let mut ai = AiTrader {
            cfg: cfg.clone(),
            limits: RiskLimits::default(),
            paper_cfg: PaperConfig::default(),
            reward_cfg: RewardConfig::default(),
            learner: Learner::new(cfg.clone()),
            paper: PaperAccount::new(PaperConfig::default()),
            running: true,
            auto_learn: true,
            tab: Tab::Learning,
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
            model_path: std::env::temp_dir().join("opentern-ai-trainer-test.bin"),
            last_stats: None,
            equity_curve: Vec::new(),
            model_version: 1,
            trainer: None,
            training: false,
            pending_validation: Vec::new(),
            validation: VecDeque::new(),
            seen_transitions: 0,
            rejections: 0,
            live_loss: f32::NAN,
            candidate_loss: f32::NAN,
        };
        let state = vec![0.1; 246];
        for i in 0..cfg.batch_size * 2 {
            ai.learner.observe(Transition {
                state: state.clone(),
                action: vec![0.1, 0.2, 0.0, 0.0, 0.0],
                reward: if i % 2 == 0 { 0.1 } else { -0.05 },
                next_state: state.clone(),
                done: false,
            });
        }
        for _ in 0..8 {
            ai.validation.push_back(Transition {
                state: state.clone(),
                action: vec![0.1, 0.2, 0.0, 0.0, 0.0],
                reward: 0.05,
                next_state: state.clone(),
                done: true,
            });
        }
        ai.request_training();
        assert!(ai.training, "a round is with the trainer");
        for _ in 0..500 {
            ai.poll_training();
            if !ai.training {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!ai.training, "the round came back");
        assert!(ai.last_stats.is_some());
        assert!(ai.live_loss.is_finite());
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
